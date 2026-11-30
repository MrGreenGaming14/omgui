//! The frame: sidebar, top bar, center, right panel with tabs, overlays, the palette and keys.

pub mod palette;
pub mod sidebar;
pub mod windows;
pub mod workspace;

use iced::keyboard::{self, key::Named};
use iced::theme::Mode;
use iced::widget::operation::{self, AbsoluteOffset, RelativeOffset};
use iced::widget::{button, column, container, mouse_area, opaque, row, rule, scrollable, sensor, space, stack, text, tooltip};
use iced::{Alignment, Element, Fill, Length, Padding, Size, Subscription, Task, Theme, mouse};
use loa_settings::app::{Appearance, Config, ThemeRef};
use loa_util::error::Error;
use loa_util::time::{ago, now_ms};

use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::text::{EllipsisMode, ellipsize_text, measure_text_width};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, Variant, pad_x, resolve, set_active, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{Tab, icon_button, label, splitter_edge, splitter_width, tab_strip, width_responsive};
use crate::{decisions, panels, sandbox, sessions, settings, surfaces, terminal, tools};
use palette::{Chord, CommandId, Keymap, Platform};
use windows::{Overlay, Windows};

const SIDEBAR_WIDTH: f32 = 272.0;
const SIDEBAR_WIDTHS: (f32, f32) = (200.0, 480.0);
const MIN_PANEL_WIDTH: f32 = 240.0;
const DEFAULT_PANEL_WIDTH: f32 = 420.0;
const MIN_CENTER_WIDTH: f32 = 320.0;
const PANEL_TABS_ID: &str = "loa-panel-tabs";
const PROJECT_TABS_ID: &str = "loa-project-tabs";
const PROJECT_TABS_HEIGHT: f32 = 34.0;
const TOPBAR_HEIGHT: f32 = 52.0;
const WHEEL_LINE: f32 = 40.0;
/// How often running sessions redraw, so elapsed times advance.
const TICK: std::time::Duration = std::time::Duration::from_secs(1);
/// How often `config.toml` is checked for edits made outside the app: one `stat` each time.
const CONFIG_CHECK: std::time::Duration = std::time::Duration::from_secs(2);
/// How many recent sessions the start screen lists.
const RECENTS: usize = 4;
/// Prefix of the `Open X tab` commands.
pub const TAB_COMMAND: &str = "tab.";
const KEYS_SECTION: &str = "Keyboard shortcuts";

/// A pane that can fill the window, or whose edge is dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane { Sidebar, Center, Panel }

/// A right panel tab; listed from the start when `shown`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelTab {
    pub id: String,
    pub title: String,
    pub icon: Option<Icon>,
    pub shown: bool,
}

impl PanelTab {
    pub fn new(id: impl Into<String>, title: impl Into<String>, icon: Option<Icon>, shown: bool) -> Self { Self { id: id.into(), title: title.into(), icon, shown } }
}

/// The fixed tabs in panel order: id, title, icon, listed at boot.
const TABS: [(&str, &str, Option<Icon>, bool); 12] = [
    ("diff", "Diff", Some(Icon::GitCompare), true),
    ("files", "Files", Some(Icon::Folder), true),
    ("terminal", "Terminal", Some(Icon::Terminal), true),
    ("harnesses", "Harnesses", None, false),
    ("agents", "Agents", Some(Icon::Bot), false),
    ("jobs", "Background Jobs", Some(Icon::Terminal), false),
    ("session", "Session tree", Some(Icon::GitFork), false),
    ("tools", "Tools", Some(Icon::Wrench), true),
    ("remote-shell", "Remote shell", Some(Icon::Terminal), false),
    ("surfaces", "Surfaces", Some(Icon::Globe), false),
    ("peers", "Peers", None, false),
    ("sandbox", "Sandbox", None, false),
];

/// The tab views, tried in order until one draws the id.
type TabView = for<'a> fn(&'a App, &str) -> Option<Element<'a, Message>>;
const TAB_VIEWS: [TabView; 10] = [
    panels::diff::view_tab,
    panels::files::view_tab,
    terminal::view_tab,
    settings::harness::view_tab,
    sessions::agents::view_tab,
    sessions::tree::view_tab,
    tools::view_tab,
    surfaces::view_tab,
    settings::peers::view_tab,
    sandbox::view_tab,
];

