use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use omgui_core_api::SessionMode;
use std::sync::Arc;
use omgui_core_api::NodeId;
use omgui_util_api::error::Result;
use tokio::sync::watch;
use crate::{Answer, BtwRecord, DeliveryError, HarnessSession, Prompt};
use crate::session_activity::SessionActivitySnapshot;
use crate::session_tree::SessionTreeSnapshot;

pub type CloseHook = Arc<dyn Fn() -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AppEvent {
    Bound { session: String },
    Unbound { session: String },
    Journal { session: String, seq: u64 },
    Closed { session: String },
    Problem { session: String, message: String },
}

#[derive(Debug, PartialEq, Eq)]
pub enum QueuedDelivery { Sent, Withdrawn }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptMode { Steer { turn: Option<NodeId> }, Queue }

#[derive(Debug)]
pub enum PromptDelivery {
    Sent,
    Queued { sequence: u64, receipt: oneshot::Receiver<Result<QueuedDelivery, DeliveryError>> },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BtwSnapshot {
    pub available: bool,
    pub bound: bool,
    pub running: bool,
    pub reason: Option<String>,
    pub records: Vec<BtwRecord>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindResult {
    pub status: String,
    pub draft: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase", deny_unknown_fields)]
pub enum Selection {
    Model(String),
    Role(String),
    Effort(String),
    Mode(String),
    Permission(String),
    ResetModel,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchChoices {
    pub model: Option<String>,
    pub role: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub permission: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Controls {
    pub harness: String,
    pub model: Option<String>,
    pub role: Option<String>,
    pub permission: Option<String>,
    pub effort: Option<String>,
    pub effort_supported: bool,
    pub mode: &'static str,
    pub plan_requires_ask: bool,
    pub plan_unavailable: Option<&'static str>,
    pub delegated_access: Option<&'static str>,
    pub models: Vec<ModelChoice>,
    pub role_models: BTreeMap<String, RoleModel>,
    pub roles: Vec<String>,
    pub permissions: &'static [&'static str],
    pub bound: bool,
    pub model_pending: bool,
    pub permission_on_resume: bool,
    pub model_unavailable: Option<String>,
    pub roles_unavailable: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct ModelChoice { pub id: String, pub name: String, pub efforts: Vec<String> }

#[derive(Serialize)]
pub struct RoleModel { pub model: String, pub effort: Option<String> }

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum JamAction {
    Post { channel: String, title: String, body: String },
    Reply { post: String, body: String },
    Read { ids: Vec<String> },
    Channel { name: String, members: Vec<String> },
    Place { run: String, node: String, position: [f32; 2] },
    #[serde(rename = "resetLayout")]
    ResetLayout { run: String },
    Pause { run: String },
    Resume { run: String },
    Cancel { run: String },
    Rerun { run: String },
    Review { run: String, path: String, token: String, allow: bool },
    Resolve { run: String, incident: u32, action: String, outcome: Option<String> },
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct LaunchQueueCounts {
    pub delegates: usize,
    pub launch_reviews: usize,
    pub jam_agents: usize,
    pub jam_programs: usize,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct LaunchAdmissionStatus {
    pub queued: LaunchQueueCounts,
    pub recovering: bool,
    pub shadow_would_defer: u64,
}

#[async_trait::async_trait]
pub trait Activity: Send + Sync {
    fn session_activity(&self, id: &str) -> Result<SessionActivitySnapshot>;
    fn session_tree(&self, id: &str, harness_label: fn(&str) -> String) -> Result<SessionTreeSnapshot>;
    fn detach_session_agent(&self, session: &str, node: u64) -> Result<String>;
    async fn stop_session_job(&self, session: &str, node: u64) -> Result<()>;
    async fn fork_at_turn(&self, id: &str, node: u64) -> Result<String>;
    async fn rewind_to_turn(&self, id: &str, node: u64) -> Result<RewindResult>;
    fn btw_snapshot(&self, id: &str) -> Result<BtwSnapshot>;
    async fn btw_ask(&self, id: &str, question: String, record: Option<String>) -> Result<BtwRecord>;
    async fn btw_cancel(&self, id: &str, record: Option<String>) -> Result<bool>;
}

pub trait Jam: Send + Sync {
    fn open_jam(&self, session: &str) -> Result<String, String>;
    fn jam_changes(&self) -> Result<(watch::Receiver<u64>, watch::Receiver<u64>), String>;
    fn session_jam_reviews_since(&self, session: &str, known: Option<&str>) -> Result<Option<String>, String>;
    fn jam_json(&self, session: &str, known: Option<&str>, detail: Option<&str>) -> Result<Option<String>, String>;
    fn session_jam_library(&self, session: &str, request: &str) -> Result<String, String>;
    fn session_jam_action(&self, session: &str, action: JamAction) -> Result<(), String>;
}

#[async_trait::async_trait]
pub trait Delivery: Send + Sync {
    async fn send_with_mode(&self, id: &str, prompt: Prompt, mode: Option<PromptMode>) -> Result<PromptDelivery, DeliveryError>;
    async fn send(&self, id: &str, prompt: Prompt) -> Result<()>;
    async fn answer(&self, id: &str, decision: NodeId, answer: Answer) -> Result<()>;
    async fn interrupt(&self, id: &str) -> Result<()>;
    async fn interrupt_bound(&self, id: &str, running: &Arc<dyn HarnessSession>) -> Result<()>;
    async fn set_mode(&self, id: &str, mode: SessionMode) -> Result<()>;
    fn visit_queued_prompts_summary(&self, id: &str, visit: &mut dyn FnMut(u64, &str, usize, Option<&str>));
    fn withdraw_queued_message(&self, id: &str, sequence: u64) -> bool;
}
