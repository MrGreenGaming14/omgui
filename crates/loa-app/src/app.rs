//! The application: one state tree, one message enum, the async helper and the app's own commands.

use std::path::PathBuf;

use iced::keyboard::key::Named;
use iced::keyboard::{self, Modifiers};
use iced::widget::operation;
use iced::{Element, Subscription, Task, Theme, window};
use loa_core::SessionMode;
use loa_util::error::Result;

use crate::commands::Command;
use crate::services::Services;
use crate::shell::palette::{ChordKey::{Char as C, Named as N}, PRIMARY};
use crate::shell::{self, Shell};
use crate::{chat, decisions, panels, sandbox, sessions, settings, surfaces, terminal, tools, usage};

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
    Tools(tools::Msg),
    Sandbox(sandbox::Msg),
    Surfaces(surfaces::Msg),
    Terminal(terminal::Msg),
    Files(panels::files::Msg),
    Diff(panels::diff::Msg),
    Usage(usage::Msg),
    /// A key press no widget captured.
    Key(keyboard::Event),
    Window(window::Id, window::Event),
    /// Redraw while a turn runs.
    Tick,
    /// Run a command by id, with its argument after a trailing `.`.
    Run(String),
    /// A failure to show under the center.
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
    pub tools: tools::State,
    pub sandbox: sandbox::State,
    pub surfaces: surfaces::State,
    pub terminal: terminal::State,
    pub files: panels::files::State,
    pub diff: panels::diff::State,
    pub usage: usage::State,
    /// The `config.toml` stamp the app's copies of saved settings (look, pins, access, unattended policy) match.
    pub config_stamp: Option<loa_settings::app::Stamp>,
}

/// Runs `fut` off the UI thread; its value becomes `ok(value)`, its error `err(error)` ([`notice`] shows it).
pub fn task<T: Send + 'static, E: Send + 'static>(fut: impl Future<Output = Result<T, E>> + Send + 'static, ok: impl Fn(T) -> Message + Send + 'static, err: impl Fn(E) -> Message + Send + 'static) -> Task<Message> {
    Task::perform(fut, move |result| result.map_or_else(&err, &ok))
}

pub fn notice(error: loa_util::error::Error) -> Message { Message::Notice(error.msg) }

/// Re-applies `config.toml` to the app's copies of saved settings when it changed since the app last read or wrote it.
pub fn sync_config(app: &mut App) {
    let stamp = app.services.config.stamp();
    if stamp == app.config_stamp { return }
    app.config_stamp = stamp;
    let Some(config) = app.read_config("settings") else { return };
    app.shell.apply(&config);
    shell::sidebar::reorder(app);
    app.harness.access = config.harness.approval_mode;
    app.decisions.policy = config.unattended;
}

impl App {
    /// Boots the daemon: the app on this machine's services, with its main window open.
    pub fn boot() -> (Self, Task<Message>) {
        let (services, warnings) = Services::load().unwrap_or_else(|error| panic!("{error}"));
        let (mut app, task) = Self::build(services);
        if !warnings.is_empty() {
            app.notify(warnings.join("; "));
        }
        let open = shell::windows::open_main(&mut app);
        (app, Task::batch([open, task]))
    }

