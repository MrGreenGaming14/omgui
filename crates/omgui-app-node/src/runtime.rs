use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::{AtomicU8, Ordering};

use napi::{Error, Result, Status};
use omgui_app::Application;
use omgui_bus::NodeKey;
use tokio::sync::{Mutex as AsyncMutex, OnceCell, OwnedMutexGuard, OwnedRwLockReadGuard, RwLock};

use crate::operation_error;
use crate::updates;
use crate::user_tile_store::Catalog;

#[derive(Default)]
struct State {
    app: OnceCell<Application>,
    user_tiles: Arc<AsyncMutex<Catalog>>,
    projects: Arc<AsyncMutex<()>>,
    theme_system: AtomicU8,
    updates: Arc<updates::Slot>,
    closed: bool,
}

type Slot = Arc<RwLock<State>>;
static WORKSPACES: LazyLock<Mutex<HashMap<PathBuf, Slot>>> = LazyLock::new(Mutex::default);

pub(crate) struct Lease {
    data_dir: PathBuf,
    state: OwnedRwLockReadGuard<State>,
}

impl Lease {
    pub(crate) async fn acquire(data_dir: String) -> Result<Self> {
        let (data_dir, slot) = workspace(data_dir).await?;
        let state = slot.read_owned().await;
        if state.closed {
            return Err(Error::from_reason("The desktop workspace has shut down"));
        }
        Ok(Self { data_dir, state })
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn observe_theme_system(&self, dark: bool) {
        self.state.theme_system.store(if dark { 1 } else { 2 }, Ordering::Relaxed);
    }

    pub(crate) fn theme_system_dark(&self) -> bool {
        self.state.theme_system.load(Ordering::Relaxed) != 2
    }

    pub(crate) fn app(&self) -> Option<&Application> {
        self.state.app.get()
    }

    pub(crate) fn updates(&self) -> Arc<updates::Slot> {
        Arc::clone(&self.state.updates)
    }

    pub(crate) async fn load(&self) -> Result<&Application> {
        self.state.app.get_or_try_init(|| {
            let path = self.data_dir.clone();
            blocking(move || Application::load(path).map_err(|error| operation_error("Load workspace", error)))
        }).await
    }

    pub(crate) async fn history<T: Send + 'static>(
        self,
        read: impl FnOnce(Option<&Application>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        blocking(move || self.with_history(read)).await
    }

    pub(crate) fn with_history<T>(&self, read: impl FnOnce(Option<&Application>) -> Result<T>) -> Result<T> {
        if let Some(app) = self.app() {
            return read(Some(app));
        }
        if !self.data_dir.join("sessions").try_exists().map_err(|error| operation_error("Inspect session store", error))? {
            return read(None);
        }
        // Reading history must work without starting adapters or loading the user's identity.
        let app = self.open_history()?;
        read(Some(&app))
    }

    pub(crate) fn open_history(&self) -> Result<Application> {
        Application::open_local(self.data_dir.clone(), NodeKey([0; 32]), String::new())
            .map_err(|error| operation_error("Open session store", error))
    }

    pub(crate) async fn user_tiles<T: Send + 'static>(
        self,
        operation: impl FnOnce(&Self, &mut Catalog) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut transaction = self.state.user_tiles.clone().lock_owned().await;
        blocking(move || operation(&self, &mut transaction)).await
    }

    // Hold across launch until its initial project membership has been recorded.
    pub(crate) async fn lock_projects(&self) -> OwnedMutexGuard<()> {
        Arc::clone(&self.state.projects).lock_owned().await
    }

    pub(crate) async fn projects<T: Send + 'static>(
        self,
        operation: impl FnOnce(&Self) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let transaction = self.lock_projects().await;
        blocking(move || {
            let _transaction = transaction;
            operation(&self)
        }).await
    }
}

/// Stop new desktop operations from admitting a harness launch until activation finishes.
pub(crate) async fn exclusive<T, F: Future<Output = Result<T>>>(
    data_dir: String,
    run: impl FnOnce(PathBuf, Option<Application>, Arc<updates::Slot>) -> F,
) -> Result<T> {
    let (path, slot) = workspace(data_dir).await?;
    let state = slot.write().await;
    if state.closed {
        return Err(Error::from_reason("The desktop workspace has shut down"));
    }
    let result = run(path, state.app.get().cloned(), Arc::clone(&state.updates)).await;
    drop(state);
    result
}

pub(crate) async fn shutdown(data_dir: String) -> Result<()> {
    let (path, slot) = workspace(data_dir).await?;
    // Wait for admitted calls and prevent any later call from starting another runtime.
    let mut state = slot.write().await;
    state.closed = true;
    crate::surfaces::shutdown(&path).await;
    if let Some(app) = state.app.take() {
        app.shutdown().await.map_err(|error| operation_error("Shut down workspace", error))?;
    }
    Ok(())
}

pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|error| operation_error("Run workspace task", error))?
}

async fn workspace(data_dir: String) -> Result<(PathBuf, Slot)> {
    blocking(move || {
        let path = Path::new(&data_dir);
        if !path.is_absolute() {
            return Err(Error::new(Status::InvalidArg, "The workspace data directory must be absolute"));
        }
        let path = canonical_dir(path).map_err(|error| operation_error("Resolve workspace data directory", error))?;
        let mut workspaces = WORKSPACES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = workspaces.entry(path.clone()).or_default().clone();
        Ok((path, slot))
    }).await
}

// Resolve aliases without creating a fresh data directory just to read history.
fn canonical_dir(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return Err(error); };
            Ok(canonical_dir(parent)?.join(name))
        }
        result => result,
    }
}
