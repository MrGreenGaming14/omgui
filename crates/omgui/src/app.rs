use crate::decisions::StateAccess as _;
use crate::sessions::StateAccess as _;
use crate::settings::harness::StateAccess as _;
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

/// A feature's own message: carried by [`Message::Feature`] and routed back to that feature's `update`.
pub trait FeatureMsg: Clone + std::fmt::Debug + Send + Sync + 'static {
    fn update(self, app: &mut App) -> Task<Message>;
}

type Payload = std::sync::Arc<dyn std::any::Any + Send + Sync>;

/// A [`FeatureMsg`] with its type erased, so `Message` needs no variant per feature.
#[derive(Clone)]
pub struct Routed {
    payload: Payload,
    route: fn(Payload, &mut App) -> Task<Message>,
    debug: fn(&Payload, &mut std::fmt::Formatter<'_>) -> std::fmt::Result,
}

impl Routed {
    fn new<M: FeatureMsg>(msg: M) -> Self {
        fn route<M: FeatureMsg>(payload: Payload, app: &mut App) -> Task<Message> {
            let msg = payload.downcast::<M>().unwrap_or_else(|_| unreachable!("a Routed payload keeps the type it was made with"));
            std::sync::Arc::try_unwrap(msg).unwrap_or_else(|shared| (*shared).clone()).update(app)
        }
        fn debug<M: FeatureMsg>(payload: &Payload, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            payload.downcast_ref::<M>().map_or(Ok(()), |msg| msg.fmt(f))
        }
        Self { payload: std::sync::Arc::new(msg), route: route::<M>, debug: debug::<M> }
    }
}

impl std::fmt::Debug for Routed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { (self.debug)(&self.payload, f) }
}

#[derive(Clone, Debug)]
pub enum Message {
    Shell(shell::Msg),
    Feature(Routed),
    Key(keyboard::Event),
    Window(window::Id, window::Event),
    Tick,
    Run(String),
    Notice(String),
}

impl<M: FeatureMsg> From<M> for Message {
    fn from(msg: M) -> Self { Self::Feature(Routed::new(msg)) }
}

impl Message {
    /// The feature message inside, when it is an `M`.
    pub fn feature<M: FeatureMsg>(&self) -> Option<&M> {
        match self {
            Self::Feature(routed) => routed.payload.downcast_ref(),
            _ => None,
        }
    }

    /// The feature message inside when it is an `M`; otherwise the message itself.
    pub fn into_feature<M: FeatureMsg>(self) -> Result<M, Self> {
        match self {
            Self::Feature(Routed { payload, route, debug }) => match payload.downcast::<M>() {
                Ok(msg) => Ok(std::sync::Arc::try_unwrap(msg).unwrap_or_else(|shared| (*shared).clone())),
                Err(payload) => Err(Self::Feature(Routed { payload, route, debug })),
            },
            other => Err(other),
        }
    }
}

pub struct App {
    pub services: Services,
    pub shell: Shell,
    pub config_stamp: Option<omgui_settings::app::Stamp>,
    /// Each feature's state, by type; features reach theirs through their `StateAccess` trait.
    states: std::collections::HashMap<std::any::TypeId, Box<dyn std::any::Any>>,
}

impl App {
    /// The state a feature registered with [`App::insert_state`].
    pub fn state<T: 'static>(&self) -> &T {
        self.states.get(&std::any::TypeId::of::<T>()).and_then(|s| s.downcast_ref()).unwrap_or_else(|| missing::<T>())
    }

    pub fn state_mut<T: 'static>(&mut self) -> &mut T {
        self.states.get_mut(&std::any::TypeId::of::<T>()).and_then(|s| s.downcast_mut()).unwrap_or_else(|| missing::<T>())
    }

    pub fn insert_state<T: 'static>(&mut self, state: T) { self.states.insert(std::any::TypeId::of::<T>(), Box::new(state)); }

    /// A feature's state together with the services, borrowed at once.
    pub fn state_with_services<T: 'static>(&mut self) -> (&mut T, &Services) {
        let state = self.states.get_mut(&std::any::TypeId::of::<T>()).and_then(|s| s.downcast_mut()).unwrap_or_else(|| missing::<T>());
        (state, &self.services)
    }

    /// Two different features' states, borrowed mutably at once.
    pub fn states_mut<A: 'static, B: 'static>(&mut self) -> (&mut A, &mut B) {
        let [a, b] = self.states.get_disjoint_mut([&std::any::TypeId::of::<A>(), &std::any::TypeId::of::<B>()]);
        (a.and_then(|s| s.downcast_mut()).unwrap_or_else(|| missing::<A>()), b.and_then(|s| s.downcast_mut()).unwrap_or_else(|| missing::<B>()))
    }
}

