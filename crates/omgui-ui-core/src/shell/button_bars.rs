use iced::Element;
use omgui_settings::app::Place;

use crate::app::{App, Message};
use crate::hooks::hooks;

/// The profile's button controls for a place (root-implemented, see [`crate::hooks::Hooks::button_controls`]).
pub fn controls(app: &App, place: Place) -> Vec<Element<'_, Message>> { (hooks(app).button_controls)(app, place) }

pub struct MoreAction<'a> {
    pub label: &'a str,
    pub icon: Option<omgui_ui_kit::icons::Icon>,
    pub tone: omgui_ui_kit::style::Tone,
    pub hint: &'a str,
    pub disabled: Option<&'a str>,
    pub on: Option<Message>,
}

pub fn pinned_composer(app: &App) -> Vec<Element<'_, Message>> { (hooks(app).pinned_composer)(app) }

pub fn more_composer(app: &App) -> Vec<MoreAction<'_>> { (hooks(app).more_composer)(app) }

pub fn has_more_composer(app: &App) -> bool { (hooks(app).has_more_composer)(app) }