pub struct Shell {
    pub sidebar: sidebar::State,
    pub appearance: Appearance,
    system: Mode,
    pub theme: Theme,
    variant: Variant,
    pub theme_errors: Vec<Error>,
    pub notice: Option<String>,
    /// The feature whose screen fills the center, by module name.
    pub screen: Option<&'static str>,
    pub panel_open: bool,
    panel_width: f32,
    /// The listed panel tabs.
    pub tabs: Vec<PanelTab>,
    /// The tab the user picked; may name a tab not listed yet.
    active_tab: Option<String>,
    frame: Option<Size>,
    pub project_tabs: bool,
    /// Projects with a tab in the project strip, in order.
    pub open_projects: Vec<String>,
    sidebar_width: f32,
    dragging: Option<Pane>,
    pub full: Option<Pane>,
    pub palette: palette::State,
    pub keymap: Keymap,
    pub windows: Windows,
    pub workspace: workspace::Workspace,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Sidebar(sidebar::Msg),
    Palette(palette::Message),
    Window(windows::Msg),
    SelectTab(String),
    TabsWheel(&'static str, mouse::ScrollDelta),
    DragStart(Pane),
    DragMove(f32),
    DragEnd,
    TogglePanel,
    ToggleFull(Pane),
    FrameSized(Size),
    SetTheme(ThemeRef),
    SystemTheme(Mode),
    CloseProjectTab(String),
    /// The folder dialog closed with this folder, or none.
    FolderChosen(Result<Option<std::path::PathBuf>, String>),
    /// A recent session picked on the start screen.
    OpenRecent(String),
    /// Time to look whether `config.toml` changed on disk.
    CheckConfig,
}

impl Shell {
    /// The frame from the saved config; the task asks the system for its theme.
    pub fn new(saved: &Config) -> (Self, Task<Message>) {
        let mut shell = Self {
            sidebar: sidebar::State::default(),
            appearance: Appearance::default(),
            system: Mode::None,
            theme: Theme::Dark,
            variant: Variant::Dark,
            theme_errors: Vec::new(),
            notice: None,
            screen: None,
            panel_open: true,
            panel_width: DEFAULT_PANEL_WIDTH,
            tabs: Vec::new(),
            active_tab: None,
            frame: None,
            project_tabs: false,
            open_projects: Vec::new(),
            sidebar_width: SIDEBAR_WIDTH,
            dragging: None,
            full: None,
            palette: palette::State::new(Platform::current()),
            keymap: crate::commands::keymap(Platform::current()),
            windows: Windows::default(),
            workspace: workspace::Workspace::default(),
        };
        shell.apply(saved);
        let problems: Vec<_> = shell.theme_errors.iter().map(|e| format!("Theme: {e}")).collect();
        shell.notice = (!problems.is_empty()).then(|| problems.join("; "));
        shell.sidebar.active_project = saved.active_project.as_ref().filter(|active| active.cwd.is_dir()).map(|active| active.name.clone());
        (shell, iced::system::theme().map(|mode| Message::Shell(Msg::SystemTheme(mode))))
    }

    /// Takes the look, the pins and the project tabs setting from `saved`.
    pub fn apply(&mut self, saved: &Config) {
        (self.appearance, self.project_tabs) = (saved.appearance.clone(), saved.project_tabs);
        self.sidebar.pins = saved.pinned.iter().cloned().collect();
        self.sidebar.pinned_projects = saved.pinned_projects.iter().cloned().collect();
        self.refresh_theme();
    }

    fn refresh_theme(&mut self) {
        let preferred = if self.system == Mode::Light { Variant::Light } else { Variant::Dark };
        let (set, errors) = resolve(&self.appearance, preferred);
        (self.theme, self.variant, self.theme_errors) = (set.theme(), set.variant, errors);
        set_active(set);
    }

    /// Opens or closes the panel; closing leaves its full screen.
    pub fn set_panel_open(&mut self, open: bool) {
        self.panel_open = open;
        if self.dragging == Some(Pane::Panel) {
            self.dragging = None;
        }
        if !open && self.full == Some(Pane::Panel) {
            self.full = None;
        }
    }

    fn shown_tab(&self) -> Option<&str> {
        self.active_tab.as_deref().filter(|a| self.tabs.iter().any(|t| t.id == *a)).or_else(|| self.tabs.first().map(|t| t.id.as_str()))
    }

    /// Snaps an overflowing tab bar to the shown tab.
    fn reveal_shown_tab(&self) -> Task<Message> {
        let index = self.shown_tab().and_then(|a| self.tabs.iter().position(|t| t.id == a)).unwrap_or(0);
        let x = if self.tabs.len() < 2 { 0.0 } else { index as f32 / (self.tabs.len() - 1) as f32 };
        operation::snap_to(PANEL_TABS_ID, RelativeOffset { x: Some(x), y: None })
    }

