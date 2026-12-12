//! A single RA overlay per file, with independent OMP version spaces. OMP's
//! writethrough may sync *before* saving; only its author can advance that
//! overlay until disk catches up, another write wins, or the author detaches.
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use omgui_util::fs::confine;
use serde_json::{Value, json};
use url::Url;

use super::{Id, notification};

type Digest = u64;

fn digest(text: &str) -> Digest {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

struct View {
    version: i64,
    content: Digest,
}

struct Document {
    uri: String,
    version: i64,
    content: Digest,
    disk: Option<Digest>,
    author: Option<Id>,
    views: HashMap<Id, View>,
}

impl Document {
    fn current(&self, peer: Id) -> bool {
        self.views.get(&peer).is_none_or(|view| view.content == self.content)
    }

    fn close(&self) -> Value {
        notification("textDocument/didClose", json!({"textDocument":{"uri":self.uri}}))
    }
}

pub(super) struct Documents {
    root: PathBuf,
    open: HashMap<PathBuf, Document>,
    version: i64,
}

pub(super) type Snapshot = (PathBuf, i64);

#[derive(Clone, Copy)]
pub(super) enum Rejection {
    Outside,
    Stale,
}

fn path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" || url.query().is_some() || url.fragment().is_some() { return None; }
    url.to_file_path().ok()
}

// Check nested locations, file operations, WorkspaceEdit.changes map keys,
// diagnostic maps and opaque command arguments, not only textDocument.uri.
fn collect(value: &Value, paths: &mut HashSet<PathBuf>) -> Option<()> {
    match value {
        Value::Array(items) => for item in items { collect(item, paths)?; },
        Value::Object(map) => for (key, item) in map {
            if matches!(key.as_str(), "uri" | "oldUri" | "newUri" | "targetUri" | "rootUri" | "scopeUri") {
                if !item.is_null() { paths.insert(path(item.as_str()?)?); }
            } else if matches!(key.as_str(), "changes" | "relatedDocuments") && item.is_object() {
                for (uri, edits) in item.as_object()? {
                    paths.insert(path(uri)?);
                    collect(edits, paths)?;
                }
            } else if !matches!(key.as_str(), "text" | "newText" | "message" | "documentation") {
                collect(item, paths)?;
            }
        },
        Value::String(value) if value.get(..5).is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:")) => {
            paths.insert(path(value)?);
        }
        _ => {}
    }
    Some(())
}

fn confined(root: &Path, file: &Path) -> Option<PathBuf> {
    let real = confine(root, file.strip_prefix(root).ok()?).ok()?;
    // A removed/replaced root must not silently rebase a running router.
    real.starts_with(root).then_some(real)
}

async fn disk(root: &Path, file: &Path) -> Option<Option<String>> {
    let root = root.to_owned();
    let file = file.to_owned();
    tokio::task::spawn_blocking(move || {
        let real = confined(&root, &file)?;
        let metadata = match real.metadata() {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Some(None),
            Err(_) => return None,
        };
        // Don't block the actor reading devices or allocate unbounded snapshots.
        const MAX_SOURCE: u64 = 8 * 1024 * 1024;
        if !metadata.is_file() || metadata.len() > MAX_SOURCE { return None; }
        let mut text = String::with_capacity(metadata.len() as usize);
        std::fs::File::open(real).ok()?.take(MAX_SOURCE + 1).read_to_string(&mut text).ok()?;
        (text.len() as u64 <= MAX_SOURCE).then_some(Some(text))
    }).await.ok()?
}

impl Documents {
    pub(super) fn new(root: PathBuf) -> Self { Self { root, open: HashMap::new(), version: 0 } }

    pub(super) fn dirty(&self) -> bool { self.open.values().any(|doc| doc.author.is_some()) }

    pub(super) fn visible(&self, peer: Id) -> bool {
        self.open.values().all(|doc| doc.author.is_none_or(|author| author == peer))
    }