fn missing<T>() -> ! { panic!("{} was never registered with App::insert_state", std::any::type_name::<T>()) }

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
    app.harness_mut().access = config.harness.approval_modes;
    app.decisions_mut().policy = config.unattended;
    profiles::configured(app, &config.profile);
    chat::set_line_length(app, config.chat_line_length);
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
        let config_stamp = services.config.stamp();
        let (saved, config_error) = match services.config.load() {
            Ok(config) => (config, None),
            Err(error) => (Default::default(), Some(error)),
        };
        let themes = services.dirs.data.join("themes");
        let mut theme_notices = crate::kit::theme::scan_themes(&themes);
        let active = saved.active_project.clone().filter(|active| active.cwd.is_dir());
        let (project, cwd) = active.map_or_else(|| (None, services.workspace.clone()), |active| (Some(active.name), active.cwd));
        let (profiles, profile_notice) = profiles::State::load(&services.dirs.data, &saved);
        let (mut shell, setup) = Shell::new(&saved);
        shell.themes_stamp = crate::kit::theme::themes_stamp(&themes);
        (shell.workspace.project, shell.workspace.cwd) = (project, cwd);
        let harness = settings::harness::State::new(services.harnesses.default_id());
        let mut app = Self { services, shell, config_stamp, states: Default::default() };
        app.insert_state(profiles);
        app.insert_state(settings::profiles::State::default());
        app.insert_state(settings::buttons::State::default());
        app.insert_state(script::State::default());
        app.insert_state(sessions::State::default());
        app.insert_state(chat::State::default());
        app.insert_state(panels::agents::State::default());
        app.insert_state(panels::subagents::State::default());
        app.insert_state(panels::tree::State::default());
        app.insert_state(decisions::State::default());
        app.insert_state(harness);
        app.insert_state(settings::models::State::default());
        app.insert_state(settings::agents::State::default());
        app.insert_state(settings::workflows::State::default());
        app.insert_state(settings::projects::State::default());
        app.insert_state(settings::peers::State::default());
        app.insert_state(settings::updates::State::default());
        app.insert_state(tools::State::default());
        app.insert_state(sandbox::State::default());
        app.insert_state(surfaces::State::default());
        app.insert_state(terminal::State::default());
        app.insert_state(panels::files::State::default());
        app.insert_state(crate::editor::State::default());
        app.insert_state(panels::diff::State::default());
        app.insert_state(usage::State::default());
        app.insert_state(settings::appearance::State::default());
        app.harness_mut().access = saved.harness.approval_modes;
        app.decisions_mut().policy = saved.unattended;
        chat::set_line_length(&mut app, saved.chat_line_length);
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
            Message::Feature(Routed { payload, route, .. }) => route(payload, self),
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
    Command::new("session.new", "New session", "Commands", |app, _| sessions::start(app, None)).slash("new", "Start a new session").keys(&[(C('n'), PRIMARY)]),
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
    Command::new("layout.lock.toggle", "", "Commands", |app, _| tiles::update(app, tiles::Msg::ToggleLock))
        .keys(&[(C('l'), PRIMARY.union(SHIFT))])
        .each(|app| vec![(String::new(), (if app.shell.layout_locked { "Unlock tile layout" } else { "Lock tile layout" }).to_owned())]),
    Command::new("panel.agents", "Open Agents tab", "Commands", |app, _| shell::open_tab(app, "agents")).keys(&[(C('a'), Modifiers::ALT)]),
    Command::new("project.tabs.toggle", "", "Commands", |app, _| shell::workspace::toggle_tabs(app))
    .each(|app| vec![(String::new(), (if app.shell.workspace.project_tabs { "Hide project tabs" } else { "Show project tabs" }).to_owned())]),
    Command::new("palette.toggle", "Command palette", "Commands", |app, _| shell::update(app, shell::Msg::Palette(shell::palette::Message::Toggle))).keys(&[(C('k'), PRIMARY)]),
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
        let title = |id: &str| app.sessions().summary(id).map_or(id.to_owned(), |s| s.title.clone());
        shell::sidebar::order(app).iter().enumerate().map(|(i, id)| ((i + 1).to_string(), format!("Go to session: {}", title(id)))).collect()
    }),
    Command::new("sidebar.pin", "", "Session", |app, _| match app.sessions().active.clone() {
        Some(id) => shell::sidebar::update(app, shell::sidebar::Msg::TogglePin(id.to_string())),
        None => {
            app.notify("Open a session to pin it");
            Task::none()
        }
    })
    .each(|app| {
        let pinned = app.sessions().active.as_ref().map(|id| app.shell.sidebar.pins.contains(id.as_str()));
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
