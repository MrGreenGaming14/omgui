//! Delegated child sessions: their config, turns, results and questions, tracked by the tools feature.

use iced::Task;
use omgui_bus::SessionId;
use omgui_contracts_harness::{Answer, SessionConfig};
use omgui_core::{JobStatus, NodeId};

use omgui_ui_core::app::{App, Message};
use crate::sessions::Target;
use crate::sessions::delegation::DelegatedSend;

type AnswerCard = fn(&mut App, &SessionId, NodeId, &Answer) -> Option<Result<(), String>>;

pub struct Delegation {
    /// Adds the delegation settings to a starting child's config, with its parent.
    pub contribute: fn(&App, &mut SessionConfig, &Target<'_>, Option<String>),
    pub finish: fn(&mut App, &str, JobStatus, String) -> Task<Message>,
    pub release_results: fn(&mut App, &SessionId) -> Task<Message>,
    pub forget_session: fn(&App, &str),
    pub cancel: fn(&mut App, &str, &str) -> Task<Message>,
    pub detach: fn(&mut App, &str, &str) -> Task<Message>,
    pub close_all: fn(&mut App, &str) -> Task<Message>,
    pub reserve_turn: fn(&mut App, &str) -> Result<(), &'static str>,
    pub starting: fn(&App, &str) -> bool,
    pub is_active_child: fn(&App, &str, &str) -> bool,
    pub answer_card: AnswerCard,
    pub answer_question: AnswerCard,
    /// The send to a live delegated child; `None` when the id isn't one.
    pub begin_send: fn(&mut App, &str) -> Option<DelegatedSend>,
    pub opens_current_turn: fn(&DelegatedSend, &App, &str) -> bool,
    /// The models a delegated session on a harness may pick.
    pub models: fn(&App, &str) -> Vec<String>,
    /// The model roles a jam root's configs name.
    pub model_roles: fn(&App, &str) -> Vec<String>,
}

pub fn delegation(app: &App) -> &'static Delegation { super::capability(app) }
