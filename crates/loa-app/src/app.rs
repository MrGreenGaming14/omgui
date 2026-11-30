//! The application: the shell frame, the chat, composer and decision cards of the active session,
//! the palette, the built-in panel tabs and the areas.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iced::keyboard::{self, key};
use iced::widget::{button, column, container, mouse_area, opaque, row, rule, scrollable, space, stack, text};
use iced::{Alignment, Element, Fill, Font, Padding, Subscription, Task, Theme};
use loa_bus::SessionId;
use loa_core::NodeId;
use loa_harness::omp::OneShot;
use loa_harness::omp::account::OmpLaunch;
use loa_models::service::Backend;
use loa_projects::Summarizers;
use loa_session::library::Library;
use loa_settings::models::login::UrlOpener;
use loa_util::time::{ago, now_ms};

use crate::area::{Area, Backends, Ctx, PanelTab, Request};
use crate::areas::{self, Areas};
use crate::kit::icons::Icon;
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, pad_x, sp, width};
use crate::kit::widgets::label;
use crate::panel::{diff, files};
use crate::runtime::harnesses::Harnesses;
use crate::runtime::lifecycle::Command;
use crate::runtime::{Runtime, RuntimeParts};
use crate::services::{Services, harness, open_library};
use crate::session::composer::{self, Intent as ComposerIntent};
use crate::session::transcript::{self as chat, Intent as ChatIntent};
use crate::shell::{self, Intent as ShellIntent, SessionSummary, SidebarIntent as Nav, palette};
use crate::terminal;

mod keys;
pub(crate) mod lifecycle;
mod media;
pub(crate) mod usage;
pub(crate) mod windows;
pub(crate) mod workspace;

#[cfg(test)]
mod tests;

use lifecycle::{After, SessionController};
use windows::{ConfigsTab, Overlay, SettingsTab, WindowMessage, Windows};
use workspace::Workspace;

/// How often the sidebar's usage meter re-reads usage.
const USAGE_REFRESH: Duration = Duration::from_secs(300);
/// How often running sessions redraw, so elapsed times advance.
const TICK: Duration = Duration::from_secs(1);
/// How many recent sessions the start screen lists.
const RECENTS: usize = 4;

/// What [`App::build`] starts from besides the services: the runtime's parts and the backends
/// areas build on. [`App::new`] makes them from this machine; tests pass offline ones.
pub struct AppParts {
    pub runtime: RuntimeParts,
    pub models: loa_models::service::Parts,
    pub summarizer: Summarizers,
    /// Home directory: native sessions, omp's rules and config.
    pub home: PathBuf,
    pub opener: Arc<dyn UrlOpener>,
    /// The omp executable `omp usage` runs.
    pub omp: PathBuf,
}

/// The runtime over `library` and `harnesses`: on the project selected last run while its folder
/// still exists, else on no project in the workspace, and on the saved approval mode.
pub(crate) fn runtime_parts(services: &Services, library: Arc<Library>, harnesses: Harnesses) -> RuntimeParts {
    let saved = services.storage.config.load().unwrap_or_default();
    let (project, cwd) = match saved.active_project.filter(|active| active.cwd.is_dir()) {
        Some(active) => (Some(active.name), active.cwd),
        None => (None, services.workspace.clone()),
    };
    RuntimeParts { library, harnesses, node: services.node.key.clone(), cwd, project, access: saved.harness.approval_mode }
}

/// The parts of the app on this machine: every harness of the table on the executables
/// `[harness] executables` sets, and the backends composed from them.
pub(crate) fn machine_parts(services: &Services, library: Arc<Library>) -> AppParts {
    let (node, omp_dir) = (&services.node.key, &services.storage.dirs.omp);
    let mut harnesses = harness::detect(node, omp_dir);
    if let Ok(config) = services.storage.config.load() {
        harness::set_executables(&mut harnesses, &config.harness.executables, node, omp_dir);
    }
    let runtime = runtime_parts(services, library, harnesses);
    let executable = |id: &str| runtime.harnesses.get(id).and_then(|harness| harness.executable.clone());
    let launch = OmpLaunch { executable: executable(runtime.harnesses.roles_id()).unwrap_or_else(|| OmpLaunch::default().executable), cwd: Some(runtime.cwd.clone()), env: Vec::new() };
    let models = crate::adapters::models::models_parts(launch, &runtime.harnesses);
    // Digests and summaries come from omp's `smol` role.
    let summarizer = crate::areas::sessions::small_model(OneShot::new(executable("omp").unwrap_or_else(|| PathBuf::from("omp")), services.storage.dirs.data.clone()));
    let home = loa_util::fs::home().unwrap_or_else(|| PathBuf::from("."));
    AppParts { runtime, models, summarizer, home, opener: Arc::new(loa_harness::account_support::SystemUrlOpener), omp: PathBuf::from("omp") }
}

