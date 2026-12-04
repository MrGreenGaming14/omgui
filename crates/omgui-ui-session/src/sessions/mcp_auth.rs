use std::sync::Arc;

use omgui_bus::SessionId;
use omgui_contracts::harness::{HarnessSession, McpAuthChallenge, McpAuthStatus};
use omgui_util::error::Result;
use iced::Element;
use omgui_ui_core::app::{App, Message};
use super::Session;

/// A session's MCP sign-in: the servers that need it and the attempt in flight.
#[derive(Default)]
pub struct State {
    pub required: Vec<String>,
    pub checking: bool,
    pub check_again: bool,
    pub attempt: Option<Attempt>,
    pub next_attempt: u64,
}

pub struct Attempt {
    pub id: u64,
    pub server: String,
    pub challenge: Option<McpAuthChallenge>,
    pub callback: String,
    pub opened: bool,
    pub task: Option<iced::task::Handle>,
}

#[derive(Clone)]
pub enum Msg {
    Poll,
    Checked(SessionId, Arc<dyn HarnessSession>, Result<McpAuthStatus>),
    Begin(SessionId, String),
    OpenBrowser(SessionId),
    Callback(SessionId, String),
    Submit(SessionId),
    Reconnect(SessionId),
    Cancel(SessionId),
    Finished(SessionId, Arc<dyn HarnessSession>, u64, Result<Completion>),
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("mcp_auth::Msg") }
}

#[derive(Clone)]
pub enum Completion {
    Started(Option<McpAuthChallenge>),
    CallbackAccepted,
    Reconnected,
}

pub fn view<'a>(app: &App, session: &'a Session, id: &SessionId) -> Option<Element<'a, Message>> {
    (crate::hooks::lifecycle(app).mcp_auth_view)(app, session, id)
}
