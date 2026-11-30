//! Client for `omp --mode rpc`: typed commands correlated by id; events, UI requests and the exit arrive in order on [`Events`].

use crate::kit::rpc::{self, Framing, Inbound, Result, RpcError, StdioRpc};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use loa_contracts::tools::{CallCtx, OutputBlock, ToolOutput, ToolSpec};
use loa_util::LockExt;
use loa_util::exec::NoWindow;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

const MIN_PROTOCOL: u32 = 1;
const MAX_PROTOCOL: u32 = 2;
/// Frames buffered for the [`Events`] reader before omp is backpressured.
const EVENT_CAPACITY: usize = 1024;
/// Reassembly limit used until omp advertises its own.
const DEFAULT_REASSEMBLY_LIMIT: u64 = 64 * 1024 * 1024;

/// An image attached to a prompt; `data` is base64.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename = "image", rename_all = "camelCase")]
pub struct ImageContent {
    pub data: String,
    pub mime_type: String,
}

/// The `rpc.md` commands the app sends; the client adds the `id`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Command {
    Prompt {
        message: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageContent>,
        /// `steer` or `followUp`.
        #[serde(skip_serializing_if = "Option::is_none")]
        streaming_behavior: Option<&'static str>,
    },
    Steer { message: String },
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
    /// Tool definitions: `name`, `description`, `parameters` (JSON Schema), `loadMode`.
    SetHostTools { tools: Vec<Value> },
    SetSubagentSubscription { level: &'static str },
    SetEventFilter { events: Option<Vec<String>>, message_updates: &'static str },
    SetModel { provider: String, model_id: String },
    GetAvailableModels,
    SetThinkingLevel { level: String },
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
}

/// The `ready` frame omp writes before anything else.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ready {
    pub protocol_version: Option<u32>,
    pub supported_protocol_versions: Option<Vec<u32>>,
}

impl Ready {
    /// Protocol versions omp accepts; servers that predate negotiation speak v1 only.
    pub fn offered_versions(&self) -> Vec<u32> {
        match &self.supported_protocol_versions {
            Some(versions) if !versions.is_empty() => versions.clone(),
            _ => vec![self.protocol_version.unwrap_or(1)],
        }
    }
}

