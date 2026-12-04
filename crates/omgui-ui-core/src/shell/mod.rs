pub mod button_bars;
pub mod keymap;
pub mod palette;
pub mod picker;
pub mod sidebar;
pub mod tiles;
pub mod windows;
pub mod workspace;

use iced::keyboard;
use iced::theme::Mode;
use iced::{Task, Theme, mouse};
use omgui_settings::app::{Appearance, Config, ThemeRef};
use omgui_util::error::Error;

use crate::app::{App, Message};
use crate::hooks::hooks;
use crate::commands::Command;
use crate::kit::theme::{Variant, resolve, set_active};
use keymap::{Keymap, Platform};
use windows::Windows;

pub const TAB_COMMAND: &str = "tab.";

pub struct Ask {
    pub session: omgui_bus::SessionId,
    pub text: String,
    pub yes: Message,
}

pub struct Shell {
    pub sidebar: sidebar::State,
    pub appearance: Appearance,
    pub system: Mode,
    pub theme: Theme,
    pub notice: Option<String>,
    pub font_notice: Option<String>,
    /// The font notice text the user dismissed, so identical refreshes stay hidden.
    pub font_notice_dismissed: Option<String>,
    pub layout_locked: bool,
    pub ask: Option<Ask>,
    pub screen: Option<&'static str>,
    pub tiles: tiles::Tiles,
    pub palette: palette::State,
    pub keymap: Keymap,
    pub windows: Windows,
    pub workspace: workspace::Workspace,
    pub picker: Option<&'static str>,
    pub themes_stamp: Option<std::time::SystemTime>,
    /// Theme font files already handed to the font system, with the mtime they had then.
    pub theme_fonts: std::collections::BTreeMap<std::path::PathBuf, Option<std::time::SystemTime>>,
    /// Keyboard modifiers held right now; mouse events carry none, so Ctrl/Cmd-click reads this.
    pub modifiers: keyboard::Modifiers,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Sidebar(sidebar::Msg),
    Palette(palette::Message),
    Window(windows::Msg),
    CancelScript,
    Tiles(tiles::Msg),
    TabsWheel(&'static str, mouse::ScrollDelta),
    SetTheme(ThemeRef),
    SystemTheme(Mode),
    CloseProjectTab(String),
    FolderChosen(Option<std::path::PathBuf>),
    OpenRecent(String),
    CheckProfile,
    ProfileFontsLoaded(Option<String>),
    DismissNotice,
    DismissFontNotice,
    TogglePicker(&'static str),
    Folder(std::path::PathBuf),
    Browse,
    Picked(Box<Message>),
    PickerClosed,
    Ask(bool),
    Modifiers(keyboard::Modifiers),
}

impl Shell {
    /// `commands` is the app's command table (see [`crate::hooks::Hooks::commands`]); it seeds the keymap.
    pub fn new(saved: &Config, commands: &'static [&'static [Command]]) -> (Self, Task<Message>) {
        let mut shell = Self {
            sidebar: sidebar::State::default(),
            appearance: Appearance::default(),
            system: Mode::None,
            theme: Theme::Dark,
            notice: None,
            font_notice: None,
            font_notice_dismissed: None,
            layout_locked: false,
            ask: None,
            screen: None,
            tiles: tiles::Tiles::default(),
            palette: palette::State::new(),
            keymap: crate::commands::keymap(commands, Platform::current(), &[]).0,
            windows: Windows::default(),
            workspace: workspace::Workspace::default(),
            picker: None,
            themes_stamp: None,
            theme_fonts: std::collections::BTreeMap::new(),
            modifiers: keyboard::Modifiers::default(),
        };
        shell.apply_config(saved);
        (shell, iced::system::theme().map(|mode| Message::Shell(Msg::SystemTheme(mode))))
    }

    pub fn apply_config(&mut self, saved: &Config) {
        self.workspace.project_tabs = saved.project_tabs;
        self.sidebar.pins = saved.pinned.iter().cloned().collect();
        self.sidebar.pinned_projects = saved.pinned_projects.iter().cloned().collect();
        self.set_layout_locked(saved.layout_locked);
        crate::kit::motion::set_preference(saved.reduce_motion);
    }

    /// Enters or leaves layout lock. Locking closes any open pane menu and cancels an in-flight tile drag.
    pub fn set_layout_locked(&mut self, locked: bool) {
        self.layout_locked = locked;
        if locked {
            self.tiles.menu = None;
            tiles::drag::cancel(&mut self.tiles.drag);
        }
    }

    /// Decides the visible font notice given the one the user dismissed: an identical refresh
    /// stays hidden, and changed contents clear the dismissal so the new notice shows.
    pub fn font_notice_view(dismissed: &mut Option<String>, incoming: Option<String>) -> Option<String> {
        if *dismissed != incoming {
            *dismissed = None;
        }
        if dismissed.is_some() { None } else { incoming }
    }

    pub fn refresh_theme(&mut self) -> Vec<Error> {
        let preferred = if self.system == Mode::Light { Variant::Light } else { Variant::Dark };
        let (set, errors) = resolve(&self.appearance, preferred);
        let missing = crate::kit::theme::missing_fonts(&set);
        self.font_notice = Self::font_notice_view(&mut self.font_notice_dismissed, (!missing.is_empty()).then(|| theme_notices(missing)));
        self.theme = set.theme();
        set_active(set);
        errors
    }
}

pub fn theme_notices(errors: Vec<Error>) -> String {
    errors.into_iter().map(|error| format!("Theme: {error}")).collect::<Vec<_>>().join("; ")
}

/// Whether the script-confirmation overlay is up: the shell and features hold back keys and edits meanwhile.
pub fn confirming_script(app: &App) -> bool {
    matches!(app.shell.windows.overlay, Some(windows::Overlay::ConfirmScript { .. }))
}

/// Opens a tab (root-implemented, see [`crate::hooks::Hooks::open_tab`]).
pub fn open_tab(app: &mut App, id: &str) -> Task<Message> { let open = hooks(app).open_tab; open(app, id) }

/// Shows a tab without stealing focus (root-implemented, see [`crate::hooks::Hooks::reveal_tab`]).
pub fn reveal_tab(app: &mut App, id: &str) -> Task<Message> { let reveal = hooks(app).reveal_tab; reveal(app, id) }

/// Closes a tab like its Remove action (root-implemented, see [`crate::hooks::Hooks::close_tab`]).
pub fn close_tab(app: &mut App, id: &str) -> Task<Message> { let close = hooks(app).close_tab; close(app, id) }

/// Opens a session transcript in its own window (root-implemented, see [`crate::hooks::Hooks::detach_transcript`]).
pub fn detach_transcript(app: &mut App, id: omgui_bus::SessionId) -> Task<Message> { let detach = hooks(app).detach_transcript; detach(app, id) }

/// Shows a screen (root-implemented, see [`crate::hooks::Hooks::show_screen`]).
pub fn show_screen(app: &mut App, screen: &'static str) -> Task<Message> { let show = hooks(app).show_screen; show(app, screen) }

/// Closes a screen (root-implemented, see [`crate::hooks::Hooks::close_screen`]).
pub fn close_screen(app: &mut App, screen: &str) -> Task<Message> { let close = hooks(app).close_screen; close(app, screen) }
