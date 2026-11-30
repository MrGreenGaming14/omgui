//! The contract every feature area implements, and the context the app hands each one.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::{Element, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Capabilities, Prompt, SessionConfig};
use loa_contracts::tools::ToolSpec;
use loa_models::service::Backend;
use loa_projects::Summarizers;
use loa_settings::models::login::UrlOpener;

use crate::kit::icons::Icon;
use crate::runtime::Runtime;
use crate::runtime::lifecycle::{Command, RuntimeEvent, Spawn, Transition};
use crate::runtime::session::{Session, SessionEvent};
use crate::services::{Services, harness};
use crate::session::composer;
use crate::shell::{self, palette};

/// A right panel tab: unique `id` (built-ins: `diff`, `files`, `terminal`), listed from the start when `shown`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelTab {
    pub id: String,
    pub title: String,
    pub icon: Option<Icon>,
    pub shown: bool,
}

impl PanelTab {
    pub fn new(id: impl Into<String>, title: impl Into<String>, shown: bool) -> Self {
        Self { id: id.into(), title: title.into(), icon: None, shown }
    }

    pub fn icon(self, icon: Icon) -> Self { Self { icon: Some(icon), ..self } }
}

/// The harness a session config is being built for; `resume` when resumed rather than started.
pub struct Target<'a> {
    pub harness: &'a str,
    pub capabilities: &'a Capabilities,
    pub resume: bool,
}

/// App-level actions an area asks for.
#[derive(Clone)]
pub enum Request {
    /// Start a session on `Sessions::harness`, with every area's contribution.
    NewSession,
    /// Show this session, loading it from its journal when needed.
    OpenSession(String),
    /// Show a read-only DOM transcript in its own window, without a library session.
    DetachTranscript { key: String, title: String, dom: loa_core::Dom },
    /// Send a prompt to the active session, resuming it when needed.
    Prompt(Prompt),
    /// Release a queued prompt held for this session's role switch.
    ReleaseRoleQueue(String),
    /// List the panel tab with this id and show it.
    OpenTab(String),
    /// List the panel tab with this id without taking the panel from its tab; a closed panel opens on it.
    RevealTab(String),
    /// Start a session the area created in the library (fork, rewind, compaction); it becomes active.
    Spawn(Spawn),
    /// Make `project` active and its folder `cwd` the active folder; running sessions keep theirs.
    ActivateProject { project: String, cwd: Option<PathBuf> },
    /// `project` was deleted: drop its tab and pin, and stop it being active.
    ForgetProject(String),
    /// Run this message through the app's `update`.
    Forward(Box<crate::app::Message>),
}

/// The backends areas build on, from [`crate::app::AppParts`].
#[derive(Clone)]
pub struct Backends {
    pub models: Backend,
    /// Writes the projects' digests and compaction summaries.
    pub summarizer: Summarizers,
    /// Home directory: native sessions, omp's rules and config.
    pub home: PathBuf,
    /// Opens links clicked in the transcript.
    pub opener: Arc<dyn UrlOpener>,
}

/// What every area may read and change: services, runtime, the shared UI and app requests.
pub struct Ctx {
    pub services: Services,
    pub runtime: Runtime,
    pub backends: Backends,
    pub shell: shell::State,
    pub composer: composer::State,
    pub keymap: palette::Keymap,
    /// App tools areas serve to sessions, as the Tools panel lists them.
    pub app_tools: Vec<crate::view::panel::ToolInfo>,
    pub(crate) app_tools_rev: u64,
    /// The running peer node; clones of the slot see the current node.
    pub node: loa_p2p::NodeSlot,
    /// The app's `/` commands, from every [`Area::COMMANDS`].
    pub slash: Vec<composer::Command>,
    pub(crate) screen: Option<&'static str>,
    pub(crate) notice: Option<String>,
    pub(crate) requests: Vec<Request>,
    /// What closing sessions asks of the app, applied before the requests.
    pub(crate) transitions: Vec<Transition>,
    /// Sessions closing for another, with the one that takes over their unsent composer text
    /// (`None`: the next session that starts); taken when the session's `Closed` event arrives.
    pub(crate) successors: HashMap<SessionId, Option<SessionId>>,
}