    fn max_panel_width(&self) -> f32 {
        self.frame.map_or(f32::INFINITY, |f| (f.width - self.sidebar_width - MIN_CENTER_WIDTH - 2.0 * splitter_width()).max(MIN_PANEL_WIDTH))
    }
}

/// Lists the tabs shown from the start, the launch folder, and reads Recents off the UI thread.
pub fn boot(app: &mut App) -> Task<Message> {
    app.shell.tabs = all_tabs(app).into_iter().filter(|tab| tab.shown).collect();
    let cwd = app.live.cwd.clone();
    workspace::remember(app, &cwd);
    let library = std::sync::Arc::clone(&app.services.library);
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || crate::live::recents(&library))
                .await
                .unwrap_or_else(|error| (Vec::new(), vec![format!("Can't read sessions: {error}")], Vec::new()))
        },
        |(summaries, problems, empty)| Message::Shell(Msg::Sidebar(sidebar::Msg::Recents { summaries, problems, empty })),
    )
}

/// Every panel tab: the fixed ones, then subagent and surface tabs.
pub fn all_tabs(app: &App) -> Vec<PanelTab> {
    let fixed = TABS.iter().map(|&(id, title, icon, shown)| PanelTab::new(id, title, icon, shown));
    fixed.chain(surfaces::tabs(app)).collect()
}

/// Lists tab `id` when it isn't; `false` when no such tab exists.
fn list_tab(app: &mut App, id: &str) -> bool {
    if !app.shell.tabs.iter().any(|tab| tab.id == id) {
        let Some(tab) = all_tabs(app).into_iter().find(|tab| tab.id == id) else {
            app.notify(format!("There is no {id} tab"));
            return false;
        };
        app.shell.tabs.push(tab);
    }
    true
}

/// Lists tab `id`, opens the panel on it and scrolls the tab bar to it.
pub fn open_tab(app: &mut App, id: &str) -> Task<Message> {
    if !list_tab(app, id) {
        return Task::none();
    }
    app.shell.active_tab = Some(id.to_owned());
    app.shell.set_panel_open(true);
    app.shell.reveal_shown_tab()
}

/// Lists tab `id` without taking an open panel from the tab the user reads.
pub fn reveal_tab(app: &mut App, id: &str) -> Task<Message> {
    if !app.shell.panel_open {
        return open_tab(app, id);
    }
    list_tab(app, id);
    Task::none()
}

/// Shows feature `screen`'s view in the center until closed.
pub fn show_screen(app: &mut App, screen: &'static str) { app.shell.screen = Some(screen) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let shell = &mut app.shell;
    match msg {
        Msg::Sidebar(msg) => return sidebar::update(app, msg),
        Msg::Palette(msg) => return palette_update(app, msg),
        Msg::Window(msg) => return windows::update(app, msg),
        Msg::TabsWheel(id, delta) => {
            let x = match delta {
                mouse::ScrollDelta::Lines { y, .. } => -y * WHEEL_LINE,
                mouse::ScrollDelta::Pixels { y, .. } => -y,
            };
            return if x == 0.0 { Task::none() } else { operation::scroll_by(id, AbsoluteOffset { x, y: 0.0 }) };
        }
        Msg::SetTheme(theme) => {
            shell.appearance.theme = theme.clone();
            shell.refresh_theme();
            app.edit_config("settings", |config| config.appearance.theme = theme);
        }
        Msg::SystemTheme(mode) => {
            shell.system = mode;
            shell.refresh_theme();
        }
        Msg::CheckConfig => crate::app::sync_config(app),
        Msg::SelectTab(id) => {
            if shell.tabs.iter().any(|t| t.id == id) {
                shell.active_tab = Some(id);
            }
        }
        Msg::DragStart(pane) => shell.dragging = (pane != Pane::Panel || shell.panel_open).then_some(pane),
        Msg::DragMove(x) => match (shell.dragging, shell.frame) {
            (Some(Pane::Panel), Some(f)) => shell.panel_width = (f.width - x - splitter_width() / 2.0).min(shell.max_panel_width()).max(MIN_PANEL_WIDTH),
            (Some(Pane::Sidebar), _) => shell.sidebar_width = (x - splitter_width() / 2.0).clamp(SIDEBAR_WIDTHS.0, SIDEBAR_WIDTHS.1),
            _ => {}
        },
        Msg::DragEnd => shell.dragging = None,
        Msg::TogglePanel => shell.set_panel_open(!shell.panel_open),
        Msg::ToggleFull(pane) => shell.full = (shell.full != Some(pane)).then_some(pane),
        Msg::FrameSized(size) => shell.frame = Some(size),
        Msg::CloseProjectTab(project) => shell.open_projects.retain(|open| *open != project),
        Msg::FolderChosen(Ok(Some(path))) => return workspace::switch_folder(app, path),
        Msg::FolderChosen(Ok(None)) => {}
        Msg::FolderChosen(Err(error)) => app.notify(error),
        Msg::OpenRecent(id) => return crate::live::open(app, loa_bus::SessionId::from(id)),
    }
    Task::none()
}

