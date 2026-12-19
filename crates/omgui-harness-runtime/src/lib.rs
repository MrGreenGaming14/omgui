pub mod account;
pub mod delegation;
pub mod registry;

use async_trait::async_trait;
use omgui_account_api::McpServerSpec;
use omgui_base_api::delegation::AccessLevel;
use omgui_core_api::{Dom, Draft, ElementKind, NodeId, PatchSink, SCHEMA_VERSION, SessionMode, Value, attr, writer::DomWriter};
use omgui_harness_api::*;
use omgui_tools_api::ToolSpec;
use omgui_util_api::error::{Errc, Error, Result};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

pub fn refuse_sandbox_launch(harness: &str, config: &SessionConfig) -> Result<()> {
    if config.sandbox_only { return Err(unsupported(harness, "sandbox-only launches")) }
    Ok(())
}

pub type CheckpointFork = Pin<Box<dyn Future<Output = Result<Box<dyn HarnessSession>>> + Send>>;
pub type LaunchRewindFork = Box<dyn FnOnce(SessionConfig, Dom, Arc<dyn PatchSink>) -> CheckpointFork + Send>;
type PrepareRewindFork = dyn Fn(&SessionConfig, &Dom) -> Result<PreparedRewindFork> + Send + Sync;

pub struct PreparedRewindFork {
    drafts: Vec<Draft>,
    launch: LaunchRewindFork,
}

impl PreparedRewindFork {
    pub fn new(drafts: Vec<Draft>, launch: impl FnOnce(SessionConfig, Dom, Arc<dyn PatchSink>) -> CheckpointFork + Send + 'static) -> Self {
        Self { drafts, launch: Box::new(launch) }
    }

    pub fn into_parts(self) -> (Vec<Draft>, LaunchRewindFork) { (self.drafts, self.launch) }
}

#[derive(Clone)]
pub struct VerifiedRewindCheckpoint(Arc<PrepareRewindFork>);

impl VerifiedRewindCheckpoint {
    pub fn new(prepare: impl Fn(&SessionConfig, &Dom) -> Result<PreparedRewindFork> + Send + Sync + 'static) -> Self {
        Self(Arc::new(prepare))
    }

    pub fn prepare(&self, config: &SessionConfig, dom: &Dom) -> Result<PreparedRewindFork> {
        (self.0)(config, dom)
    }
}

pub struct McpApp {
    pub server_tools: bool,
    pub result: NodeId,
    pub server: String,
    pub tool: String,
    pub uri: String,
    pub html: String,
    pub input: serde_json::Value,
    pub output: serde_json::Value,
}

pub struct McpAppPermission {
    pub view: u64,
    pub result: NodeId,
    pub request_id: String,
    pub tool: String,
    pub arguments: serde_json::Value,
}

#[derive(Clone, Default)]
pub struct SessionConfig {
    pub session_id: String,
    pub node: String,
    pub cwd: PathBuf,
    pub project: Option<String>,
    pub model: Option<String>,
    pub model_role: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<SessionMode>,
    pub approval_mode: Option<String>,
    pub delegated_access: Option<AccessLevel>,
    pub delegated_commands: Option<Vec<String>>,
    pub delegation_source_cwd: Option<PathBuf>,
    pub private_dir: Option<PathBuf>,
    pub usage_parent: Option<UsageParent>,
    pub approval_selection: Option<String>,
    pub context: Option<String>,
    pub instructions: Option<String>,
    pub mcp_servers: Vec<McpServerSpec>,
    pub host_tools: Vec<ToolSpec>,
    pub disabled_tools: Vec<String>,
    pub lsp_broker: Option<LspBroker>,
    pub allowed_tools: Vec<String>,
    pub sandbox_only: bool,
    pub app_plan: bool,
    pub env: BTreeMap<String, String>,
    pub executable: Option<PathBuf>,
    pub named: bool,
    pub session_events: Option<tokio::sync::mpsc::UnboundedSender<SessionEvent>>,
}

