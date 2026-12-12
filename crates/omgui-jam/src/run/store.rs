use super::{Run, RunStatus};
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::fs::write_atomic;
use serde::{Deserialize, de::{DeserializeOwned, IgnoredAny}};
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
    runs: HashMap<String, CachedRun>,
}

struct CachedRun {
    hash: Option<u64>,
    status: RunStatus,
    open_incidents: usize,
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
        if cache.runs.get(&run.id).and_then(|cached| cached.hash) == Some(hash) { return Ok(false); }

        let revision = self.revision_path(root);
        let next = cache.next_revision(&revision)?;
        let graph = graph_path(&dir, run.graph_revision);
        if !graph.is_file() {
            let json = serde_json::to_vec(&run.loaded).with_context(|| graph.display())?;
            write_atomic(&graph, &json, None).with_context(|| graph.display())?;
        }
        let path = dir.join("state.json");
        if let Err(error) = self.write_and_publish(&mut cache, &path, state.as_bytes(), &revision, next) {
            cache.runs.remove(&run.id);
            return Err(error);
        }
        let cached = CachedRun {
            hash: Some(hash),
            status: run.status.clone(),
            open_incidents: run.incidents.iter().filter(|incident| incident.resolution.is_none()).count(),
        };
        if let Some(old) = cache.runs.get_mut(&run.id) { *old = cached; }
        else { cache.runs.insert(run.id.clone(), cached); }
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

    /// The desktop's history index needs no graph, layout, or scheduler rows.
    /// Warm entries are maintained by `save`; for older runs project just
    /// these fields from state and cache the result after the first read.
    pub fn summary(&self, root: &str, run_id: &str) -> Result<Option<(RunStatus, usize)>> {
        #[derive(Deserialize)]
        struct State {
            status: RunStatus,
            #[serde(default)]
            incidents: Vec<Incident>,
        }

        #[derive(Deserialize)]
        struct Incident {
            resolution: Option<IgnoredAny>,
        }

        validate(root)?;
        let cache = self.root_state(root);
        let revision = {
            let cache = cache.locked();
            if let Some(cached) = cache.runs.get(run_id) {
                return Ok(Some((cached.status.clone(), cached.open_incidents)));
            }
            cache.revision
        };

        let path = self.run_dir(root, run_id)?.join("state.json");
        let Some(state) = optional_text(&path)? else { return Ok(None); };
        let State { status, incidents } = serde_json::from_str(&state).with_context(|| path.display())?;
        let open_incidents = incidents.into_iter().filter(|incident| incident.resolution.is_none()).count();
        // A concurrent save may have populated the cache while we read.
        let mut cache = cache.locked();
        if let Some(cached) = cache.runs.get(run_id) {
            return Ok(Some((cached.status.clone(), cached.open_incidents)));
        }
        // A failed publication can instead have evicted the old summary.
        if cache.revision == revision {
            cache.runs.insert(run_id.to_owned(), CachedRun { hash: None, status: status.clone(), open_incidents });
        }
        Ok(Some((status, open_incidents)))
    }

    pub fn read_state(&self, root: &str, run_id: &str) -> Result<Option<String>> {
        optional_text(&self.run_dir(root, run_id)?.join("state.json"))
    }

    /// Use the revision decoded with the state, not the latest revision.
    /// Graphs are immutable even if a newer state has since been published.
    pub fn read_graph(&self, root: &str, run_id: &str, revision: u32) -> Result<String> {
        let path = graph_path(&self.run_dir(root, run_id)?, revision);
        fs::read_to_string(&path).with_context(|| path.display())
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
        self.write_and_publish(&mut cache, &path, layout.as_bytes(), &revision, next)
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

    fn write_and_publish(&self, cache: &mut RootState, path: &Path, bytes: &[u8], revision: &Path, next: u64) -> Result<()> {
        let result = match write_atomic(path, bytes, None) {
            Ok(()) => write_atomic(revision, next.to_string().as_bytes(), None).with_context(|| revision.display()),
            Err(error) => {
                // Directory sync can fail after rename. Only skip live
                // invalidation if we can rule out publication.
                let visible = match fs::metadata(path) {
                    Ok(meta) => meta.is_file() && meta.len() == bytes.len() as u64
                        && !fs::read(path).is_ok_and(|contents| contents != bytes),
                    Err(err) => !matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory),
                };
                let result = Err(error).with_context(|| path.display());
                if !visible { return result; }
                result
            }
        };
        cache.revision = Some(next);
        self.0.changes.send_modify(|change| *change = change.wrapping_add(1));
        result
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