fn palette_update(app: &mut App, msg: palette::Message) -> Task<Message> {
    let opening = matches!(msg, palette::Message::Open | palette::Message::OpenShortcuts) || matches!(msg, palette::Message::Toggle) && !app.shell.palette.is_open();
    if opening {
        let commands = palette_commands(app);
        if app.shell.palette.commands() != commands.as_slice() {
            app.shell.palette.set_commands(commands);
        }
    }
    let (task, event) = app.shell.palette.update(msg);
    let run = match event {
        Some(palette::Event::Run(id)) => crate::commands::run(app, id.as_str()),
        _ => Task::none(),
    };
    Task::batch([task.map(|m| Message::Shell(Msg::Palette(m))), run])
}

/// The palette's rows: every command, the keys that aren't commands, shortcut hints from the keymap.
fn palette_commands(app: &App) -> Vec<palette::Command> {
    let mut commands = crate::commands::palette(app);
    let at = commands.iter().position(|c| !crate::app::COMMANDS.iter().any(|own| c.id.as_str().starts_with(own.id))).unwrap_or(commands.len());
    commands.splice(at..at, reference_keys(&app.shell.keymap));
    let keymap = &app.shell.keymap;
    for command in commands.iter_mut().filter(|c| c.shortcut.is_none() && c.keys.is_none()) {
        let bound = match command.id.as_str().strip_prefix(TAB_COMMAND) {
            Some(tab) => app.shell.tabs.iter().position(|shown| shown.id == tab).map(|i| CommandId::new(format!("panel.tab.{}", i + 1))),
            None => Some(command.id.clone()),
        };
        command.shortcut = bound.and_then(|id| keymap.chord_for(&id));
    }
    commands
}

/// Keys that aren't palette commands, listed for reference.
fn reference_keys(keymap: &Keymap) -> Vec<palette::Command> {
    let platform = keymap.platform();
    let primary = platform.primary();
    let none = keyboard::Modifiers::empty();
    let label = |key: Named, modifiers| Chord::named(key, modifiers).label(platform);
    let (escape, enter, tab) = (label(Named::Escape, none), label(Named::Enter, none), label(Named::Tab, none));
    let (up, down) = (label(Named::ArrowUp, none), label(Named::ArrowDown, none));
    let range = |modifiers| format!("{}–9", Chord::char('1', modifiers).label(platform));
    let undo = format!("{} {}", Chord::char('z', primary).label(platform), Chord::char('z', primary | keyboard::Modifiers::SHIFT).label(platform));
    let rows = [
        ("close", "Close the palette or a screen, dismiss the focused prompt", escape.clone()),
        ("prompt.pick", "Prompt card: pick option 1 to 9", "1–9".to_owned()),
        ("prompt.confirm", "Prompt card: confirm the pick", enter.clone()),
        ("composer.send", "Composer: send", enter.clone()),
        ("composer.newline", "Composer: new line", label(Named::Enter, keyboard::Modifiers::SHIFT)),
        ("composer.undo", "Composer: undo, redo", undo),
        ("composer.popup", "Composer: move in the / and @ lists, accept", format!("{up} {down} {tab}")),
        ("palette", "Palette: move, run, close", format!("{up} {down} {enter} {escape}")),
        ("session.goto", "Go to session 1 to 9 in the sidebar", range(primary)),
        ("panel.tab", "Show right panel tab 1 to 9", range(primary | keyboard::Modifiers::ALT)),
    ];
    rows.into_iter().map(|(id, title, keys)| palette::Command::new(CommandId::new(format!("keys.{id}")), title, KEYS_SECTION).keys(keys).enabled(false)).collect()
}

