mod platform;
pub mod user_tile_store;
#[cfg(any(test, feature = "testing"))]
pub mod test_host;

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::{AtomicU8, Ordering};

use napi::{Error, Result, Status};
use napi_derive::napi;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, OwnedRwLockReadGuard, RwLock};
use user_tile_store::Catalog;

pub fn operation_error(operation: &str, error: impl Display) -> Error {
    Error::from_reason(format!("{operation}: {error}"))
}

pub fn validate_session_id(id: &str) -> Result<()> {
    if (1..=128).contains(&id.len())
        && !id.starts_with('.')
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && platform::valid_session_suffix(id)
    {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, "Invalid local session id"))
    }
}

static EDITS: Mutex<()> = Mutex::new(());

pub fn config_edit() -> std::sync::MutexGuard<'static, ()> {
    EDITS.lock().expect("preferences edit lock poisoned")
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shutdown {
    Plans,
    Sessions,
    Surfaces,
    Tools,
    Shells,
    Peers,
    Updates,
    Application,
}

#[async_trait::async_trait]
pub trait Resource: Any + Send + Sync {
    fn order() -> Shutdown where Self: Sized;
    async fn shutdown(&self) -> Result<()>;
}

type Resources = BTreeMap<(Shutdown, TypeId), Arc<dyn Resource>>;

#[derive(Default)]
pub struct State {
    resources: Mutex<Resources>,
    user_tiles: Arc<AsyncMutex<Catalog>>,
    projects: Arc<AsyncMutex<()>>,
    theme_system: AtomicU8,
    closed: bool,
}

impl State {
    pub fn resource<T: Resource + Default>(&self) -> Arc<T> {
        let mut resources = self.resources.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = resources.entry((T::order(), TypeId::of::<T>())).or_insert_with(|| Arc::new(T::default()));
        let value: Arc<dyn Any + Send + Sync> = slot.clone();
        value.downcast().expect("resource keyed by its type")
    }
}

type Slot = Arc<RwLock<State>>;
static WORKSPACES: LazyLock<Mutex<HashMap<PathBuf, Slot>>> = LazyLock::new(Mutex::default);

pub struct Lease {
    data_dir: PathBuf,
    state: OwnedRwLockReadGuard<State>,
}

impl Lease {
    pub async fn acquire(data_dir: String) -> Result<Self> {
        let (data_dir, slot) = workspace(data_dir).await?;
        let state = slot.read_owned().await;
        if state.closed {
            return Err(Error::from_reason("The desktop workspace has shut down"));
        }
        Ok(Self { data_dir, state })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn observe_theme_system(&self, dark: bool) {
        self.state.theme_system.store(if dark { 1 } else { 2 }, Ordering::Relaxed);
    }

    pub fn theme_system_dark(&self) -> bool {
        self.state.theme_system.load(Ordering::Relaxed) != 2
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub async fn lock_tiles(&self) -> OwnedMutexGuard<Catalog> {
        self.state.user_tiles.clone().lock_owned().await
    }

    pub async fn lock_projects(&self) -> OwnedMutexGuard<()> {
        Arc::clone(&self.state.projects).lock_owned().await
    }
}

pub async fn existing(data_dir: String) -> Result<Option<Lease>> {
    let found = blocking(move || {
        let path = workspace_path(Path::new(&data_dir))?;
        let slot = WORKSPACES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&path).cloned();
        Ok((path, slot))
    }).await?;
    let (data_dir, Some(slot)) = found else { return Ok(None) };
    let state = slot.read_owned().await;
    Ok((!state.closed).then_some(Lease { data_dir, state }))
}

pub async fn exclusive<T, F: Future<Output = Result<T>>>(
    data_dir: String,
    run: impl FnOnce(PathBuf, &State) -> F,
) -> Result<T> {
    let (path, slot) = workspace(data_dir).await?;
    let state = slot.write().await;
    if state.closed {
        return Err(Error::from_reason("The desktop workspace has shut down"));
    }
    run(path, &state).await
}

#[napi]
pub async fn shutdown(data_dir: String) -> Result<()> {
    let (_, slot) = workspace(data_dir).await?;
    let mut state = slot.write().await;
    state.closed = true;
    let resources = state.resources.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
    for resource in std::mem::take(resources).into_values() {
        resource.shutdown().await?;
    }
    Ok(())
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| operation_error("Run workspace task", error))?
}

async fn workspace(data_dir: String) -> Result<(PathBuf, Slot)> {
    blocking(move || workspace_at(Path::new(&data_dir))).await
}

fn workspace_at(path: &Path) -> Result<(PathBuf, Slot)> {
    let path = workspace_path(path)?;
    let mut workspaces = WORKSPACES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let slot = workspaces.entry(path.clone()).or_default().clone();
    Ok((path, slot))
}

fn workspace_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(Error::new(Status::InvalidArg, "The workspace data directory must be absolute"));
    }
    canonical_dir(path).map_err(|error| operation_error("Resolve workspace data directory", error))
}

fn canonical_dir(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return Err(error); };
            Ok(canonical_dir(parent)?.join(name))
        }
        result => result,
    }
}
