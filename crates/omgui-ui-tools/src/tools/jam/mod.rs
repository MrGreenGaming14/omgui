//! Desktop entry points for the headless jam runtime.

pub mod exec;
pub mod runner;

use iced::Task;
use omgui_bus::SessionId;
use omgui_contracts_harness::Prompt;
use omgui_ui_core::app::{App, Message};

pub fn root_of(app: &App, session: &str) -> Option<String> { app.services.application.jam_root(session) }
pub fn open(app: &mut App, session: &str) -> Result<String, String> { app.services.application.open_jam(session) }
pub fn before_send(app: &mut App, session: &SessionId, prompt: &mut Prompt) { app.services.application.prepare_orchestrated_prompt(session.as_str(), prompt) }
pub fn set_permissions(app: &mut App, root: &str, mode: &str) -> Task<Message> {
    app.services.application.set_jam_permissions(root, mode);
    Task::none()
}