    /// The app over `services`: the saved project, access and look, every feature booted in order.
    pub fn build(services: Services) -> (Self, Task<Message>) {
        let saved = services.config.load().unwrap_or_default();
        let active = saved.active_project.clone().filter(|active| active.cwd.is_dir());
        let (project, cwd) = active.map_or_else(|| (None, services.workspace.clone()), |active| (Some(active.name), active.cwd));
        let (mut shell, setup) = Shell::new(&saved);
        (shell.workspace.project, shell.workspace.cwd) = (project, cwd);
        let harness = settings::harness::State::new(services.harnesses.default_id(), saved.harness.approval_mode.clone());
        let mut app = Self {
            services,
            shell,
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
            config_stamp: None,
        };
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
            shell::boot(&mut app),
        ];
        sync_config(&mut app); // the saved copies below the shell; a file that doesn't read shows a notice
        (app, Task::batch(boots.into_iter().chain([setup])))
    }

    /// Shows a one line notice under the center content.
    pub fn notify(&mut self, text: impl Into<String>) { self.shell.notice = Some(text.into()) }

    /// The value of `result`; on failure a `{what}: {error}` notice and `None`.
    pub fn report<T>(&mut self, what: &str, result: Result<T, impl std::fmt::Display>) -> Option<T> {
        result.inspect_err(|error| self.notify(format!("{what}: {error}"))).ok()
    }

    /// The central config; on failure a `Can't read the {what}` notice.
    pub fn read_config(&mut self, what: &str) -> Option<loa_settings::app::Config> {
        let read = self.services.config.load();
        self.report(&format!("Can't read the {what}"), read)
    }

    /// Edits the central config; on failure a `Can't save the {what}` notice. Outside edits since the last read reach the app too.
    pub fn edit_config<R>(&mut self, what: &str, change: impl FnOnce(&mut loa_settings::app::Config) -> R) -> Option<R> {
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
            Message::Tools(msg) => tools::update(self, msg),
            Message::Sandbox(msg) => sandbox::update(self, msg),
            Message::Surfaces(msg) => surfaces::update(self, msg),
            Message::Terminal(msg) => terminal::update(self, msg),
            Message::Files(msg) => panels::files::update(self, msg),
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
            settings::harness::subscription(self),
            settings::models::subscription(self),
            settings::peers::subscription(self),
            settings::updates::subscription(self),
            settings::projects::subscription(self),
            tools::subscription(self),
            sandbox::subscription(self),
            surfaces::subscription(self),
            terminal::subscription(self),
            usage::subscription(self),
        ])
    }

    /// The folder new sessions, files and terminals work in.
    pub fn cwd(&self) -> &PathBuf { &self.shell.workspace.cwd }
}

/// `Unknown command {prefix}{arg}`.
pub fn unknown(app: &mut App, prefix: &str, arg: &str) -> Task<Message> {
    app.notify(format!("Unknown command {prefix}{arg}"));
    Task::none()
}

const NONE: Modifiers = Modifiers::empty();
const SHIFT: Modifiers = Modifiers::SHIFT;
const CTRL: Modifiers = Modifiers::CTRL;

