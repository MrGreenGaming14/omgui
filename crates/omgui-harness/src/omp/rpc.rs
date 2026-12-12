use crate::kit::rpc::{self, Framing, Inbound, Result, RpcError, STARTUP_TIMEOUT, StdioRpc};
use omgui_contracts_harness::{AudioEvent, BtwRecord, CacheWarming, InterruptMode, QueueMode};
use omgui_contracts_harness::{NativeWorkerConfig, NativeWorkerStatus, unsupported};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_base::tools::{CallCtx, OutputBlock, ToolOutput, ToolSpec};
use omgui_contracts_harness::{GoalInfo, GoalOp};
use omgui_util::LockExt;
use omgui_util::exec::NoWindow;
use omgui_util::workload::{Owner, track_tokio};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};

mod subagents;
pub(super) use subagents::{AgentRunUpdate, task_run_results};

pub(super) struct TaskRunResult {
    pub id: String,
    pub index: Option<i64>,
    pub update: AgentRunUpdate,
}

const MIN_PROTOCOL: u32 = 1;
const MAX_PROTOCOL: u32 = 2;
const EVENT_CAPACITY: usize = 1024;
const AUDIO_CAPACITY: usize = 256;
const DEFAULT_REASSEMBLY_LIMIT: u64 = 64 * 1024 * 1024;
// Session prompts are acknowledged on the event stream, in stdout order.
const PROMPT_ID_PREFIX: &str = "prompt-";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename = "image", rename_all = "camelCase")]
pub struct ImageContent {
    pub data: String,
    pub mime_type: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Command {
    Prompt {
        message: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageContent>,
        #[serde(skip_serializing_if = "Option::is_none")]
        streaming_behavior: Option<&'static str>,
    },
    Steer { message: String },
    RemoveQueuedMessage { message: String, queue: QueuedQueue },
    PromoteQueuedMessage { message: String },
    Abort,
    NewSession,
    AbortAndRestoreQueue,
    NegotiateProtocol { protocol_version: u32 },
    GetState,
    GetEntries,
    GetSubagents,
    GetSubagentMessages { subagent_id: String, from_byte: u64 },
    SteerSubagent { subagent_id: String, message: String },
    SetAskDialog { enabled: bool },
    SetHostTools { tools: Vec<Value> },
    SetSubagentSubscription { level: &'static str },
    SetEventFilter { events: Option<Vec<String>>, message_updates: &'static str },
    SetModel {
        provider: String,
        model_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        role: Option<String>,
    },
    GetAvailableModels,
    SetThinkingLevel { level: String },
    SetSessionName { name: String },
    ClearContext,
    CancelSubagent { subagent_id: String },
    SetFastMode { enabled: bool },
    SetSlowMode { enabled: bool },
    SetAutoCompaction { enabled: bool },
    SetAutoRetry { enabled: bool },
    SetCacheWarming { mode: CacheWarming },
    SetSteeringMode { mode: QueueMode },
    SetFollowUpMode { mode: QueueMode },
    SetInterruptMode { mode: InterruptMode },
    Bash {
        command: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        exclude_from_context: Option<bool>,
    },
    AbortBash,
    Compact {
        #[serde(skip_serializing_if = "Option::is_none")]
        custom_instructions: Option<String>,
    },
    Fork {
        #[serde(skip_serializing_if = "Option::is_none")]
        entry_id: Option<String>,
    },
    GetLoginProviders,
    Login { provider_id: String },
    GetLogoutAccounts { provider_id: String },
    Logout { provider_id: String, credential_id: i64 },
    NavigateTree { entry_id: String },
    GetTree,
    GetSessionStats,
    Goal { #[serde(flatten)] op: GoalOp },
    Handoff { #[serde(skip_serializing_if = "Option::is_none")] custom_instructions: Option<String> },
    ExportHtml { #[serde(skip_serializing_if = "Option::is_none")] output_path: Option<String> },
    LiveStart {
        #[serde(skip_serializing_if = "Option::is_none")]
        voice: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    LiveConnect {
        sdp_offer: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        voice: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    LiveStop,
    LiveMute {
        #[serde(skip_serializing_if = "Option::is_none")]
        muted: Option<bool>,
    },
    GetModelPicker {
        #[serde(skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    DictationStart { capture_id: String },
    DictationStop,
    Btw {
        question: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        record_id: Option<String>,
    },
    BtwCancel {
        #[serde(skip_serializing_if = "Option::is_none")]
        record_id: Option<String>,
    },
    GetBtwHistory,
    PredictWord { text: String, cursor: u32 },
    PredictWordFeedback { text: String, cursor: u32, suggestion: String, accepted: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum QueuedQueue {
    Steering,
    FollowUp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QueuedMessages {
    pub steering: Vec<String>,
    pub follow_up: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct RemoveQueuedResult {
    pub removed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct PromoteQueuedResult {
    pub promoted: bool,
}

#[derive(Deserialize)]
pub struct BtwResult {
    pub record: BtwRecord,
}

#[derive(Deserialize)]
pub struct BtwCancelResult {
    pub cancelled: bool,
}

#[derive(Deserialize)]
pub struct BtwHistory {
    #[serde(default)]
    pub records: Vec<BtwRecord>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ready {
    pub protocol_version: Option<u32>,
    pub supported_protocol_versions: Option<Vec<u32>>,
    pub supports_bash_exclude_from_context: Option<bool>,
}

impl Ready {
    pub fn offered_versions(&self) -> Vec<u32> {
        match &self.supported_protocol_versions {
            Some(versions) if !versions.is_empty() => versions.clone(),
            _ => vec![self.protocol_version.unwrap_or(1)],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptAck {
    pub agent_invoked: Option<bool>,
}

pub(super) fn prompt_response(frame: &Value) -> Option<(&str, Result<PromptAck>)> {
    let id = frame["id"].as_str().filter(|id| id.starts_with(PROMPT_ID_PREFIX))?;
    (frame["type"] == "response").then(|| (id, rpc::v1_result(frame).and_then(rpc::decode)))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RestoredQueue {
    pub steering: Vec<RestoredMessage>,
    pub follow_up: Vec<RestoredMessage>,
}

#[derive(Deserialize)]
pub struct RestoredMessage {
    pub text: String,
}

use omgui_settings::models::rpc::ModelInfo;

#[derive(Deserialize)]
pub(crate) struct Models {
    #[serde(default)]
    pub models: Vec<ModelInfo>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionResult {
    pub summary: String,
    pub tokens_before: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    pub model: Option<ModelInfo>,
    #[serde(default)]
    pub is_streaming: bool,
    pub is_settled: Option<bool>,
    pub session_file: Option<String>,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub queued_messages: Option<QueuedMessages>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SessionState {
    pub(super) fn configured_effort(&self) -> Option<&str> {
        self.extra.get("configuredThinkingLevel").or_else(|| self.extra.get("thinkingLevel"))
            .and_then(Value::as_str)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct CancellationResult {
    pub cancelled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateTreeResult {
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default)]
    pub aborted: bool,
    pub editor_text: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcModelPickerRow {
    pub provider: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub thinking: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClearContextResult {
    pub dropped_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RpcModelPickerResult {
    pub rows: Vec<RpcModelPickerRow>,
    pub total: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct WordPrediction {
    pub suffix: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BashResult {
    pub output: String,
    pub exit_code: Option<i32>,
    pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum AssistantEvent {
    TextStart { content_index: u32 },
    TextDelta { content_index: u32, delta: String },
    TextEnd { content_index: u32, content: String },
    ThinkingStart { content_index: u32 },
    ThinkingDelta { content_index: u32, delta: String },
    ThinkingEnd { content_index: u32, content: String },
    ToolcallStart { content_index: u32, block: Option<Value>, partial: Option<Value> },
    ToolcallDelta { content_index: u32, delta: String },
    ToolcallEnd { content_index: u32, tool_call: Value },
    Done,
    Error,
    #[serde(other)]
    Other,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptStatus {
    Completed,
    Aborted,
    Error,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptError {
    pub message: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    #[serde(default)]
    pub retryable: bool,
    pub code: Option<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubagentStatus {
    Started,
    Completed,
    Failed,
    Aborted,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentLifecycle {
    pub id: String,
    pub agent: String,
    pub description: Option<String>,
    pub status: SubagentStatus,
    pub session_file: Option<String>,
    pub index: Option<i64>,
    pub parent_tool_call_id: Option<String>,
    agent_source: Option<String>,
    detached: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentProgress {
    pub index: Option<i64>,
    pub parent_tool_call_id: Option<String>,
    #[serde(default)]
    pub progress: Value,
    pub session_file: Option<String>,
    pub(super) agent: Option<String>,
    agent_source: Option<String>,
    task: Option<String>,
    assignment: Option<String>,
    detached: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Event {
    AgentStart,
    TurnStart,
    MessageStart { #[serde(default)] message: Value, message_id: Option<String> },
    MessageUpdate {
        #[serde(rename = "message", default, deserialize_with = "role")]
        role: String,
        #[serde(rename = "assistantMessageEvent")]
        event: AssistantEvent,
        message_id: Option<String>,
    },
    MessageEnd { #[serde(default)] message: Value, message_id: Option<String> },
    ToolExecutionStart { tool_call_id: String, tool_name: String, args: Option<Value>, intent: Option<String> },
    ToolExecutionUpdate { tool_call_id: String, args: Option<Value>, partial_result: Option<Value> },
    ToolStreamUpdate { tool_call_id: String, update: Option<Value> },
    ToolExecutionEnd { tool_call_id: String, result: Option<Value>, #[serde(default)] is_error: bool },
    AutoCompactionStart { reason: String, action: String },
    ManualCompactionStart { mode: Option<String> },
    #[serde(rename = "auto_compaction_end", alias = "manual_compaction_end")]
    CompactionEnd { result: Option<CompactionResult>, #[serde(default)] aborted: bool, #[serde(default)] skipped: bool, error_message: Option<String> },
    AutoRetryStart { attempt: u32, max_attempts: u32, delay_ms: u64, #[serde(default)] error_message: String },
    AutoRetryEnd { #[serde(default)] success: bool, attempt: u32, final_error: Option<String> },
    RetryFallbackApplied { from: String, to: String, role: String, reason: Option<String> },
    RetryFallbackSucceeded { model: String, role: String },
    TtsrTriggered { #[serde(default)] rules: Vec<Value> },
    IrcMessage { #[serde(default)] message: Value },
    ExtensionError { extension_path: String, event: String, error: String },
    ConfigWarningsChanged,
    ThinkingLevelChanged { thinking_level: Option<String> },
    TodoReminder,
    TodoAutoClear,
    Notice { #[serde(default)] level: String, #[serde(default)] message: String, source: Option<String> },
    PromptResult { id: Option<String>, #[serde(default)] agent_invoked: bool, status: PromptStatus, error: Option<PromptError> },
    SessionSettled,
    #[serde(deserialize_with = "payload")]
    SubagentLifecycle(SubagentLifecycle),
    #[serde(deserialize_with = "payload")]
    SubagentProgress(SubagentProgress),
    ConfigUpdate { model: Option<ModelInfo>, thinking_level: Option<String> },
    SessionInfoUpdate { title: Option<String>, #[serde(default)] session_id: String },
    AdvisorCostChanged,
    GoalUpdated { goal: Option<GoalInfo> },
    QueueUpdate { #[serde(default)] steering: Vec<String>, #[serde(default)] follow_up: Vec<String> },
    DictationState { capture_id: String, state: String },
    DictationTranscript { capture_id: String, text: String },
    DictationEnd { capture_id: String, text: String, error: Option<String> },
    BtwRecord { record: BtwRecord },
    BtwDelta { record_id: String, delta: String },
    #[serde(skip)]
    Unknown(Value),
}

fn role<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    struct Message {
        #[serde(default)]
        role: String,
    }
    Message::deserialize(d).map(|m| m.role)
}

fn payload<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    #[derive(Deserialize)]
    struct Payload<T> {
        payload: T,
    }
    Payload::deserialize(d).map(|p| p.payload)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AskQuestion {
    pub id: String,
    pub question: String,
    pub header: Option<String>,
    #[serde(default)]
    pub options: Vec<AskOption>,
    #[serde(default)]
    pub multi: bool,
    pub recommended: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AskOption {
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SelectOptionDetail {
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "method", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiRequest {
    Select { id: String, title: String, options: Vec<String>, #[serde(default)] option_details: Vec<SelectOptionDetail>, initial_index: Option<usize>, selection_marker: Option<String>, #[serde(default)] checked_indices: Vec<usize>, markable_count: Option<usize>, timeout: Option<u64> },
    Confirm { id: String, title: String, #[serde(default)] message: String, timeout: Option<u64> },
    Input { id: String, title: String, placeholder: Option<String>, timeout: Option<u64>, #[serde(default)] secret: bool },
    Editor { id: String, title: String, prefill: Option<String> },
    Ask { id: String, questions: Vec<AskQuestion>, timeout: Option<u64> },
    Form { id: String, html: String, timeout: Option<u64> },
    Cancel { id: String, target_id: String },
    Notify { id: String, message: String, notify_type: Option<String> },
    SetStatus { id: String, status_key: String, status_text: Option<String> },
    SetWidget { id: String, widget_key: String, widget_lines: Option<Vec<String>>, widget_placement: Option<String> },
    SetTitle { id: String, title: String },
    #[serde(rename = "set_editor_text")]
    SetEditorText { id: String, text: String },
    #[serde(rename = "open_url")]
    OpenUrl { id: String, url: String, launch_url: Option<String>, instructions: Option<String> },
}

impl UiRequest {
    pub fn id(&self) -> &str {
        use UiRequest::*;
        match self {
            Select { id, .. } | Confirm { id, .. } | Input { id, .. } | Editor { id, .. } | Ask { id, .. } | Form { id, .. } | Cancel { id, .. } | Notify { id, .. } | SetStatus { id, .. } | SetWidget { id, .. } | SetTitle { id, .. } | SetEditorText { id, .. } | OpenUrl { id, .. } => id,
        }
    }

    pub fn is_dialog(&self) -> bool {
        matches!(self, UiRequest::Select { .. } | UiRequest::Confirm { .. } | UiRequest::Input { .. } | UiRequest::Editor { .. } | UiRequest::Ask { .. } | UiRequest::Form { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskAnswer {
    pub id: String,
    pub selected_options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_input: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UiResponse {
    Value { id: String, value: String },
    Confirmed { id: String, confirmed: bool },
    Cancelled { id: String },
    TimedOut { id: String },
    Answers { id: String, answers: Vec<AskAnswer> },
    Data { id: String, data: serde_json::Map<String, Value> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Event(Event),
    Ui(UiRequest),
    Audio(Option<AudioEvent>),
    Exited { status: Option<ExitStatus>, stderr: String },
}

impl Incoming {
    pub fn from_json(frame: Value) -> Self {
        if frame["type"] == "extension_ui_request" {
            return UiRequest::deserialize(&frame).map_or_else(|_| Incoming::Event(Event::Unknown(frame)), Incoming::Ui);
        }
        if frame["type"].as_str().is_some_and(|kind| kind.starts_with("live_")) {
            // Keep malformed and newer audio frames out of the journal too.
            return Incoming::Audio(AudioEvent::deserialize(&frame).ok());
        }
        Incoming::Event(Event::deserialize(&frame).unwrap_or(Event::Unknown(frame)))
    }
}

pub type Events = mpsc::Receiver<Incoming>;

#[derive(Clone)]
pub struct SpawnOptions {
    pub executable: PathBuf,
    pub rpc_ui: bool,
    pub no_ui: bool,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub env_remove: Vec<OsString>,
    pub ready_timeout: Duration,
    pub negotiate: bool,
    pub host_tools: Vec<ToolSpec>,
    pub ctx: CallCtx,
    #[cfg(unix)]
    pub(super) jam_extension: Option<PathBuf>,
}

impl SpawnOptions {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        let (args, env, env_remove, host_tools) = Default::default();
        Self {
            executable: executable.into(), rpc_ui: false, no_ui: false, args, cwd: None, env, env_remove,
            ready_timeout: Duration::from_secs(60), negotiate: true, host_tools, ctx: CallCtx::default(),
            #[cfg(unix)]
            jam_extension: None,
        }
    }

    fn command(&self) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(omgui_util::exec::resolve(&self.executable));
        command.no_window();
        command.arg("--mode").arg(if self.rpc_ui { "rpc-ui" } else { "rpc" });
        if self.no_ui {
            command.arg("--no-ui");
        }
        for key in &self.env_remove {
            command.env_remove(key);
        }
        command.args(&self.args).envs(self.env.iter().map(|(k, v)| (k, v)));
        command.env_remove("OMGUI_JAM_FD");
        command.env_remove("OMGUI_LAUNCH_ADMISSION");
        #[cfg(target_os = "linux")]
        if (self.jam_extension.is_some() || self.args.iter().any(|arg| arg == "--omgui-shared-lsp"))
            && let Some(marker) = omgui_util::workload::launch_marker()
        {
            command.env("OMGUI_LAUNCH_ADMISSION", marker);
        }
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        command
    }
}

// OMP 19.4.4 prints describePendingToolCalls() to stderr before ready. Its
// unescaped command lines and paths can span lines and imitate the footer.
// Once recognized, no later stderr from this process can be safely retained.
fn resume_stderr(events: &mpsc::Sender<Incoming>) -> impl FnMut(&[u8]) -> bool + Send + 'static {
    let mut notify = Some(events.downgrade());
    move |line| {
        if notify.is_none() { return false; }
        let line = line.trim_ascii();
        let line = line.strip_prefix(b"\x1b[33m").unwrap_or(line);
        let Some(rest) = line.strip_prefix(b"Previous session ended while ") else { return true };
        let count = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if count == 0 || !(rest[count..].starts_with(b" tool call remained pending: ")
            || rest[count..].starts_with(b" tool calls remained pending: ")) { return true; }
        if let Some(events) = notify.take().and_then(|events| events.upgrade()) {
            let notice = Incoming::Event(Event::Notice {
                level: "warning".into(), source: Some("recovery".into()),
                message: "OMP reported pending tool calls from the previous session. They may have run without recording results. OMGUI did not resubmit them. Check the transcript and any changes before retrying.".into(),
            });
            // Never block stderr behind the startup queue. At most one
            // recovery notice per process can wait for a reader.
            if let Err(mpsc::error::TrySendError::Full(notice)) = events.try_send(notice) {
                tokio::spawn(async move { let _ = events.send(notice).await; });
            }
        }
        false
    }
}

struct OmpInbound {
    audio: broadcast::Sender<AudioEvent>,
    events: mpsc::Sender<Incoming>,
    ready: Mutex<Option<oneshot::Sender<Ready>>>,
    tools: Vec<ToolSpec>,
    ctx: CallCtx,
    resume_hold: Option<Arc<AtomicBool>>,
    #[cfg(unix)]
    launcher_exited: Mutex<Option<oneshot::Sender<()>>>,
}

#[async_trait]
impl Inbound for OmpInbound {
    fn reject_request(&self, method: &str) -> Option<RpcError> {
        (method == "host_tool_call" && self.resume_hold.as_ref().is_some_and(|hold| hold.load(Ordering::Acquire)))
            .then(|| RpcError::Protocol("OMGUI will not run a host tool while reopening a session. Check the prior result before starting new work.".into()))
    }

    async fn on_request(&self, method: &str, mut params: Value) -> Result<Value> {
        if method != "host_tool_call" {
            return Err(RpcError::Protocol("this host serves no URI schemes".to_owned()));
        }
        if params.get("jamAttemptId").is_some() {
            return Err(RpcError::Protocol("jam worker calls are only accepted on the private launcher channel".into()));
        }
        let args = params.as_object_mut().and_then(|obj| obj.remove("arguments")).unwrap_or_else(|| json!({}));
        let name = params["toolName"].as_str().unwrap_or_default();
        let output = omgui_contracts_base::tools::call(&self.tools, self.ctx.clone(), name, args).await
            .unwrap_or_else(|e| ToolOutput::error(e.msg));
        Ok(host_tool_result(&params["id"], output))
    }

    async fn on_notification(&self, method: &str, params: Value) {
        let incoming = match method {
            "ready" => {
                if let Some(tx) = self.ready.locked().take() {
                    let _ = tx.send(Ready::deserialize(&params).unwrap_or_default());
                }
                return;
            }
            "response" => Incoming::Event(Event::Unknown(params)),
            _ => Incoming::from_json(params),
        };
        if let Incoming::Audio(event) = incoming {
            // Publish before a following command response can wake its caller.
            if let Some(event) = event { let _ = self.audio.send(event); }
            return;
        }
        let _ = self.events.send(incoming).await;
    }

    async fn on_closed(&self, status: Option<ExitStatus>, stderr: &str) {
        #[cfg(unix)]
        if let Some(exited) = self.launcher_exited.locked().take() {
            let _ = exited.send(());
        }
        let _ = self.audio.send(AudioEvent::Closed);
        let _ = self.events.send(Incoming::Exited { status, stderr: stderr.to_owned() }).await;
    }
}

pub(super) fn host_tool_result(id: &Value, output: ToolOutput) -> Value {
    let content: Vec<Value> = output.blocks.into_iter().map(|block| match block {
        OutputBlock::Text(text) => json!({"type": "text", "text": text}),
        OutputBlock::Image { mime, data } => json!({"type": "image", "data": STANDARD.encode(data), "mimeType": mime}),
    }).collect();
    let mut frame = json!({"type": "host_tool_result", "id": id, "result": {"content": content}});
    if output.is_error {
        frame["isError"] = Value::Bool(true);
    }
    frame
}

struct Inner {
    rpc: StdioRpc<OmpFrames>,
    ready: Ready,
    audio: broadcast::Sender<AudioEvent>,
    resume_hold: Option<Arc<AtomicBool>>,
    #[cfg(unix)]
    launcher: Option<super::jam::Launcher>,
}

#[derive(Clone)]
pub struct WeakRpcClient(Weak<Inner>);

impl WeakRpcClient {
    pub fn upgrade(&self) -> Option<RpcClient> {
        self.0.upgrade().map(|inner| RpcClient { inner })
    }
}

#[derive(Clone)]
pub struct RpcClient {
    inner: Arc<Inner>,
}

/// The launch stage that failed, kept so the adapter can name it.
pub struct StartFailure {
    pub stage: &'static str,
    pub error: RpcError,
}

impl RpcClient {
    pub async fn spawn(opts: SpawnOptions) -> Result<(RpcClient, Events)> {
        Self::start(opts).await.map_err(|failure| failure.error)
    }

    pub async fn start(opts: SpawnOptions) -> Result<(RpcClient, Events), StartFailure> {
        let fail = |stage, error| StartFailure { stage, error };
        let (events, rx) = mpsc::channel(EVENT_CAPACITY);
        let (ready_tx, ready_rx) = oneshot::channel();
        let audio = broadcast::Sender::new(AUDIO_CAPACITY);
        let mut command = opts.command();
        #[cfg(unix)]
        let private = opts.jam_extension.as_deref()
            .and_then(|path| super::jam::inherit(&mut command, path).ok());
        #[cfg(unix)]
        let (launcher_exited, private) = match private {
            Some(socket) => {
                let (tx, rx) = oneshot::channel();
                (Some(tx), Some((socket, rx)))
            }
            None => (None, None),
        };
        // --resume opens history. It is not the RPC `resume` command and
        // does not authorize starting new work or replaying a host call.
        let resume_hold = (!opts.host_tools.is_empty() && opts.args.iter().any(|arg| arg == "--resume"))
            .then(|| Arc::new(AtomicBool::new(true)));
        let keep_stderr = resume_stderr(&events);
        let inbound = OmpInbound {
            audio: audio.clone(), events, ready: Mutex::new(Some(ready_tx)), tools: opts.host_tools, ctx: opts.ctx.clone(),
            resume_hold: resume_hold.clone(),
            #[cfg(unix)]
            launcher_exited: Mutex::new(launcher_exited),
        };
        let owner = if opts.ctx.session_id.is_empty() { Owner::Job("OMP RPC".into()) } else { Owner::Session(opts.ctx.session_id.clone()) };
        track_tokio(&mut command, owner).map_err(|error| fail("spawn", RpcError::Io(error)))?;
        let rpc = StdioRpc::spawn_with_classifier(command, OmpFrames::default(), Arc::new(inbound), OmpFrames::classify_with_pending, keep_stderr)
            .map_err(|error| fail("spawn", error))?;
        let ready = match tokio::time::timeout(opts.ready_timeout, async {
            tokio::select! {
                biased;
                Ok(ready) = ready_rx => Ok(ready),
                error = rpc.closed() => Err(error),
            }
        }).await {
            Ok(Ok(ready)) => ready,
            Ok(Err(error)) => return Err(fail("ready", error)),
            Err(_) => {
                rpc.kill();
                return Err(fail("ready", RpcError::StartTimeout(opts.ready_timeout)));
            }
        };
        let offered = ready.offered_versions();
        let Some(chosen) = offered.iter().copied().filter(|v| (MIN_PROTOCOL..=MAX_PROTOCOL).contains(v)).max() else {
            rpc.kill();
            return Err(fail("negotiate", RpcError::Version { offered, min: MIN_PROTOCOL, max: MAX_PROTOCOL }));
        };
        #[cfg(unix)]
        let launcher = match private {
            Some((socket, exited)) => super::jam::Launcher::connect(socket, exited).await,
            None => None,
        };
        let client = RpcClient { inner: Arc::new(Inner {
            rpc, ready, audio, resume_hold,
            #[cfg(unix)]
            launcher,
        }) };
        if chosen >= 2 && opts.negotiate {
            let request = client.request::<Value>(Command::NegotiateProtocol { protocol_version: chosen });
            match tokio::time::timeout(STARTUP_TIMEOUT, request).await {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => return Err(fail("negotiate", error)),
                Err(_) => return Err(fail("negotiate", RpcError::StartTimeout(STARTUP_TIMEOUT))),
            }
        }
        Ok((client, rx))
    }

    pub fn audio_events(&self) -> broadcast::Receiver<AudioEvent> {
        self.inner.audio.subscribe()
    }

    pub fn ready(&self) -> &Ready {
        &self.inner.ready
    }

    pub(super) fn native_worker_access(&self) -> &'static [AccessLevel] {
        #[cfg(unix)]
        if !self.has_exited() && self.launcher().is_ok() {
            return &[AccessLevel::ReadOnly];
        }
        &[]
    }

    pub(super) async fn start_native_worker(&self, config: NativeWorkerConfig, tools: Vec<ToolSpec>) -> omgui_util::error::Result<NativeWorkerStatus> {
        if self.native_worker_access().contains(&config.access) {
            #[cfg(unix)]
            return self.launcher()?.start(config, tools).await;
        }
        let _ = tools;
        Err(unsupported(super::HARNESS, "native jam workers at this access level"))
    }

    pub(super) async fn native_worker_status(&self, _attempt_id: &str) -> omgui_util::error::Result<NativeWorkerStatus> {
        #[cfg(unix)]
        return self.launcher()?.status(_attempt_id).await;
        #[cfg(not(unix))]
        Err(unsupported(super::HARNESS, "native jam workers"))
    }

    pub(super) async fn cancel_native_worker(&self, _attempt_id: &str) -> omgui_util::error::Result<NativeWorkerStatus> {
        #[cfg(unix)]
        return self.launcher()?.cancel(_attempt_id).await;
        #[cfg(not(unix))]
        Err(unsupported(super::HARNESS, "native jam workers"))
    }

    #[cfg(unix)]
    fn launcher(&self) -> omgui_util::error::Result<&super::jam::Launcher> {
        self.inner.launcher.as_ref().filter(|launcher| launcher.is_open())
            .ok_or_else(|| unsupported(super::HARNESS, "native jam workers"))
    }

    fn stop_launcher(&self) {
        #[cfg(unix)]
        if let Some(launcher) = &self.inner.launcher {
            launcher.close();
        }
    }

    pub fn has_exited(&self) -> bool {
        self.inner.rpc.has_exited()
    }

    pub(super) fn disconnect_reason(&self) -> Option<String> { self.inner.rpc.disconnect_reason() }

    pub fn reserve_id(&self) -> String {
        format!("c{}", self.inner.rpc.next_id())
    }

    pub(super) fn reserve_prompt_id(&self) -> String {
        format!("{PROMPT_ID_PREFIX}{}", self.inner.rpc.next_id())
    }

    fn begin_work(&self) {
        if let Some(hold) = &self.inner.resume_hold { hold.store(false, Ordering::Release); }
    }

    fn allow_turn(&self, command: &Command) {
        if matches!(command, Command::Prompt { .. } | Command::Steer { .. } | Command::LiveStart { .. }
            | Command::LiveConnect { .. } | Command::Goal { op: GoalOp::Create { .. } | GoalOp::Resume }) {
            self.begin_work();
        }
    }

    pub(super) fn send_prompt_as(&self, id: &str, message: String, images: Vec<ImageContent>, streaming_behavior: Option<&'static str>) -> Result<()> {
        let frame = serde_json::to_value(Command::Prompt { message, images, streaming_behavior })?;
        self.begin_work();
        self.inner.rpc.send(&rpc::v1_command(Some(&json!(id)), "prompt", frame))
    }

    pub async fn request_as<T: DeserializeOwned>(&self, id: String, command: Command) -> Result<T> {
        rpc::decode(self.begin_request_as(id, command)?.await?)
    }

    pub(super) fn begin_request_as(&self, id: String, command: Command) -> Result<impl Future<Output = Result<Value>> + use<>> {
        let frame = serde_json::to_value(&command)?;
        let method = frame["type"].as_str().unwrap_or_default().to_owned();
        self.allow_turn(&command);
        self.inner.rpc.begin_request_as(Value::String(id), &method, frame)
    }

    pub async fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        self.request_as(self.reserve_id(), command).await
    }

    pub fn send(&self, command: Command) -> Result<()> {
        let frame = serde_json::to_value(&command)?;
        self.allow_turn(&command);
        self.inner.rpc.send(&frame)
    }

    pub fn respond_ui(&self, response: &UiResponse) -> Result<()> {
        let (id, key, value) = match response {
            UiResponse::Value { id, value } => (id, "value", json!(value)),
            UiResponse::Confirmed { id, confirmed } => (id, "confirmed", json!(confirmed)),
            UiResponse::Cancelled { id } | UiResponse::TimedOut { id } => (id, "cancelled", json!(true)),
            UiResponse::Answers { id, answers } => (id, "answers", json!(answers)),
            UiResponse::Data { id, data } => (id, "data", json!(data)),
        };
        let mut frame = json!({"type": "extension_ui_response", "id": id, key: value});
        if matches!(response, UiResponse::TimedOut { .. }) { frame["timedOut"] = json!(true); }
        self.inner.rpc.send(&frame)
    }

    pub fn downgrade(&self) -> WeakRpcClient {
        WeakRpcClient(Arc::downgrade(&self.inner))
    }

    pub fn kill(&self) {
        self.stop_launcher();
        self.inner.rpc.kill();
    }

    pub async fn shutdown(&self, grace: Duration) -> Option<ExitStatus> {
        self.stop_launcher();
        self.inner.rpc.shutdown(grace).await
    }
}

pub struct OmpFrames(Mutex<Chunks>);

struct Chunks {
    max_bytes: u64,
    open: Option<(Chunk, Vec<u8>)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Chunk {
    chunk_id: String,
    index: u32,
    count: u32,
    byte_length: u64,
    data: String,
}

impl Default for OmpFrames {
    fn default() -> Self {
        Self(Mutex::new(Chunks { max_bytes: DEFAULT_REASSEMBLY_LIMIT, open: None }))
    }
}

impl Chunks {
    fn push(&mut self, msg: &Value) -> Result<Option<Vec<u8>>, String> {
        let open = self.open.take();
        let mut chunk = Chunk::deserialize(msg).map_err(|e| e.to_string())?;
        let fits = match &open {
            None => chunk.index == 0 && chunk.count > 0,
            Some((last, _)) => last.chunk_id == chunk.chunk_id && last.index + 1 == chunk.index && last.count == chunk.count && last.byte_length == chunk.byte_length,
        };
        if !fits {
            return Err(format!("chunk {} of `{}` arrived out of order", chunk.index, chunk.chunk_id));
        }
        let mut bytes = match open {
            Some((_, bytes)) => bytes,
            None => Vec::with_capacity(usize::try_from(chunk.byte_length).ok().filter(|_| chunk.byte_length <= self.max_bytes).ok_or_else(|| format!("chunk sequence declares {} bytes, over the limit", chunk.byte_length))?),
        };
        STANDARD.decode_vec(std::mem::take(&mut chunk.data).as_bytes(), &mut bytes).map_err(|_| "chunk data isn't valid base64".to_owned())?;
        let (got, last) = (bytes.len() as u64, chunk.index + 1 == chunk.count);
        if got > chunk.byte_length || (last && got != chunk.byte_length) {
            return Err(format!("chunk sequence `{}` decoded to {got} bytes, declared {}", chunk.chunk_id, chunk.byte_length));
        }
        if last {
            return Ok(Some(bytes));
        }
        self.open = Some((chunk, bytes));
        Ok(None)
    }
}

impl Framing for OmpFrames {
    fn request(&self, id: &Value, method: &str, params: Value) -> Value {
        rpc::v1_command(Some(id), method, params)
    }

    fn notification(&self, method: &str, params: Value) -> Value {
        rpc::v1_command(None, method, params)
    }

    fn response(&self, id: Value, method: &str, result: Result<Value>) -> Value {
        result.unwrap_or_else(|err| match method {
            "host_uri_request" => json!({"type": "host_uri_result", "id": id, "isError": true, "error": err.to_string()}),
            _ => json!({"type": "host_tool_result", "id": id, "isError": true, "result": {"content": [{"type": "text", "text": err.to_string()}]}}),
        })
    }

    fn classify(&self, msg: Value) -> Option<rpc::Incoming> {
        self.classify_with_pending(msg, &|_| false)
    }
}

impl OmpFrames {
    fn classify_with_pending(&self, msg: Value, is_pending: &dyn Fn(&str) -> bool) -> Option<rpc::Incoming> {
        let kind = msg["type"].as_str().unwrap_or_default().to_owned();
        if kind == "rpc_chunk" {
            let pushed = self.0.locked().push(&msg).and_then(|bytes| bytes.map(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string())).transpose());
            return match pushed {
                Ok(Some(frame)) if frame["type"] != "rpc_chunk" => self.classify_with_pending(frame, is_pending),
                Ok(Some(_)) => {
                    tracing::warn!("a reassembled frame was itself a chunk");
                    None
                }
                Ok(None) => None,
                Err(err) => {
                    tracing::warn!(%err, "dropped an invalid chunk sequence");
                    None
                }
            };
        }
        if let Some((chunk, _)) = self.0.locked().open.take() {
            tracing::warn!(chunk_id = %chunk.chunk_id, "dropped a chunk sequence another frame interrupted");
        }
        Some(match kind.as_str() {
            "ready" => {
                if let Some(limit) = msg["maxReassembledFrameBytes"].as_u64() {
                    self.0.locked().max_bytes = limit;
                }
                rpc::Incoming::Notification { method: kind, params: msg }
            }
            "response" => match msg["id"].as_str() {
                // A registered RPC owns its response even when the ID resembles a detached prompt's.
                Some(id) if !id.starts_with(PROMPT_ID_PREFIX) || is_pending(id) => {
                    rpc::Incoming::Response { id: id.to_owned(), result: rpc::v1_result(&msg) }
                }
                _ => rpc::Incoming::Notification { method: kind, params: msg },
            },
            "host_tool_call" | "host_uri_request" => rpc::Incoming::Request { id: msg["id"].clone(), method: kind, params: msg },
            "host_tool_cancel" | "host_uri_cancel" => rpc::Incoming::Cancel { id: msg["targetId"].clone() },
            _ => rpc::Incoming::Notification { method: kind, params: msg },
        })
    }
}