#[derive(Clone)]
pub enum Message {
    Shell(shell::Message),
    Chat(chat::Message),
    Composer(composer::Message),
    Files(files::Message),
    Diff(diff::Message),
    Terminal(terminal::state::Message),
    Palette(palette::Message),
    RunCommand(String),
    Keyboard(keyboard::Event),
    /// Redraw while a turn runs.
    Tick,
    Session(lifecycle::Message),
    /// The working tree's changes against HEAD, already parsed off the UI thread.
    WorkingDiff(Option<Result<Vec<diff::FileDiff>, String>>),
    /// A message for one area ([`Message::area`]).
    Area(areas::Msg),
    Usage(usage::Message),
    Window(WindowMessage),
    /// The transcript in a detached session's window.
    DetachedChat(String, chat::Message),
    /// The folder dialog closed with this folder, or none when cancelled.
    FolderChosen(Result<Option<PathBuf>, String>),
    /// A recent session picked on the start screen.
    OpenRecent(String),
    /// Sessions read from disk at startup. `empty` lists sessions with no turns.
    Recents { summaries: Vec<SessionSummary>, problems: Vec<String>, empty: Vec<String> },
    /// The clipboard image a paste asked for, saved to disk, or none.
    ImagePasted(Result<Option<media::Pasted>, String>),
    /// A file was dropped on a window.
    FileDropped(PathBuf),
}

impl Message {
    /// `message` for the area that handles its type.
    pub fn area(message: impl Into<areas::Msg>) -> Self { Message::Area(message.into()) }
}

pub struct App {
    pub(crate) ctx: Ctx,
    pub(crate) areas: Areas,
    pub(crate) sessions: SessionController,
    pub(crate) workspace: Workspace,
    pub(crate) palette: palette::State,
    pub(crate) files: files::State,
    diff: diff::State,
    pub(crate) terminal: terminal::state::State,
    usage: usage::State,
    pub(crate) windows: Windows,
}

impl App {
    /// Boots the daemon: the app on this machine's services, with its main window open.
    pub fn boot() -> (Self, Task<Message>) {
        let (mut app, task) = Self::new();
        let open = app.open_main();
        let catalog = app.areas.get::<areas::models::State>().read_catalog().map(Message::area);
        (app, Task::batch([open, task, catalog]))
    }

    /// The app on this machine's services.
    pub fn new() -> (Self, Task<Message>) {
        let (services, warnings) = Services::load().unwrap_or_else(|error| panic!("{error}"));
        let library = open_library(&services.storage.dirs, &services.node).unwrap_or_else(|error| panic!("{error}"));
        let parts = machine_parts(&services, library);
        let (mut app, task) = Self::build(services, parts);
        if !warnings.is_empty() {
            app.ctx.notify(warnings.join("; "));
        }
        (app, task)
    }

