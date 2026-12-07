use iced::keyboard::key::Named;
use iced::keyboard::{self, Modifiers};
use iced::widget::operation;
use iced::widget::pane_grid;
use iced::{Element, Subscription, Task, Theme, window};
use omgui_util::error::Result;

use crate::commands::{Command, unknown};
use crate::services::Services;
use crate::shell::keymap::{ChordKey::{Char as C, Named as N}, PRIMARY};
use crate::shell::tiles::{self};
use crate::shell::{self, Shell};
use crate::{chat, decisions, panels, profiles, sandbox, script, sessions, settings, surfaces, terminal, tools, usage};

#[derive(Clone, Debug)]
pub enum Message {
    Shell(shell::Msg),
    Sessions(sessions::Msg),
    Chat(chat::Msg),
    Jobs(panels::agents::Msg),
    Subagents(panels::subagents::Msg),
    Tree(panels::tree::Msg),
    Decisions(decisions::Msg),
    Harness(settings::harness::Msg),
    Models(settings::models::Msg),
    Agents(settings::agents::Msg),
    Workflows(settings::workflows::Msg),
    Projects(settings::projects::Msg),
    Peers(settings::peers::Msg),
    Updates(settings::updates::Msg),
    Appearance(settings::appearance::Msg),
    Profiles(settings::profiles::Msg),
    Buttons(settings::buttons::Msg),
    Script(script::Msg),
    Tools(tools::Msg),
    Sandbox(sandbox::Msg),
    Surfaces(surfaces::Msg),
    Terminal(terminal::Msg),
    Files(panels::files::Msg),
    Btw(panels::btw::Msg),
    Diff(panels::diff::Msg),
    Usage(usage::Msg),
    Key(keyboard::Event),
    Window(window::Id, window::Event),
    Tick,
    Run(String),
    Notice(String),
}

pub struct App {
    pub services: Services,
    pub shell: Shell,
    pub sessions: sessions::State,
    pub chat: chat::State,
    pub jobs: panels::agents::State,
    pub subagents: panels::subagents::State,
    pub tree: panels::tree::State,
    pub decisions: decisions::State,
    pub harness: settings::harness::State,
    pub models: settings::models::State,
    pub agents: settings::agents::State,
    pub workflows: settings::workflows::State,
    pub projects: settings::projects::State,
    pub peers: settings::peers::State,
    pub updates: settings::updates::State,
    pub appearance: settings::appearance::State,
    pub(crate) profiles: profiles::State,
    pub(crate) profile_ui: settings::profiles::State,
    pub buttons: settings::buttons::State,
    pub(crate) script: script::State,
    pub tools: tools::State,
    pub sandbox: sandbox::State,
    pub surfaces: surfaces::State,
    pub terminal: terminal::State,
    pub files: panels::files::State,
    pub diff: panels::diff::State,
    pub usage: usage::State,
    pub config_stamp: Option<omgui_settings::app::Stamp>,
}

pub fn task<T: Send + 'static, E: std::fmt::Display + Send + 'static>(fut: impl Future<Output = Result<T, E>> + Send + 'static, ok: impl Fn(T) -> Message + Send + 'static) -> Task<Message> {
    Task::perform(fut, move |r| r.map_or_else(|e| Message::Notice(e.to_string()), &ok))
}

pub fn fallible<E: std::fmt::Display + Send + 'static>(fut: impl Future<Output = Result<(), E>> + Send + 'static) -> Task<Message> {
    Task::perform(fut, Result::err).and_then(|e| Task::done(Message::Notice(e.to_string())))
}

pub fn sync_config(app: &mut App) {
    let stamp = app.services.config.stamp();
    if stamp == app.config_stamp { return }
    app.config_stamp = stamp;
    let Some(config) = app.read_config("settings") else { return };
    app.shell.apply_config(&config);
    shell::sidebar::reorder(app);
    app.harness.access = config.harness.approval_modes;
    app.decisions.policy = config.unattended;
    profiles::configured(app, &config.profile);
}

impl App {
    pub fn boot() -> (Self, Task<Message>) {
        let (services, warnings) = Services::load().unwrap_or_else(|error| panic!("{error}"));
        let (mut app, task) = Self::build(services);
        if !warnings.is_empty() {
            let mut notices = warnings;
            notices.extend(app.shell.notice.take());
            app.notify(notices.join("; "));
        }
        let open = shell::windows::open_main(&mut app);
        // Iced processes font loads only once the window compositor exists.
        (app, open.chain(task))
    }

