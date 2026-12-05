use iced::Element;
use omgui_ui_core::app::{App, Message};

/// The session's active goal, read from the `goal_updated` attributes.
pub fn chip(app: &App) -> Option<Element<'_, Message>> { (crate::hooks::lifecycle(app).goal_chip)(app) }
