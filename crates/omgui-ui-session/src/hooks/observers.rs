//! The features that see session changes, named one by one so the lifecycle's `react` spells out the order they run in.

use iced::Task;

use omgui_ui_core::app::{App, Message};
use crate::sessions::Change;

type Changed = fn(&mut App, &Change) -> Task<Message>;

pub struct Observers {
    /// Every change: first for append-only patches and remote sessions, otherwise after the session's own.
    pub chat: Changed,
    /// Append-only patches, after the chat.
    pub appended: Changed,
    /// A local session's other changes, after the chat and in this order.
    pub panels: &'static [Changed],
    /// After the chat on remote sessions; on local ones after the panels.
    pub decisions: Changed,
    /// A local session's other changes, after the decisions, in this order and before the harness settings.
    pub features: &'static [Changed],
}

pub fn observers(app: &App) -> &'static Observers { super::capability(app) }