/// A key press no widget captured: Esc closes the innermost thing, else the keymap runs its command.
pub fn key(app: &mut App, event: keyboard::Event) -> Task<Message> {
    if let keyboard::Event::KeyPressed { key: keyboard::Key::Named(Named::Escape), modifiers, .. } = &event
        && !modifiers.control()
        && !modifiers.alt()
        && !modifiers.logo()
    {
        return escape(app);
    }
    match app.shell.keymap.resolve(&event).cloned() {
        Some(id) if !app.shell.palette.is_open() || id.as_str() == "palette.toggle" => crate::commands::run(app, id.as_str()),
        _ => Task::none(),
    }
}

/// Esc: the palette, a full-screen doc, an overlay, a full pane, the focused card, a screen; else interrupts.
fn escape(app: &mut App) -> Task<Message> {
    if app.shell.palette.is_open() {
        return palette_update(app, palette::Message::Close);
    }
    let windows = &mut app.shell.windows;
    if windows.docs.full && matches!(windows.overlay, Some(Overlay::Configs(_))) {
        windows.docs.full = false;
        return Task::none();
    }
    if windows.overlay.take().is_some() {
        return Task::none();
    }
    if let Some(pane) = app.shell.full {
        return update(app, Msg::ToggleFull(pane));
    }
    if decisions::focused(app) {
        return decisions::dismiss(app);
    }
    if app.shell.screen.take().is_some() {
        return Task::none();
    }
    sessions::composer::stop(app)
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let busy = app.live.active().is_some_and(crate::live::Session::busy);
    Subscription::batch([
        iced::system::theme_changes().map(|mode| Message::Shell(Msg::SystemTheme(mode))),
        iced::event::listen_with(|event, status, window| match (event, status) {
            (iced::Event::Keyboard(event @ keyboard::Event::KeyPressed { .. }), iced::event::Status::Ignored) => Some(Message::Key(event)),
            (iced::Event::Window(event @ (iced::window::Event::FileDropped(_) | iced::window::Event::Focused | iced::window::Event::Unfocused)), _) => Some(Message::Window(window, event)),
            _ => None,
        }),
        iced::window::close_events().map(|id| Message::Window(id, iced::window::Event::Closed)),
        if busy { iced::time::every(TICK).map(|_| Message::Tick) } else { Subscription::none() },
        iced::time::every(CONFIG_CHECK).map(|_| Message::Shell(Msg::CheckConfig)),
        app.shell.palette.subscription().map(|m| Message::Shell(Msg::Palette(m))),
    ])
}

/// The main window: the frame around the center, an overlay window, the palette.
pub fn view(app: &App) -> Element<'_, Message> {
    let center = match app.shell.screen {
        Some(screen) => view_screen(app, screen),
        None if app.live.active.is_some() => sessions::view(app),
        None => start_view(app),
    };
    let center = match &app.shell.notice {
        Some(notice) => column![center, container(label(notice.as_str(), T::Caption, Tone::Muted)).padding([sp(Sp::Xs), sp(Sp::Xl)])].into(),
        None => center,
    };
    let frame = frame(app, center);
    let frame: Element<'_, Message> = match app.shell.windows.overlay {
        Some(overlay) => {
            let window = windows::overlay_view(app, overlay);
            let scrim = mouse_area(container(space()).style(style::container(Surface::Scrim)).width(Fill).height(Fill)).on_press(Message::Shell(Msg::Window(windows::Msg::CloseOverlay)));
            let top = Padding::from(sp(Sp::Xl)).top(width(LayoutRole::NavWidth) / 4.0);
            stack![frame, scrim, container(opaque(window)).center_x(Fill).padding(top)].into()
        }
        None => frame,
    };
    if app.shell.palette.is_open() { stack![frame, app.shell.palette.view().map(|m| Message::Shell(Msg::Palette(m)))].into() } else { frame }
}

/// The screen of the feature named `screen`.
fn view_screen<'a>(app: &'a App, screen: &str) -> Element<'a, Message> {
    match screen {
        "sessions" => sessions::transfer::view_screen(app),
        "decisions" => decisions::view_screen(app),
        "models" => settings::models::view_screen(app),
        "agents" => settings::agents::view_screen(app),
        "workflows" => settings::workflows::view_screen(app),
        "projects" => settings::projects::view_screen(app),
        "peers" => settings::peers::view_screen(app),
        "updates" => settings::updates::view_screen(app),
        _ => text("Unknown screen").into(),
    }
}

/// Draws panel tab `id`.
pub fn view_tab<'a>(app: &'a App, id: &str) -> Element<'a, Message> {
    TAB_VIEWS.iter().find_map(|view| view(app, id)).unwrap_or_else(|| text("Unknown tab").into())
}

