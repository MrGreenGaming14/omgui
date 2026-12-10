use iced::Task;
use omgui_bus::SessionId;
use omgui_core::NodeId;

use omgui_ui_core::app::{App, Message};

/// What a branch spawned from: a tree fork reveals the session tab, a compaction replaces its source.
pub enum Branching { Tree, Compacts(SessionId) }

pub fn fork_at(app: &mut App, id: &str, turn: NodeId) -> Task<Message> { let f = crate::hooks::lifecycle(app).fork_at; f(app, id, turn) }

pub use omgui_app::session_rewind::{target_user, user_msg_pos};

#[cfg(test)]
mod tests;
