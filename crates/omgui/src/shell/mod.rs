pub mod keymap;
pub mod palette;
pub mod picker;
pub mod sidebar;
pub mod windows;
pub mod workspace;

use iced::keyboard::{self, key::Named};
use iced::theme::Mode;
use iced::widget::operation::{self, AbsoluteOffset, RelativeOffset};
use iced::widget::{button, column, container, mouse_area, opaque, row, rule, scrollable, sensor, space, stack, text, tooltip};
use iced::{Alignment, Element, Fill, Length, Padding, Size, Subscription, Task, Theme, mouse};
use omgui_settings::app::{Appearance, Config, ThemeRef};
use omgui_util::error::Error;
use omgui_util::time::{ago, now_ms};

use crate::app::{App, Message};
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::text::{EllipsisMode, ellipsize_text, measure_text_width};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, Variant, pad_x, resolve, set_active, sp, text_size as ts, tokens, width};
use crate::kit::widgets::{Tab, icon_button, label, splitter_edge, splitter_width, tab_scroll, tab_strip, width_responsive};
use crate::{chat, decisions, panels, sandbox, sessions, settings, surfaces, terminal, tools};
use keymap::{Keymap, Platform};
use windows::{Overlay, Windows};

const SIDEBAR_WIDTH: f32 = 272.0;
const SIDEBAR_WIDTHS: (f32, f32) = (200.0, 480.0);
const MIN_PANEL_WIDTH: f32 = 240.0;
const DEFAULT_PANEL_WIDTH: f32 = 420.0;
const MIN_CENTER_WIDTH: f32 = 320.0;
const PANEL_TABS_ID: &str = "omgui-panel-tabs";
const TOPBAR_HEIGHT: f32 = 52.0;
const WHEEL_LINE: f32 = 40.0;
const TICK: std::time::Duration = std::time::Duration::from_secs(1);
const CONFIG_CHECK: std::time::Duration = std::time::Duration::from_secs(2);
const RECENTS: usize = 4;
pub const TAB_COMMAND: &str = "tab.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane { Sidebar, Center, Panel }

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

type TabView = for<'a> fn(&'a App, &str) -> Option<Element<'a, Message>>;
const TAB_VIEWS: [TabView; 10] = [
    panels::diff::view_tab,
    panels::files::view_tab,
    terminal::view_tab,
    settings::harness::view_tab,
    panels::agents::view_tab,
    panels::tree::view_tab,
    tools::view_tab,
    surfaces::view_tab,
    settings::peers::view_tab,
    sandbox::view_tab,
];

pub struct Ask {
    pub session: omgui_bus::SessionId,
    pub text: String,
    pub yes: Message,
}

pub struct Shell {
    pub sidebar: sidebar::State,
    pub appearance: Appearance,
    system: Mode,
    pub theme: Theme,
    pub notice: Option<String>,
    pub ask: Option<Ask>,
    pub screen: Option<&'static str>,
    pub panel_open: bool,
    panel_width: f32,
    pub tabs: Vec<PanelTab>,
    active_tab: Option<String>,
    frame: Option<Size>,
    sidebar_width: f32,
    dragging: Option<Pane>,
    pub full: Option<Pane>,
    pub palette: palette::State,
    pub keymap: Keymap,
    pub windows: Windows,
    pub workspace: workspace::Workspace,
    pub picker: Option<&'static str>,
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
    FolderChosen(Option<std::path::PathBuf>),
    OpenRecent(String),
    CheckConfig,
    TogglePicker(&'static str),
    Folder(std::path::PathBuf),
    Browse,
    Picked(Box<Message>),
    PickerClosed,
    Ask(bool),
}

impl Shell {
    pub fn new(saved: &Config) -> (Self, Task<Message>) {
        let mut shell = Self {
            sidebar: sidebar::State::default(),
            appearance: Appearance::default(),
            system: Mode::None,
            theme: Theme::Dark,
            notice: None,
            ask: None,
            screen: None,
            panel_open: true,
            panel_width: DEFAULT_PANEL_WIDTH,
            tabs: Vec::new(),
            active_tab: None,
            frame: None,
            sidebar_width: SIDEBAR_WIDTH,
            dragging: None,
            full: None,
            palette: palette::State::new(),
            keymap: crate::commands::keymap(Platform::current()),
            windows: Windows::default(),
            workspace: workspace::Workspace::default(),
            picker: None,
        };
        shell.apply(saved);
        (shell, iced::system::theme().map(|mode| Message::Shell(Msg::SystemTheme(mode))))
    }

