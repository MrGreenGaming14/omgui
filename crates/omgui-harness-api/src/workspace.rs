use crate::BtwRecord;
use omgui_core_api::NodeId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;

type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;
pub type CloseHook = Arc<dyn Fn() -> BoxFuture<()> + Send + Sync>;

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
