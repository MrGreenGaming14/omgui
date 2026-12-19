pub mod session_changes;
mod transcript_stream;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use napi::Result;
use omgui_p2p::binding::Peers;
use omgui_remote::host_prompts::HostPrompts;
use omgui_session::{library::Library, services::Sessions};
use omgui_util_api::error::Result as DomainResult;
use omgui_bus_api::NodeKey;
use omgui_node_workspace::{self as workspace, blocking, operation_error, user_tile_store::Catalog};
use tokio::sync::OnceCell;

use crate::session_changes::Changes;

#[cfg(any(test, feature = "testing"))]
pub mod test_host;

pub type SessionHandle = Arc<dyn Sessions>;

pub struct Services {
    pub sessions: SessionHandle,
    pub peers: Arc<dyn Peers>,
    pub hosts: Arc<dyn HostPrompts>,
}

pub type ToolDiscovery = for<'a> fn(&'a omgui_mcp::bridge::OmpBridgeConfig) -> futures::future::BoxFuture<'a, DomainResult<Vec<(String, String)>>>;

pub struct Factory {
    pub harnesses: &'static omgui_contracts_harness::registry::Registry,
    pub native_harness: fn(&Path) -> Option<&'static str>,
    pub list_omp_tools: ToolDiscovery,
    pub update_gates: fn() -> omgui_updater::gates::Adapters,
    pub load: fn(PathBuf) -> DomainResult<Services>,
    pub local: fn(PathBuf, NodeKey, String) -> DomainResult<Services>,
    pub sessions: fn(Arc<Library>, PathBuf, String) -> SessionHandle,
    pub saved_rust_status: fn(&Path) -> serde_json::Value,
    pub empty_jam: fn() -> serde_json::Result<String>,
}

static FACTORY: std::sync::OnceLock<Factory> = std::sync::OnceLock::new();

pub fn install(factory: Factory) {
    assert!(FACTORY.set(factory).is_ok(), "workspace services already installed");
}

pub fn factory() -> &'static Factory {
    FACTORY.get().expect("addon must install workspace services before acquiring a lease")
}

#[derive(Default)]
struct State {
    app: OnceCell<Services>,
    history: Mutex<Option<SessionHandle>>,
    netd: omgui_p2p::NetdSlot,
}

#[async_trait::async_trait]
impl omgui_node_workspace::Resource for State {
    fn order() -> omgui_node_workspace::Shutdown { omgui_node_workspace::Shutdown::Application }

    async fn shutdown(&self) -> napi::Result<()> {
        let shut = match self.app.get() {
            Some(app) => app.sessions.shutdown().await.map_err(|error| operation_error("Shut down workspace", error.message)),
            None => Ok(()),
        };
        self.netd.shutdown().await;
        shut
    }
}

impl State {
    fn get(workspace: &workspace::State) -> Arc<Self> {
        workspace.resource()
    }
}

pub struct Lease {
    workspace: workspace::Lease,
    state: Arc<State>,
}

impl std::ops::Deref for Lease {
    type Target = workspace::Lease;

    fn deref(&self) -> &Self::Target {
        &self.workspace
    }
}

impl Lease {
    pub async fn acquire(data_dir: String) -> Result<Self> {
        let workspace = workspace::Lease::acquire(data_dir).await?;
        let state = State::get(workspace.state());
        Ok(Self { workspace, state })
    }

    pub fn app(&self) -> Option<&SessionHandle> {
        self.state.app.get().map(|services| &services.sessions)
    }

    pub fn hosts(&self) -> Option<&Arc<dyn HostPrompts>> {
        self.state.app.get().map(|services| &services.hosts)
    }

    pub fn peers(&self) -> Option<&Arc<dyn Peers>> {
        self.state.app.get().map(|services| &services.peers)
    }

    pub fn netd(&self) -> &omgui_p2p::NetdSlot {
        &self.state.netd
    }

    pub async fn load(&self) -> Result<&SessionHandle> {
        Ok(&self.services().await?.sessions)
    }

    pub async fn services(&self) -> Result<&Services> {
        let app = self.state.app.get_or_try_init(|| {
            let path = self.data_dir().to_owned();
            blocking(move || (factory().load)(path).map_err(|error| operation_error("Load workspace", error.message)))
        }).await?;
        self.state().resource::<Changes>().attach(&app.sessions);
        self.state.history.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        Ok(app)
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

    pub fn history_app(&self) -> Result<Option<SessionHandle>> {
        if let Some(app) = self.app() {
            return Ok(Some(app.clone()));
        }
        if !self.data_dir().join("sessions").try_exists().map_err(|error| operation_error("Inspect session store", error))? {
            return Ok(None);
        }
        self.open_history().map(Some)
    }

    pub fn open_history(&self) -> Result<SessionHandle> {
        let mut history = self.state.history.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(app) = self.app().or(history.as_ref()) { return Ok(app.clone()); }
        let app = (factory().local)(self.data_dir().to_owned(), NodeKey([0; 32]), String::new())
            .map_err(|error| operation_error("Open session store", error.message))?.sessions;
        *history = Some(app.clone());
        Ok(app)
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

pub async fn with_loaded_app<T: Send + 'static>(
    data_dir: String,
    read: impl FnOnce(&SessionHandle) -> Result<T> + Send + 'static,
) -> Result<Option<T>> {
    let Some(workspace) = workspace::existing(data_dir).await? else { return Ok(None) };
    let state = State::get(workspace.state());
    let Some(app) = state.app.get().map(|services| services.sessions.clone()) else { return Ok(None); };
    blocking(move || {
        let _lease = workspace;
        read(&app).map(Some)
    }).await
}

pub async fn exclusive<T, F: Future<Output = Result<T>>>(
    data_dir: String,
    run: impl FnOnce(PathBuf, Option<SessionHandle>, &workspace::State) -> F,
) -> Result<T> {
    workspace::exclusive(data_dir, move |path, workspace| {
        let state = State::get(workspace);
        run(path, state.app.get().map(|services| services.sessions.clone()), workspace)
    }).await
}