/// The app's own commands, in palette order.
pub const COMMANDS: &[Command] = &[
    Command::new("session.new", "New session", "Commands", |app, _| sessions::start(app, None)).slash("new", "Start a new session").keys(&[(C('n'), PRIMARY)]),
    Command::new("panel.toggle", "Toggle right panel", "Commands", |app, _| {
        app.shell.set_panel_open(!app.shell.panel_open);
        Task::none()
    })
    .keys(&[(C('b'), PRIMARY)]),
    Command::new("panel.agents", "Open Agents tab", "Commands", |app, _| shell::open_tab(app, "agents")).keys(&[(C('a'), Modifiers::ALT)]),
    Command::new("session.interrupt", "Interrupt session", "Commands", |app, _| chat::composer::stop(app)).keys(&[(N(Named::Escape), NONE)]),
    Command::new("project.tabs.toggle", "", "Commands", |app, _| {
        let enabled = !app.shell.project_tabs;
        app.shell.project_tabs = enabled;
        app.edit_config("settings", |config| config.project_tabs = enabled);
        Task::none()
    })
    .each(|app| vec![(String::new(), (if app.shell.project_tabs { "Hide project tabs" } else { "Show project tabs" }).to_owned())]),
    Command::new("palette.toggle", "Command palette", "Commands", |app, _| shell::update(app, shell::Msg::Palette(shell::palette::Message::Toggle))).keys(&[(C('k'), PRIMARY)]),
    Command::new(shell::TAB_COMMAND, "", "Commands", shell::open_tab)
        .each(|app| shell::all_tabs(app).into_iter().filter(|tab| tab.id != "agents").map(|tab| (tab.id.clone(), format!("Open {} tab", tab.title))).collect()),
    Command::new("theme.", "", "Theme", |app, theme| {
        if !crate::kit::theme::THEMES.iter().any(|(key, ..)| *key == theme) {
            return unknown(app, "theme.", theme);
        }
        shell::update(app, shell::Msg::SetTheme(loa_settings::app::ThemeRef(theme.to_owned())))
    })
    .each(|_| crate::kit::theme::THEMES.iter().map(|(key, label, _)| ((*key).to_owned(), format!("Theme: {label}"))).collect()),
    Command::new("session.next", "Next session", "Commands", |app, _| shell::sidebar::step(app, true)).keys(&[(N(Named::Tab), CTRL)]),
    Command::new("session.previous", "Previous session", "Commands", |app, _| shell::sidebar::step(app, false)).keys(&[(N(Named::Tab), CTRL.union(SHIFT))]),
    Command::new("project.tab.next", "Next project tab", "Commands", |app, _| shell::workspace::step_project_tab(app, true)).keys(&[(N(Named::PageDown), PRIMARY)]),
    Command::new("project.tab.previous", "Previous project tab", "Commands", |app, _| shell::workspace::step_project_tab(app, false)).keys(&[(N(Named::PageUp), PRIMARY)]),
    Command::new("composer.focus", "Focus the composer", "Commands", |app, _| {
        app.shell.screen = None;
        if app.sessions.active.is_none() {
            app.notify("Start or open a session to type a prompt");
            return Task::none();
        }
        operation::focus(chat::composer::EDITOR_ID)
    })
    .keys(&[(C('l'), PRIMARY)]),
    Command::new("sidebar.search", "Search sessions", "Commands", |_, _| operation::focus(shell::sidebar::SEARCH_ID)).keys(&[(C('f'), PRIMARY.union(SHIFT))]),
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
    Command::new("composer.mode.", "", "Composer", |app, mode| match SessionMode::parse(mode) {
        Some(mode) => sessions::plan::pick_mode(app, mode),
        None => unknown(app, "composer.mode.", mode),
    })
    .each(|app| match app.sessions.active {
        Some(_) => SessionMode::ALL.iter().map(|mode| (mode.as_str().to_owned(), format!("Mode: {}", mode.as_str()))).collect(),
        None => Vec::new(),
    }),
    Command::new("composer.effort.", "", "Composer", |app, effort| {
        if !settings::models::efforts(app).iter().any(|each| each == effort) {
            return unknown(app, "composer.effort.", effort);
        }
        settings::models::pick_effort(app, effort)
    })
    .each(|app| match app.sessions.active {
        Some(_) => settings::models::efforts(app).into_iter().map(|effort| (effort.clone(), format!("Effort: {effort}"))).collect(),
        None => Vec::new(),
    }),
    Command::new("composer.model.", "", "Composer", |app, index| match index.parse::<usize>() {
        Ok(i) if i < settings::models::models(app).len() => settings::models::pick_model(app, i),
        _ => unknown(app, "composer.model.", index),
    })
    .each(|app| match app.sessions.active {
        Some(_) => settings::models::models(app).into_iter().enumerate().map(|(i, model)| (i.to_string(), format!("Model: {model}"))).collect(),
        None => Vec::new(),
    }),
    Command::new("panel.tab.", "", "Commands", |app, n| match n.parse::<usize>() {
        Ok(index) => match app.shell.tabs.get(index.wrapping_sub(1)).map(|tab| tab.id.clone()) {
            Some(tab) => shell::open_tab(app, &tab),
            None => {
                app.notify(format!("There is no panel tab {n}"));
                Task::none()
            }
        },
        Err(_) => unknown(app, "panel.tab.", n),
    })
    .hidden(),
];

#[cfg(test)]
pub(crate) mod tests;