impl std::fmt::Debug for SessionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("SessionConfig");
        d.field("session_id", &self.session_id).field("node", &self.node).field("cwd", &self.cwd);
        d.field("project", &self.project).field("model", &self.model).field("mode", &self.mode);
        d.field("approval_mode", &self.approval_mode).field("host_tools", &self.host_tools.len());
        d.field("mcp_servers", &self.mcp_servers.len()).field("sandbox_only", &self.sandbox_only).finish_non_exhaustive()
    }
}

#[async_trait]
pub trait Adapter: Send + Sync {
    fn harness(&self) -> &'static str;

    fn launch_session_mode(&self, projected: Option<SessionMode>) -> Option<SessionMode> {
        Some(projected.unwrap_or(SessionMode::Normal))
    }

    fn saved_approval_mode<'a>(&self, _journal: &'a Dom, _configured: Option<&str>, _selection: Option<&str>) -> Option<&'a str> { None }

    async fn availability(&self) -> Availability {
        Availability::unavailable(AvailabilityStatus::Unknown, format!("{} doesn't report availability", self.harness()))
    }

    async fn picker_availability(&self) -> Availability {
        self.availability().await
    }

    async fn ensure_capabilities(&self) {}

    fn capabilities(&self) -> Capabilities;

    fn delegation_access(&self) -> &'static [AccessLevel] { &[] }

    fn interop_restriction(&self) -> Option<&'static str> { None }

    fn can_be_delegation_target(&self) -> bool {
        self.interop_restriction().is_none() && !self.delegation_access().is_empty()
    }

    fn launch_review(&self, _cwd: &Path) -> Result<Vec<LaunchReviewFile>> { Ok(Vec::new()) }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>>;

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>>;

    async fn resume_for_rewind(&self, _config: SessionConfig, _dom: &Dom, _sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        Err(unsupported(self.harness(), "reconnecting to rewind"))
    }

    fn restore_fork_lineage(&self, _dom: &Dom, _prefix: &dyn Fn() -> Result<Option<Dom>>) -> Result<Vec<Draft>> {
        Ok(Vec::new())
    }

    fn prepare_fork(&self, _dom: &Dom) -> Result<Vec<Draft>> { Ok(Vec::new()) }

    async fn fork(&self, _config: SessionConfig, _dom: &Dom, _sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        Err(unsupported(self.harness(), "fork"))
    }

    fn can_rewind_message(&self, dom: &Dom, target: NodeId) -> bool {
        dom.get(target).is_some_and(|node| node.is_user_message())
    }

    fn verify_rewind_checkpoint(&self, _prefix: &Dom) -> Option<VerifiedRewindCheckpoint> { None }

    fn import(&self, _native: &Path, _sink: &dyn PatchSink) -> Result<()> { Err(unsupported(self.harness(), "import")) }

    fn export(&self, _dom: &Dom, _out: &Path) -> Result<()> { Err(unsupported(self.harness(), "export")) }
}

#[async_trait]
pub trait HarnessSession: Send + Sync {
    fn plan_only(&self) -> bool { false }

    async fn send(&self, prompt: Prompt) -> Result<()>;
    async fn send_with_delivery(&self, prompt: Prompt) -> Result<(), DeliveryError> {
        self.send(prompt).await.map_err(DeliveryError::Uncertain)
    }

    async fn steer_with_delivery(&self, _turn: NodeId, _prompt: Prompt) -> Result<(), DeliveryError> {
        Err(DeliveryError::Rejected(Error {
            code: Errc::Unsupported,
            message: "This harness does not support steering a running turn. Use Queue to send after the turn ends.".into(),
        }))
    }

