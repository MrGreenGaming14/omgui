use std::sync::Arc;
use omgui_core_api::NodeId;
use omgui_util_api::error::Result;
use tokio::sync::watch;
use std::path::{Path, PathBuf};
use futures::future::BoxFuture;
use omgui_bus::SessionWriter;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_session::workspace::{Activity, Delivery, Jam};
use omgui_harness_api::workspace::{AppEvent, CloseHook, Controls, LaunchAdmissionStatus, LaunchChoices, Selection};
use omgui_core_api::Dom;
use omgui_settings_api::{ProjectTools, SandboxSettings};
use omgui_settings_api::OmpFiles;
use tokio::sync::broadcast;
use omgui_harness_api::{Answer, BtwRecord, DeliveryError, Prompt};
use omgui_session_view::session_activity::SessionActivitySnapshot;
use omgui_session_view::session_tree::SessionTreeSnapshot;
use omgui_harness_api::workspace::{BtwSnapshot, JamAction, PromptMode, RewindResult};
use omgui_session::workspace::PromptDelivery;
use omgui_core_api::SessionMode;
use omgui_p2p::{NetdSlot, NodeConfig, NodeSlot, RemoteSession, binding::{Peers, RemoteBinding}};
use omgui_remote::{Audit, PromptView, RemoteService, RemoteServiceConfig, host_prompts::HostPrompts};
use omgui_session::{library::{Library, SessionRow}, services::{CloseGuard, History, Retirement, Sessions}};
use omgui_trust::{GrantStore, KeySource, NodeIdentity};
use crate::Application;

#[async_trait::async_trait]
impl Activity for Application {
    fn session_activity(&self, id: &str) -> Result<SessionActivitySnapshot> {
        Application::session_activity(self, id)
    }

    fn session_tree(&self, id: &str, harness_label: fn(&str) -> String) -> Result<SessionTreeSnapshot> {
        Application::session_tree(self, id, harness_label)
    }

    fn detach_session_agent(&self, session: &str, node: u64) -> Result<String> {
        Application::detach_session_agent(self, session, node)
    }

    async fn stop_session_job(&self, session: &str, node: u64) -> Result<()> {
        Application::stop_session_job(self, session, node).await
    }

    async fn fork_at_turn(&self, id: &str, node: u64) -> Result<String> {
        Application::fork_at_turn(self, id, node).await
    }

    async fn rewind_to_turn(&self, id: &str, node: u64) -> Result<RewindResult> {
        Application::rewind_to_turn(self, id, node).await
    }

    fn btw_snapshot(&self, id: &str) -> Result<BtwSnapshot> {
        Application::btw_snapshot(self, id)
    }

    async fn btw_ask(&self, id: &str, question: String, record: Option<String>) -> Result<BtwRecord> {
        Application::btw_ask(self, id, question, record).await
    }

    async fn btw_cancel(&self, id: &str, record: Option<String>) -> Result<bool> {
        Application::btw_cancel(self, id, record).await
    }
}

impl Jam for Application {
    fn open_jam(&self, session: &str) -> Result<String, String> {
        Application::open_jam(self, session)
    }

    fn jam_changes(&self) -> Result<(watch::Receiver<u64>, watch::Receiver<u64>), String> {
        Application::jam_changes(self)
    }

    fn session_jam_reviews_since(&self, session: &str, known: Option<&str>) -> Result<Option<String>, String> {
        Application::session_jam_reviews_since(self, session, known)
    }

    fn jam_json(&self, session: &str, known: Option<&str>, detail: Option<&str>) -> Result<Option<String>, String> {
        self.session_jam_snapshot_since(session, known, detail)?.map(|snapshot| serde_json::to_string(&snapshot).map_err(|error| error.to_string())).transpose()
    }

    fn session_jam_library(&self, session: &str, request: &str) -> Result<String, String> {
        Application::session_jam_library(self, session, request)
    }

    fn session_jam_action(&self, session: &str, action: JamAction) -> Result<(), String> {
        Application::session_jam_action(self, session, action)
    }
}

#[async_trait::async_trait]
impl Delivery for Application {
    async fn send_with_mode(&self, id: &str, prompt: Prompt, mode: Option<PromptMode>) -> Result<PromptDelivery, DeliveryError> {
        Application::send_with_mode(self, id, prompt, mode).await
    }

    async fn send(&self, id: &str, prompt: Prompt) -> Result<()> {
        Application::send(self, id, prompt).await
    }

    async fn answer(&self, id: &str, decision: NodeId, answer: Answer) -> Result<()> {
        Application::answer(self, id, decision, answer).await
    }

    async fn interrupt(&self, id: &str) -> Result<()> {
        Application::interrupt(self, id).await
    }

    async fn interrupt_bound(&self, id: &str, running: &Arc<dyn HarnessSession>) -> Result<()> {
        Application::interrupt_bound(self, id, running).await
    }

    async fn set_mode(&self, id: &str, mode: SessionMode) -> Result<()> {
        Application::set_mode(self, id, mode).await
    }

    fn visit_queued_prompts(&self, id: &str, visit: &mut dyn FnMut(u64, &Prompt)) {
        self.visit_queued_prompts(id, visit)
    }

    fn withdraw_queued_message(&self, id: &str, sequence: u64) -> bool {
        Application::withdraw_queued_message(self, id, sequence)
    }
}

#[async_trait::async_trait]
impl Sessions for Application {
    fn on_close(&self, id: &str, hook: CloseHook) -> CloseGuard {
        Box::new(self.on_close(id, hook))
    }

