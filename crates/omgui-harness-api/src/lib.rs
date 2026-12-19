pub mod quota;
pub mod workspace;

mod availability;
mod audio;
mod capabilities;
mod editor_files;

pub use audio::{AudioCommand, AudioEvent, AudioResponse, AudioRequest, LivePhase, LiveRole};
pub use availability::{Availability, AvailabilityStatus};
pub use editor_files::DraftAttachments;
pub use capabilities::{Capabilities, CapsBuilder, ContextDelivery, Feature, ModelSwitch};
use omgui_base_api::delegation::AccessLevel;
use omgui_core_api::{Dom, NodeId, TodoState, attr};
use omgui_util_api::error::{Errc, Error, Result};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

pub fn unsupported(harness: &str, what: &str) -> Error {
    Error { code: Errc::Unsupported, message: format!("{harness} doesn't support {what}") }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindBinding {
    pub session_id: String,
    pub operation_id: String,
    pub target: NodeId,
}

impl RewindBinding {
    pub fn matches_session(&self, source: &Dom, running_session: &str) -> bool {
        !self.operation_id.is_empty() && self.session_id == running_session
            && source.root().and_then(|node| node.str_attr(attr::ID)) == Some(running_session)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RewindReceipt {
    pub binding: RewindBinding,
    pub editor_text: String,
    pub root_attrs: Vec<(String, Option<String>)>,
}

pub const OMP_REWIND_TODOS_ATTR: &str = "x-omp-rewind-todos";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmpRewindTodo(pub String, pub TodoState, pub Option<String>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindOutcome {
    Confirmed(RewindReceipt),
    Unchanged(Error),
    Unknown(Error),
}

pub type RewindRecorder = dyn Fn(&RewindReceipt) -> Result<()> + Send + Sync;

#[derive(Clone)]
pub struct McpAuthChallenge {
    pub url: String,
    pub callback_expected: bool,
}

#[derive(Clone)]
pub struct McpAuthStatus {
    pub required: Vec<String>,
    pub connected: Vec<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum QueueKind {
    Steering,
    FollowUp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BtwTurn {
    pub question: String,
    pub answer: String,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BtwRecord {
    pub id: String,
    pub question: String,
    pub answer: String,
    pub status: String,
    pub error: Option<String>,
    pub follow_ups: Vec<BtwTurn>,
    pub updated_at: f64,
}

impl BtwRecord {
    pub fn running(&self) -> bool {
        self.follow_ups.last().map_or(self.status.as_str(), |turn| turn.status.as_str()) == "running"
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    QueueUpdate { steering: Vec<String>, follow_up: Vec<String> },
    DictationState { capture_id: String, state: String },
    DictationTranscript { capture_id: String, text: String },
    DictationEnd { capture_id: String, text: String, error: Option<String> },
    BtwRecord(BtwRecord),
    BtwDelta { record_id: String, delta: String },
    Notice(String),
    McpAuthChanged,
    NativeTitleReady,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageParent {
    pub session_id: String,
    pub session_file: Option<PathBuf>,
}

#[derive(Clone)]
pub struct LspBroker {
    pub command: PathBuf,
    pub endpoint: std::net::SocketAddr,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchReviewFile {
    pub path: PathBuf,
    pub level: usize,
    pub content: String,
}

impl LaunchReviewFile {
    pub fn same(&self, other: &Self) -> bool {
        self.level == other.level && self.path.file_name() == other.path.file_name() && self.content == other.content
    }
}

pub fn same_launch_review(a: &[LaunchReviewFile], b: &[LaunchReviewFile]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same(b))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub path: PathBuf,
    pub mime: Option<String>,
}

impl Attachment {
    pub fn image_mime(&self) -> Option<&str> {
        self.mime.as_deref().filter(|m| is_inline_image(m))
    }
}

pub fn is_inline_image(mime: &str) -> bool { mime.starts_with("image/") && mime != "image/svg+xml" }

pub fn mention(path: &str) -> String {
    if path.contains(|c: char| c.is_whitespace() || c == '@') { format!("@\"{path}\"") } else { format!("@{path}") }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    pub context: Option<String>,
    pub attachments: Vec<Attachment>,
    pub sent_images: Vec<String>,
    pub editor_files: DraftAttachments,
    pub by: String,
}

impl Prompt {
    pub fn model_text(&self) -> Cow<'_, str> {
        model_text_with_context(&self.text, self.context.as_deref())
    }
}

fn model_text_with_context<'a>(text: &'a str, context: Option<&str>) -> Cow<'a, str> {
    match context {
        None => Cow::Borrowed(text),
        Some(context) => Cow::Owned(format!("{text}\n\n<app-context source=\"omgui\">\n{context}\n</app-context>")),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub values: Vec<String>,
    pub reason: Option<String>,
    pub by: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSelection {
    pub model: String,
    pub role: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessModel {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub efforts: Vec<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    Idle,
    Running,
    Waiting,
    Closed,
}

#[derive(Clone, Debug)]
pub struct NativeWorkerConfig {
    pub attempt_id: String,
    pub prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub access: AccessLevel,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeWorkerStatus {
    pub worker_id: String,
    pub state: NativeWorkerState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeWorkerState {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct SubagentTranscript {
    pub dom: Dom,
    pub addressable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionStats {
    pub tokens: TokenUsage,
    pub cost: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum GoalOp {
    Get,
    Create {
        objective: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        token_budget: Option<u64>,
    },
    Resume,
    Pause,
    Drop,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalInfo {
    pub objective: String,
    pub status: String,
    #[serde(default)]
    pub tokens_used: u64,
    pub token_budget: Option<u64>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheWarming { Off, Streaming, Idle }

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueueMode { All, OneAtATime }

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InterruptMode { Immediate, Wait }

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SessionOption {
    Fast(bool),
    Slow(bool),
    AutoCompaction(bool),
    AutoRetry(bool),
    CacheWarming(CacheWarming),
    Steering(QueueMode),
    FollowUp(QueueMode),
    Interrupt(InterruptMode),
}

#[derive(Debug)]
pub enum DeliveryError { Rejected(Error), Uncertain(Error) }

impl DeliveryError {
    pub fn into_error(self) -> Error {
        match self { Self::Rejected(error) | Self::Uncertain(error) => error }
    }
}

pub enum RecoveredInput {
    Prompt(Prompt),
    Shell { command: String, exclude: bool },
}

pub type NoticeSender = Box<dyn FnOnce(Prompt) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send>;
pub enum NoticeAdmission {
    Ready(NoticeSender),
    Wait(Pin<Box<dyn Future<Output = ()> + Send>>),
}
