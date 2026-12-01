mod account;
mod availability;
mod capabilities;

pub use account::{
    CommandSpec, HarnessAccount, HarnessTraits, LoginControl, LoginKind, LoginStrategy, LoginUpdate, ModelSettings,
    SignInMethod, SignInState, UrlOpener,
};
pub use availability::{Availability, AvailabilityStatus};
pub use capabilities::{Capabilities, CapsBuilder, ContextDelivery, Feature, ModelSwitch};

use crate::tools::ToolSpec;
use async_trait::async_trait;
use omgui_core::{Dom, NodeId, PatchSink, SessionMode};
use omgui_util::error::{Errc, Error, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn unsupported(harness: &str, what: &str) -> Error {
    Error::new(Errc::Unsupported, format!("{harness} doesn't support {what}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpTransport {
    Stdio { command: String, args: Vec<String>, env: BTreeMap<String, String> },
    Http { url: String, headers: BTreeMap<String, String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerSpec {
    pub name: String,
    pub transport: McpTransport,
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
    pub context: Option<String>,
    pub instructions: Option<String>,
    pub mcp_servers: Vec<McpServerSpec>,
    pub host_tools: Vec<ToolSpec>,
    pub disabled_tools: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub executable: Option<PathBuf>,
    pub named: bool,
}

impl std::fmt::Debug for SessionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("SessionConfig");
        d.field("session_id", &self.session_id).field("node", &self.node).field("cwd", &self.cwd);
        d.field("project", &self.project).field("model", &self.model).field("mode", &self.mode);
        d.field("approval_mode", &self.approval_mode).field("host_tools", &self.host_tools.len());
        d.field("mcp_servers", &self.mcp_servers.len()).finish_non_exhaustive()
    }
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub by: String,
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

#[async_trait]
pub trait Adapter: Send + Sync {
    fn harness(&self) -> &'static str;

    async fn availability(&self) -> Availability {
        Availability::unavailable(AvailabilityStatus::Unknown, format!("{} doesn't report availability", self.harness()))
    }

    fn capabilities(&self) -> Capabilities;

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>>;

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>>;

    async fn fork(&self, _config: SessionConfig, _dom: &Dom, _sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        Err(unsupported(self.harness(), "fork"))
    }

    fn import(&self, _native: &Path, _sink: &dyn PatchSink) -> Result<()> { Err(unsupported(self.harness(), "import")) }

    fn export(&self, _dom: &Dom, _out: &Path) -> Result<()> { Err(unsupported(self.harness(), "export")) }
}

#[derive(Clone, Debug)]
pub struct SubagentTranscript {
    pub dom: Dom,
    pub addressable: bool,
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

#[async_trait]
pub trait HarnessSession: Send + Sync {
    async fn send(&self, prompt: Prompt) -> Result<()>;

    async fn interrupt(&self) -> Result<()>;

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()>;

    async fn set_model(&self, _selection: ModelSelection) -> Result<()> { Err(unsupported(self.harness(), "set_model")) }

    async fn set_mode(&self, _mode: SessionMode) -> Result<()> { Err(unsupported(self.harness(), "set_mode")) }

    async fn models(&self) -> Result<Vec<HarnessModel>> { Err(unsupported(self.harness(), "listing models")) }

    async fn set_effort(&self, _effort: String) -> Result<()> { Err(unsupported(self.harness(), "set_effort")) }

    async fn compact(&self, _instructions: Option<String>) -> Result<()> { Err(unsupported(self.harness(), "compact")) }

    async fn rename(&self, _name: String) -> Result<()> { Err(unsupported(self.harness(), "rename")) }

    async fn clear_context(&self) -> Result<()> { Err(unsupported(self.harness(), "clear_context")) }

    async fn cancel_subagent(&self, _id: &str) -> Result<bool> { Err(unsupported(self.harness(), "cancel_subagent")) }

    async fn set_option(&self, _option: SessionOption) -> Result<()> { Err(unsupported(self.harness(), "set_option")) }

    async fn shell(&self, _command: String, _exclude_from_context: bool) -> Result<()> { Err(unsupported(self.harness(), "shell")) }

    async fn subagent_transcript(&self, _id: &str) -> Result<SubagentTranscript> {
        Err(unsupported(self.harness(), "reading subagent conversations"))
    }

    async fn message_subagent(&self, _id: &str, _text: String) -> Result<()> {
        Err(unsupported(self.harness(), "messaging subagents"))
    }

    fn harness(&self) -> &'static str;

    fn state(&self) -> SessionState;

    async fn wait_idle(&self) -> Result<()>;

    async fn shutdown(&self) -> Result<()>;
}
