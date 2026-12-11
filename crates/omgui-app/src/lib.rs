//! Headless application runtime. A frontend can project the journals and subscribe to
//! changes, but adapters, live bindings and their teardown belong to `Application`.
mod api;
mod configuration;
pub mod decision;
pub mod delegation;
pub mod host_prompts;
pub mod jam;
mod policy;
mod session;
pub mod session_controls;
pub mod remote;
mod session_branch;
pub mod session_rewind;

mod services;
pub mod session_activity;
mod turn_policy;
pub use api::{AppEvent, Command, SessionRow, keeps_history};
pub use policy::{ACCESS_DEFAULT, effective_access, launch_session, plan_access_block};
pub use omgui_session::decision::TIMEOUT_BY;
pub use session::{CloseSession, OpenSession, PromptDelivery, PromptMode, QueuedDelivery, Retirement};
pub use services::small_model_summarizers;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use omgui_contracts_harness::Adapter;
use omgui_session::library::Library;
use omgui_settings::app::ConfigStore;
use omgui_util::LockExt;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct Application(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    pub(crate) orchestration: delegation::Orchestration,
    pub(crate) decisions: decision::Decisions,
    pub(crate) remote: remote::RemoteSessions,
    pub(crate) host_prompts: host_prompts::HostPrompts,
    library: Arc<Library>,
    session_catalog: Mutex<api::SessionCatalog>,
    config: ConfigStore,
    data: PathBuf,
    node: String,
    adapters: RwLock<HashMap<&'static str, RegisteredAdapter>>,
    configured_executables: Mutex<Option<BTreeMap<String, PathBuf>>>,
    sessions: Mutex<session::Sessions>,
    session_services: Mutex<Option<(PathBuf, omgui_projects::Summarizers)>>,
    events: broadcast::Sender<AppEvent>,
}

#[derive(Clone)]
struct RegisteredAdapter {
    adapter: Arc<dyn Adapter>,
    approval_modes: &'static [&'static str],
}

impl Application {
    /// Use the same library for all local sessions, including delegated work.
    /// Construction and synchronous queries do not need an entered Tokio runtime.
    pub fn new(library: Arc<Library>, data: PathBuf, node: String) -> Self {
        Self::with_peer_slot(library, data, node, omgui_p2p::NodeSlot::default())
    }

    pub fn with_peer_slot(library: Arc<Library>, data: PathBuf, node: String, peer: omgui_p2p::NodeSlot) -> Self {
        Self(Arc::new(Inner {
            orchestration: Default::default(),
            decisions: Default::default(),
            remote: remote::RemoteSessions::new(peer),
            host_prompts: Default::default(),
            library,
            session_catalog: Mutex::default(),
            config: ConfigStore::in_dir(&data),
            data,
            node,
            adapters: RwLock::default(),
            configured_executables: Mutex::default(),
            sessions: Mutex::default(),
            session_services: Mutex::default(),
            events: broadcast::channel(256).0,
        }))
    }

    pub fn library(&self) -> &Arc<Library> { &self.0.library }
    pub fn node(&self) -> &str { &self.0.node }
    pub fn data_dir(&self) -> &Path { &self.0.data }
    pub fn config(&self) -> &ConfigStore { &self.0.config }

    pub fn register_adapter(&self, adapter: Arc<dyn Adapter>, approval_modes: &'static [&'static str]) {
        let id = adapter.harness();
        let mut adapters = self.0.adapters.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let replaced = adapters.get(id).is_some_and(|previous| !Arc::ptr_eq(&previous.adapter, &adapter));
        adapters.insert(id, RegisteredAdapter { adapter, approval_modes });
        drop(adapters);
        if replaced { self.forget_delegation_target(id); }
    }

    pub fn adapter(&self, id: &str) -> Option<Arc<dyn Adapter>> {
        self.0.adapters.read().unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id).map(|adapter| Arc::clone(&adapter.adapter))
    }

    fn registered(&self, id: &str) -> Option<RegisteredAdapter> {
        self.0.adapters.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(id).cloned()
    }

    /// After a lag indication, resynchronize from `snapshot`/`list`.
    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> { self.0.events.subscribe() }

    fn publish(&self, event: AppEvent) { let _ = self.0.events.send(event); }

    pub fn bindings(&self) -> Vec<String> {
        self.0.sessions.locked().slots.iter().filter_map(|(id, slot)| slot.binding().map(|_| id.clone())).collect()
    }
}
