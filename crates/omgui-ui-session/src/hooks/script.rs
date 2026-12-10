//! The script runtime's session transitions: a script that starts or switches sessions waits on them here.

use iced::Task;
use omgui_bus::SessionId;

use omgui_ui_core::app::{App, Message};

/// What a script run does once its session started: the commit and its result.
pub type StartCommit = Box<dyn FnOnce(&mut App) -> (Task<Message>, Result<(), String>)>;

pub struct Script {
    pub transition_failed: fn(&mut App, &str) -> bool,
    pub in_transition: fn(&App) -> bool,
    pub session_starting: fn(&mut App) -> u64,
    pub current_session_attempt: fn(&App, u64) -> bool,
    pub session_started: fn(&mut App, &SessionId, StartCommit) -> Task<Message>,
    pub session_cancelled: fn(&mut App),
    pub context_changed: fn(&mut App),
}

pub fn script(app: &App) -> &'static Script { super::capability(app) }