    pub fn apply(&mut self, saved: &Config) -> Vec<Error> {
        (self.appearance, self.workspace.project_tabs) = (saved.appearance.clone(), saved.project_tabs);
        self.sidebar.pins = saved.pinned.iter().cloned().collect();
        self.sidebar.pinned_projects = saved.pinned_projects.iter().cloned().collect();
        self.refresh_theme()
    }

    fn refresh_theme(&mut self) -> Vec<Error> {
        let preferred = if self.system == Mode::Light { Variant::Light } else { Variant::Dark };
        let (set, errors) = resolve(&self.appearance, preferred);
        self.theme = set.theme();
        set_active(set);
        errors
    }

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

    fn reveal_shown_tab(&self) -> Task<Message> {
        let index = self.shown_tab().and_then(|a| self.tabs.iter().position(|t| t.id == a)).unwrap_or(0);
        let x = if self.tabs.len() < 2 { 0.0 } else { index as f32 / (self.tabs.len() - 1) as f32 };
        operation::snap_to(PANEL_TABS_ID, RelativeOffset { x: Some(x), y: None })
    }

    fn max_panel_width(&self) -> f32 {
        self.frame.map_or(f32::INFINITY, |f| (f.width - self.sidebar_width - MIN_CENTER_WIDTH - 2.0 * splitter_width()).max(MIN_PANEL_WIDTH))
    }
}

pub fn boot(app: &mut App) -> Task<Message> {
    app.shell.tabs = all_tabs().into_iter().filter(|tab| tab.shown).collect();
    let cwd = app.shell.workspace.cwd.clone();
    workspace::remember(app, &cwd);
    Task::none()
}

pub fn all_tabs() -> Vec<PanelTab> { TABS.iter().map(|&(id, title, icon, shown)| PanelTab::new(id, title, icon, shown)).collect() }

fn list_tab(app: &mut App, id: &str) -> bool {
    if !app.shell.tabs.iter().any(|tab| tab.id == id) {
        let Some(tab) = all_tabs().into_iter().find(|tab| tab.id == id) else {
            app.notify(format!("There is no {id} tab"));
            return false;
        };
        app.shell.tabs.push(tab);
    }
    true
}

pub fn open_tab(app: &mut App, id: &str) -> Task<Message> {
    if !list_tab(app, id) {
        return Task::none();
    }
    app.shell.active_tab = Some(id.to_owned());
    app.shell.set_panel_open(true);
    app.shell.reveal_shown_tab()
}

pub fn reveal_tab(app: &mut App, id: &str) -> Task<Message> {
    if !app.shell.panel_open {
        return open_tab(app, id);
    }
    list_tab(app, id);
    Task::none()
}

pub fn show_screen(app: &mut App, screen: &'static str) { app.shell.screen = Some(screen) }

pub fn chat_hidden(app: &App) -> bool {
    app.shell.screen.is_some()
        || app.shell.windows.overlay.is_some()
        || app.shell.full.is_some_and(|p| p != Pane::Center)
        || crate::panels::subagents::showing_child(app)
}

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
        Msg::Ask(yes) => return shell.ask.take().filter(|_| yes).map_or_else(Task::none, |ask| Task::done(ask.yes)),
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
        Msg::CloseProjectTab(project) => workspace::close_tab(app, &project),
        Msg::FolderChosen(Some(path)) => return workspace::switch_folder(app, path),
        Msg::FolderChosen(None) => {}
        Msg::OpenRecent(id) => return sessions::open(app, omgui_bus::SessionId::from(id)),
        Msg::TogglePicker(id) => shell.picker = (shell.picker != Some(id)).then_some(id),
        Msg::Picked(message) => {
            shell.picker = None;
            return app.update(*message);
        }
        Msg::PickerClosed => shell.picker = None,
        Msg::Folder(path) => return workspace::switch_folder(app, path),
        Msg::Browse => return workspace::browse(app),
    }
    Task::none()
}