/// The center with no session open: a heading, the composer and the recent sessions of the active project.
fn start_view(app: &App) -> Element<'_, Message> {
    let project = app.live.project.as_deref();
    let place = project.map_or_else(|| workspace::chip(&app.live.cwd).path, str::to_owned);
    let now = now_ms();
    let recents = app.shell.sidebar.recents().into_iter().filter(|s| project.is_none_or(|project| s.project.as_deref() == Some(project)));
    let rows: Vec<Element<'_, Message>> = recents
        .take(RECENTS)
        .map(|s| {
            let content = row![label(s.title.as_str(), T::Body, Tone::Normal).width(Fill).wrapping(text::Wrapping::None), label(ago(now, s.updated), T::Caption, Tone::Muted)];
            let content = content.spacing(sp(Sp::M)).align_y(Alignment::Center);
            button(content).width(Fill).padding([sp(Sp::S), sp(Sp::M)]).style(style::button(ButtonKind::Row { selected: false })).on_press(Message::Shell(Msg::OpenRecent(s.id.clone()))).into()
        })
        .collect();
    let header = if project.is_some() { format!("Recent in {place}") } else { "Recent".to_owned() };
    let recent = (!rows.is_empty()).then(|| {
        let mut list = column![];
        for (index, row) in rows.into_iter().enumerate() {
            list = list.push((index > 0).then(|| rule::horizontal(1).style(style::rule))).push(row);
        }
        column![label(header, T::Caption, Tone::Muted), container(list).style(style::container(Surface::Card)).width(Fill)].spacing(sp(Sp::S))
    });
    let status = if app.live.starting.is_some() { format!("Starting a session in {place}…") } else { format!("in {place}") };
    let heading = column![label("What should we work on?", T::Title, Tone::Normal), label(status, T::Body, Tone::Muted)];
    let body = column![heading.spacing(sp(Sp::Xs)).width(Fill).align_x(Alignment::Center), sessions::composer::view(app)];
    let body = body.push(recent).spacing(sp(Sp::L)).width(Fill).max_width(width(LayoutRole::ComposerWidth));
    container(scrollable(container(body).center_x(Fill).padding(pad_x(Sp::Xl))).height(Length::Shrink)).center(Fill).into()
}

fn shell(msg: Msg) -> Message { Message::Shell(msg) }

/// The frame around `center`.
fn frame<'a>(app: &'a App, center: Element<'a, Message>) -> Element<'a, Message> {
    let s = &app.shell;
    let full = s.full;
    let show = |pane| full.is_none() || full == Some(pane);
    let edge = |pane| full.is_none().then(|| splitter_edge(shell(Msg::DragStart(pane))));
    let mut frame = row![];
    if show(Pane::Sidebar) {
        let width = if full == Some(Pane::Sidebar) { Length::Fill } else { Length::Fixed(s.sidebar_width) };
        frame = frame.push(container(sidebar::view(app)).width(width).height(Fill));
    }
    frame = frame.push(edge(Pane::Sidebar));
    if show(Pane::Center) {
        let strip = s.project_tabs.then(|| column![project_tabs_view(app), rule::horizontal(1).style(style::rule)]);
        let center = container(center).style(style::container(Surface::Ground)).width(Fill).height(Fill);
        frame = frame.push(column![strip, topbar(app), center].width(Fill));
    }
    if s.panel_open && show(Pane::Panel) {
        frame = frame.push(edge(Pane::Panel)).push(panel_view(app));
    }
    let mut tracked = mouse_area(frame);
    if s.dragging.is_some() {
        let end = shell(Msg::DragEnd);
        tracked = tracked.on_move(|p| shell(Msg::DragMove(p.x))).on_release(end.clone()).on_exit(end).interaction(mouse::Interaction::ResizingHorizontally);
    }
    sensor(tracked).on_show(|size| shell(Msg::FrameSized(size))).on_resize(|size| shell(Msg::FrameSized(size))).into()
}

fn project_tabs_view(app: &App) -> Element<'_, Message> {
    let active = app.shell.sidebar.active_project.as_deref();
    let tabs = tab_strip(app.shell.open_projects.iter().map(|p| {
        let close = button(tinted(Icon::X, T::Caption, Tone::Muted)).on_press(shell(Msg::CloseProjectTab(p.clone()))).style(style::button(ButtonKind::Ghost)).padding(sp(Sp::Xs) / 2.0);
        Tab { label: p.as_str(), icon: None, active: active == Some(p.as_str()), on: sidebar::open_project(p), id: None, trailing: Some(close.into()) }
    }));
    container(scrolling_strip(PROJECT_TABS_ID, tabs)).style(style::container(Surface::Side)).padding(pad_x(Sp::S)).center_y(PROJECT_TABS_HEIGHT).width(Fill).into()
}