    fn request_delete(&self, id: &str) -> Result<BoxFuture<'static, Result<()>>> {
        Ok(Box::pin(self.request_close(id)?.finish(true, false)))
    }

    fn retire(&self, id: &str, running: &Arc<dyn HarnessSession>) -> Option<Retirement> {
        Application::retire(self, id, running)
    }

    async fn shutdown(&self) -> Result<()> {
        Application::shutdown(self).await
    }

    async fn close(&self, id: &str, delete: bool) -> Result<()> {
        Application::close(self, id, delete).await
    }

    fn bind(&self, id: &str, running: Arc<dyn HarnessSession>) -> Result<()> {
        Application::bind(self, id, running)
    }

    fn register_adapter(&self, adapter: Arc<dyn Adapter>, modes: &'static [&'static str]) {
        Application::register_adapter(self, adapter, modes)
    }

    fn adapter(&self, id: &str) -> Option<Arc<dyn Adapter>> {
        Application::adapter(self, id)
    }

    fn refresh_harnesses(&self) -> Result<String> {
        Application::refresh_harnesses(self)
    }

    fn session_config(&self, harness: &str, config: SessionConfig, dom: Option<&Dom>) -> SessionConfig {
        Application::session_config(self, harness, config, dom)
    }

    async fn start(&self, harness: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        Application::start(self, harness, config).await
    }

    async fn resume(&self, id: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        Application::resume(self, id, config).await
    }

    async fn configure_session_launch(&self, harness: &str, config: &mut SessionConfig, choices: LaunchChoices) -> Result<()> {
        Application::configure_session_launch(self, harness, config, choices).await
    }

    async fn session_controls(&self, session: Option<&str>, harness: Option<&str>, catalog: bool, cwd: Option<PathBuf>, files: Option<OmpFiles>) -> Result<Controls> {
        Application::session_controls(self, session, harness, catalog, cwd, files).await
    }

    async fn set_session_control(&self, id: &str, selection: Selection) -> Result<Option<String>> {
        Application::set_session_control(self, id, selection).await
    }

    fn launch_admission_status(&self) -> LaunchAdmissionStatus {
        Application::launch_admission_status(self)
    }

    fn activity(&self) -> &dyn Activity {
        self
    }

    fn jam(&self) -> &dyn Jam {
        self
    }
}

#[async_trait::async_trait]
impl Peers for Application {
    fn peer_slot(&self) -> &NodeSlot {
        Application::peer_slot(self)
    }

    async fn start_peer_node(&self, config: NodeConfig, identity: &NodeIdentity, source: KeySource, grants: Arc<GrantStore>) -> Result<()> {
        Application::start_peer_node(self, config, identity, source, grants).await
    }

    async fn stop_peer_node(&self) {
        Application::stop_peer_node(self).await
    }

    fn cached_remote_sessions(&self) -> Vec<RemoteSession> {
        Application::cached_remote_sessions(self)
    }

    async fn open_remote_session(&self, peer: &str, session: &str) -> Result<RemoteBinding> {
        Application::open_remote_session(self, peer, session).await
    }

    fn close_remote_session(&self, binding: &RemoteBinding) -> bool {
        Application::close_remote_session(self, binding)
    }

    async fn fork_remote_session(&self, peer: &str, session: &str) -> Result<String> {
        Application::fork_remote_session(self, peer, session).await
    }

    fn rust_sharing_status(&self) -> serde_json::Value {
        Application::rust_sharing_status(self)
    }

    fn trust_rust_analyzer(&self, workspace: &Path, executable: &Path, sha256: &str) -> Result<()> {
        Application::trust_rust_analyzer(self, workspace, executable, sha256)
    }

    fn revoke_rust_analyzer(&self, workspace: &Path) -> Result<()> {
        Application::revoke_rust_analyzer(self, workspace)
    }
}

#[async_trait::async_trait]
impl HostPrompts for Application {
    fn configure_ssh(&self, audit: Audit, config: RemoteServiceConfig, netd: Option<(NetdSlot, NodeIdentity)>) -> Arc<RemoteService> {
        self.configure_ssh(audit, config, netd)
    }

    fn pending_host_prompts(&self) -> Vec<PromptView> {
        Application::pending_host_prompts(self)
    }

    async fn answer_host_prompt(&self, prompt: u64, value: &str) -> Result<()> {
        Application::answer_host_prompt(self, prompt, value).await
    }
}

impl History for Application {
    fn library(&self) -> &Arc<Library> {
        Application::library(self)
    }

    fn tool_settings(&self, project: &str) -> Result<(ProjectTools, SandboxSettings)> {
        let mut config = self.config().load()?;
        Ok((config.projects.remove(project).unwrap_or_default(), config.sandbox))
    }

    fn node(&self) -> &str {
        Application::node(self)
    }

    fn data_dir(&self) -> &Path {
        Application::data_dir(self)
    }

    fn list(&self) -> Result<Vec<SessionRow>> {
        Application::list(self)
    }

    fn snapshot(&self, id: &str) -> Result<Arc<Dom>> {
        Application::snapshot(self, id)
    }

    fn bindings(&self) -> Vec<String> {
        Application::bindings(self)
    }

    fn binding(&self, id: &str) -> Option<Arc<dyn HarnessSession>> {
        Application::binding(self, id)
    }

    fn binding_and_writer(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, Arc<SessionWriter>)> {
        Application::binding_and_writer(self, id)
    }

    fn session_disconnect(&self, id: &str) -> Option<String> {
        Application::session_disconnect(self, id)
    }

    fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        Application::subscribe(self)
    }
}
