pub mod accounts;
mod acp;
pub mod bridge;
pub mod update_gates;
pub mod native;

pub static HARNESSES: omgui_harness_runtime::registry::Registry = omgui_harness_runtime::registry::Registry::new(&[
    omgui_harness_omp::BACKEND,
    omgui_harness_claude::BACKEND,
    omgui_harness_codex::BACKEND,
    omgui_harness_opencode::BACKEND,
    acp::BACKEND,
    omgui_harness_antigravity::BACKEND,
    omgui_harness_omp2::BACKEND,
]);

mod api;
mod capabilities;
mod configuration;
pub mod decision;
pub mod delegation;
pub mod extensions;
mod host_prompts;
pub mod jam;
mod platform;
mod policy;
mod session;
mod session_controls;
mod remote;
mod session_branch;
pub mod session_rewind;

mod services;
mod session_activity;
mod turn_policy;
use omgui_harness_api::workspace::AppEvent;
pub use api::{Command, SessionRow, keeps_history};
pub use policy::{ACCESS_DEFAULT, effective_access, plan_access_block};
pub use omgui_session::decision::TIMEOUT_BY;
pub use session::{CloseSession, OpenSession};
pub use services::small_model_summarizers;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use omgui_harness_runtime::Adapter;
use omgui_session::library::Library;
use omgui_settings::app::ConfigStore;
use omgui_util_api::LockExt;
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct Application(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    pub(crate) orchestration: delegation::Orchestration,
    pub(crate) decisions: decision::Decisions,
    pub(crate) remote: remote::RemoteSessions,
    pub(crate) host_prompts: host_prompts::HostPrompts,
    library: Arc<Library>,
    config: ConfigStore,
    data: PathBuf,
    node: String,
    adapters: RwLock<HashMap<&'static str, RegisteredAdapter>>,
    configured_executables: Mutex<Option<BTreeMap<String, PathBuf>>>,
    sessions: Mutex<session::Sessions>,
    session_services: Mutex<Option<(PathBuf, omgui_projects::Summarizers)>>,
    events: broadcast::Sender<AppEvent>,
    closers: Mutex<HashMap<String, HashMap<u64, CloseHook>>>,
}

use omgui_harness_api::workspace::CloseHook;

pub struct CloseRegistration {
    app: Application,
    id: String,
    key: u64,
}

impl Drop for CloseRegistration {
    fn drop(&mut self) {
        let mut closers = self.app.0.closers.locked();
        if let Some(hooks) = closers.get_mut(&self.id) {
            hooks.remove(&self.key);
            if hooks.is_empty() { closers.remove(&self.id); }
        }
    }
}

static NEXT_CLOSE_HOOK: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
struct RegisteredAdapter {
    adapter: Arc<dyn Adapter>,
    approval_modes: &'static [&'static str],
}

impl Application {
    pub fn new(library: Arc<Library>, data: PathBuf, node: String) -> Self {
        Self::with_peer_slot(library, data, node, omgui_p2p::NodeSlot::default())
    }

    pub fn with_peer_slot(library: Arc<Library>, data: PathBuf, node: String, peer: omgui_p2p::NodeSlot) -> Self {
        Self(Arc::new(Inner {
            orchestration: delegation::Orchestration::new(&data),
            decisions: Default::default(),
            remote: remote::RemoteSessions::new(peer),
            host_prompts: Default::default(),
            library,
            config: ConfigStore::in_dir(&data),
            data,
            node,
            adapters: RwLock::default(),
            configured_executables: Mutex::default(),
            sessions: Mutex::default(),
            session_services: Mutex::default(),
            events: broadcast::channel(256).0,
            closers: Mutex::default(),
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

    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> { self.0.events.subscribe() }

    fn publish(&self, event: AppEvent) { let _ = self.0.events.send(event); }

    pub fn bindings(&self) -> Vec<String> {
        self.0.sessions.locked().slots.iter().filter_map(|(id, slot)| slot.binding().map(|_| id.clone())).collect()
    }

    pub fn on_close(&self, id: &str, hook: CloseHook) -> CloseRegistration {
        let key = NEXT_CLOSE_HOOK.fetch_add(1, Ordering::Relaxed);
        self.0.closers.locked().entry(id.to_owned()).or_default().insert(key, hook);
        CloseRegistration { app: self.clone(), id: id.to_owned(), key }
    }

    fn take_close_hooks(&self, id: &str) -> Vec<CloseHook> {
        self.0.closers.locked().remove(id).map(|hooks| hooks.into_values().collect()).unwrap_or_default()
    }

    pub(crate) async fn run_close_hooks(&self, id: &str) {
        futures::future::join_all(self.take_close_hooks(id).into_iter().map(|hook| hook())).await;
    }
}

#[cfg(feature = "testing")]
pub fn omp_transcript(root: omgui_core_api::NodeId) -> impl omgui_harness::testing::Transcript {
    use omgui_harness_omp::{mapper::{Input, Mapper}, rpc::Incoming};
    struct Fixture(Mapper);
    impl omgui_harness::testing::Transcript for Fixture {
        fn frame(&mut self, frame: serde_json::Value, writer: &omgui_core_api::writer::DomWriter) {
            self.0.apply(Input::Frame(Incoming::from_json(frame)), writer).unwrap();
        }
        fn answer(&mut self, id: omgui_core_api::NodeId, reply: &omgui_harness_api::Answer, writer: &omgui_core_api::writer::DomWriter) {
            self.0.answer(id, reply, writer).unwrap();
        }
    }
    Fixture(Mapper::new(root))
}
