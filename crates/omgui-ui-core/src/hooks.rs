//! What the root app plugs into the core: registered in the [`App`] state map right after [`App::new`].
//! Shell operations the root implements are reached through the same-named wrappers in [`crate::shell`].

use std::path::PathBuf;

use iced::{Element, Task};
use omgui_settings::app::Place;
use std::borrow::Cow;

use crate::app::{App, Message};
use crate::commands::Command;
use omgui_ui_kit::icons::Icon;
use crate::shell::picker::Choice;
use crate::shell::button_bars::MoreAction;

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
    /// Opens a tab, with keyboard focus only when requested: [`crate::shell::open_tab`].
    pub open_tab: fn(&mut App, &str, bool) -> Task<Message>,
    /// Shows a tab without stealing focus: [`crate::shell::reveal_tab`].
    pub reveal_tab: fn(&mut App, &str) -> Task<Message>,
    /// Closes a tab like its Remove action: [`crate::shell::close_tab`].
    pub close_tab: fn(&mut App, &str) -> Task<Message>,
    /// Opens a session transcript in its own window: [`crate::shell::detach_transcript`].
    pub detach_transcript: fn(&mut App, omgui_bus::SessionId) -> Task<Message>,
    /// Focuses an existing tab, in the grid or its detached window: [`crate::shell::tiles::focus_tab`].
    pub focus_tab: fn(&mut App, &str) -> Task<Message>,
    /// The title of a catalogued tile kind: [`crate::shell::tiles::title`].
    pub tile_title: for<'a> fn(&'a App, &str) -> Option<&'a str>,
    /// Replaces the tile layout and reconciles open windows: [`crate::shell::windows::apply_layout`].
    pub apply_layout: fn(&mut App, &omgui_settings::app::Layout) -> Task<Message>,
    /// Shows a screen: [`crate::shell::show_screen`].
    pub show_screen: fn(&mut App, &'static str) -> Task<Message>,
    /// Closes a screen: [`crate::shell::close_screen`].
    pub close_screen: fn(&mut App, &str) -> Task<Message>,
    /// A labelled picker chip: [`crate::shell::picker::picker`].
    #[allow(clippy::type_complexity)]
    pub picker: for<'a> fn(&'a App, &'static str, Icon, String, bool, bool, Vec<Choice>) -> Element<'a, Message>,
    /// A labelled picker chip with a custom menu: [`crate::shell::picker::picker_with`].
    #[allow(clippy::type_complexity)]
    pub picker_with: for<'a> fn(&'a App, &'static str, Icon, String, bool, Element<'a, Message>) -> Element<'a, Message>,
    /// Re-checks the profile, themes, fonts and watched files: [`crate::shell::check_profile`].
    pub check_profile: fn(&mut App, bool) -> Task<Message>,
    /// Opens a session from the sidebar: [`crate::shell::sidebar::open_session`].
    pub open_session: fn(&mut App, String) -> Task<Message>,
    /// Activates a project: [`crate::shell::workspace::activate_project`].
    pub activate_project: fn(&mut App, String, Option<PathBuf>) -> Task<Message>,
    /// Clears the active project: [`crate::shell::workspace::clear_project`].
    pub clear_project: fn(&mut App),
    /// Forgets a project's tab, pin and activation: [`crate::shell::workspace::forget_project`].
    pub forget_project: fn(&mut App, &str),
    pub rename_project: fn(&mut App, &str, &str),
    /// The profile's button controls for a place: [`crate::shell::button_bars::controls`].
    pub button_controls: fn(&App, Place) -> Vec<Element<'_, Message>>,
    pub pinned_composer: fn(&App) -> Vec<Element<'_, Message>>,
    pub more_composer: fn(&App) -> Vec<MoreAction<'_>>,
    pub has_more_composer: fn(&App) -> bool,
    pub composer_visible: fn(&App) -> bool,
    pub activity_kinds: fn(&App) -> Vec<(Cow<'_, str>, &str, Option<Icon>)>,
    /// Opens a shell on a remote host: [`crate::shell::open_remote`].
    pub open_remote: fn(&mut App, String) -> Task<Message>,
    /// Closes the overlay, cancelling a script waiting for confirmation: [`crate::shell::close_overlay`].
    pub close_overlay: fn(&mut App),
}

/// The registered hooks.
pub fn hooks(app: &App) -> &Hooks { app.state::<Hooks>() }