    /// The app over `services` and `parts`: Recents from the session store, every area built.
    pub fn build(services: Services, parts: AppParts) -> (Self, Task<Message>) {
        let saved = services.storage.config.load().unwrap_or_default();
        let AppParts { runtime, models, summarizer, home, opener, omp } = parts;
        let mut runtime = Runtime::new(runtime);
        let (shell, setup) = shell::State::new(saved.appearance.clone());
        let theme = shell.theme();
        let mut composer = composer::State::new();
        runtime.sessions_mut().harness = runtime.harnesses().default_id();
        composer.set_harnesses(harness::options(runtime.harnesses()), runtime.sessions().harness.as_deref());
        let problems: Vec<_> = shell.theme_errors().iter().map(|e| format!("Theme: {e}")).collect();
        let metrics = terminal::canvas::Metrics::measure(Font::MONOSPACE, crate::kit::theme::text_size(TextRole::Label));
        let terminal = terminal::state::State::new(metrics, terminal::local::LocalShell::login_shell(runtime.cwd().to_path_buf()));
        let files = files::State::new(runtime.cwd().to_path_buf());
        let mut ctx = Ctx {
            services,
            runtime,
            backends: Backends { models: Backend::new(models), summarizer, home, opener },
            shell,
            composer,
            keymap: palette::Keymap::defaults(palette::Platform::current()),
            app_tools: Vec::new(),
            app_tools_rev: 0,
            node: loa_p2p::NodeSlot::default(),
            screen: None,
            notice: (!problems.is_empty()).then(|| problems.join("; ")),
            requests: Vec::new(),
            transitions: Vec::new(),
            successors: std::collections::HashMap::new(),
            slash: Vec::new(),
        };
        ctx.shell.set_project_tabs(saved.project_tabs);
        // The project selected last run, while its folder still exists, is the active one from the start.
        ctx.shell.set_active_project(saved.active_project.filter(|active| active.cwd.is_dir()).map(|active| active.name));
        ctx.shell.sidebar_mut().set_pins(saved.pinned);
        ctx.shell.sidebar_mut().set_pinned_projects(saved.pinned_projects);
        let library = Arc::clone(ctx.runtime.library());
        let (areas, area_tasks) = Areas::new(&mut ctx);
        ctx.slash = crate::area::slash_rows(keys::APP_COMMANDS).chain(areas.slash_rows()).collect();
        ctx.composer.set_commands(ctx.slash.clone());
        let mut app = Self {
            ctx,
            areas,
            sessions: SessionController::new(&theme),
            workspace: Workspace::default(),
            palette: palette::State::new(palette::Platform::current()),
            files,
            diff: diff::State::new(),
            terminal,
            usage: usage::State::new(omp),
            windows: Windows::default(),
        };
        let shown = app.tabs().into_iter().filter(|tab| tab.shown).collect();
        app.ctx.shell.set_tabs(shown);
        let cwd = app.ctx.runtime.cwd().to_path_buf();
        app.ctx.composer.set_workspace(Some(workspace::chip(&cwd)));
        app.remember(&cwd);
        app.refresh_commands();
        let settle = app.settle();
        let usage = app.usage.refresh().map(Message::Usage);
        let diff = app.working_diff();
        // The sidebar fills in once the sessions on disk have been read.
        let recents = Task::perform(
            async move {
                tokio::task::spawn_blocking(move || crate::runtime::session::recents(&library))
                    .await
                    .unwrap_or_else(|error| (Vec::new(), vec![format!("Can't read sessions: {error}")], Vec::new()))
            },
            |(summaries, problems, empty)| Message::Recents { summaries, problems, empty },
        );
        (app, Task::batch([setup.map(Message::Shell), area_tasks, diff, recents, settle, usage]))
    }

    /// Every panel tab: diff, files and terminal, then each area's.
    fn tabs(&self) -> Vec<PanelTab> {
        let own = [("diff", "Diff", Icon::GitCompare), ("files", "Files", Icon::Folder), ("terminal", "Terminal", Icon::Terminal)];
        own.into_iter().map(|(id, title, icon)| PanelTab::new(id, title, true).icon(icon)).chain(self.areas.panel_tabs()).collect()
    }

    /// Lists the panel tab `id` when it isn't; `false` when no such tab exists.
    fn list_tab(&mut self, id: &str) -> bool {
        if !self.ctx.shell.tabs().iter().any(|tab| tab.id == id) {
            let Some(tab) = self.tabs().into_iter().find(|tab| tab.id == id) else {
                self.ctx.notify(format!("There is no {id} tab"));
                return false;
            };
            self.ctx.shell.add_tab(tab);
        }
        true
    }

    /// Lists the panel tab `id` and shows it, scrolling the tab bar to it.
    fn open_tab(&mut self, id: &str) -> Task<Message> {
        if !self.list_tab(id) {
            return Task::none();
        }
        self.ctx.shell.show_tab(id);
        self.ctx.shell.reveal_active_tab()
    }

    /// Lists the panel tab `id` without taking an open panel from the tab the user reads.
    fn reveal_tab(&mut self, id: &str) -> Task<Message> {
        if !self.ctx.shell.panel_open() {
            return self.open_tab(id);
        }
        self.list_tab(id);
        Task::none()
    }

    /// The palette's commands: the app's, the keymap's reference rows, then each area's.
    fn refresh_commands(&mut self) {
        let mut commands: Vec<_> = keys::APP_COMMANDS.iter().flat_map(|spec| spec.palette(self, &self.ctx)).collect();
        commands.extend(self.reference_keys());
        commands.extend(self.areas.commands(&self.ctx));
        self.hint_commands(&mut commands);
        if self.palette.commands() != commands.as_slice() {
            self.palette.set_commands(commands);
        }
    }

    /// Runs a session lifecycle call with the context and the areas, then what it asked of the app.
    fn lifecycle(&mut self, call: impl FnOnce(&mut SessionController, &mut Ctx, &mut Areas) -> Task<Message>) -> Task<Message> {
        let task = call(&mut self.sessions, &mut self.ctx, &mut self.areas);
        self.after(task)
    }

    fn run(&mut self, command: Command) -> Task<Message> { self.lifecycle(|s, ctx, areas| s.run(ctx, areas, command)) }

