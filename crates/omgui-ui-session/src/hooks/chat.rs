//! The chat's composer, drafts and transcript, as the session behaviour drives them.

use std::sync::Arc;

use iced::{Element, Task};
use omgui_bus::SessionId;
use omgui_contracts_harness::{HarnessSession, Prompt};
use omgui_session::rewind::DraftAttachments;

use omgui_ui_core::app::{App, Message};

pub struct Chat {
    pub unsent_prompt: fn(&mut App, Option<&SessionId>, Prompt) -> Task<Message>,
    pub unsent: fn(&mut App, Option<&SessionId>, &str) -> Task<Message>,
    pub release: fn(&mut App, &SessionId) -> Task<Message>,
    pub starting: fn(&mut App, bool, bool),
    pub started: fn(&mut App, &SessionId),
    pub succeeded: fn(&mut App, &SessionId, Option<&SessionId>),
    pub start_failed: fn(&mut App),
    pub audio_start_failed: fn(&mut App, &SessionId),
    pub pending_center_send: fn(&App) -> bool,
    pub finish_image_delivery: fn(&mut App, &SessionId),
    pub has_editor_history: fn(&App, &SessionId) -> bool,
    pub recovered_editor: fn(&App, &SessionId) -> Option<(String, DraftAttachments)>,
    pub replace_recovered_draft: fn(&mut App, &SessionId, &str, DraftAttachments),
    pub rewind_draft: fn(&mut App, &SessionId, &str, DraftAttachments, &str) -> Task<Message>,
    pub script_prompt: fn(&mut App, &Option<SessionId>, &str) -> Task<Message>,
    pub script_insert: fn(&mut App, &Option<SessionId>, &str) -> Task<Message>,
    pub draft_text: fn(&App, Option<&SessionId>) -> String,
    pub dictation_closing: fn(&mut App, &Arc<dyn HarnessSession>),
    pub audio_owns: fn(&App, &Arc<dyn HarnessSession>) -> bool,
    /// The message reporting that a dictating harness instance was shut down, for tasks that report once the app is out of reach.
    pub audio_released: fn(usize, Option<String>) -> Message,
    /// A session's chat, or the new-session chat for `None`.
    pub view: for<'a, 'b> fn(&'a App, Option<&'b SessionId>) -> Element<'a, Message>,
}

pub fn chat(app: &App) -> &'static Chat { super::capability(app) }