    pub fn build(services: Services) -> (Self, Task<Message>) {
        crate::kit::fonts::load_builtin();
        let config_stamp = services.config.stamp();
        let (saved, config_error) = match services.config.load() {
            Ok(config) => (config, None),
            Err(error) => (Default::default(), Some(error)),
        };
        let themes = services.dirs.data.join("themes");
        let mut theme_notices = crate::kit::theme::scan_themes(&themes);
        let active = saved.active_project.clone().filter(|active| active.cwd.is_dir());
        let (project, cwd) = active.map_or_else(|| (None, services.workspace.clone()), |active| (Some(active.name), active.cwd));
        let (profiles, profile_notice) = profiles::State::load(&services.dirs.data, &saved, config_stamp.is_none());
        let (mut shell, setup) = Shell::new(&saved);
        shell.themes_stamp = crate::kit::theme::themes_stamp(&themes);
        (shell.workspace.project, shell.workspace.cwd) = (project, cwd);
        let harness = settings::harness::State::new(services.harnesses.default_id());
        let mut app = Self {
            services,
            shell,
            profiles,
            profile_ui: Default::default(),
            buttons: Default::default(),
            script: Default::default(),
            sessions: sessions::State::default(),
            chat: chat::State::default(),
            jobs: Default::default(),
            subagents: Default::default(),
            tree: Default::default(),
            decisions: decisions::State::default(),
            harness,
            models: Default::default(),
            agents: Default::default(),
            workflows: Default::default(),
            projects: Default::default(),
            peers: Default::default(),
            updates: Default::default(),
            tools: Default::default(),
            sandbox: Default::default(),
            surfaces: Default::default(),
            terminal: Default::default(),
            files: Default::default(),
            diff: Default::default(),
            usage: Default::default(),
            appearance: Default::default(),
            config_stamp,
        };
        app.harness.access = saved.harness.approval_modes;
        app.decisions.policy = saved.unattended;
        if let Some(error) = config_error { app.notify(format!("Can't read the settings: {error}")) }
        chat::boot(&mut app);
        let boots = [
            settings::harness::boot(&mut app),
            sessions::boot(&mut app),
            panels::agents::boot(&mut app),
            tools::boot(&mut app),
            surfaces::boot(&mut app),
            settings::models::boot(&mut app),
            settings::projects::boot(&mut app),
            settings::peers::boot(&mut app),
            settings::updates::boot(&mut app),
            sandbox::boot(&mut app),
            settings::agents::boot(&mut app),
            settings::workflows::boot(&mut app),
            terminal::boot(&mut app),
            panels::files::boot(&mut app),
            panels::diff::boot(&mut app),
            usage::boot(&mut app),
            // Before the profile boots so its theme refresh sees the theme fonts as loading.
            shell::load_theme_fonts(&mut app, &mut theme_notices),
            profiles::boot(&mut app),
        ];
        shell::boot(&mut app);
        shell::sidebar::reorder(&mut app);
        theme_notices.extend(app.shell.notice.take());
        theme_notices.extend(profile_notice);
        if !theme_notices.is_empty() { app.notify(theme_notices.join("; ")); }
        (app, Task::batch(boots.into_iter().chain([setup])))
    }

    pub fn notify(&mut self, text: impl Into<String>) { self.shell.notice = Some(text.into()) }

    /// Adds `text` to the current notice instead of replacing it; text already shown is not repeated.
    pub fn add_notice(&mut self, text: impl Into<String>) {
        let text = text.into();
        self.shell.notice = Some(match self.shell.notice.take() {
            Some(previous) if previous.contains(&text) => previous,
            Some(previous) => format!("{previous}; {text}"),
            None => text,
        });
    }

    pub fn ask(&mut self, session: omgui_bus::SessionId, text: impl Into<String>, yes: Message) { self.shell.ask = Some(shell::Ask { session, text: text.into(), yes }) }

    pub fn open_link(&mut self, link: &str) {
        if let Err(error) = self.services.opener.open_url(link) {
            self.notify(format!("Can't open {link}: {error}"));
        }
    }

    pub fn report<T>(&mut self, what: &str, result: Result<T, impl std::fmt::Display>) -> Option<T> {
        result.inspect_err(|error| self.notify(format!("{what}: {error}"))).ok()
    }

    pub fn read_config(&mut self, what: &str) -> Option<omgui_settings::app::Config> {
        let read = self.services.config.load();
        self.report(&format!("Can't read the {what}"), read)
    }