fn panel_view(app: &App) -> Element<'_, Message> {
    let s = &app.shell;
    let shown = s.shown_tab();
    let detached = |id: &str| s.windows.is_detached(id);
    let tabs = tab_strip(s.tabs.iter().map(|t| {
        let trailing = detached(&t.id).then(|| tinted(Icon::ExternalLink, T::Caption, Tone::Muted).into());
        Tab { label: t.title.as_str(), icon: t.icon, active: shown == Some(t.id.as_str()), on: shell(Msg::SelectTab(t.id.clone())), id: None, trailing }
    }));
    let is_full = s.full == Some(Pane::Panel);
    let full = icon_button(if is_full { Icon::Minimize } else { Icon::Maximize }, if is_full { "Restore panel" } else { "Fill window" }, Some(shell(Msg::ToggleFull(Pane::Panel))));
    let window = |msg| shell(Msg::Window(msg));
    let detach = shown.filter(|id| !detached(id)).map(|id| icon_button(Icon::ExternalLink, "Open in a window", Some(window(windows::Msg::Detach(id.to_owned())))));
    let controls = row![scrolling_strip(PANEL_TABS_ID, tabs), detach, full].spacing(sp(Sp::Xs)).align_y(Alignment::Center);
    let tab_bar = container(controls).style(style::container(Surface::Side)).padding(pad_x(Sp::S)).center_y(TOPBAR_HEIGHT).width(Fill);
    let body: Element<'_, Message> = match shown {
        Some(id) if detached(id) => {
            let title = s.tabs.iter().find(|t| t.id == id).map_or(id, |t| t.title.as_str());
            let action = |text, kind, msg| button(label(text, T::Label, Tone::Normal)).on_press(window(msg)).style(style::button(kind)).padding([sp(Sp::Xs) * 1.5, sp(Sp::M)]);
            let actions = row![action("Show window", ButtonKind::Secondary, windows::Msg::Show(id.to_owned())), action("Reattach here", ButtonKind::Primary, windows::Msg::ReattachTab(id.to_owned()))];
            let note = column![tinted(Icon::ExternalLink, T::Title, Tone::Muted), label(format!("{title} is in its own window"), T::Body, Tone::Normal), actions.spacing(sp(Sp::S))];
            container(note.spacing(sp(Sp::M)).align_x(Alignment::Center)).center(Fill).into()
        }
        Some(id) => view_tab(app, id),
        None => container(label("Nothing to show", T::Body, Tone::Muted)).center_x(Fill).padding(sp(Sp::Xl)).into(),
    };
    let width = if is_full { Length::Fill } else { Length::Fixed(s.panel_width.min(s.max_panel_width())) };
    container(column![tab_bar, rule::horizontal(1).style(style::rule), container(body).width(Fill).height(Fill)]).style(style::container(Surface::Side)).width(width).height(Fill).into()
}

fn topbar(app: &App) -> Element<'_, Message> {
    let s = &app.shell;
    let status = app.live.active().and_then(|session| crate::live::turn_status(&session.dom));
    let status = status.map(|status| container(label(status, T::Caption, Tone::Faint).wrapping(text::Wrapping::None)).padding(pad_x(Sp::Xs)));
    let toggle = icon_button(Icon::PanelRight, if s.panel_open { "Hide panel" } else { "Show panel" }, Some(shell(Msg::TogglePanel)));
    let (icon, tip) = if s.full == Some(Pane::Center) { (Icon::Minimize, "Exit full screen") } else { (Icon::Maximize, "Full screen chat") };
    let crumbs = width_responsive(move |width| breadcrumb(app, width));
    let bar = row![crumbs].push(status).push(toggle).push(icon_button(icon, tip, Some(shell(Msg::ToggleFull(Pane::Center))))).spacing(sp(Sp::S)).align_y(Alignment::Center);
    container(bar.padding(pad_x(Sp::M))).style(style::container(Surface::Ground)).width(Fill).center_y(TOPBAR_HEIGHT).clip(true).into()
}

