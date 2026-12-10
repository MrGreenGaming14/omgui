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
use omgui_ui_kit::theme::{Variant, resolve, set_active};
use keymap::{Keymap, Platform};
use windows::Windows;

pub const TAB_COMMAND: &str = "tab.";

/// Whether the active workspace has a visible composer.
pub fn composer_visible(app: &App) -> bool { (hooks(app).composer_visible)(app) }

/// Actions and tiles available to pin to the activity rail.
pub fn activity_kinds(app: &App) -> Vec<(std::borrow::Cow<'_, str>, &str, Option<omgui_ui_kit::icons::Icon>)> {
    (hooks(app).activity_kinds)(app)
}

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
    pub arranging_tiles: bool,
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
            arranging_tiles: false,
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
        omgui_ui_kit::motion::set_preference(saved.reduce_motion);
    }

    /// Enters or leaves layout lock. Locking closes any open pane menu and cancels an in-flight tile drag.
    pub fn set_layout_locked(&mut self, locked: bool) {
        self.layout_locked = locked;
        if locked {
            self.arranging_tiles = false;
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
        let missing = omgui_ui_kit::theme::missing_fonts(&set);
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

/// Opens a tab and transfers keyboard focus to it.
pub fn open_tab(app: &mut App, id: &str) -> Task<Message> { let open = hooks(app).open_tab; open(app, id, true) }

/// Opens a tab for a background event without transferring keyboard focus.
pub fn open_tab_in_background(app: &mut App, id: &str) -> Task<Message> { let open = hooks(app).open_tab; open(app, id, false) }

/// Shows a tab without stealing focus (root-implemented, see [`crate::hooks::Hooks::reveal_tab`]).
pub fn reveal_tab(app: &mut App, id: &str) -> Task<Message> { let reveal = hooks(app).reveal_tab; reveal(app, id) }

/// Closes a tab like its Remove action (root-implemented, see [`crate::hooks::Hooks::close_tab`]).
pub fn close_tab(app: &mut App, id: &str) -> Task<Message> { let close = hooks(app).close_tab; close(app, id) }

/// Re-reads the settings file after an outside edit (root-implemented, see [`crate::hooks::Hooks::sync_config`]).
pub fn sync_config(app: &mut App) { let sync = hooks(app).sync_config; sync(app) }

/// Re-checks the profile, themes, fonts and watched files (root-implemented, see [`crate::hooks::Hooks::check_profile`]).
pub fn check_profile(app: &mut App, rescan: bool) -> Task<Message> { let check = hooks(app).check_profile; check(app, rescan) }

/// Opens a session from the sidebar (root-implemented, see [`crate::hooks::Hooks::open_session`]).
pub fn open_session(app: &mut App, id: String) -> Task<Message> { let open = hooks(app).open_session; open(app, id) }

/// Activates a project (root-implemented, see [`crate::hooks::Hooks::activate_project`]).
pub fn activate_project(app: &mut App, project: String, cwd: Option<std::path::PathBuf>) -> Task<Message> { let activate = hooks(app).activate_project; activate(app, project, cwd) }

/// Clears the active project (root-implemented, see [`crate::hooks::Hooks::clear_project`]).
pub fn clear_project(app: &mut App) { let clear = hooks(app).clear_project; clear(app) }

/// Forgets a project's tab, pin and activation (root-implemented, see [`crate::hooks::Hooks::forget_project`]).
pub fn forget_project(app: &mut App, project: &str) { let forget = hooks(app).forget_project; forget(app, project) }

pub fn rename_project(app: &mut App, from: &str, to: &str) { (hooks(app).rename_project)(app, from, to) }

/// A labelled picker chip with a custom menu (root-implemented, see [`crate::hooks::Hooks::picker_with`]).
pub fn picker_with<'a>(app: &'a App, id: &'static str, glyph: omgui_ui_kit::icons::Icon, label: String, compact: bool, menu: iced::Element<'a, Message>) -> iced::Element<'a, Message> {
    (hooks(app).picker_with)(app, id, glyph, label, compact, menu)
}

/// Focuses an existing tab (root-implemented, see [`crate::hooks::Hooks::focus_tab`]).
pub fn focus_tab(app: &mut App, id: &str) -> Task<Message> { let focus = hooks(app).focus_tab; focus(app, id) }

/// The title of a catalogued tile kind (root-implemented, see [`crate::hooks::Hooks::tile_title`]).
pub fn tile_title<'a>(app: &'a App, id: &str) -> Option<&'a str> { (hooks(app).tile_title)(app, id) }

