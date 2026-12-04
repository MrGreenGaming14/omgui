use std::sync::Arc;

use omgui_bus::SessionId;
use omgui_core::NodeId;
use omgui_p2p::{RemoteSession, RemoteView};
use omgui_trust::Action;

use iced::{Element, Task};
use omgui_contracts::harness::Answer;
use omgui_ui_core::app::{App, Message};

const PREFIX: &str = "peer:";

#[derive(Clone, Debug)]
pub enum Msg {
    Answered(NodeId, Result<(), String>),
    Sent(SessionId, String, Result<(), String>),
    Fork,
    Close,
}

/// A session followed on a peer: its view, the peer's name and why following ended.
pub struct Remote { pub view: Arc<RemoteView>, pub peer_name: String, pub ended: Option<String> }

impl Remote {
    fn can_drive(&self) -> bool { self.ended.is_none() && self.view.can(Action::Drive) }
    pub fn view_only(&self) -> bool { !self.can_drive() }
    pub fn can_send(&self) -> Result<(), String> {
        match &self.ended {
            Some(reason) => Err(format!("No longer following {}: {reason}", self.peer_name)),
            None if self.can_drive() => Ok(()),
            None => Err(format!("View only: {}'s grant doesn't let this node prompt or answer", self.peer_name)),
        }
    }
}

pub fn is_remote(id: &str) -> bool { id.starts_with(PREFIX) }

pub fn key(peer: &str, session: &str) -> SessionId { SessionId::from(format!("{PREFIX}{peer}:{session}")) }

pub fn split(id: &str) -> Option<(&str, &str)> { id.strip_prefix(PREFIX)?.split_once(':') }

pub fn title(s: &RemoteSession) -> String { if s.title.is_empty() { format!("Session {}", s.id) } else { s.title.clone() } }

/// A node's display name: this machine's label, or the peer's name, or the key's short form.
pub fn peer_name(app: &App, key: &str) -> String {
    let local = &app.services.node;
    if key == local.key && !local.label.is_empty() {
        return local.label.clone();
    }
    omgui_p2p::Node::parse_key(key).map_or_else(|_| key.to_owned(), |key| app.services.peer.get().map_or_else(|| key.fmt_short(), |node| node.peer_name(&key)))
}

pub fn list(app: &mut App, shared: &[RemoteSession]) { let f = crate::hooks::lifecycle(app).remote_list; f(app, shared) }
pub fn show(app: &mut App, id: &str) -> Option<Task<Message>> { let f = crate::hooks::lifecycle(app).remote_show; f(app, id) }
pub fn opened(app: &mut App, view: Arc<RemoteView>, peer_name: String) -> Task<Message> {
    let f = crate::hooks::lifecycle(app).remote_opened;
    f(app, view, peer_name)
}
pub fn close(app: &mut App) -> Task<Message> { let f = crate::hooks::lifecycle(app).remote_close; f(app) }
pub fn answer(app: &mut App, decision: NodeId, answer: Answer) -> Task<Message> {
    let f = crate::hooks::lifecycle(app).remote_answer;
    f(app, decision, answer)
}
pub fn view(app: &App) -> Option<Element<'_, Message>> { (crate::hooks::lifecycle(app).remote_view)(app) }