    /// Does what the last lifecycle call asked of the app, then settles.
    fn after(&mut self, task: Task<Message>) -> Task<Message> {
        let mut tasks = vec![task];
        for after in std::mem::take(&mut self.sessions.after) {
            tasks.push(match after {
                After::Present(cwd) => self.follow(cwd),
                After::Diff => self.working_diff(),
                After::RefreshFiles => {
                    self.files.refresh();
                    Task::none()
                }
                After::TurnEnded => {
                    // A role switch due for the session goes before its queued prompts.
                    if let Some(id) = self.ctx.runtime.sessions().active_id().map(ToString::to_string)
                        && self.areas.get_mut::<areas::sessions::State>().hold(&id)
                    {
                        continue;
                    }
                    // A queued `/` command runs like a typed one.
                    let next = self.ctx.composer.turn_ended();
                    self.composer_intent(next)
                }
                After::Continue(folder, prompt) => {
                    let moved = folder.map_or_else(Task::none, |folder| self.set_folder(folder));
                    Task::batch([moved, self.run(Command::Start { prompt: Some(prompt) })])
                }
            });
        }
        tasks.push(self.settle());
        Task::batch(tasks)
    }

    /// Runs what areas asked for and delivers the session events they caused, until none are left.
    fn settle(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        loop {
            if !self.ctx.transitions.is_empty() {
                for transition in std::mem::take(&mut self.ctx.transitions) {
                    tasks.push(self.lifecycle(|s, ctx, areas| s.apply(ctx, areas, transition)));
                }
                continue;
            }
            if self.ctx.requests.is_empty() {
                break;
            }
            for request in std::mem::take(&mut self.ctx.requests) {
                tasks.push(match request {
                    Request::NewSession => self.run(Command::Start { prompt: None }),
                    Request::OpenSession(id) => self.run(Command::Open(SessionId::from(id))),
                    Request::DetachTranscript { key, title, dom } => self.detach_transcript(key, title, dom),
                    Request::Prompt(prompt) => self.lifecycle(|s, ctx, areas| s.send(ctx, areas, prompt)),
                    // A turn that started meanwhile releases the queue when it ends.
                    Request::ReleaseRoleQueue(id) if self.ctx.runtime.sessions().active().is_some_and(|session| session.id().as_str() == id && !session.is_busy()) => {
                        let next = self.ctx.composer.turn_ended();
                        self.composer_intent(next)
                    }
                    Request::ReleaseRoleQueue(_) => Task::none(),
                    Request::OpenTab(id) => self.open_tab(&id),
                    Request::RevealTab(id) => self.reveal_tab(&id),
                    Request::Spawn(spawn) => self.run(Command::Spawn(spawn)),
                    Request::ActivateProject { project, cwd } => self.activate_project(project, cwd),
                    Request::ForgetProject(project) => self.forget_project(&project),
                    Request::Forward(message) => self.update(*message),
                });
            }
        }
        Task::batch(tasks)
    }

    /// Runs palette command `id`: one of [`keys::APP_COMMANDS`], else the area command its prefix names.
    pub(crate) fn command(&mut self, id: &palette::CommandId) -> Task<Message> {
        let id = id.as_str();
        if let Some((spec, arg)) = crate::area::find_command(keys::APP_COMMANDS, id) {
            return (spec.run)(self, arg);
        }
        match self.areas.run(id, &mut self.ctx) {
            Some(task) => Task::batch([task, self.settle()]),
            None => {
                self.ctx.notify(format!("Unknown command {id}"));
                Task::none()
            }
        }
    }

    /// Runs a `/` command typed in the composer when it is the app's or an area's; `None` sends it to the harness.
    fn slash(&mut self, text: &str) -> Option<Task<Message>> {
        if let Some((spec, args)) = crate::area::find_slash(keys::APP_COMMANDS, text) {
            return Some((spec.run)(self, args));
        }
        let task = self.areas.slash(text, &mut self.ctx)?;
        Some(Task::batch([task, self.settle()]))
    }