    pub fn edit_config<R>(&mut self, what: &str, change: impl FnOnce(&mut omgui_settings::app::Config) -> R) -> Option<R> {
        let outside = self.services.config.stamp() != self.config_stamp;
        let edited = self.services.config.edit(change);
        if outside { sync_config(self) } else { self.config_stamp = self.services.config.stamp() }
        self.report(&format!("Can't save the {what}"), edited)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let was_hidden = shell::chat_hidden(self);
        let task = match message {
            Message::Shell(msg) => shell::update(self, msg),
            Message::Sessions(msg) => sessions::update(self, msg),
            Message::Chat(msg) => chat::update(self, msg),
            Message::Jobs(msg) => panels::agents::update(self, msg),
            Message::Subagents(msg) => panels::subagents::update(self, msg),
            Message::Tree(msg) => panels::tree::update(self, msg),
            Message::Decisions(msg) => decisions::update(self, msg),
            Message::Harness(msg) => settings::harness::update(self, msg),
            Message::Models(msg) => settings::models::update(self, msg),
            Message::Agents(msg) => settings::agents::update(self, msg),
            Message::Workflows(msg) => settings::workflows::update(self, msg),
            Message::Projects(msg) => settings::projects::update(self, msg),
            Message::Peers(msg) => settings::peers::update(self, msg),
            Message::Updates(msg) => settings::updates::update(self, msg),
            Message::Appearance(msg) => settings::appearance::update(self, msg),
            Message::Profiles(msg) => settings::profiles::update(self, msg),
            Message::Buttons(msg) => settings::buttons::update(self, msg),
            Message::Script(msg) => script::update(self, msg),
            Message::Tools(msg) => tools::update(self, msg),
            Message::Sandbox(msg) => sandbox::update(self, msg),
            Message::Surfaces(msg) => surfaces::update(self, msg),
            Message::Terminal(msg) => terminal::update(self, msg),
            Message::Files(msg) => panels::files::update(self, msg),
            Message::Btw(msg) => panels::btw::update(self, msg),
            Message::Diff(msg) => panels::diff::update(self, msg),
            Message::Usage(msg) => usage::update(self, msg),
            Message::Key(event) => shell::key(self, event),
            Message::Window(id, event) => shell::windows::event(self, id, event),
            Message::Tick => Task::none(),
            Message::Run(id) => crate::commands::run(self, &id),
            Message::Notice(notice) => {
                self.notify(notice);
                Task::none()
            }
        };
        profiles::observe_layout(self);
        if was_hidden && !shell::chat_hidden(self) { Task::batch([task, chat::restore_scroll(self)]) } else { task }
    }

    pub fn view_window(&self, id: window::Id) -> Element<'_, Message> { shell::windows::view(self, id) }

    pub fn title(&self, id: window::Id) -> String { shell::windows::title(self, id) }

    pub fn theme(&self) -> Theme { self.shell.theme.clone() }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            shell::subscription(self),
            sessions::subscription(self),
            chat::subscription(self),
            panels::agents::subscription(self),
            panels::subagents::subscription(self),
            decisions::subscription(self),
            settings::models::subscription(self),
            settings::peers::subscription(self),
            settings::updates::subscription(self),
            settings::projects::subscription(self),
            tools::subscription(self),
            sandbox::subscription(self),
            surfaces::subscription(self),
            usage::subscription(self),
        ])
    }
}

const NONE: Modifiers = Modifiers::empty();
const SHIFT: Modifiers = Modifiers::SHIFT;
const CTRL: Modifiers = Modifiers::CTRL;
const FOCUS_MODS: Modifiers = CTRL.union(Modifiers::ALT);

fn tile_menu(app: &mut App, axis: Option<pane_grid::Axis>) -> Task<Message> {
    let Some(pane) = app.shell.tiles.focus else { return Task::none() };
    tiles::update(app, tiles::Msg::Menu(pane, axis))
}

fn tile_focus(app: &mut App, direction: pane_grid::Direction) -> Task<Message> {
    let Some(pane) = app.shell.tiles.focus.and_then(|pane| app.shell.tiles.grid.adjacent(pane, direction)) else { return Task::none() };
    tiles::update(app, tiles::Msg::Focus(pane))
}