/// `data` of a `prompt` response; `agent_invoked: Some(false)` means no `prompt_result` follows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptAck {
    pub agent_invoked: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ModelInfo {
    /// `provider/id`.
    pub fn selector(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionResult {
    pub summary: String,
    pub tokens_before: Option<i64>,
}

/// `data` of `get_state`; unnamed fields stay in `extra`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionState {
    pub model: Option<ModelInfo>,
    #[serde(default)]
    pub is_streaming: bool,
    pub session_file: Option<String>,
    #[serde(default)]
    pub session_id: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct CancellationResult {
    pub cancelled: bool,
}

/// A streaming step of an assistant message (`assistantMessageEvent`).
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum AssistantEvent {
    TextStart { content_index: u32 },
    TextDelta { content_index: u32, delta: String },
    TextEnd { content_index: u32, content: String },
    ThinkingStart { content_index: u32 },
    ThinkingDelta { content_index: u32, delta: String },
    ThinkingEnd { content_index: u32, content: String },
    /// `block` holds the call shell in `delta` mode, `partial` the whole message in `full` mode.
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
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
    Abandoned,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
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
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentProgress {
    pub index: Option<i64>,
    pub parent_tool_call_id: Option<String>,
    #[serde(default)]
    pub progress: Value,
}

/// A session event tagged by its `type`; frames that don't match a modelled shape stay [`Event::Unknown`].
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Event {
    AgentStart,
    TurnStart,
    MessageStart { #[serde(default)] message: Value, message_id: Option<String> },
    MessageUpdate {
        /// The `role` of the accumulated `message`.
        #[serde(rename = "message", default, deserialize_with = "role")]
        role: String,
        #[serde(rename = "assistantMessageEvent")]
        event: AssistantEvent,
        message_id: Option<String>,
    },
    MessageEnd { #[serde(default)] message: Value, message_id: Option<String> },
    ToolExecutionStart { tool_call_id: String, tool_name: String, args: Option<Value>, intent: Option<String> },
    ToolExecutionUpdate { tool_call_id: String, args: Option<Value>, partial_result: Option<Value> },
    ToolExecutionEnd { tool_call_id: String, result: Option<Value>, #[serde(default)] is_error: bool },
    #[serde(rename = "auto_compaction_end", alias = "manual_compaction_end")]
    CompactionEnd { result: Option<CompactionResult>, #[serde(default)] aborted: bool, #[serde(default)] skipped: bool },
    ThinkingLevelChanged { thinking_level: Option<String> },
    TodoReminder { #[serde(default)] todos: Vec<TodoItem> },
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

/// One question of an `ask` UI request.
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

/// An `extension_ui_request`; dialogs wait for a [`UiResponse`], the rest are fire and forget.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "method", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum UiRequest {
    Select { id: String, title: String, options: Vec<String>, timeout: Option<u64> },
    Confirm { id: String, title: String, #[serde(default)] message: String, timeout: Option<u64> },
    Input { id: String, title: String, placeholder: Option<String>, timeout: Option<u64>, #[serde(default)] secret: bool },
    Editor { id: String, title: String, prefill: Option<String> },
    Ask { id: String, questions: Vec<AskQuestion>, timeout: Option<u64> },
    /// omp closed the dialog `target_id` itself.
    Cancel { id: String, target_id: String },
    Notify { id: String, message: String, notify_type: Option<String> },
    SetTitle { id: String, title: String },
    #[serde(rename = "open_url")]
    OpenUrl { id: String, url: String, launch_url: Option<String>, instructions: Option<String> },
}

impl UiRequest {
    pub fn id(&self) -> &str {
        use UiRequest::*;
        match self {
            Select { id, .. } | Confirm { id, .. } | Input { id, .. } | Editor { id, .. } | Ask { id, .. } | Cancel { id, .. } | Notify { id, .. } | SetTitle { id, .. } | OpenUrl { id, .. } => id,
        }
    }

    /// Whether omp waits for an answer.
    pub fn is_dialog(&self) -> bool {
        matches!(self, UiRequest::Select { .. } | UiRequest::Confirm { .. } | UiRequest::Input { .. } | UiRequest::Editor { .. } | UiRequest::Ask { .. })
    }
}

/// One answer to an `ask` question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AskAnswer {
    pub id: String,
    pub selected_options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_input: Option<String>,
}

/// An `extension_ui_response`: `Value` answers `select`, `input` or `editor`; `Cancelled` dismisses any dialog;
/// `Answers` answers `ask`, one entry per question in request order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiResponse {
    Value { id: String, value: String },
    Confirmed { id: String, confirmed: bool },
    Cancelled { id: String },
    Answers { id: String, answers: Vec<AskAnswer> },
}

/// Everything omp sends that isn't the response to a command of this client.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Event(Event),
    /// Dialogs need [`RpcClient::respond_ui`].
    Ui(UiRequest),
    /// omp is gone. Always the last item.
    Exited { status: Option<ExitStatus>, stderr: String },
}

impl Incoming {
    /// Decodes an event or UI request frame; unmodelled ones stay [`Event::Unknown`].
    pub fn from_json(frame: Value) -> Self {
        if frame["type"] == "extension_ui_request" {
            return UiRequest::deserialize(&frame).map_or_else(|_| Incoming::Event(Event::Unknown(frame)), Incoming::Ui);
        }
        Incoming::Event(Event::deserialize(&frame).unwrap_or(Event::Unknown(frame)))
    }
}

/// The [`Incoming`] frames in the order omp wrote them; ends after [`Incoming::Exited`].
pub type Events = mpsc::Receiver<Incoming>;

/// How to start omp.
#[derive(Clone)]
pub struct SpawnOptions {
    /// A bare name is looked up on `PATH`.
    pub executable: PathBuf,
    /// `--mode rpc-ui` instead of `rpc`: also enables the tool UI context, so the `ask` tool works.
    pub rpc_ui: bool,
    /// Pass `--no-ui`: extensions run headless.
    pub no_ui: bool,
    /// Further CLI arguments, after `--mode`.
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    /// Variables of this process the child must not inherit.
    pub env_remove: Vec<OsString>,
    pub ready_timeout: Duration,
    /// Negotiate protocol v2 when omp offers it.
    pub negotiate: bool,
    /// Tools omp may call back with `host_tool_call`, run with `ctx`.
    pub host_tools: Vec<ToolSpec>,
    pub ctx: CallCtx,
}

impl SpawnOptions {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        let (args, env, env_remove, host_tools) = Default::default();
        Self { executable: executable.into(), rpc_ui: false, no_ui: false, args, cwd: None, env, env_remove, ready_timeout: Duration::from_secs(60), negotiate: true, host_tools, ctx: CallCtx::default() }
    }

    fn command(&self) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(loa_util::exec::resolve(&self.executable));
        command.no_window();
        command.arg("--mode").arg(if self.rpc_ui { "rpc-ui" } else { "rpc" });
        if self.no_ui {
            command.arg("--no-ui");
        }
        for key in &self.env_remove {
            command.env_remove(key);
        }
        command.args(&self.args).envs(self.env.iter().map(|(k, v)| (k, v)));
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        command
    }
}

/// omp's side of the kit: the ready handshake, host tool calls and in-order delivery.
struct OmpInbound {
    events: mpsc::Sender<Incoming>,
    ready: Mutex<Option<oneshot::Sender<Ready>>>,
    tools: Vec<ToolSpec>,
    ctx: CallCtx,
}

#[async_trait]
impl Inbound for OmpInbound {
    /// Runs a host tool and answers with its `host_tool_result`; URI requests fail: this host registers no schemes.
    async fn on_request(&self, method: &str, params: Value) -> Result<Value> {
        if method != "host_tool_call" {
            return Err(RpcError::Protocol("this host serves no URI schemes".to_owned()));
        }
        let (name, args) = (params["toolName"].as_str().unwrap_or_default(), params.get("arguments").cloned().unwrap_or_else(|| json!({})));
        let output = loa_contracts::tools::call(&self.tools, self.ctx.clone(), name, args).await.unwrap_or_else(|e| ToolOutput::error(e.msg));
        let content: Vec<Value> = output.blocks.iter().map(|block| match block {
            OutputBlock::Text(text) => json!({"type": "text", "text": text}),
            OutputBlock::Image { mime, data } => json!({"type": "image", "data": STANDARD.encode(data), "mimeType": mime}),
        }).collect();
        let mut frame = json!({"type": "host_tool_result", "id": params["id"], "result": {"content": content}});
        if output.is_error {
            frame["isError"] = Value::Bool(true);
        }
        Ok(frame)
    }

    async fn on_notification(&self, method: &str, params: Value) {
        let incoming = match method {
            "ready" => {
                if let Some(tx) = self.ready.locked().take() {
                    let _ = tx.send(Ready::deserialize(&params).unwrap_or_default());
                }
                return;
            }
            // A response no command waits for, such as a `parse` failure.
            "response" => Incoming::Event(Event::Unknown(params)),
            _ => Incoming::from_json(params),
        };
        // A dropped `Events` only means nobody listens.
        let _ = self.events.send(incoming).await;
    }

    async fn on_closed(&self, status: Option<ExitStatus>, stderr: &str) {
        let _ = self.events.send(Incoming::Exited { status, stderr: stderr.to_owned() }).await;
    }
}

struct Inner {
    rpc: StdioRpc<OmpFrames>,
    ready: Ready,
}

/// An [`RpcClient`] that doesn't keep omp running.
#[derive(Clone)]
pub struct WeakRpcClient(Weak<Inner>);

impl WeakRpcClient {
    pub fn upgrade(&self) -> Option<RpcClient> {
        self.0.upgrade().map(|inner| RpcClient { inner })
    }
}

/// A running `omp --mode rpc`; clones share the process, which is killed when the last drops.
#[derive(Clone)]
pub struct RpcClient {
    inner: Arc<Inner>,
}

impl RpcClient {
    /// Starts omp, waits for `ready` and negotiates the protocol ([`RpcError::Version`] when none fits).
    pub async fn spawn(opts: SpawnOptions) -> Result<(RpcClient, Events)> {
        let (events, rx) = mpsc::channel(EVENT_CAPACITY);
        let (ready_tx, ready_rx) = oneshot::channel();
        let inbound = OmpInbound { events, ready: Mutex::new(Some(ready_tx)), tools: opts.host_tools.clone(), ctx: opts.ctx.clone() };
        let rpc = StdioRpc::spawn(opts.command(), OmpFrames::default(), Arc::new(inbound))?;
        let ready = match tokio::time::timeout(opts.ready_timeout, ready_rx).await {
            Ok(Ok(ready)) => ready,
            Ok(Err(_)) => return Err(rpc.closed().await),
            Err(_) => {
                rpc.kill();
                return Err(RpcError::StartTimeout(opts.ready_timeout));
            }
        };
        let offered = ready.offered_versions();
        let Some(chosen) = offered.iter().copied().filter(|v| (MIN_PROTOCOL..=MAX_PROTOCOL).contains(v)).max() else {
            rpc.kill();
            return Err(RpcError::Version { offered, min: MIN_PROTOCOL, max: MAX_PROTOCOL });
        };
        let client = RpcClient { inner: Arc::new(Inner { rpc, ready }) };
        if chosen >= 2 && opts.negotiate {
            client.request::<Value>(Command::NegotiateProtocol { protocol_version: chosen }).await?;
        }
        Ok((client, rx))
    }

    /// The `ready` frame omp sent at startup.
    pub fn ready(&self) -> &Ready {
        &self.inner.ready
    }

    pub fn has_exited(&self) -> bool {
        self.inner.rpc.has_exited()
    }

    /// A fresh command id, for frames that refer to a command before it is sent ([`RpcClient::request_as`]).
    pub fn reserve_id(&self) -> String {
        format!("c{}", self.inner.rpc.next_id())
    }

    /// Sends `command` under `id` and decodes the response `data`; a missing `data` decodes like `{}`.
    pub async fn request_as<T: DeserializeOwned>(&self, id: String, command: Command) -> Result<T> {
        let frame = serde_json::to_value(&command)?;
        let method = frame["type"].as_str().unwrap_or_default().to_owned();
        rpc::decode(self.inner.rpc.request_as(Value::String(id), &method, frame).await?)
    }

    pub async fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        self.request_as(self.reserve_id(), command).await
    }

    /// Answers a dialog UI request.
    pub fn respond_ui(&self, response: &UiResponse) -> Result<()> {
        let (id, key, value) = match response {
            UiResponse::Value { id, value } => (id, "value", json!(value)),
            UiResponse::Confirmed { id, confirmed } => (id, "confirmed", json!(confirmed)),
            UiResponse::Cancelled { id } => (id, "cancelled", json!(true)),
            UiResponse::Answers { id, answers } => (id, "answers", json!(answers)),
        };
        self.inner.rpc.send(&json!({"type": "extension_ui_response", "id": id, key: value}))
    }

    pub fn downgrade(&self) -> WeakRpcClient {
        WeakRpcClient(Arc::downgrade(&self.inner))
    }

    /// Kills omp without waiting.
    pub fn kill(&self) {
        self.inner.rpc.kill();
    }

    /// Closes stdin, waits up to `grace` for omp to exit, then kills it.
    pub async fn shutdown(&self, grace: Duration) -> Option<ExitStatus> {
        self.inner.rpc.shutdown(grace).await
    }
}

/// omp's envelope: commands carry `type` and a string `id`, host callbacks are requests, oversized frames arrive as
/// `rpc_chunk` sequences (protocol v2), reassembled one at a time: no interleaving, no gaps, the declared length, a cap.
pub struct OmpFrames(Mutex<Chunks>);

struct Chunks {
    max_bytes: u64,
    /// The last chunk of the open sequence (its `data` taken) and the bytes so far.
    open: Option<(Chunk, Vec<u8>)>,
}

/// One piece of an oversized frame.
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
    /// Adds one `rpc_chunk` frame; the whole frame once the last arrived. Any error drops the sequence.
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
        let mut frame = match params {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        frame.entry("type").or_insert_with(|| method.into());
        frame.insert("id".to_owned(), id.clone());
        Value::Object(frame)
    }

    fn notification(&self, method: &str, params: Value) -> Value {
        let mut frame = self.request(&Value::Null, method, params);
        frame.as_object_mut().map(|frame| frame.remove("id"));
        frame
    }

    /// A failed host callback answers with an error result of its own kind.
    fn response(&self, id: Value, method: &str, result: Result<Value>) -> Value {
        result.unwrap_or_else(|err| match method {
            "host_uri_request" => json!({"type": "host_uri_result", "id": id, "isError": true, "error": err.to_string()}),
            _ => json!({"type": "host_tool_result", "id": id, "isError": true, "result": {"content": [{"type": "text", "text": err.to_string()}]}}),
        })
    }

    fn classify(&self, msg: Value) -> Option<rpc::Incoming> {
        let kind = msg["type"].as_str().unwrap_or_default().to_owned();
        if kind == "rpc_chunk" {
            let pushed = self.0.locked().push(&msg).and_then(|bytes| bytes.map(|b| serde_json::from_slice::<Value>(&b).map_err(|e| e.to_string())).transpose());
            return match pushed {
                Ok(Some(frame)) if frame["type"] != "rpc_chunk" => self.classify(frame),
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
            "response" if msg["id"].is_string() => {
                let id = msg["id"].as_str().unwrap_or_default().to_owned();
                let result = match msg["success"].as_bool() {
                    Some(true) => Ok(msg.get("data").cloned().unwrap_or(Value::Null)),
                    _ => Err(RpcError::Command {
                        command: msg["command"].as_str().unwrap_or_default().to_owned(),
                        message: msg["error"].as_str().unwrap_or_default().to_owned(),
                        code: msg["code"].as_str().map(str::to_owned),
                    }),
                };
                rpc::Incoming::Response { id, result }
            }
            "host_tool_call" | "host_uri_request" => rpc::Incoming::Request { id: msg["id"].clone(), method: kind, params: msg },
            "host_tool_cancel" | "host_uri_cancel" => rpc::Incoming::Cancel { id: msg["targetId"].clone() },
            _ => rpc::Incoming::Notification { method: kind, params: msg },
        })
    }
}