/// The breadcrumb, its project and title ellipsized to fit `budget`.
fn breadcrumb(app: &App, budget: f32) -> Element<'_, Message> {
    let (body_size, label_size, gap) = (ts(T::Body), ts(T::Label), sp(Sp::S));
    let body_font = tokens().font(T::Body);
    let bold_font = iced::Font { weight: iced::font::Weight::Bold, ..body_font };
    let chevron = || tinted(Icon::ChevronRight, T::Label, Tone::Muted);
    let strong = |s: String| label(s, T::Body, Tone::Normal).font(bold_font).wrapping(text::Wrapping::None);
    let fit = |s: &str, width: f32, font| ellipsize_text(s, width, body_size, font, EllipsisMode::End);
    let sidebar = &app.shell.sidebar;
    let session = sidebar.active.as_deref().and_then(|id| sidebar.session(id));
    let mut left = row![].spacing(gap).align_y(Alignment::Center);
    match (settings::projects::shown(app), session) {
        (Some(project), _) => {
            let shown = fit(project, (budget - measure_text_width("Projects", body_size, body_font) - 2.0 * gap - label_size).max(0.0), bold_font);
            let title = tip_if_cut(strong(shown.clone()).into(), &shown, project);
            left = left.push(label("Projects", T::Body, Tone::Muted).wrapping(text::Wrapping::None)).push(chevron()).push(title);
        }
        (None, None) => {
            let shown = fit("New session", budget, body_font);
            left = left.push(tip_if_cut(label(shown.clone(), T::Body, Tone::Muted).wrapping(text::Wrapping::None).into(), &shown, "New session"));
        }
        (None, Some(session)) => {
            let node = sidebar.node(app, &session.node);
            let place = match &session.project {
                Some(project) => Some((Some(project.as_str()), if node.local { project.clone() } else { format!("{project} on {}", node.name) })),
                None => (!node.local).then(|| (None, format!("on {}", node.name))),
            };
            let overhead = match &place {
                Some((Some(_), _)) => 2.0 * sp(Sp::Xs) + 2.0 * gap + label_size,
                Some((None, _)) => 2.0 * gap + label_size,
                None => 0.0,
            };
            let waiting = if session.waiting { gap + measure_text_width("· Needs you", label_size, tokens().font(T::Label)) } else { 0.0 };
            let content = (budget - overhead - waiting).max(0.0);
            let title_budget = match place {
                Some((project, full_place)) => {
                    let reserve = measure_text_width(&session.title, body_size, bold_font).min(content * 0.55);
                    let shown = fit(&full_place, (content - reserve).min(measure_text_width(&full_place, body_size, body_font)).max(0.0), body_font);
                    let crumb = label(shown.clone(), T::Body, Tone::Muted).wrapping(text::Wrapping::None);
                    let crumb: Element<'_, Message> = match project {
                        Some(project) => button(crumb).on_press(sidebar::open_project(project)).style(style::button(ButtonKind::Ghost)).padding([sp(Sp::Xs) / 2.0, sp(Sp::Xs)]).into(),
                        None => crumb.into(),
                    };
                    left = left.push(tip_if_cut(crumb, &shown, &full_place)).push(chevron());
                    (content - measure_text_width(&shown, body_size, body_font)).max(0.0)
                }
                None => content,
            };
            let shown = fit(&session.title, title_budget, bold_font);
            let title = tip_if_cut(strong(shown.clone()).into(), &shown, &session.title);
            left = left.push(title).push(session.waiting.then(|| label("· Needs you", T::Label, Tone::Warn).wrapping(text::Wrapping::None)));
        }
    }
    container(left).width(Fill).clip(true).into()
}

fn tip_if_cut<'a>(el: Element<'a, Message>, shown: &str, full: &str) -> Element<'a, Message> {
    if shown == full {
        return el;
    }
    let tip = container(label(full.to_owned(), T::Caption, Tone::Normal)).padding([sp(Sp::Xs), sp(Sp::S)]).style(style::container(Surface::Tooltip));
    tooltip(el, tip, tooltip::Position::Bottom).into()
}

/// A tab strip that scrolls sideways under the wheel.
fn scrolling_strip<'a>(id: &'static str, tabs: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let w = sp(Sp::Xs) / 2.0;
    let direction = scrollable::Direction::Horizontal(scrollable::Scrollbar::new().width(w).scroller_width(w).spacing(iced::Pixels::ZERO));
    mouse_area(scrollable(tabs).id(id).direction(direction).style(style::scrollbar(true)).width(Fill)).on_scroll(move |d| shell(Msg::TabsWheel(id, d))).into()
}

/// The usage meter in the sidebar footer, re-exported for `usage`.
pub use sidebar::UsageMeter;