    pub(super) async fn scoped(&self, value: &Value) -> bool {
        let mut paths = HashSet::new();
        if collect(value, &mut paths).is_none() { return false; }
        if paths.is_empty() { return true; }
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || paths.iter().all(|file| confined(&root, file).is_some())).await.unwrap_or(false)
    }

    // Reconcile external writes even if no client watcher observed them. A
    // still-unchanged disk is not grounds to undo an in-flight OMP write.
    async fn refresh(&mut self, file: &Path, upstream: &mut Vec<Value>) -> Option<()> {
        let Some(doc) = self.open.get_mut(file) else { return Some(()) };
        let text = disk(&self.root, file).await?;
        let current = text.as_deref().map(digest);
        if current == doc.disk && doc.author.is_some() { return Some(()); }
        doc.disk = current;
        doc.author = None;
        let Some(text) = text else {
            upstream.push(doc.close());
            self.open.remove(file);
            return None;
        };
        let current = current.unwrap();
        if current != doc.content {
            self.version += 1;
            doc.version = self.version;
            doc.content = current;
            let mut message = notification("textDocument/didChange", json!({
                "textDocument":{"uri":doc.uri, "version":doc.version}, "contentChanges":[{}]
            }));
            message["params"]["contentChanges"][0]["text"] = Value::String(text);
            upstream.push(message);
        }
        Some(())
    }

    pub(super) async fn sync(&mut self, peer: Id, mut frame: Value, upstream: &mut Vec<Value>) -> Option<()> {
        let method = frame["method"].as_str()?;
        let params = &frame["params"];
        let item = &params["textDocument"];
        let uri = item["uri"].as_str()?;
        let file = path(uri)?;
        if method == "textDocument/didClose" {
            self.close(peer, &file, upstream).await;
            return Some(());
        }
        if method == "textDocument/didSave" {
            self.refresh(&file, upstream).await?;
            let doc = self.open.get(&file)?;
            if doc.views.contains_key(&peer) && doc.current(peer) && doc.author.is_none()
                && params["text"].as_str().is_none_or(|text| digest(text) == doc.content)
            {
                upstream.push(frame);
            }
            return Some(());
        }
        let version = item["version"].as_i64()?;
        let opening = method == "textDocument/didOpen";
        let text = if opening {
            item["text"].as_str()?
        } else {
            let changes = params["contentChanges"].as_array()?;
            if changes.len() != 1 || !changes[0]["range"].is_null() { return None; }
            changes[0]["text"].as_str()?
        };
        let content = digest(text);
        let view = View { version, content };
        if !self.open.contains_key(&file) {
            if !opening { return None; }
            let disk = disk(&self.root, &file).await?.as_deref().map(digest);
            self.version += 1;
            self.open.insert(file, Document {
                uri: uri.to_owned(), version: self.version, content, disk,
                author: (disk != Some(content)).then_some(peer),
                views: HashMap::from([(peer, view)]),
            });
        } else {
            self.refresh(&file, upstream).await?;
            let doc = self.open.get_mut(&file)?;
            if let Some(previous) = doc.views.get(&peer) {
                if version <= previous.version { return Some(()); }
            } else if !opening { return None; }
            let can_change = !opening && doc.current(peer) && doc.author.is_none_or(|author| author == peer);
            doc.views.insert(peer, view);
            // A stale view stays recorded but cannot overwrite the shared text.
            // Its requests fail with ContentModified until its next resync.
            if content == doc.content || !can_change { return Some(()); }
            doc.content = content;
            doc.author = (doc.disk != Some(content)).then_some(peer);
            self.version += 1;
            doc.version = self.version;
        }
        frame["params"]["textDocument"]["version"] = Value::from(self.version);
        upstream.push(frame);
        Some(())
    }

    async fn close(&mut self, peer: Id, file: &Path, upstream: &mut Vec<Value>) {
        let Some(doc) = self.open.get_mut(file) else { return };
        doc.views.remove(&peer);
        if doc.views.is_empty() {
            upstream.push(doc.close());
            self.open.remove(file);
        } else if doc.author == Some(peer) {
            doc.author = None;
            if self.refresh(file, upstream).await.is_none() && let Some(doc) = self.open.remove(file) {
                upstream.push(doc.close());
            }
        }
    }

    pub(super) async fn release(&mut self, peer: Id, upstream: &mut Vec<Value>) {
        let files: Vec<_> = self.open.iter().filter(|(_, doc)| doc.views.contains_key(&peer))
            .map(|(file, _)| file.clone()).collect();
        for file in files { self.close(peer, &file, upstream).await; }
    }

    pub(super) async fn watched(&mut self, params: &Value, upstream: &mut Vec<Value>) {
        let Some(changes) = params["changes"].as_array() else { return };
        for change in changes {
            if let Some(file) = change["uri"].as_str().and_then(path) {
                self.refresh(&file, upstream).await;
            }
        }
    }

    pub(super) async fn request(
        &mut self, peer: Id, params: &mut Value, upstream: &mut Vec<Value>,
    ) -> Result<Option<Snapshot>, Rejection> {
        if !self.scoped(params).await { return Err(Rejection::Outside); }
        if !self.visible(peer) {
            // The writer may have committed between sync and didSave.
            let dirty: Vec<_> = self.open.iter().filter(|(_, doc)| doc.author.is_some_and(|owner| owner != peer))
                .map(|(file, _)| file.clone()).collect();
            for file in dirty { self.refresh(&file, upstream).await.ok_or(Rejection::Stale)?; }
            if !self.visible(peer) { return Err(Rejection::Stale); }
        }
        // Workspace searches have no textDocument to reconcile. A file may
        // have changed on disk without a watcher event reaching this tunnel.
        if params.get("textDocument").is_none() {
            let files: Vec<_> = self.open.keys().cloned().collect();
            for file in files { self.refresh(&file, upstream).await.ok_or(Rejection::Stale)?; }
        }
        let Some(item) = params.get_mut("textDocument") else { return Ok(None) };
        let file = item["uri"].as_str().and_then(path).ok_or(Rejection::Outside)?;
        self.refresh(&file, upstream).await.ok_or(Rejection::Stale)?;
        let Some(doc) = self.open.get(&file) else { return Ok(None) };
        if !doc.current(peer) || doc.author.is_some_and(|author| author != peer) { return Err(Rejection::Stale); }
        if let Some(version) = item["version"].as_i64() {
            if doc.views.get(&peer).is_none_or(|view| view.version != version) { return Err(Rejection::Stale); }
            item["version"] = Value::from(doc.version);
        }
        Ok(Some((file, doc.version)))
    }

    pub(super) async fn output(&self, peer: Id, snapshot: Option<&Snapshot>, result: &mut Value) -> Result<(), Rejection> {
        if !self.scoped(result).await { return Err(Rejection::Outside); }
        if !self.visible(peer) || snapshot.is_some_and(|(file, version)| {
            self.open.get(file).is_none_or(|doc| doc.version != *version)
        }) || self.edits(peer, result).is_none() {
            return Err(Rejection::Stale);
        }
        Ok(())
    }

    pub(super) fn version(&self, uri: &Value) -> Option<i64> {
        self.open.get(&path(uri.as_str()?)?).map(|doc| doc.version)
    }

    pub(super) fn diagnostic(&self, peer: Id, message: &Value) -> Option<Value> {
        if !self.visible(peer) { return None; }
        let params = &message["params"];
        let file = path(params["uri"].as_str()?)?;
        if params["version"].is_number() && !self.open.contains_key(&file) { return None; }
        let mut version = None;
        if let Some(doc) = self.open.get(&file) {
            if params["version"].as_i64().is_some_and(|version| version != doc.version) || !doc.current(peer) {
                return None;
            }
            version = doc.views.get(&peer).map(|view| view.version);
        }
        let mut mapped = message.clone();
        if params["version"].is_number() {
            mapped["params"]["version"] = Value::from(version);
        }
        Some(mapped)
    }

    // A WorkspaceEdit is atomic for confinement purposes: never return just
    // the in-root subset or translate a stale version into a current one.
    pub(super) fn edits(&self, peer: Id, value: &mut Value) -> Option<()> {
        match value {
            Value::Array(values) => for value in values { self.edits(peer, value)?; },
            Value::Object(map) => {
                if let Some(changes) = map.get("changes").and_then(Value::as_object) {
                    for uri in changes.keys() { self.edit_target(peer, uri, None)?; }
                }
                if let Some(changes) = map.get_mut("documentChanges").and_then(Value::as_array_mut) {
                    for change in changes {
                        if let Some(item) = change.get_mut("textDocument") {
                            let version = item["version"].as_i64();
                            let mapped = self.edit_target(peer, item["uri"].as_str()?, version)?;
                            if version.is_some() { item["version"] = Value::from(mapped); }
                        } else {
                            for key in ["uri", "oldUri", "newUri"] {
                                if let Some(uri) = change[key].as_str() { self.edit_target(peer, uri, None)?; }
                            }
                        }
                    }
                }
                for child in map.values_mut() { self.edits(peer, child)?; }
            }
            _ => {}
        }
        Some(())
    }

    fn edit_target(&self, peer: Id, uri: &str, version: Option<i64>) -> Option<Option<i64>> {
        let Some(doc) = self.open.get(&path(uri)?) else { return version.is_none().then_some(None) };
        if !doc.current(peer) || doc.author.is_some_and(|author| author != peer)
            || version.is_some_and(|version| version != doc.version)
        {
            return None;
        }
        Some(doc.views.get(&peer).map(|view| view.version))
    }
}
