use omgui_app::remote::{RemoteBinding, RemoteSession};
use omgui_bus::SessionId;
use omgui_core::NodeId;
use omgui_trust::Action;

use iced::{Element, Task};
use omgui_contracts_harness::Answer;
use omgui_ui_core::app::{App, Message};

pub use omgui_app::remote::{is_remote, split};

#[derive(Clone, Debug)]
pub enum Msg {
    Answered(RemoteBinding, Result<(), String>),
    Sent(RemoteBinding, String, Result<(), String>),
    Fork,
    Close,
}

/// A followed session and the display name of its owner.
pub struct Remote { pub binding: RemoteBinding, pub peer_name: String }

impl Remote {
    pub fn view_only(&self) -> bool { !self.binding.can(Action::Drive) }
    pub fn can_send(&self) -> Result<(), String> {
        match self.binding.ended() {
            Some(reason) => Err(format!("No longer following {}: {reason}", self.peer_name)),
            None if !self.view_only() => Ok(()),
            None => Err(format!("View only: {}'s grant doesn't let this node prompt or answer", self.peer_name)),
        }
    }
}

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
pub fn opened(app: &mut App, binding: RemoteBinding, peer_name: String) -> Task<Message> {
    let f = crate::hooks::lifecycle(app).remote_opened;
    f(app, binding, peer_name)
}
pub fn close(app: &mut App) -> Task<Message> { let f = crate::hooks::lifecycle(app).remote_close; f(app) }
pub fn answer(app: &mut App, session: &SessionId, decision: NodeId, answer: Answer) -> Task<Message> {
    let f = crate::hooks::lifecycle(app).remote_answer;
    f(app, session, decision, answer)
}
pub fn view(app: &App) -> Option<Element<'_, Message>> { (crate::hooks::lifecycle(app).remote_view)(app) }