impl Ctx {
    /// Shows a one line notice under the center content.
    pub fn notify(&mut self, text: impl Into<String>) { self.notice = Some(text.into()) }

    /// The value of `result`; on failure a `{what}: {error}` notice and `None`.
    pub fn report<T>(&mut self, what: &str, result: Result<T, impl fmt::Display>) -> Option<T> {
        result.inspect_err(|error| self.notify(format!("{what}: {error}"))).ok()
    }

    /// The central config; on failure a `Can't read the {what}` notice and `None`.
    pub fn read_config(&mut self, what: &str) -> Option<loa_settings::app::Config> {
        self.services.storage.config.load().inspect_err(|error| self.notify(format!("Can't read the {what}: {error}"))).ok()
    }

    /// Edits the central config; on failure a `Can't save the {what}` notice and `None`.
    pub fn edit_config<R>(&mut self, what: &str, change: impl FnOnce(&mut loa_settings::app::Config) -> R) -> Option<R> {
        self.services.storage.config.edit(change).inspect_err(|error| self.notify(format!("Can't save the {what}: {error}"))).ok()
    }

    pub fn clear_notice(&mut self) { self.notice = None }

    pub fn notice(&self) -> Option<&str> { self.notice.as_deref() }

    /// Lists `info` among the app tools, replacing the entry of the same name.
    pub fn set_app_tool(&mut self, info: crate::view::panel::ToolInfo) {
        match self.app_tools.iter_mut().find(|tool| tool.name == info.name) {
            Some(tool) if *tool == info => return,
            Some(tool) => *tool = info,
            None => self.app_tools.push(info),
        }
        self.app_tools_rev += 1;
    }

    /// Changes whenever `app_tools` does.
    pub fn app_tools_rev(&self) -> u64 { self.app_tools_rev }

    pub fn request(&mut self, request: Request) { self.requests.push(request) }

    /// Lists the panel tab `id`, opens the panel and shows the tab.
    pub fn open_tab(&mut self, id: impl Into<String>) { self.requests.push(Request::OpenTab(id.into())) }

    /// Lists the panel tab `id` without taking the panel from the tab the user reads.
    pub fn reveal_tab(&mut self, id: impl Into<String>) { self.requests.push(Request::RevealTab(id.into())) }

    /// Replaces the chat with area `area`'s [`Area::view_screen`] until closed, Esc, or another session opens.
    pub fn show_screen(&mut self, area: &'static str) { self.screen = Some(area) }

    pub fn close_screen(&mut self) { self.screen = None }

    /// The area whose screen fills the center.
    pub fn screen(&self) -> Option<&'static str> { self.screen }

    /// Points the composer's harness picker and new sessions at the active session's harness.
    pub fn show_harness(&mut self) {
        if let Some(id) = self.runtime.sessions().active().and_then(Session::harness_id) {
            self.runtime.sessions_mut().harness = Some(id.to_owned());
        }
        self.composer.set_harnesses(harness::options(self.runtime.harnesses()), self.runtime.sessions().harness.as_deref());
    }

    /// Closes session `id`, deletes its journal and removes it from the sidebar.
    pub fn discard_session(&mut self, id: &str) { self.end_session(id, true) }

    /// Closes session `id` because `successor` takes its place (`None`: the next session that
    /// starts), deleting its journal when `delete`: its unsent composer text moves on.
    pub fn replace_session(&mut self, id: &str, successor: Option<SessionId>, delete: bool) {
        if self.runtime.sessions().get(id).is_some() {
            self.successors.insert(SessionId::from(id), successor);
        }
        self.end_session(id, delete);
    }

    /// Closes session `id` in the runtime; its events and harness shutdown run once the area returns.
    fn end_session(&mut self, id: &str, delete: bool) {
        let open = self.runtime.sessions().get(id).is_some();
        let was_active = self.runtime.sessions().is_active(id);
        let mut transition = self.runtime.dispatch(Command::Close { id: SessionId::from(id), delete });
        transition.events.retain(|event| match event {
            RuntimeEvent::Notice(notice) => {
                self.notice = Some(notice.clone());
                false
            }
            _ => true,
        });
        self.transitions.push(transition);
        if !open {
            return;
        }
        if delete {
            self.shell.sidebar_mut().remove_session(id);
        }
        if was_active {
            self.shell.sidebar_mut().set_active(None);
            self.shell.set_session_status(None);
        }
    }
}

/// A feature area: one struct owning its state, driven by the app through these calls.
pub trait Area: Sized + 'static {
    /// The prefix of its command ids and the key of its screen.
    const ID: &'static str;

