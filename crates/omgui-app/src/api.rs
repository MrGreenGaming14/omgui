use std::path::PathBuf;

use omgui_contracts_base::session::SessionSummary;
use omgui_contracts_harness::{Answer, Prompt, SessionConfig};
use omgui_core::{Dom, ElementKind, NodeId, SessionMode, attr};
use omgui_util::error::Result;
use serde::{Deserialize, Serialize};

use crate::Application;

/// Journal publications refer to a revision of the canonical local snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AppEvent {
    Bound { session: String },
    Unbound { session: String },
    Journal { session: String, seq: u64 },
    Closed { session: String },
    Problem { session: String, message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
    pub harness: Option<String>,
    pub node: String,
    pub waiting: bool,
    pub working: bool,
    pub bound: bool,
    pub updated: i64,
    pub seq: u64,
}

impl SessionRow {
    fn of(dom: &Dom, bound: bool) -> Option<Self> {
        let SessionSummary { id, title, project, node, waiting, updated } = SessionSummary::from_dom(dom)?;
        let harness = dom.root()?.str_attr(attr::HARNESS).map(str::to_owned);
        let working = bound && crate::delegation::sessions::dom_busy(dom);
        Some(Self { id, title, project, harness, node, waiting, working, bound, updated, seq: dom.seq() })
    }
}

/// Transportable commands use ordinary app defaults. Rust integrations needing
/// model selectors, attachments or custom host tools can use the typed methods.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    Start { id: String, harness: String, cwd: PathBuf, project: Option<String>, mode: Option<SessionMode> },
    Resume { id: String },
    Send { id: String, text: String },
    Interrupt { id: String },
    Answer { id: String, decision: NodeId, values: Vec<String>, reason: Option<String> },
    Close { id: String, #[serde(default)] delete: bool },
    Shutdown,
}

impl Application {
    pub async fn execute(&self, command: Command) -> Result<()> {
        match command {
            Command::Start { id, harness, cwd, project, mode } => self.start(&harness, SessionConfig { session_id: id, cwd, project, mode, ..SessionConfig::default() }).await.map(drop),
            Command::Resume { id } => self.resume(&id, SessionConfig::default()).await.map(drop),
            Command::Send { id, text } => self.send(&id, Prompt { text, ..Prompt::default() }).await,
            Command::Interrupt { id } => self.interrupt(&id).await,
            Command::Answer { id, decision, values, reason } => self.answer(&id, decision, Answer { values, reason, by: String::new() }).await,
            Command::Close { id, delete } => self.close(&id, delete).await,
            Command::Shutdown => self.shutdown().await,
        }
    }

    pub fn list(&self) -> Result<Vec<SessionRow>> {
        let mut sessions = Vec::new();
        for id in self.library().ids()? {
            let dom = self.snapshot(&id)?;
            if let Some(row) = SessionRow::of(&dom, self.binding(&id).is_some()) { sessions.push(row); }
        }
        sessions.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.id.cmp(&b.id)));
        Ok(sessions)
    }
}

/// Empty abandoned launches aren't history; a recovery marker or lineage still is.
pub fn keeps_history(dom: &Dom) -> bool {
    dom.root().is_some_and(|root| dom.children_of_kind(root.id, ElementKind::Turn).next().is_some() || root.attr(attr::PARENT_SESSION).is_some())
        || omgui_session::rewind::has_recovery_state(dom)
}
