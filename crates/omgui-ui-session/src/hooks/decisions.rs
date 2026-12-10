//! Answering a session's decisions and showing their cards.

use iced::{Element, Task};
use omgui_bus::SessionId;
use omgui_contracts_harness::Answer;
use omgui_core::NodeId;

use omgui_ui_core::app::{App, Message};
use crate::sessions::Session;

pub struct Decisions {
    pub answer: fn(&mut App, SessionId, NodeId, Answer) -> Task<Message>,
    /// The outcome an answer's message reports, if it is the decisions' answered message; for task results mapped once the app is out of reach.
    pub answered: fn(&Message) -> Option<&Result<(), String>>,
    /// Whether a session's decision card is open for an answer.
    pub is_open: fn(&Session, NodeId) -> bool,
    pub answer_failed: fn(&mut App, &str, NodeId, Option<String>),
    /// A session's decision card shown in its transcript.
    pub card: for<'a, 'b> fn(&'a App, &'b SessionId, NodeId) -> Element<'a, Message>,
}

pub fn decisions(app: &App) -> &'static Decisions { super::capability(app) }