    /// The area's commands, in palette order; an id is `<ID>.<name>`.
    const COMMANDS: &'static [AreaCommand<Self>] = &[];

    type Message: Clone + fmt::Debug + Send + 'static;

    fn new(ctx: &mut Ctx) -> (Self, Task<Self::Message>);

    fn update(&mut self, message: Self::Message, ctx: &mut Ctx) -> Task<Self::Message>;

    /// The panel tabs this area draws.
    fn panel_tabs(&self) -> Vec<PanelTab> { Vec::new() }

    /// Draws tab `id`; `None` when it isn't this area's.
    fn view_tab<'a>(&'a self, id: &str, ctx: &'a Ctx) -> Option<Element<'a, Self::Message>> {
        let _ = (id, ctx);
        None
    }

    /// The full-center screen, drawn while [`Ctx::screen`] names this area.
    fn view_screen<'a>(&'a self, ctx: &'a Ctx) -> Option<Element<'a, Self::Message>> {
        let _ = ctx;
        None
    }

    /// Adds to the config of every session started or resumed on `target`: MCP servers, context, disabled tools, env.
    fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, ctx: &Ctx) { let _ = (config, target, ctx); }

    /// Host tools for a session on `target`.
    fn host_tools(&self, config: &SessionConfig, target: &Target<'_>, ctx: &Ctx) -> Vec<ToolSpec> {
        let _ = (config, target, ctx);
        Vec::new()
    }

    /// Called right before `prompt` goes to the harness of `session`; areas may rewrite it.
    fn before_send(&mut self, session: &SessionId, prompt: &mut Prompt, ctx: &mut Ctx) { let _ = (session, prompt, ctx); }

    /// Called for every change of every open session.
    fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Self::Message> {
        let _ = (event, ctx);
        Task::none()
    }

    /// Called after `project` became active; `cwd` is the active folder.
    fn project_activated(&mut self, project: &str, cwd: &Path, ctx: &mut Ctx) -> Task<Self::Message> {
        let _ = (project, cwd, ctx);
        Task::none()
    }

    fn subscription(&self) -> Subscription<Self::Message> { Subscription::none() }
}

/// When a command shows in the palette.
pub enum Listed<S> {
    Always,
    /// While a session is active.
    Session,
    /// Run by id, key or `/` name only.
    Never,
    /// Under the title returned, when there is one.
    When(fn(&S, &Ctx) -> Option<&'static str>),
    /// Once per `(argument, title)`; the id ends in `.` and the argument follows it.
    Each(fn(&S, &Ctx) -> Vec<(String, String)>),
}

/// One command: listed in the palette, run by its id (an id ending in `.` takes the rest as its
/// argument) and, with a `slash` name, typed as `/<name> <argument>` in the composer.
pub struct CommandSpec<S, Run> {
    pub id: &'static str,
    pub title: &'static str,
    pub section: &'static str,
    /// The `/` name and its description in the composer's list.
    pub slash: Option<(&'static str, &'static str)>,
    pub listed: Listed<S>,
    /// Default key bindings; [`palette::PRIMARY`] stands for Cmd on macOS and Ctrl elsewhere.
    pub keys: &'static [palette::Key],
    pub run: Run,
}

/// An area's command: runs on the area with the argument.
pub type AreaCommand<A> = CommandSpec<A, fn(&mut A, &str, &mut Ctx) -> Task<<A as Area>::Message>>;

impl<A: Area> AreaCommand<A> {
    pub const fn new(id: &'static str, title: &'static str, section: &'static str, run: fn(&mut A, &str, &mut Ctx) -> Task<A::Message>) -> Self {
        Self { id, title, section, slash: None, listed: Listed::Always, keys: &[], run }
    }
}

impl<S, Run: Copy> CommandSpec<S, Run> {
    pub const fn listed(self, listed: Listed<S>) -> Self { Self { listed, ..self } }

