//! What the root app plugs into the core: registered in the [`App`] state map right after [`App::new`].
//! Shell operations the root implements are reached through the same-named wrappers in [`crate::shell`].

use std::path::PathBuf;

use iced::{Element, Task};
use omgui_settings::app::Place;

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::Icon;
use crate::shell::picker::Choice;

pub struct Hooks {
    /// Re-reads the settings file after an outside edit and pushes it into every feature.
    pub sync_config: fn(&mut App),
    /// Every module's command table; the first is the root's own.
    pub commands: &'static [&'static [Command]],
    /// Recomputes the sidebar's pinned and recent session order: [`crate::shell::sidebar::reorder`].
    pub reorder: fn(&mut App),
    /// Moves the workspace to a folder: [`crate::shell::workspace::set_folder`].
    pub set_folder: fn(&mut App, PathBuf) -> Task<Message>,
    /// The workspace folder chip: [`crate::shell::workspace::chip`].
    pub folder_chip: fn(&App) -> Element<'_, Message>,
    /// Opens a tab: [`crate::shell::open_tab`].
    pub open_tab: fn(&mut App, &str) -> Task<Message>,
    /// Shows a tab without stealing focus: [`crate::shell::reveal_tab`].
    pub reveal_tab: fn(&mut App, &str) -> Task<Message>,
    /// Closes a tab like its Remove action: [`crate::shell::close_tab`].
    pub close_tab: fn(&mut App, &str) -> Task<Message>,
    /// Opens a session transcript in its own window: [`crate::shell::detach_transcript`].
    pub detach_transcript: fn(&mut App, omgui_bus::SessionId) -> Task<Message>,
    /// Shows a screen: [`crate::shell::show_screen`].
    pub show_screen: fn(&mut App, &'static str) -> Task<Message>,
    /// Closes a screen: [`crate::shell::close_screen`].
    pub close_screen: fn(&mut App, &str) -> Task<Message>,
    /// A labelled picker chip: [`crate::shell::picker::picker`].
    #[allow(clippy::type_complexity)]
    pub picker: for<'a> fn(&'a App, &'static str, Icon, String, bool, bool, Vec<Choice>) -> Element<'a, Message>,
    /// The profile's button controls for a place: [`crate::shell::button_bars::controls`].
    pub button_controls: fn(&App, Place) -> Vec<Element<'_, Message>>,
}

/// The registered hooks.
pub fn hooks(app: &App) -> &Hooks { app.state::<Hooks>() }