/// Replaces the tile layout and reconciles open windows (root-implemented, see [`crate::hooks::Hooks::apply_layout`]).
pub fn apply_layout(app: &mut App, layout: &omgui_settings::app::Layout) -> Task<Message> { let apply = hooks(app).apply_layout; apply(app, layout) }

/// Opens a shell on a remote host (root-implemented, see [`crate::hooks::Hooks::open_remote`]).
pub fn open_remote(app: &mut App, host: String) -> Task<Message> { let open = hooks(app).open_remote; open(app, host) }

/// Closes the overlay (root-implemented, see [`crate::hooks::Hooks::close_overlay`]).
pub fn close_overlay(app: &mut App) { let close = hooks(app).close_overlay; close(app) }

/// Closes the command palette.
pub fn close_palette(app: &mut App) {
    drop(app.shell.palette.update(palette::Message::Close));
}

pub fn screen_is(app: &App, screen: &str) -> bool {
    let standalone;
    let id = if app.shell.screen == Some(screen) {
        "chat"
    } else {
        standalone = format!("screen.{screen}");
        &standalone
    };
    if let Some(window) = app.shell.windows.detached.iter().find_map(|(window, what)| {
        matches!(what, windows::Detached::Tab(tab) if tab == id).then_some(*window)
    }) {
        return app.shell.windows.focused == Some(window);
    }
    if let Some((pane, index)) = app.shell.tiles.find(id)
        && let Some(stack) = app.shell.tiles.grid.get(pane)
        && stack.active == index
    {
        return !app.shell.tiles.grid.maximized().is_some_and(|maximized| maximized != pane);
    }
    false
}

pub fn themes_dir(app: &App) -> std::path::PathBuf {
    app.services.dirs.data.join("themes")
}

/// Rescans the user themes folder, refreshes the active theme and loads any new theme fonts.
pub fn rescan_themes(app: &mut App) -> Task<Message> {
    let dir = themes_dir(app);
    let mut notices = omgui_ui_kit::theme::scan_themes(&dir);
    app.shell.themes_stamp = omgui_ui_kit::theme::themes_stamp(&dir);
    // Start the font loads first so the refresh doesn't report a theme's own fonts as missing.
    let fonts = load_theme_fonts(app, &mut notices);
    let errors = app.shell.refresh_theme();
    if !errors.is_empty() { notices.push(theme_notices(errors)); }
    if !notices.is_empty() { app.notify(notices.join("; ")) }
    fonts
}

/// Loads every user theme font file that is new or changed since it was last loaded.
/// Finishes with `ProfileFontsLoaded`, which refreshes the theme once the fonts are in.
pub fn load_theme_fonts(app: &mut App, notices: &mut Vec<String>) -> Task<Message> {
    let mut files = omgui_ui_kit::theme::theme_font_files();
    files.sort_unstable();
    let mut loads = Vec::new();
    app.shell.theme_fonts.retain(|path, _| files.binary_search(path).is_ok());
    for path in files {
        let stamp = std::fs::metadata(&path).and_then(|meta| meta.modified()).ok();
        if app.shell.theme_fonts.get(&path) == Some(&stamp) { continue }
        match std::fs::read(&path) {
            Ok(bytes) => {
                app.shell.theme_fonts.insert(path.clone(), stamp);
                loads.push(iced::font::load(bytes).map(move |result| {
                    result.err().map(|error| format!("Can't load font {}: {error:?}", path.display()))
                }));
            }
            Err(error) => notices.push(format!("Can't read font {}: {error}", path.display())),
        }
    }
    if loads.is_empty() { return Task::none() }
    omgui_ui_kit::fonts::begin_load();
    Task::batch(loads).collect().map(|results| {
        let errors: Vec<_> = results.into_iter().flatten().collect();
        Message::Shell(Msg::ProfileFontsLoaded((!errors.is_empty()).then(|| errors.join("; "))))
    })
}

/// Opens a session transcript in its own window (root-implemented, see [`crate::hooks::Hooks::detach_transcript`]).
pub fn detach_transcript(app: &mut App, id: omgui_bus::SessionId) -> Task<Message> { let detach = hooks(app).detach_transcript; detach(app, id) }

/// Shows a screen (root-implemented, see [`crate::hooks::Hooks::show_screen`]).
pub fn show_screen(app: &mut App, screen: &'static str) -> Task<Message> { let show = hooks(app).show_screen; show(app, screen) }

/// Closes a screen (root-implemented, see [`crate::hooks::Hooks::close_screen`]).
pub fn close_screen(app: &mut App, screen: &str) -> Task<Message> { let close = hooks(app).close_screen; close(app, screen) }