    /// Also typed as `/<name>` in the composer, listed with `description`.
    pub const fn slash(self, name: &'static str, description: &'static str) -> Self { Self { slash: Some((name, description)), ..self } }

    pub const fn keys(self, keys: &'static [palette::Key]) -> Self { Self { keys, ..self } }
}

impl<S, Run> CommandSpec<S, Run> {
    /// The argument when `id` names this command.
    pub fn matches<'a>(&self, id: &'a str) -> Option<&'a str> {
        if self.id.ends_with('.') { id.strip_prefix(self.id) } else { (id == self.id).then_some("") }
    }

    /// The palette rows of this command.
    pub fn palette(&self, state: &S, ctx: &Ctx) -> Vec<palette::Command> {
        let row = |id, title: &str| palette::Command::new(id, title, self.section);
        let fixed = |title| vec![row(palette::CommandId::from_static(self.id), title)];
        match self.listed {
            Listed::Always => fixed(self.title),
            Listed::Session if ctx.runtime.sessions().active().is_some() => fixed(self.title),
            Listed::Session | Listed::Never => Vec::new(),
            Listed::When(title) => title(state, ctx).map(fixed).unwrap_or_default(),
            Listed::Each(each) => each(state, ctx).into_iter().map(|(arg, title)| row(palette::CommandId::new(format!("{}{arg}", self.id)), &title)).collect(),
        }
    }
}

/// The command of `specs` that `id` names, with its argument: the exact id, else the first prefix.
pub fn find_command<'a, S, Run>(specs: &'a [CommandSpec<S, Run>], id: &'a str) -> Option<(&'a CommandSpec<S, Run>, &'a str)> {
    let exact = specs.iter().find(|spec| spec.id == id).map(|spec| (spec, ""));
    exact.or_else(|| specs.iter().find_map(|spec| spec.matches(id).map(|arg| (spec, arg))))
}

/// The first of `specs` whose `/` name `text` types, with its trimmed arguments.
pub fn find_slash<'a, S, Run>(specs: &'a [CommandSpec<S, Run>], text: &'a str) -> Option<(&'a CommandSpec<S, Run>, &'a str)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    specs.iter().find(|spec| spec.slash.is_some_and(|(slash, _)| slash == name)).map(|spec| (spec, args.trim()))
}

/// The composer rows of the `/` commands among `specs`.
pub fn slash_rows<S, Run>(specs: &[CommandSpec<S, Run>]) -> impl Iterator<Item = composer::Command> + '_ {
    specs.iter().filter_map(|spec| spec.slash).map(|(name, description)| composer::Command { name: name.to_owned(), description: description.to_owned() })
}

/// Runs `future` off the UI thread and hands its result, the error as text, to `done`.
pub fn perform<T, E, M>(future: impl Future<Output = Result<T, E>> + Send + 'static, done: impl FnOnce(Result<T, String>) -> M + Send + 'static) -> Task<M>
where
    T: Send + 'static,
    E: fmt::Display,
    M: Send + 'static,
{
    Task::perform(async move { future.await.map_err(|error| error.to_string()) }, done)
}
