use super::Run;
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::fs::write_atomic;
use serde::{Deserialize, de::DeserializeOwned};
use std::collections::{HashMap, hash_map::DefaultHasher};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use tokio::sync::watch;

#[derive(Clone)]
pub struct RunStore(Arc<Inner>);

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<Inner>>>> = LazyLock::new(Mutex::default);

struct Inner {
    dir: PathBuf,
    roots: Mutex<HashMap<String, Arc<Mutex<RootState>>>>,
    changes: watch::Sender<u64>,
}

#[derive(Default)]
struct RootState {
    revision: Option<u64>,
    hashes: HashMap<String, u64>,
}

impl RootState {
    fn revision(&mut self, path: &Path) -> Result<u64> {
        if let Some(revision) = self.revision { return Ok(revision); }
        let revision = match optional_text(path)? {
            Some(text) => text.trim().parse().map_err(|err| Error::new(Errc::Parse, format!("{}: {err}", path.display())))?,
            None => 0,
        };
        self.revision = Some(revision);
        Ok(revision)
    }

    fn next_revision(&mut self, path: &Path) -> Result<u64> {
        self.revision(path)?.checked_add(1).ok_or_else(|| Error::new(Errc::Internal, "Jam run store revision exhausted."))
    }
}

impl RunStore {
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir).with_context(|| dir.display())?;
        let dir = dir.canonicalize().with_context(|| dir.display())?;
        let mut open = OPEN.locked();
        if let Some(inner) = open.get(&dir).and_then(Weak::upgrade) { return Ok(Self(inner)); }
        open.retain(|_, inner| inner.strong_count() != 0);
        let inner = Arc::new(Inner { dir: dir.clone(), roots: Mutex::default(), changes: watch::channel(0).0 });
        open.insert(dir, Arc::downgrade(&inner));
        Ok(Self(inner))
    }

    pub fn save(&self, root: &str, run: &Run) -> Result<bool> {
        let dir = self.run_dir(root, &run.id)?;
        let state = run.to_state();
        let mut hasher = DefaultHasher::new();
        state.hash(&mut hasher);
        let hash = hasher.finish();
        let cache = self.root_state(root);
        let mut cache = cache.locked();
        if cache.hashes.get(&run.id) == Some(&hash) { return Ok(false); }

        let revision = self.revision_path(root);
        let next = cache.next_revision(&revision)?;
        let graph = graph_path(&dir, run.graph_revision);
        if !graph.is_file() {
            let json = serde_json::to_vec(&run.loaded).with_context(|| graph.display())?;
            write_atomic(&graph, &json, None).with_context(|| graph.display())?;
        }
        let path = dir.join("state.json");
        if let Err(error) = write_atomic(&path, state.as_bytes(), None).with_context(|| path.display())
            .and_then(|()| self.publish(&mut cache, &revision, next))
        {
            cache.hashes.remove(&run.id);
            return Err(error);
        }
        if let Some(cached) = cache.hashes.get_mut(&run.id) { *cached = hash; }
        else { cache.hashes.insert(run.id.clone(), hash); }
        Ok(true)
    }

    pub fn exists(&self, root: &str, run_id: &str) -> bool {
        self.run_dir(root, run_id).is_ok_and(|dir| dir.join("state.json").is_file())
    }

    pub fn load(&self, root: &str, run_id: &str) -> Result<Run> {
        let dir = self.run_dir(root, run_id)?;
        let mut run: Run = read_json(&dir.join("state.json"))?;
        run.loaded = read_json(&graph_path(&dir, run.graph_revision))?;
        Ok(run)
    }

    pub fn read(&self, root: &str, run_id: &str) -> Result<Option<(String, String)>> {
        #[derive(Deserialize)]
        struct State {
            #[serde(default)]
            graph_revision: u32,
        }

        let dir = self.run_dir(root, run_id)?;
        let path = dir.join("state.json");
        let Some(state) = optional_text(&path)? else { return Ok(None) };
        let State { graph_revision } = serde_json::from_str(&state).with_context(|| path.display())?;
        // Graph revisions are immutable, so this state still points to the right graph
        // even if a newer state was published since the read above.
        let graph = graph_path(&dir, graph_revision);
        let graph = fs::read_to_string(&graph).with_context(|| graph.display())?;
        Ok(Some((state, graph)))
    }

    pub fn layout(&self, root: &str, run_id: &str) -> Result<Option<String>> {
        optional_text(&self.run_dir(root, run_id)?.join("layout.json"))
    }

    pub fn save_layout(&self, root: &str, run_id: &str, layout: &str) -> Result<()> {
        let path = self.run_dir(root, run_id)?.join("layout.json");
        let cache = self.root_state(root);
        let mut cache = cache.locked();
        let revision = self.revision_path(root);
        let next = cache.next_revision(&revision)?;
        write_atomic(&path, layout.as_bytes(), None).with_context(|| path.display())?;
        self.publish(&mut cache, &revision, next)
    }

    pub fn revision(&self, root: &str) -> u64 {
        if validate(root).is_err() { return 0; }
        self.root_state(root).locked().revision(&self.revision_path(root)).unwrap_or_default()
    }

    pub fn changes(&self) -> watch::Receiver<u64> { self.0.changes.subscribe() }

    fn run_dir(&self, root: &str, run_id: &str) -> Result<PathBuf> {
        validate(root)?;
        validate(run_id)?;
        let mut dir = self.0.dir.join(root);
        dir.push(run_id);
        Ok(dir)
    }

    fn root_state(&self, root: &str) -> Arc<Mutex<RootState>> {
        let mut roots = self.0.roots.locked();
        if let Some(state) = roots.get(root) { return Arc::clone(state); }
        let state = Arc::new(Mutex::default());
        roots.insert(root.to_owned(), Arc::clone(&state));
        state
    }

    fn revision_path(&self, root: &str) -> PathBuf {
        let mut path = self.0.dir.join(root);
        path.push("revision");
        path
    }

    fn publish(&self, cache: &mut RootState, path: &Path, next: u64) -> Result<()> {
        write_atomic(path, next.to_string().as_bytes(), None).with_context(|| path.display())?;
        cache.revision = Some(next);
        self.0.changes.send_modify(|change| *change = change.wrapping_add(1));
        Ok(())
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| path.display())?;
    serde_json::from_slice(&bytes).with_context(|| path.display())
}

fn optional_text(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| path.display()),
    }
}

fn graph_path(dir: &Path, revision: u32) -> PathBuf {
    dir.join(format!("graph-{revision}.json"))
}

fn validate(component: &str) -> Result<()> {
    if !(1..=128).contains(&component.len()) || matches!(component, "." | "..")
        || !component.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    {
        return fail(Errc::InvalidArgument, format!("Invalid jam run path component {component:?}."));
    }
    Ok(())
}
