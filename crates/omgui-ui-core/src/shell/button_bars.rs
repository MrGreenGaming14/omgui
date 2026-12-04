use iced::Element;
use omgui_settings::app::Place;

use crate::app::{App, Message};
use crate::hooks::hooks;

/// The profile's button controls for a place (root-implemented, see [`crate::hooks::Hooks::button_controls`]).
pub fn controls(app: &App, place: Place) -> Vec<Element<'_, Message>> { (hooks(app).button_controls)(app, place) }
