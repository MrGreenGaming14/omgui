use omgui_core_api::{NodeId, SessionMode};
use omgui_harness_api::{Answer, BtwRecord, DeliveryError, Prompt};
use omgui_harness_api::workspace::{BtwSnapshot, JamAction, PromptMode, QueuedDelivery, RewindResult};
use omgui_harness_runtime::HarnessSession;
use omgui_session_view::session_activity::SessionActivitySnapshot;
use omgui_session_view::session_tree::SessionTreeSnapshot;
use omgui_util_api::error::Result;
use std::sync::Arc;
use tokio::sync::{oneshot, watch};

#[derive(Debug)]
pub enum PromptDelivery {
    Sent,
    Queued { sequence: u64, receipt: oneshot::Receiver<Result<QueuedDelivery, DeliveryError>> },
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
    fn visit_queued_prompts(&self, id: &str, visit: &mut dyn FnMut(u64, &Prompt));
    fn withdraw_queued_message(&self, id: &str, sequence: u64) -> bool;
}