pub const COMMANDS: &[Command] = &[
    Command::new("session.new", "New session", "Commands", |app, _| shell::sidebar::new_session(app)).slash("new", "Start a new session").keys(&[(C('n'), PRIMARY)]),
    Command::new("panel.toggle", "Toggle dock", "Commands", |app, _| tiles::update(app, tiles::Msg::ToggleDock)).keys(&[(C('b'), PRIMARY)]),
    Command::new("tile.close", "Close active tile", "Commands", |app, _| {
        let Some(pane) = app.shell.tiles.focus.filter(|&pane| app.shell.tiles.can_close(pane)) else { return Task::none() };
        let Some(stack) = app.shell.tiles.grid.get(pane) else { return Task::none() };
        let active = stack.active;
        tiles::update(app, tiles::Msg::Close(pane, active))
    }),
    Command::new("tile.split.right", "Split pane right", "Commands", |app, _| tile_menu(app, Some(pane_grid::Axis::Vertical))),
    Command::new("tile.split.down", "Split pane down", "Commands", |app, _| tile_menu(app, Some(pane_grid::Axis::Horizontal))),
    Command::new("tile.add", "Add tile", "Commands", |app, _| tile_menu(app, None)),
    Command::new("tile.maximize", "Maximize or restore pane", "Commands", |app, _| {
        let Some(pane) = app.shell.tiles.focus else { return Task::none() };
        tiles::update(app, tiles::Msg::Maximize(pane))
    }),
    Command::new("tile.focus.left", "Focus pane to the left", "Commands", |app, _| tile_focus(app, pane_grid::Direction::Left)).keys(&[(N(Named::ArrowLeft), FOCUS_MODS)]),
    Command::new("tile.focus.right", "Focus pane to the right", "Commands", |app, _| tile_focus(app, pane_grid::Direction::Right)).keys(&[(N(Named::ArrowRight), FOCUS_MODS)]),
    Command::new("tile.focus.up", "Focus pane above", "Commands", |app, _| tile_focus(app, pane_grid::Direction::Up)).keys(&[(N(Named::ArrowUp), FOCUS_MODS)]),
    Command::new("tile.focus.down", "Focus pane below", "Commands", |app, _| tile_focus(app, pane_grid::Direction::Down)).keys(&[(N(Named::ArrowDown), FOCUS_MODS)]),
    Command::new("layout.reset", "Reset layout", "Commands", |app, _| tiles::update(app, tiles::Msg::Reset)),
    Command::new("layout.arrange.toggle", "", "Commands", |app, _| tiles::update(app, tiles::Msg::ToggleArrange))
        .each(|app| vec![(String::new(), (if app.shell.arranging_tiles { "Finish arranging tiles" } else { "Arrange tiles" }).to_owned())]),
    Command::new("tile.arrange.", "", "Arrange tiles", tiles::arrange_command).each(tiles::arrange_commands),
    Command::new("layout.lock.toggle", "", "Commands", |app, _| tiles::update(app, tiles::Msg::ToggleLock))
        .keys(&[(C('l'), PRIMARY.union(SHIFT))])
        .each(|app| vec![(String::new(), (if app.shell.layout_locked { "Unlock tile layout" } else { "Lock tile layout" }).to_owned())]),
    Command::new("panel.agents", "Open Agents tab", "Commands", |app, _| shell::open_tab(app, "agents")).keys(&[(C('a'), Modifiers::ALT)]),
    Command::new("project.tabs.toggle", "", "Commands", |app, _| shell::workspace::toggle_tabs(app))
    .each(|app| vec![(String::new(), (if app.shell.workspace.project_tabs { "Hide project tabs" } else { "Show project tabs" }).to_owned())]),
    Command::new("palette.toggle", "Command palette", "Commands", |app, _| shell::update(app, shell::Msg::Palette(shell::palette::Message::Toggle))).keys(&[(C('k'), PRIMARY)]),
    Command::new("panel.catalog", "Open panel chooser", "Commands", |app, _| tiles::open_catalog(app))
        .keys(&[(C('p'), PRIMARY.union(SHIFT))]),
    Command::new(tiles::REVEAL_COMMAND, "", "Panels", tiles::reveal).hidden(),
    Command::new(shell::TAB_COMMAND, "", "Commands", shell::open_tab)
        .each(|app| tiles::kinds(app).filter(|(id, ..)| id.as_ref() != "agents").map(|(id, title, ..)| (id.into_owned(), format!("Open {title} tab"))).collect()),
    Command::new("theme.", "", "Theme", |app, theme| {
        if !crate::kit::theme::theme_choices().iter().any(|(key, _)| key == theme) {
            return unknown(app, "theme.", theme);
        }
        shell::update(app, shell::Msg::SetTheme(omgui_settings::app::ThemeRef(theme.to_owned())))
    })
    .each(|_| crate::kit::theme::theme_choices().into_iter().map(|(key, name)| (key, format!("Theme: {name}"))).collect()),
    Command::new("appearance.open", "Appearance settings", "Commands", |app, _| settings::appearance::open(app)),
    Command::new("appearance.export", "Export resolved theme", "Theme", |app, _| settings::appearance::update(app, settings::appearance::Msg::Export)),
    Command::new("appearance.text.bigger", "Bigger text", "Commands", |app, _| settings::appearance::step_text(app, 0.1)).keys(&[(C('='), PRIMARY)]),
    Command::new("appearance.text.smaller", "Smaller text", "Commands", |app, _| settings::appearance::step_text(app, -0.1)).keys(&[(C('-'), PRIMARY)]),
    Command::new("appearance.text.reset", "Reset text size", "Commands", |app, _| settings::appearance::reset_text(app)).keys(&[(C('0'), PRIMARY)]),
    Command::new("session.next", "Next session", "Commands", |app, _| shell::sidebar::step(app, true)).keys(&[(N(Named::Tab), CTRL)]),
    Command::new("session.previous", "Previous session", "Commands", |app, _| shell::sidebar::step(app, false)).keys(&[(N(Named::Tab), CTRL.union(SHIFT))]),
    Command::new("project.tab.next", "Next project tab", "Commands", |app, _| shell::workspace::step_project_tab(app, true)).keys(&[(N(Named::PageDown), PRIMARY)]),
    Command::new("project.tab.previous", "Previous project tab", "Commands", |app, _| shell::workspace::step_project_tab(app, false)).keys(&[(N(Named::PageUp), PRIMARY)]),
    Command::new("sidebar.search", "Search sessions", "Commands", |app, _| shell::sidebar::focus_search(app)).keys(&[(C('f'), PRIMARY.union(SHIFT))]),
    Command::new("focus.next", "Focus the next field", "Commands", |_, _| operation::focus_next()).keys(&[(N(Named::Tab), NONE)]),
    Command::new("focus.previous", "Focus the previous field", "Commands", |_, _| operation::focus_previous()).keys(&[(N(Named::Tab), SHIFT)]),
    Command::new("keymap.show", "Keyboard shortcuts", "Commands", |app, _| shell::update(app, shell::Msg::Palette(shell::palette::Message::OpenShortcuts))).keys(&[(C('/'), PRIMARY)]),
    Command::new("sidebar.tools", "Show tools", "Commands", |app, _| tools::open(app)),
    Command::new("sidebar.peers", "Show peers", "Commands", |app, _| settings::peers::open(app)),
    Command::new("session.goto.", "", "Sessions", |app, n| match n.parse::<usize>() {
        Ok(index) => match shell::sidebar::order(app).get(index.wrapping_sub(1)).cloned() {
            Some(session) => shell::sidebar::open_session(app, session),
            None => {
                app.notify(format!("There is no session {n} in the sidebar"));
                Task::none()
            }
        },
        Err(_) => unknown(app, "session.goto.", n),
    })
    .each(|app| {
        let title = |id: &str| app.sessions.summary(id).map_or(id.to_owned(), |s| s.title.clone());
        shell::sidebar::order(app).iter().enumerate().map(|(i, id)| ((i + 1).to_string(), format!("Go to session: {}", title(id)))).collect()
    }),
    Command::new("sidebar.pin", "", "Session", |app, _| match app.sessions.active.clone() {
        Some(id) => shell::sidebar::update(app, shell::sidebar::Msg::TogglePin(id.to_string())),
        None => {
            app.notify("Open a session to pin it");
            Task::none()
        }
    })
    .each(|app| {
        let pinned = app.sessions.active.as_ref().map(|id| app.shell.sidebar.pins.contains(id.as_str()));
        pinned.map(|pinned| (String::new(), (if pinned { "Unpin session" } else { "Pin session" }).to_owned())).into_iter().collect()
    }),
    Command::new("panel.tab.", "", "Commands", |app, n| match n.parse::<usize>() {
        Ok(index) => match app.shell.tiles.dock_tabs().get(index.wrapping_sub(1)).cloned() {
            Some(tab) => shell::open_tab(app, &tab),
            None => {
                app.notify(format!("There is no dock tab {n}"));
                Task::none()
            }
        },
        Err(_) => unknown(app, "panel.tab.", n),
    })
    .hidden(),
];

#[cfg(test)]
pub(crate) mod tests;
