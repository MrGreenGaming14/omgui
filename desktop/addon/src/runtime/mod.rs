use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use napi::Result;
use omgui_app::Application;
use omgui_napi::{self as workspace, blocking, operation_error};
use omgui_node_sessions::SessionHandle;
use omgui_node_settings::user_tile_store::Catalog;
use omgui_p2p::binding::Peers;
use omgui_remote::host_prompts::HostPrompts;
use omgui_util_api::LockExt;
use tokio::sync::{Mutex, OnceCell, OwnedMutexGuard};

#[cfg(any(test, feature = "testing"))]
pub mod test_host;

pub type AppHandle = Arc<Application>;

#[derive(Default)]
struct State {
    app: OnceCell<AppHandle>,
    history: std::sync::Mutex<Option<AppHandle>>,
    netd: omgui_p2p::NetdSlot,
    user_tiles: Arc<Mutex<Catalog>>,
    projects: Arc<Mutex<()>>,
    theme_system: AtomicU8,
}

#[async_trait::async_trait]
impl workspace::Resource for State {
    fn order() -> workspace::Shutdown { workspace::Shutdown::Application }

    async fn shutdown(&self) -> Result<()> {
        let shut = match self.app.get() {
            Some(app) => app.shutdown().await.map_err(|error| operation_error("Shut down workspace", error.message)),
            None => Ok(()),
        };
        self.netd.shutdown().await;
        shut
    }
}

pub fn history(lease: &workspace::Lease) -> Result<Option<SessionHandle>> {
    let state = lease.state().resource::<State>();
    Ok(state.history(lease)?.map(|app| app as SessionHandle))
}

impl State {
    fn history(&self, lease: &workspace::Lease) -> Result<Option<AppHandle>> {
        if let Some(app) = self.app.get() { return Ok(Some(app.clone())); }
        if !lease.data_dir().join("sessions").try_exists().map_err(|error| operation_error("Inspect session store", error))? {
            return Ok(None);
        }
        self.open_history(lease).map(Some)
    }

    fn open_history(&self, lease: &workspace::Lease) -> Result<AppHandle> {
        let mut history = self.history.locked();
        if let Some(app) = self.app.get().or(history.as_ref()) { return Ok(app.clone()); }
        let app = Arc::new(Application::open_local(lease.data_dir().to_owned(), omgui_bus_api::NodeKey([0; 32]), String::new())
            .map_err(|error| operation_error("Open session store", error.message))?);
        *history = Some(app.clone());
        Ok(app)
    }

    async fn load(&self, lease: &workspace::Lease) -> Result<&Arc<Application>> {
        let app = self.app.get_or_try_init(|| async {
            let path = lease.data_dir().to_owned();
            let app = blocking(move || Application::load(path).map(Arc::new)
                .map_err(|error| operation_error("Load workspace", error.message))).await?;
            crate::install_extensions(&app)?;
            omgui_node_sessions::attach(lease.state(), app.clone());
            Ok::<_, napi::Error>(app)
        }).await?;
        self.history.locked().take();
        Ok(app)
    }
}

pub async fn load_peers(lease: &workspace::Lease) -> Result<Arc<dyn Peers>> {
    Ok(lease.state().resource::<State>().load(lease).await?.clone())
}

pub fn netd(state: &workspace::State) -> omgui_p2p::NetdSlot {
    state.resource::<State>().netd.clone()
}

pub struct Lease {
    workspace: omgui_node_sessions::Lease,
    state: Arc<State>,
}

impl std::ops::Deref for Lease {
    type Target = omgui_node_sessions::Lease;

    fn deref(&self) -> &Self::Target { &self.workspace }
}

impl Lease {
    pub async fn acquire(data_dir: String) -> Result<Self> {
        let workspace = omgui_node_sessions::Lease::acquire(data_dir).await?;
        let state = workspace.state().resource();
        Ok(Self { workspace, state })
    }

    pub fn hosts(&self) -> Option<Arc<dyn HostPrompts>> {
        Some(self.state.app.get()?.clone())
    }

    pub fn application(&self) -> Option<&AppHandle> { self.state.app.get() }

    pub fn netd(&self) -> &omgui_p2p::NetdSlot { &self.state.netd }

    pub async fn load(&self) -> Result<&SessionHandle> {
        self.state.load(self).await?;
        Ok(self.app().expect("sessions attached on load"))
    }

    pub async fn load_hosts(&self) -> Result<Arc<dyn HostPrompts>> {
        Ok(self.state.load(self).await?.clone())
    }

    pub async fn load_application(&self) -> Result<&AppHandle> { self.state.load(self).await }

    pub async fn application_history<T: Send + 'static>(
        self,
        read: impl FnOnce(Option<&Application>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        blocking(move || read(self.state.history(&self)?.as_deref())).await
    }

    pub async fn history<T: Send + 'static>(
        self,
        read: impl FnOnce(Option<&SessionHandle>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        blocking(move || self.with_history(read)).await
    }

    pub fn with_history<T>(&self, read: impl FnOnce(Option<&SessionHandle>) -> Result<T>) -> Result<T> {
        read(self.history_app()?.as_ref())
    }

    pub fn history_app(&self) -> Result<Option<SessionHandle>> { history(self) }

    pub fn open_history(&self) -> Result<SessionHandle> { Ok(self.state.open_history(self)?) }

    pub fn observe_theme_system(&self, dark: bool) {
        self.state.theme_system.store(if dark { 1 } else { 2 }, Ordering::Relaxed);
    }

    pub fn theme_system_dark(&self) -> bool {
        self.state.theme_system.load(Ordering::Relaxed) != 2
    }

    pub async fn lock_tiles(&self) -> OwnedMutexGuard<Catalog> {
        self.state.user_tiles.clone().lock_owned().await
    }

    pub async fn lock_projects(&self) -> OwnedMutexGuard<()> {
        self.state.projects.clone().lock_owned().await
    }

    pub async fn user_tiles<T: Send + 'static>(
        self,
        operation: impl FnOnce(&Self, &mut Catalog) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut transaction = self.lock_tiles().await;
        blocking(move || operation(&self, &mut transaction)).await
    }

    pub async fn projects<T: Send + 'static>(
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

pub async fn exclusive<T, F: Future<Output = Result<T>>>(
    data_dir: String,
    run: impl FnOnce(PathBuf, Option<SessionHandle>, &workspace::State) -> F,
) -> Result<T> {
    workspace::exclusive(data_dir, move |path, workspace| {
        run(path, omgui_node_sessions::loaded(workspace), workspace)
    }).await
}