    fn reserve_notice(self: Arc<Self>) -> NoticeAdmission where Self: 'static {
        NoticeAdmission::Ready(Box::new(move |prompt| Box::pin(async move { self.send(prompt).await })))
    }

    async fn deliver_recovered(&self, input: RecoveredInput) -> Result<(), DeliveryError> {
        let sent = match input {
            RecoveredInput::Prompt(prompt) => self.send(prompt).await,
            RecoveredInput::Shell { command, exclude } => self.shell(command, exclude).await,
        };
        Err(DeliveryError::Uncertain(sent.err().unwrap_or_else(|| unsupported(self.harness(), "confirming prompt delivery"))))
    }

    async fn interrupt(&self) -> Result<()>;

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()>;

    async fn mcp_auth_status(&self) -> Result<McpAuthStatus> { Err(unsupported(self.harness(), "MCP sign-in")) }

    async fn start_mcp_auth(&self, _server: &str) -> Result<Option<McpAuthChallenge>> { Err(unsupported(self.harness(), "MCP sign-in")) }

    async fn finish_mcp_auth(&self, _server: &str, _callback: &str) -> Result<()> { Err(unsupported(self.harness(), "MCP sign-in")) }

    async fn reconnect_mcp(&self, _server: &str) -> Result<()> { Err(unsupported(self.harness(), "MCP reconnect")) }

    fn mcp_apps(&self) -> Option<tokio::sync::watch::Receiver<Vec<Arc<McpApp>>>> { None }

    async fn call_mcp_app_tool(&self, _view: u64, _app: NodeId, _tool: &str, _arguments: serde_json::Value) -> Result<serde_json::Value> {
        Err(unsupported(self.harness(), "MCP Apps"))
    }

    fn mcp_app_permission(&self) -> Option<tokio::sync::watch::Receiver<Option<Arc<McpAppPermission>>>> { None }

    fn answer_mcp_app_permission(&self, _view: u64, _result: NodeId, _request_id: &str, _allow: bool) -> Result<()> {
        Err(unsupported(self.harness(), "MCP app permissions"))
    }

    async fn set_model(&self, _selection: ModelSelection) -> Result<()> { Err(unsupported(self.harness(), "set_model")) }

    async fn set_mode(&self, _mode: SessionMode) -> Result<()> { Err(unsupported(self.harness(), "set_mode")) }

    async fn models(&self) -> Result<Vec<HarnessModel>> { Err(unsupported(self.harness(), "listing models")) }

    async fn set_effort(&self, _effort: String) -> Result<()> { Err(unsupported(self.harness(), "set_effort")) }

    async fn compact(&self, _instructions: Option<String>) -> Result<()> { Err(unsupported(self.harness(), "compact")) }

    fn publishes_rename(&self) -> bool { false }

    fn is_recovered_rename(&self, _prompt: &Prompt) -> bool { false }

    async fn restore_offline_title(&self, _destination: &str, _title: &str) -> Result<()> { Err(unsupported(self.harness(), "offline rename")) }

    fn effective_approval_mode(&self) -> Option<String> { None }

    fn delegation_approval_mode(&self) -> Option<String> { None }

    async fn rename(&self, _name: String) -> Result<()> { Err(unsupported(self.harness(), "rename")) }

    async fn clear_context(&self) -> Result<()> { Err(unsupported(self.harness(), "clear_context")) }

    async fn cancel_subagent(&self, _id: &str) -> Result<bool> { Err(unsupported(self.harness(), "cancel_subagent")) }

    fn native_worker_access(&self) -> &'static [AccessLevel] { &[] }

    async fn start_native_worker(&self, _config: NativeWorkerConfig, _tools: Vec<ToolSpec>) -> Result<NativeWorkerStatus> {
        Err(unsupported(self.harness(), "native jam workers"))
    }

    async fn native_worker_status(&self, _attempt_id: &str) -> Result<NativeWorkerStatus> {
        Err(unsupported(self.harness(), "native jam workers"))
    }

    async fn cancel_native_worker(&self, _attempt_id: &str) -> Result<NativeWorkerStatus> {
        Err(unsupported(self.harness(), "native jam workers"))
    }

    async fn set_option(&self, _option: SessionOption) -> Result<()> { Err(unsupported(self.harness(), "set_option")) }

    async fn shell(&self, _command: String, _exclude_from_context: bool) -> Result<()> { Err(unsupported(self.harness(), "shell")) }

    async fn subagent_transcript(&self, _id: &str) -> Result<SubagentTranscript> {
        Err(unsupported(self.harness(), "reading subagent conversations"))
    }

    async fn message_subagent(&self, _id: &str, _text: String) -> Result<()> {
        Err(unsupported(self.harness(), "messaging subagents"))
    }

    async fn predict_word(&self, _text: String, _cursor: u32) -> Result<Option<String>> {
        Err(unsupported(self.harness(), "word prediction"))
    }

    async fn predict_word_feedback(&self, _text: String, _cursor: u32, _suggestion: String, _accepted: bool) -> Result<()> {
        Err(unsupported(self.harness(), "word prediction"))
    }

    async fn rewind_in_place(&self, _binding: &RewindBinding, _source: &Dom, _user_index: usize, _text: &str, _record: &RewindRecorder) -> RewindOutcome {
        RewindOutcome::Unchanged(unsupported(self.harness(), "rewind in place"))
    }

    fn rewind_applied(&self, _dom: &Dom) {}

    async fn stats(&self) -> Result<SessionStats> {
        Err(unsupported(self.harness(), "session stats"))
    }

    async fn promote_queued(&self, _message: String) -> Result<bool> {
        Err(unsupported(self.harness(), "promoting queued messages"))
    }

    async fn remove_queued(&self, _message: String, _queue: QueueKind) -> Result<bool> {
        Err(unsupported(self.harness(), "removing queued messages"))
    }

    async fn btw(&self, _question: String, _record_id: Option<String>) -> Result<BtwRecord> {
        Err(unsupported(self.harness(), "side questions"))
    }

    async fn btw_cancel(&self, _record_id: Option<String>) -> Result<bool> {
        Err(unsupported(self.harness(), "cancelling side questions"))
    }

    async fn btw_history(&self) -> Result<Vec<BtwRecord>> {
        Err(unsupported(self.harness(), "side question history"))
    }

    async fn goal(&self, _op: GoalOp) -> Result<Option<GoalInfo>> {
        Err(unsupported(self.harness(), "goal mode"))
    }
    async fn handoff(&self, _instructions: Option<String>) -> Result<()> {
        Err(unsupported(self.harness(), "handoff"))
    }

    async fn export_html(&self, _output_path: Option<String>) -> Result<String> {
        Err(unsupported(self.harness(), "HTML export"))
    }

    fn supports_live_voice(&self) -> bool { false }

    fn audio_events(&self) -> Option<tokio::sync::broadcast::Receiver<AudioEvent>> { None }

    fn audio_request(&self, _command: AudioCommand) -> Result<AudioRequest> {
        Err(unsupported(self.harness(), "audio capture"))
    }

    async fn dictation_start(&self, _capture_id: String) -> Result<()> {
        Err(unsupported(self.harness(), "dictation"))
    }

    async fn dictation_stop(&self) -> Result<String> {
        Err(unsupported(self.harness(), "dictation"))
    }

    fn harness(&self) -> &'static str;

    fn state(&self) -> SessionState;
    fn disconnect_reason(&self) -> Option<String> { None }

    async fn wait_closed(&self) { std::future::pending().await }

    fn has_pending_input(&self) -> bool { false }

    async fn wait_idle(&self) -> Result<()>;

    async fn shutdown(&self) -> Result<()>;
}

pub fn publish_state(state: &tokio::sync::watch::Sender<SessionState>, next: SessionState) {
    state.send_if_modified(|current| {
        if *current == SessionState::Closed || *current == next { return false; }
        *current = next;
        true
    });
}

pub fn insert_root(w: &DomWriter, harness: &str, config: &SessionConfig) -> Result<NodeId> {
    let mut attrs = vec![(attr::ID, Value::from(config.session_id.as_str())), (attr::HARNESS, harness.into()), (attr::NODE, config.node.as_str().into())];
    attrs.extend([(attr::CREATED, Value::Int(w.now())), (attr::SCHEMA, Value::Int(i64::from(SCHEMA_VERSION))), (attr::CWD, config.cwd.to_string_lossy().as_ref().into())]);
    let optional = [(attr::PROJECT, &config.project), (attr::MODEL, &config.model), (attr::MODEL_ROLE, &config.model_role), (attr::EFFORT, &config.effort)];
    attrs.extend(optional.into_iter().filter_map(|(name, value)| Some((name, value.as_deref()?.into()))));
    attrs.extend(config.mode.map(|mode| (attr::MODE, mode.into())));
    w.insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "")
}