fn palette_update(app: &mut App, msg: palette::Message) -> Task<Message> {
    let opening = matches!(msg, palette::Message::Open | palette::Message::OpenShortcuts) || matches!(msg, palette::Message::Toggle) && !app.shell.palette.is_open();
    if opening {
        let commands = crate::commands::palette(app);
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

fn escape(app: &mut App) -> Task<Message> {
    if app.shell.palette.is_open() {
        return palette_update(app, palette::Message::Close);
    }
    if app.shell.picker.take().is_some() {
        return Task::none();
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
    chat::interrupt(app)
}

pub fn subscription(app: &App) -> Subscription<Message> {
    let busy = app.sessions.active().is_some_and(sessions::Session::busy);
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

pub fn view(app: &App) -> Element<'_, Message> {
    let center = match (app.shell.screen, app.sessions.active.as_ref()) {
        (Some(screen), _) => view_screen(app, screen),
        (None, Some(active)) => panels::subagents::view_center(app, chat::view(app, Some(active))),
        (None, None) => start_view(app),
    };
    let center = match app.shell.ask.as_ref().filter(|ask| app.sessions.active.as_ref() == Some(&ask.session)) {
        Some(ask) => column![center, ask_view(ask)].into(),
        None => center,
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

fn ask_view(ask: &Ask) -> Element<'_, Message> {
    let confirm = crate::kit::widgets::confirm(ask.text.as_str(), "Stop all", "Keep running", Some(Message::Shell(Msg::Ask(true))), Message::Shell(Msg::Ask(false)));
    container(confirm).padding([sp(Sp::Xs), sp(Sp::Xl)]).into()
}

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

pub fn view_tab<'a>(app: &'a App, id: &str) -> Element<'a, Message> {
    TAB_VIEWS.iter().find_map(|view| view(app, id)).unwrap_or_else(|| text("Unknown tab").into())
}

fn start_view(app: &App) -> Element<'_, Message> {
    let project = app.shell.workspace.project.as_deref();
    let place = project.map_or_else(|| workspace::describe(&app.shell.workspace.cwd).path, str::to_owned);
    let now = now_ms();
    let recents = sidebar::recents(app).into_iter().filter(|s| project.is_none_or(|project| s.project.as_deref() == Some(project)));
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
    let status = if app.sessions.starting.is_some() { format!("Starting a session in {place}…") } else { format!("in {place}") };
    let heading = column![label("What should we work on?", T::Title, Tone::Normal), label(status, T::Body, Tone::Muted)];
    let body = column![heading.spacing(sp(Sp::Xs)).width(Fill).align_x(Alignment::Center), chat::view(app, None)];
    let body = body.push(recent).spacing(sp(Sp::L)).width(Fill).max_width(width(LayoutRole::ComposerWidth));
    container(scrollable(container(body).center_x(Fill).padding(pad_x(Sp::Xl))).height(Length::Shrink)).center(Fill).into()
}

fn shell(msg: Msg) -> Message { Message::Shell(msg) }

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
        let strip = s.workspace.project_tabs.then(|| column![workspace::strip(app), rule::horizontal(1).style(style::rule)]);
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
    let status = app.sessions.active().and_then(|session| sessions::turn_status(&session.dom));
    let status = status.map(|status| container(label(status, T::Caption, Tone::Faint).wrapping(text::Wrapping::None)).padding(pad_x(Sp::Xs)));
    let toggle = icon_button(Icon::PanelRight, if s.panel_open { "Hide panel" } else { "Show panel" }, Some(shell(Msg::TogglePanel)));
    let (icon, tip) = if s.full == Some(Pane::Center) { (Icon::Minimize, "Exit full screen") } else { (Icon::Maximize, "Full screen chat") };
    let crumbs = width_responsive(move |width| breadcrumb(app, width));
    let bar = row![crumbs].push(status).push(toggle).push(icon_button(icon, tip, Some(shell(Msg::ToggleFull(Pane::Center))))).spacing(sp(Sp::S)).align_y(Alignment::Center);
    container(bar.padding(pad_x(Sp::M))).style(style::container(Surface::Ground)).width(Fill).center_y(TOPBAR_HEIGHT).clip(true).into()
}

fn breadcrumb(app: &App, budget: f32) -> Element<'_, Message> {
    let (body_size, label_size, gap) = (ts(T::Body), ts(T::Label), sp(Sp::S));
    let body_font = tokens().font(T::Body);
    let bold_font = iced::Font { weight: iced::font::Weight::Bold, ..body_font };
    let chevron = || tinted(Icon::ChevronRight, T::Label, Tone::Muted);
    let strong = |s: String| label(s, T::Body, Tone::Normal).font(bold_font).wrapping(text::Wrapping::None);
    let fit = |s: &str, width: f32, font| ellipsize_text(s, width, body_size, font, EllipsisMode::End);
    let session = app.sessions.active.as_ref().and_then(|id| app.sessions.summary(id.as_str()));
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
            let node = crate::settings::peers::node(app, &session.node);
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
    crate::kit::widgets::tip(el, full.to_owned(), tooltip::Position::Bottom)
}

pub(super) fn scrolling_strip<'a>(id: &'static str, tabs: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    mouse_area(tab_scroll(tabs).id(id)).on_scroll(move |d| shell(Msg::TabsWheel(id, d))).into()
}