    /// What the composer asks of the app.
    fn composer_intent(&mut self, intent: Option<ComposerIntent>) -> Task<Message> {
        let Some(intent) = intent else { return Task::none() };
        let area = |app: &mut Self, message: Message| app.update(message);
        match intent {
            ComposerIntent::Submit(prompt) => match self.slash(&prompt.text) {
                Some(task) => {
                    // Not a turn: the composer is ready again, and a message queued behind the command goes out now.
                    let next = self.ctx.composer.turn_ended();
                    Task::batch([task, self.composer_intent(next)])
                }
                None if self.ctx.runtime.sessions().active().is_none() => self.run(Command::Start { prompt: Some(prompt) }),
                None => self.lifecycle(|s, ctx, areas| s.send(ctx, areas, prompt)),
            },
            ComposerIntent::Stop => self.run(Command::Interrupt),
            ComposerIntent::HarnessChanged(id) => area(self, Message::area(areas::harness::Message::Pick(id))),
            ComposerIntent::ModelChanged(model) => area(self, Message::area(areas::models::Message::Model(model))),
            ComposerIntent::ModelAction(id) => area(self, Message::area(areas::models::Message::Action(id))),
            ComposerIntent::EffortChanged(effort) => area(self, Message::area(areas::models::Message::Effort(effort))),
            ComposerIntent::WorkflowPicked(role) => area(self, Message::area(areas::workflows::Message::Pick(role))),
            ComposerIntent::OpenRules => area(self, Message::area(areas::workflows::Message::Open)),
            ComposerIntent::ModeChanged(mode) => area(self, Message::area(areas::sessions::Message::Mode(mode))),
            ComposerIntent::AccessChanged(id) => self.lifecycle(|s, ctx, areas| s.set_access(ctx, areas, id)),
            ComposerIntent::FilesRequested { .. } => {
                self.files.refresh();
                self.ctx.composer.set_files(self.files.visible().map(|path| path.to_string_lossy().into_owned()).collect());
                Task::none()
            }
            ComposerIntent::OpenWorkspace => self.open_tab("files"),
            ComposerIntent::FolderPicked(path) => self.switch_folder(PathBuf::from(path)),
            ComposerIntent::BrowseFolders => self.browse(),
            ComposerIntent::PasteImage => self.paste_image(),
            ComposerIntent::ProjectPicked(project) => self.project_picked(project),
            ComposerIntent::QueueChanged(_) => Task::none(),
        }
    }

    /// What the frame asks of the app.
    fn shell_intent(&mut self, intent: ShellIntent) -> Task<Message> {
        let window = |app: &mut Self, message| app.window_update(message);
        let area = |app: &mut Self, message: Message| app.update(message);
        match intent {
            ShellIntent::Sidebar(nav) => match nav {
                Nav::NewSession => self.run(Command::Start { prompt: None }),
                Nav::OpenUsage => {
                    self.windows.overlay = Some(Overlay::Usage);
                    self.usage.refresh().map(Message::Usage)
                }
                Nav::OpenConfigs => window(self, WindowMessage::OpenConfigs(ConfigsTab::Models)),
                Nav::OpenSettings => window(self, WindowMessage::OpenSettings(SettingsTab::General)),
                Nav::OpenPeers => window(self, WindowMessage::OpenSettings(SettingsTab::Peers)),
                Nav::OpenTools => area(self, Message::area(areas::tools::Message::Open)),
                Nav::OpenUpdates => area(self, Message::area(areas::updater::Message::Open)),
                Nav::OpenSession(id) if areas::peers::is_remote(&id) => area(self, Message::area(areas::peers::Message::OpenRecent(id))),
                Nav::OpenSession(id) => self.run(Command::Open(SessionId::from(id))),
                Nav::DeleteSession(id) if areas::peers::is_remote(&id) => {
                    self.ctx.notify("A peer's session is deleted on its own node; revoke or let the grant end to hide it");
                    Task::none()
                }
                Nav::DeleteSession(id) => area(self, Message::area(areas::sessions::Message::Delete(id))),
                Nav::OpenProject(project) => area(self, Message::area(areas::projects::Message::Open(project))),
                Nav::NewProject => area(self, Message::area(areas::projects::Message::New)),
                Nav::NewSessionIn(project) => area(self, Message::area(areas::projects::Message::NewChatIn(project))),
                Nav::DeleteProject(project) => area(self, Message::area(areas::projects::Message::AskDelete(project))),
                Nav::MoveSession { id, project } => area(self, Message::area(areas::projects::Message::Move { session: id, project })),
                Nav::SetPinned { .. } => {
                    let pins = self.ctx.shell.sidebar().pins().clone();
                    self.ctx.edit_config("settings", |config| config.pinned = pins);
                    Task::none()
                }
                Nav::SetProjectPinned { .. } => {
                    let pins = self.ctx.shell.sidebar().pinned_projects().clone();
                    self.ctx.edit_config("settings", |config| config.pinned_projects = pins);
                    Task::none()
                }
            },
            ShellIntent::DetachTab(tab) => window(self, WindowMessage::Detach(tab)),
            ShellIntent::ShowDetached(tab) => window(self, WindowMessage::Show(tab)),
            ShellIntent::ReattachTab(tab) => window(self, WindowMessage::ReattachTab(tab)),
            ShellIntent::CloseProjectTab(project) => {
                self.close_project_tab(&project);
                Task::none()
            }
            ShellIntent::SetTheme(theme) => {
                self.theme_changed();
                self.ctx.edit_config("settings", |config| config.appearance.theme = theme);
                Task::none()
            }
            ShellIntent::ThemeChanged(_) => {
                self.theme_changed();
                Task::none()
            }
        }
    }

    /// The active tokens changed: views that cache looks rebuild them.
    fn theme_changed(&mut self) {
        let active = self.ctx.shell.theme();
        self.sessions.chat.set_theme(&active);
        self.sessions.chat.set_bottom_inset(width(LayoutRole::ComposerInset));
        self.sessions.set_detached_theme(&active);
        self.areas.get_mut::<areas::decisions::State>().set_theme(&active);
        self.areas.get_mut::<areas::sessions::State>().set_theme(&active);
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        // The sidebar and top bar follow a project page in the center.
        let projects = (self.ctx.screen() == Some(areas::projects::State::ID)).then(|| self.areas.get::<areas::projects::State>().shown().map(str::to_owned));
        self.ctx.shell.set_shown_project(projects.flatten());
        self.sessions.sync_access(&mut self.ctx);
        self.sync_project_tabs();
        task
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Shell(message) => {
                let (task, intent) = self.ctx.shell.update(message);
                if matches!(intent, Some(ShellIntent::Sidebar(Nav::NewSession | Nav::OpenSession(_) | Nav::OpenProject(_)))) {
                    self.windows.overlay = None;
                }
                let action = intent.map_or_else(Task::none, |intent| self.shell_intent(intent));
                Task::batch([task.map(Message::Shell), action])
            }
            Message::Chat(message) => {
                if matches!(message, chat::Message::Copy(_)) && (self.palette.is_open() || self.windows.overlay.is_some()) {
                    return Task::none();
                }
                let (task, intent) = self.sessions.chat.update(message);
                let action = intent.map_or_else(Task::none, |intent| self.update(Message::area(areas::sessions::Message::Chat(intent))));
                Task::batch([task.map(Message::Chat), action])
            }
            Message::Composer(message) => {
                let (task, intent) = self.ctx.composer.update(message);
                Task::batch([task.map(Message::Composer), self.composer_intent(intent)])
            }
            Message::Files(message) => {
                if let Some(path) = self.files.update(message) {
                    self.ctx.notify(path.display().to_string());
                }
                Task::none()
            }
            Message::Diff(message) => self.diff.update(message).map(Message::Diff),
            Message::Terminal(message) => self.terminal.update(message).map(Message::Terminal),
            Message::RunCommand(id) => self.command(&palette::CommandId::new(id)),
            Message::Palette(message) => {
                if matches!(message, palette::Message::Open | palette::Message::OpenShortcuts) || matches!(message, palette::Message::Toggle) && !self.palette.is_open() {
                    self.refresh_commands();
                }
                let (task, event) = self.palette.update(message);
                let action = match event {
                    Some(palette::Event::Run(id)) => self.command(&id),
                    _ => Task::none(),
                };
                Task::batch([task.map(Message::Palette), action])
            }
            Message::Keyboard(keyboard::Event::KeyPressed { key: keyboard::Key::Named(key::Named::Escape), modifiers, .. })
                if !modifiers.control() && !modifiers.alt() && !modifiers.logo() =>
            {
                self.escape()
            }
            Message::Keyboard(event) => {
                // The palette is modal: only its own bindings apply while it shows.
                let scope = if self.palette.is_open() { palette::Scope::Palette } else { palette::Scope::Global };
                match self.ctx.keymap.resolve(&event, scope).cloned() {
                    Some(id) => self.command(&id),
                    None => Task::none(),
                }
            }
            Message::Tick => Task::none(),
            Message::Usage(message) => {
                let (task, event) = self.usage.update(message);
                match event {
                    Some(usage::Event::Close) => self.windows.overlay = None,
                    Some(usage::Event::Meter(meter)) => self.ctx.shell.sidebar_mut().set_usage(meter),
                    None => {}
                }
                task.map(Message::Usage)
            }
            Message::Window(message) => self.window_update(message),
            Message::FolderChosen(Ok(Some(path))) => self.switch_folder(path),
            Message::FolderChosen(Ok(None)) => Task::none(),
            Message::FolderChosen(Err(error)) => {
                self.ctx.notify(error);
                Task::none()
            }
            Message::DetachedChat(session, message) => {
                let Some(entry) = self.sessions.detached_transcripts.get_mut(&session) else { return Task::none() };
                let (task, intent) = entry.chat.update(message);
                let task = task.map(move |message| Message::DetachedChat(session.clone(), message));
                // Rewinds act on the active session, so only links pass on.
                let action = match intent {
                    Some(intent @ ChatIntent::OpenLink(_)) => self.update(Message::area(areas::sessions::Message::Chat(intent))),
                    _ => Task::none(),
                };
                Task::batch([task, action])
            }
            Message::OpenRecent(id) => self.run(Command::Open(SessionId::from(id))),
            Message::Recents { summaries, problems, empty } => {
                self.sessions.recents_loaded(&mut self.ctx, summaries, problems, empty);
                Task::none()
            }
            Message::ImagePasted(pasted) => self.image_pasted(pasted),
            Message::FileDropped(path) => self.file_dropped(path),
            Message::Session(message) => self.lifecycle(|s, ctx, areas| s.update(ctx, areas, message)),
            Message::WorkingDiff(diff) => self.show_diff(diff),
            // The models screen's own close button, drawn inside Configs or Settings.
            Message::Area(areas::Msg::Models(areas::models::Message::Close)) if matches!(self.windows.overlay, Some(Overlay::Settings(_) | Overlay::Configs(_))) => {
                self.windows.overlay = None;
                self.ctx.close_screen();
                Task::none()
            }
            Message::Area(message) => {
                let sync_workflows = matches!(message, areas::Msg::Models(_) | areas::Msg::Harness(_));
                let task = self.areas.update(message, &mut self.ctx);
                if sync_workflows {
                    self.areas.get::<areas::workflows::State>().sync(&mut self.ctx);
                }
                Task::batch([task, self.settle()])
            }
        }
    }

    /// Esc closes the innermost thing open, else interrupts the harness.
    fn escape(&mut self) -> Task<Message> {
        if self.palette.is_open() {
            return self.update(Message::Palette(palette::Message::Close));
        }
        let windows = &mut self.windows;
        // A file's full screen leaves before the Configs window it is drawn in.
        if windows.docs.full && matches!(windows.overlay, Some(Overlay::Configs(_))) {
            windows.docs.full = false;
            return Task::none();
        }
        if windows.overlay.take().is_some() {
            return Task::none();
        }
        if let Some(pane) = self.ctx.shell.full() {
            return self.update(Message::Shell(shell::Message::ToggleFull(pane)));
        }
        if self.areas.get::<areas::decisions::State>().focused().is_some() {
            return self.update(Message::area(areas::decisions::State::dismiss()));
        }
        if self.ctx.screen().is_some() {
            self.ctx.close_screen();
            return Task::none();
        }
        // Interrupt the harness itself, even before the turn-start patch arrives.
        self.run(Command::Interrupt)
    }

    /// The decision card at `node` of session `session`.
    fn decision_card(&self, session: &str, node: NodeId) -> Element<'_, Message> {
        let card = self.areas.get::<areas::decisions::State>().card(session, node);
        card.map_or_else(|| text("Decision no longer available").into(), |card| card.map(Message::area))
    }

    pub fn view(&self) -> Element<'_, Message> {
        let ctx = &self.ctx;
        let screen = ctx.screen().and_then(|screen| self.areas.view_screen(screen, ctx));
        let center = if let Some(screen) = screen {
            screen
        } else if let Some(session) = ctx.runtime.sessions().active() {
            let transcript = self.sessions.chat.view(session.dom(), Message::Chat, |slot| self.decision_card(session.id().as_str(), slot.node));
            // The composer floats over the transcript's bottom edge; the transcript scrolls on underneath it.
            let composer = container(container(ctx.composer.view().map(Message::Composer)).width(Fill).max_width(width(LayoutRole::ComposerWidth)));
            let composer = composer.center_x(Fill).padding(Padding::from([sp(SpaceRole::M), sp(SpaceRole::Xl)]).top(sp(SpaceRole::Xl))).style(style::composer_fade);
            let parent: Element<'_, Message> = stack![container(transcript).height(Fill), container(composer).align_bottom(Fill)].into();
            match self.areas.get::<areas::sessions::State>().view_child_center(ctx) {
                Some((strip, child)) => column![strip.map(Message::area), container(child.map_or(parent, |child| child.map(Message::area))).height(Fill)].into(),
                None => parent,
            }
        } else {
            self.start_view()
        };
        let center = match ctx.notice() {
            Some(notice) => column![center, container(label(notice, TextRole::Caption, Tone::Muted)).padding([sp(SpaceRole::Xs), sp(SpaceRole::Xl)])].into(),
            None => center,
        };
        let frame = ctx.shell.view(center, |tab| self.view_tab(tab), Message::Shell);
        let frame: Element<'_, Message> = match self.windows.overlay {
            Some(overlay) => {
                let window = match overlay {
                    Overlay::Usage => self.usage.view().map(Message::Usage),
                    Overlay::Settings(tab) => self.settings_view(tab),
                    Overlay::Configs(tab) => self.configs_view(tab),
                };
                let scrim = mouse_area(container(space()).style(style::container(Surface::Scrim)).width(Fill).height(Fill)).on_press(Message::Window(WindowMessage::CloseOverlay));
                let top = Padding::from(sp(SpaceRole::Xl)).top(width(LayoutRole::NavWidth) / 4.0);
                stack![frame, scrim, container(opaque(window)).center_x(Fill).padding(top)].into()
            }
            None => frame,
        };
        if self.palette.is_open() { stack![frame, self.palette.view().map(Message::Palette)].into() } else { frame }
    }

    /// The center with no session open: a heading, the composer and the recent sessions of the
    /// active project (of every project without one).
    fn start_view(&self) -> Element<'_, Message> {
        let ctx = &self.ctx;
        let starting = ctx.runtime.sessions().starting().is_some();
        let project = ctx.runtime.project();
        // Where new sessions go: the active project, else the folder.
        let place = project.map_or_else(|| workspace::chip(ctx.runtime.cwd()).path, str::to_owned);
        let now = now_ms();
        let recents = ctx.shell.sidebar().recents().into_iter().filter(|summary| project.is_none_or(|project| summary.project.as_deref() == Some(project)));
        let recents: Vec<Element<'_, Message>> = recents
            .take(RECENTS)
            .map(|summary| {
                let content = row![label(summary.title.as_str(), TextRole::Body, Tone::Normal).width(Fill).wrapping(text::Wrapping::None), label(ago(now, summary.updated), TextRole::Caption, Tone::Muted)];
                let content = content.spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
                button(content).width(Fill).padding([sp(SpaceRole::S), sp(SpaceRole::M)]).style(style::button(ButtonKind::Row { selected: false })).on_press(Message::OpenRecent(summary.id.clone())).into()
            })
            .collect();
        let header = if project.is_some() { format!("Recent in {place}") } else { "Recent".to_owned() };
        let recent = (!recents.is_empty()).then(|| {
            let mut list = column![];
            for (index, row) in recents.into_iter().enumerate() {
                list = list.push((index > 0).then(|| rule::horizontal(1).style(style::rule))).push(row);
            }
            column![label(header, TextRole::Caption, Tone::Muted), container(list).style(style::container(Surface::Card)).width(Fill)].spacing(sp(SpaceRole::S))
        });
        let status = if starting { format!("Starting a session in {place}…") } else { format!("in {place}") };
        let heading = column![label("What should we work on?", TextRole::Title, Tone::Normal), label(status, TextRole::Body, Tone::Muted)];
        let body = column![heading.spacing(sp(SpaceRole::Xs)).width(Fill).align_x(Alignment::Center), ctx.composer.view().map(Message::Composer)];
        let body = body.push(recent).spacing(sp(SpaceRole::L)).width(Fill).max_width(width(LayoutRole::ComposerWidth));
        container(scrollable(container(body).center_x(Fill).padding(pad_x(SpaceRole::Xl))).height(iced::Length::Shrink)).center(Fill).into()
    }

    fn view_tab<'a>(&'a self, tab: &'a str) -> Element<'a, Message> {
        match tab {
            "diff" => self.diff.view().map(Message::Diff),
            "files" => self.files.view().map(Message::Files),
            "terminal" => self.terminal.view().map(Message::Terminal),
            _ => self.areas.view_tab(tab, &self.ctx).unwrap_or_else(|| text("Unknown tab").into()),
        }
    }

    pub fn theme(&self) -> Theme { self.ctx.shell.theme() }

    pub fn subscription(&self) -> Subscription<Message> {
        let busy = self.ctx.runtime.sessions().active().is_some_and(|session| session.is_busy());
        Subscription::batch([
            self.ctx.shell.subscription().map(Message::Shell),
            self.ctx.composer.subscription().map(Message::Composer),
            iced::event::listen_with(key_press),
            iced::event::listen_with(file_drop),
            crate::watch::sessions(self.ctx.runtime.sessions()).map(|(id, feed)| Message::Session(lifecycle::Message::Feed(id, feed))),
            if busy { iced::time::every(TICK).map(|_| Message::Tick) } else { Subscription::none() },
            iced::time::every(USAGE_REFRESH).map(|_| Message::Usage(usage::Message::Refresh)),
            iced::window::close_events().map(|id| Message::Window(WindowMessage::Closed(id))),
            self.areas.subscription(),
        ])
    }
}

/// Keeps only key presses that no widget captured. Releases and modifier changes would each cost a
/// full update and view.
fn key_press(event: iced::Event, status: iced::event::Status, _: iced::window::Id) -> Option<Message> {
    match (event, status) {
        (iced::Event::Keyboard(event @ keyboard::Event::KeyPressed { .. }), iced::event::Status::Ignored) => Some(Message::Keyboard(event)),
        _ => None,
    }
}

/// Files dropped on a window go to the composer.
fn file_drop(event: iced::Event, _: iced::event::Status, _: iced::window::Id) -> Option<Message> {
    match event {
        iced::Event::Window(iced::window::Event::FileDropped(path)) => Some(Message::FileDropped(path)),
        _ => None,
    }
}
