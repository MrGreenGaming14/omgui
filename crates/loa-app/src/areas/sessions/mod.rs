//! Session features around the chat: the Agents, Background jobs and Session tree tabs, subagent tabs, branching, plan mode, rules and the advisor, model roles, import and export.

mod branch;
mod hooks;
mod plan;
mod subagents;
mod transfer;
mod tree;

use loa_util::LockExt;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use iced::{Element, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Answer, Capabilities, Prompt, SessionConfig};
use loa_contracts::session::SessionSummary;
use loa_core::{Dom, ElementKind, JobKind, JobStatus, NodeId, Op, Patch, SessionMode, TurnStatus, attr};
use loa_session::hooks::TurnHooks;
use loa_session::plan::{self as plan_mode, PlanGate};
use loa_util::error::{Errc, Error, fail};

use crate::area::{Area, AreaCommand, Ctx, Listed, PanelTab, Request, Target, perform};
use crate::panel::agents::{self, AgentsIntent};
use crate::panel::session_tree::{self, SessionTreeIntent};
use crate::runtime::session::{Session, SessionEvent};
use crate::session::composer::{Command, ModelOption};
use crate::session::transcript as chat;
pub use plan::{Held, PlanNext};
pub use subagents::SubagentMsg;

/// Model or omp role of the app's small-model calls: compaction summaries and advisor notes.
const SMALL_MODEL: &str = "@smol";
/// How often the Agents tab advances elapsed times while a job runs.
const TICK: Duration = Duration::from_secs(1);

#[derive(Clone, Debug)]
pub enum Message {
    Agents(agents::Message),
    Jobs(agents::Message),
    Subagent(SubagentMsg),
    Tree(session_tree::Message),
    /// Something the user did in the transcript.
    Chat(chat::Intent),
    /// The user picked a mode in the composer.
    Mode(SessionMode),
    /// Delete a session and its journal.
    Delete(String),
    /// Answer to a plan review the app raised, from the decision card.
    AnswerPlan { session: SessionId, decision: NodeId, answer: Answer },
    PlanAnswered { session: SessionId, decision: NodeId, result: Result<PlanNext, String> },
    Advised { session: SessionId, turn: NodeId, result: Result<Option<String>, String> },
    /// A role switch finished: the role and what it switched to.
    RoleSet { session: String, result: Result<(String, loa_session::RoleSelected), String> },
    /// Where omp's `config.yml` is, for `/role` and the palette's roles.
    ConfigLocated(Result<PathBuf, String>),
    Transfer(transfer::Message),
    /// Current time, unix ms, for the Agents tab.
    Tick(i64),
    /// A harness call returned.
    Done(Result<(), String>),
    TreeLoaded(Box<tree::Loaded>),
}

pub struct State {
    agents: agents::State,
    jobs: agents::State,
    subagents: subagents::SubagentTabs,
    active_parent: Option<String>,
    active_subagent_messages: bool,
    tree: tree::Tree,
    transfer: transfer::State,
    /// Read-only tool gate of app plan mode.
    gate: Arc<PlanGate>,
    plans: HashMap<String, plan::Plan>,
    /// Rules and advisor state per session whose harness lacks them.
    hooks: Mutex<HashMap<String, TurnHooks>>,
    /// The small model; `None` when omp, which runs it, isn't installed.
    small: Option<loa_projects::Summarizers>,
    /// Home directory: native sessions, omp's rules and config.
    home: PathBuf,
    /// Compacted successor id -> the session it replaces.
    compacted: HashMap<String, String>,
    /// The fork or rewind being started, to show the Session tab once it is active.
    branching: Option<String>,
    /// Roles picked while the session ran a turn or switched roles: applied once it is idle.
    pending_roles: HashMap<String, String>,
    switching_roles: HashSet<String>,
    /// Sessions whose composer holds its queued prompts until their role switch ends.
    held: HashSet<String>,
    /// The role each session's next prompt announces.
    role_notes: HashMap<String, String>,
    /// omp's `config.yml`, or why it couldn't be located; `None` until asked.
    config: Option<Result<PathBuf, String>>,
    /// Its model roles, cached by its modified time.
    roles: RefCell<Option<(SystemTime, Roles)>>,
}

/// omp's model roles with their candidate models in order.
type Roles = Vec<(String, Vec<String>)>;

impl State {
    /// Rebuilds from the active session.
    fn reload(&mut self, ctx: &mut Ctx) -> Task<Message> {
        let empty = Dom::new();
        let dom = ctx.runtime.sessions().active().map_or(&empty, Session::dom);
        let now = loa_core::now_ms();
        for pane in [&mut self.agents, &mut self.jobs] {
            pane.reset(dom);
            let _ = pane.update(agents::Message::Tick(now));
        }
        ctx.composer.set_mode(mode(dom));
        ctx.composer.set_commands(composer_commands(&ctx.slash, ctx.runtime.sessions().active().map(Session::dom)));
        self.sync_active_parent(ctx);
        let task = self.tree.refresh(ctx);
        self.restore_plan(ctx);
        Task::batch([task, self.refresh_selected(ctx, false)])
    }

    /// A streamed append to session `id`; only the Agents and Background jobs tabs follow those.
    pub(crate) fn on_append(&mut self, id: &SessionId, patch: &Patch, ctx: &Ctx) {
        if let Some(session) = ctx.runtime.sessions().get(id.as_str()).filter(|_| ctx.runtime.sessions().is_active(id.as_str())) {
            self.agents.apply(session.dom(), patch);
            self.jobs.apply(session.dom(), patch);
        }
    }

    /// At the end of `id`'s turn: holds its queued prompts while a role switch is due for it.
    pub(crate) fn hold(&mut self, id: &str) -> bool {
        let due = self.pending_roles.contains_key(id) || self.switching_roles.contains(id);
        if due {
            self.held.insert(id.to_owned());
        }
        due
    }

    /// The role switches of `id` are over: the prompts held for them go out.
    fn release(&mut self, ctx: &mut Ctx, id: &str) {
        if self.held.remove(id) {
            ctx.request(Request::ReleaseRoleQueue(id.to_owned()));
        }
    }

    /// A job pane's message; a cancel interrupts the turn that runs the job.
    fn pane(&mut self, jobs: bool, message: agents::Message, ctx: &mut Ctx) -> Task<Message> {
        let (task, event) = if jobs { self.jobs.update(message) } else { self.agents.update(message) };
        let wrap: fn(agents::Message) -> Message = if jobs { Message::Jobs } else { Message::Agents };
        let task = task.map(wrap);
        let follow = match event {
            Some(AgentsIntent::OpenSubagent(child)) => self.open_child(ctx, child),
            Some(AgentsIntent::DetachTranscript(path)) => {
                self.detach_child_transcript(ctx, path);
                Task::none()
            }
            // Harnesses stop jobs only with the turn that runs them.
            Some(AgentsIntent::Cancel { .. }) => match ctx.runtime.sessions().active().and_then(|session| session.harness().cloned()) {
                Some(harness) => {
                    ctx.notify("Interrupting the turn that runs this job");
                    perform(async move { harness.interrupt().await }, Message::Done)
                }
                None => Task::none(),
            },
            None => Task::none(),
        };
        Task::batch([task, follow])
    }

    /// omp's model roles, read again when `config.yml` changed; `None` until it is located.
    fn roles(&self) -> Option<Result<Roles, String>> {
        let path = match self.config.as_ref()? {
            Ok(path) => path,
            Err(error) => return Some(Err(format!("Can't find omp's config: {error}"))),
        };
        let mtime = std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
        if let (Some(mtime), Some((cached, roles))) = (mtime, self.roles.borrow().as_ref())
            && *cached == mtime
        {
            return Some(Ok(roles.clone()));
        }
        let roles = model_roles(path).map_err(|e| e.msg);
        if let (Some(mtime), Ok(roles)) = (mtime, &roles) {
            *self.roles.borrow_mut() = Some((mtime, roles.clone()));
        }
        Some(roles)
    }

    fn locate_config(ctx: &Ctx) -> Task<Message> {
        let backend = ctx.backends.models.clone();
        Task::perform(async move { backend.files().await.map(|files| files.config()).map_err(|e| e.msg) }, Message::ConfigLocated)
    }

    fn delete(&mut self, ctx: &mut Ctx, id: &str) -> Task<Message> {
        self.tree.forget(id);
        self.forget(id);
        if ctx.runtime.sessions().get(id).is_some() {
            ctx.discard_session(id);
        } else {
            match ctx.runtime.library().delete(id) {
                Ok(()) => ctx.shell.sidebar_mut().remove_session(id),
                Err(error) => ctx.notify(format!("Can't delete session {id}: {error}")),
            }
        }
        if ctx.shell.sidebar().session(id).is_none() {
            // Drops the session from the sidebar's pins and the saved ones.
            if ctx.shell.sidebar().pins().contains(id) {
                let pins: Vec<String> = ctx.shell.sidebar().pins().iter().filter(|pin| *pin != id).cloned().collect();
                ctx.shell.sidebar_mut().set_pins(pins);
            }
            ctx.edit_config("pins", |config| config.pinned.remove(id));
        }
        Task::none()
    }

    /// Drops the per-session state of a closed or deleted session.
    fn forget(&mut self, id: &str) {
        self.plans.remove(id);
        self.hooks.locked().remove(id);
        self.pending_roles.remove(id);
        self.switching_roles.remove(id);
        self.held.remove(id);
        self.role_notes.remove(id);
        self.subagents.remove_parent(id);
        if self.active_parent.as_deref() == Some(id) {
            (self.active_parent, self.active_subagent_messages) = (None, false);
        }
    }

    /// Switches the active session to one of omp's model roles.
    fn role(&mut self, ctx: &mut Ctx, role: String) -> Task<Message> {
        let Some((id, running, busy)) = ctx.runtime.sessions().active().map(|s| (s.id().to_string(), s.harness().is_some(), s.is_busy())) else {
            ctx.notify("Open a session to switch its model role");
            return Task::none();
        };
        if !running {
            ctx.notify("Model roles switch a running session: send a message to resume it first");
            return Task::none();
        }
        let problem = match self.roles() {
            Some(Err(error)) => Some(error),
            Some(Ok(roles)) if !roles.iter().any(|(name, _)| *name == role) => {
                let names: Vec<&str> = roles.iter().map(|(name, _)| name.as_str()).collect();
                Some(if role.is_empty() { format!("Name a model role: /role <{}>", names.join("|")) } else { format!("omp has no model role {role}; its roles: {}", names.join(", ")) })
            }
            None if role.is_empty() => Some("Name a model role: /role <name>".to_owned()),
            _ => None,
        };
        if let Some(problem) = problem {
            ctx.notify(problem);
            return Task::none();
        }
        if self.switching_roles.contains(&id) || busy {
            self.pending_roles.insert(id, role);
            return Task::none();
        }
        self.switch_role(ctx, id, role)
    }

    fn switch_role(&mut self, ctx: &mut Ctx, id: String, role: String) -> Task<Message> {
        let running = ctx.runtime.sessions().get(&id).and_then(|session| Some((session.harness()?.clone(), session.dom().root()?.id, Arc::clone(session.writer()))));
        let Some((harness, root, writer)) = running else {
            ctx.notify(format!("Can't switch to model role {role}: the session no longer runs"));
            self.release(ctx, &id);
            return Task::none();
        };
        // Prompts sent while the switch runs wait for it, so the first of them carries the role note.
        if ctx.runtime.sessions().is_active(&id) && !ctx.composer.is_busy() {
            ctx.composer.turn_started();
            self.held.insert(id.clone());
        }
        let capabilities = capabilities(ctx, harness.harness());
        let backend = ctx.backends.models.clone();
        self.switching_roles.insert(id.clone());
        let switch = async move {
            let roles = model_roles(&backend.files().await?.config())?;
            let Some((_, candidates)) = roles.iter().find(|(name, _)| *name == role) else {
                let names: Vec<&str> = roles.iter().map(|(name, _)| name.as_str()).collect();
                return fail(Errc::NotFound, format!("omp has no model role {role}; its roles: {}", names.join(", ")));
            };
            loa_session::select_role(harness.as_ref(), &capabilities, writer.as_ref(), root, &role, candidates).await.map(|selected| (role, selected))
        };
        Task::perform(switch, move |result| Message::RoleSet { session: id.clone(), result: result.map_err(|e| e.msg) })
    }

    fn open_link(&self, ctx: &mut Ctx, link: &str) {
        if !(link.starts_with("https://") || link.starts_with("http://")) {
            ctx.notify(format!("Only web links open in the browser: {link}"));
        } else if let Err(error) = ctx.backends.opener.open_url(link) {
            ctx.notify(format!("Can't open {link}: {error}"));
        }
    }
}

/// The composer's `/` commands: the app's, then the harness's own from the latest list its adapter recorded in `dom`.
fn composer_commands(app: &[Command], dom: Option<&Dom>) -> Vec<Command> {
    let mut commands = app.to_vec();
    let listed = dom.and_then(|dom| dom.iter().filter(|node| node.kind == ElementKind::Ext && node.str_attr(attr::TYPE) == Some(chat::COMMANDS_EXT)).max_by_key(|node| node.id));
    let Some(listed) = listed else { return commands };
    let harness = listed.str_attr(attr::HARNESS).unwrap_or("harness");
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&listed.text) else { return commands };
    // omp's `commands`, ACP's `availableCommands`.
    let list = json.get("commands").or_else(|| json.get("availableCommands")).and_then(serde_json::Value::as_array);
    for command in list.into_iter().flatten() {
        let Some(name) = command.get("name").and_then(serde_json::Value::as_str) else { continue };
        if !commands.iter().any(|known| known.name == name) {
            let description = command.get("description").and_then(serde_json::Value::as_str).unwrap_or_default();
            commands.push(Command { name: name.to_owned(), description: format!("{harness}: {description}") });
        }
    }
    commands
}

/// The session's mode, `normal` unless the DOM says otherwise.
fn mode(dom: &Dom) -> SessionMode {
    dom.root().and_then(|root| root.str_attr(attr::MODE)).and_then(SessionMode::parse).unwrap_or(SessionMode::Normal)
}

/// The session's title as the sidebar shows it.
fn title_of(dom: &Dom) -> String {
    SessionSummary::from_dom(dom, false).map_or_else(|| "session".to_owned(), |summary| summary.title)
}

fn capabilities(ctx: &Ctx, harness: &str) -> Capabilities {
    ctx.runtime.harnesses().adapter(harness).map(|adapter| adapter.capabilities()).unwrap_or_default()
}

/// Whether `harness` runs on an approval mode that asks before tools that write or execute.
fn asks_first(ctx: &Ctx, harness: &str) -> bool {
    !ctx.runtime.harnesses().traits(harness).approval_modes.is_empty()
}

/// The small model: `omp -p` on the given model, `@smol` by default.
pub fn small_model(oneshot: loa_harness::omp::OneShot) -> loa_projects::Summarizers {
    Arc::new(move |model| {
        let model = oneshot.pick(model).to_owned();
        let name = model.trim_start_matches('@').to_owned();
        (oneshot.clone().with_model(model).summarize(), Some(name))
    })
}

/// Reads omp's model roles, candidates in order, from `config.yml` alone.
pub(crate) fn model_roles(path: &Path) -> loa_util::error::Result<Roles> {
    let parse = |what: String| move |error: Error| Error::new(Errc::Parse, format!("{what}: {error}"));
    let config = loa_settings::models::config::OmpConfig::load(path).map_err(parse(format!("Can't read {}", path.display())))?;
    let roles = config.model_roles().map_err(parse(format!("Can't read the model roles in {}", path.display())))?;
    Ok(roles.into_iter().map(|role| (role.role, role.candidates.iter().map(ToString::to_string).collect())).collect())
}

/// A command listed in the palette when a session is open.
const fn session_command(id: &'static str, title: &'static str, run: fn(&mut State, &str, &mut Ctx) -> Task<Message>) -> AreaCommand<State> {
    AreaCommand::<State>::new(id, title, "Session", run).listed(Listed::Session)
}

impl Area for State {
    const ID: &'static str = "sessions";
    // Entries sharing an id run the same command, listed once in the palette's and once in the `/` list's order.
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("sessions.model", "", "", |_, model, ctx| {
            if model.is_empty() {
                ctx.notify("Name the model: /model <provider/model>, or pick one in the model picker");
            } else {
                let option = ModelOption { id: model.to_owned(), name: model.to_owned(), provider: String::new(), role: None };
                ctx.request(Request::Forward(Box::new(crate::app::Message::area(crate::areas::models::Message::Model(option)))));
            }
            Task::none()
        }).listed(Listed::Never).slash("model", "Switch this session's model: /model <provider/model>"),
        AreaCommand::<Self>::new("sessions.role", "", "", |state, role, ctx| state.role(ctx, role.to_owned())).listed(Listed::Never)
            .slash("role", "Switch to one of omp's model roles: /role <name>"),
        AreaCommand::<Self>::new("sessions.import", "Import native session…", "Session", |state, _, ctx| {
            state.show_import(ctx);
            Task::none()
        }),
        AreaCommand::<Self>::new("sessions.compact", "", "", |state, instructions, ctx| state.compact(ctx, instructions)).listed(Listed::Never)
            .slash("compact", "Summarize the session and continue with the summary"),
        session_command("sessions.fork", "Fork session", |state, _, ctx| {
            state.fork_active(ctx);
            Task::none()
        }).slash("fork", "Fork the session into a new one"),
        session_command("sessions.compact", "Compact session", |state, instructions, ctx| state.compact(ctx, instructions)),
        AreaCommand::<Self>::new("sessions.plan", "", "Session", |state, _, ctx| {
            let next = if state.in_plan(ctx) { SessionMode::Normal } else { SessionMode::Plan };
            state.pick_mode(next, ctx)
        }).listed(Listed::When(|state, ctx| {
            let session = ctx.runtime.sessions().active()?;
            let plan = state.in_plan(ctx) || mode(session.dom()) == SessionMode::Plan;
            Some(if plan { "Leave plan mode" } else { "Enter plan mode" })
        })),
        AreaCommand::<Self>::new("sessions.mode.plan", "", "", |state, _, ctx| state.pick_mode(SessionMode::Plan, ctx)).listed(Listed::Never)
            .slash("plan", "Plan mode: read only until you approve a plan"),
        AreaCommand::<Self>::new("sessions.mode.normal", "", "", |state, _, ctx| state.pick_mode(SessionMode::Normal, ctx)).listed(Listed::Never)
            .slash("normal", "Leave plan mode"),
        session_command("sessions.delete", "Delete session", |state, _, ctx| match ctx.runtime.sessions().active_id().map(ToString::to_string) {
            Some(id) => state.delete(ctx, &id),
            None => Task::none(),
        }),
        session_command("sessions.export", "Export session as native file", |state, _, ctx| {
            state.export(ctx, false, None);
            Task::none()
        }).slash("export", "Export the session as a native file"),
        session_command("sessions.export-xml", "Export session as XML (debug)", |state, _, ctx| {
            state.export(ctx, true, None);
            Task::none()
        }).slash("export-xml", "Export the session as XML for debugging"),
        AreaCommand::<Self>::new("sessions.import", "", "", |state, _, ctx| {
            state.show_import(ctx);
            Task::none()
        }).listed(Listed::Never).slash("import", "Import a native session"),
        AreaCommand::<Self>::new("sessions.role.", "", "Model roles", |state, role, ctx| state.role(ctx, role.to_owned())).listed(Listed::Each(|state, ctx| {
            if ctx.runtime.sessions().active().is_none() {
                return Vec::new();
            }
            let roles = state.roles().and_then(Result::ok).unwrap_or_default();
            roles.into_iter().map(|(role, models)| {
                let title = format!("Model role: {role} ({})", models.first().map_or("no model", String::as_str));
                (role, title)
            }).collect()
        })),
    ];

    type Message = Message;

    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        // Unit tests never make model calls: no small model.
        let small = (!cfg!(test) && loa_util::exec::which("omp").is_some()).then(|| Arc::clone(&ctx.backends.summarizer));
        let state = Self {
            agents: agents::State::agents(),
            jobs: agents::State::background_jobs(),
            subagents: subagents::SubagentTabs::default(),
            active_parent: None,
            active_subagent_messages: false,
            tree: tree::Tree::default(),
            transfer: transfer::State::default(),
            gate: PlanGate::new(),
            plans: HashMap::new(),
            hooks: Mutex::default(),
            small,
            home: ctx.backends.home.clone(),
            compacted: HashMap::new(),
            branching: None,
            pending_roles: HashMap::new(),
            switching_roles: HashSet::new(),
            held: HashSet::new(),
            role_notes: HashMap::new(),
            config: None,
            roles: RefCell::new(None),
        };
        (state, Self::locate_config(ctx))
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        match message {
            Message::Agents(message) => self.pane(false, message, ctx),
            Message::Jobs(message) => self.pane(true, message, ctx),
            Message::Subagent(message) => self.update_subagent(ctx, message),
            Message::Tree(message) => {
                let (task, event) = self.tree.view.update(message);
                match event {
                    Some(SessionTreeIntent::Open(id)) => ctx.request(Request::OpenSession(id)),
                    Some(SessionTreeIntent::Fork { session, turn }) => self.fork_at(ctx, &session, turn),
                    Some(SessionTreeIntent::Rewind { session, turn }) => self.rewind(ctx, &session, turn),
                    None => {}
                }
                task.map(Message::Tree)
            }
            Message::Chat(chat::Intent::Rewind(node)) => {
                if let Some(id) = ctx.runtime.sessions().active_id().map(ToString::to_string) {
                    self.rewind(ctx, &id, node);
                }
                Task::none()
            }
            Message::Chat(chat::Intent::OpenLink(link)) => {
                self.open_link(ctx, &link);
                Task::none()
            }
            Message::Mode(mode) => self.pick_mode(mode, ctx),
            Message::Delete(id) => self.delete(ctx, &id),
            Message::AnswerPlan { session, decision, answer } => self.answer_plan(ctx, session, decision, answer),
            Message::PlanAnswered { session, decision, result } => {
                self.plan_answered(ctx, session, decision, result);
                Task::none()
            }
            Message::Advised { session, turn, result } => {
                self.advised(ctx, &session, turn, result);
                Task::none()
            }
            Message::ConfigLocated(result) => {
                self.config = Some(result);
                Task::none()
            }
            Message::RoleSet { session, result } => {
                self.switching_roles.remove(&session);
                if let Some((role, selected)) = ctx.report("Can't switch the model role", result) {
                    self.role_notes.insert(session.clone(), role.clone());
                    ctx.notify(match selected.effort_error {
                        Some(error) => format!("Model role {role}: {}; {error}", selected.model),
                        None => format!("Model role {role}: {}", selected.model),
                    });
                }
                if let Some(role) = self.pending_roles.remove(&session) {
                    return self.switch_role(ctx, session, role);
                }
                self.release(ctx, &session);
                Task::none()
            }
            Message::Transfer(message) => {
                self.transfer(ctx, message);
                Task::none()
            }
            Message::Tick(now) => {
                let agents = self.agents.update(agents::Message::Tick(now)).0.map(Message::Agents);
                let jobs = self.jobs.update(agents::Message::Tick(now)).0.map(Message::Jobs);
                Task::batch([agents, jobs, self.refresh_selected(ctx, true)])
            }
            Message::Done(result) => {
                if let Err(error) = result {
                    ctx.notify(error);
                }
                Task::none()
            }
            Message::TreeLoaded(loaded) => {
                self.tree.merge(*loaded);
                self.tree.refresh(ctx)
            }
        }
    }

    fn panel_tabs(&self) -> Vec<PanelTab> {
        vec![self.agents.tab(false), self.jobs.tab(false), self.tree.view.tab(false)]
    }

    fn view_tab<'a>(&'a self, id: &str, _: &'a Ctx) -> Option<Element<'a, Message>> {
        match id {
            "agents" => Some(self.agents.view().map(Message::Agents)),
            "jobs" => Some(self.jobs.view().map(Message::Jobs)),
            "session" => Some(self.tree.view.view().map(Message::Tree)),
            _ => None,
        }
    }

    fn view_screen<'a>(&'a self, ctx: &'a Ctx) -> Option<Element<'a, Message>> {
        let active = ctx.runtime.sessions().active().map(|session| (session.id().as_str(), session.harness_id().unwrap_or("unknown")));
        Some(self.transfer.view(active, loa_core::now_ms()).map(Message::Transfer))
    }

    fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, ctx: &Ctx) {
        if asks_first(ctx, target.harness) {
            self.gate.enforce_through_approvals(&config.session_id);
        }
        self.start_hooks(config, target);
    }

    fn before_send(&mut self, session: &SessionId, prompt: &mut Prompt, ctx: &mut Ctx) {
        if let Some(role) = self.role_notes.remove(session.as_str()) {
            prompt.text = format!("{}\n\n{}", loa_contracts::session::role_note(&role), prompt.text);
        }
        self.hook_prompt(ctx, session, prompt);
        if self.gate.active(session.as_str()) && !prompt.text.contains(plan_mode::PLAN_STEP) {
            prompt.text = plan_mode::wrap_prompt(&prompt.text);
        }
    }

    fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        match event {
            SessionEvent::Activated(id) => {
                if let Some(old) = id.as_ref().and_then(|id| self.compacted.remove(id.as_str())) {
                    // The compacted session's harness already stopped: closing must not stop it again.
                    drop(ctx.runtime.sessions_mut().get_mut(&old).and_then(Session::detach));
                    ctx.replace_session(&old, id.clone(), false);
                }
                if id.is_some() && id.as_ref().map(SessionId::as_str) == self.branching.as_deref() {
                    self.branching = None;
                    ctx.reveal_tab("session");
                }
                let locate = if matches!(self.config, Some(Ok(_))) { Task::none() } else { Self::locate_config(ctx) };
                Task::batch([locate, self.reload(ctx)])
            }
            SessionEvent::Loaded(id) if ctx.runtime.sessions().is_active(id.as_str()) => self.reload(ctx),
            SessionEvent::Patch(id, patch) => {
                let sessions = ctx.runtime.sessions();
                if let Op::Insert { parent, kind: ElementKind::Turn, .. } = &patch.op
                    && sessions.get(id.as_str()).and_then(|session| session.dom().root()).is_some_and(|root| root.id == *parent)
                {
                    self.tree.record_turn(id.as_str(), patch.node, patch.seq);
                }
                let job_task = self.on_job_patch(ctx, id.as_str(), patch.node);
                let sessions = ctx.runtime.sessions();
                let Some(dom) = sessions.get(id.as_str()).filter(|_| sessions.is_active(id.as_str())).map(Session::dom) else { return job_task };
                self.agents.apply(dom, patch);
                self.jobs.apply(dom, patch);
                match &patch.op {
                    Op::Insert { kind: ElementKind::Job, .. } => match dom.get(patch.node).and_then(|n| n.str_attr(attr::KIND)).and_then(JobKind::parse) {
                        Some(JobKind::Shell) => ctx.reveal_tab("jobs"),
                        Some(JobKind::Subagent) => ctx.reveal_tab("agents"),
                        None => {}
                    },
                    Op::Insert { kind: ElementKind::Ext, .. } if dom.get(patch.node).and_then(|node| node.str_attr(attr::TYPE)) == Some(chat::COMMANDS_EXT) => {
                        ctx.composer.set_commands(composer_commands(&ctx.slash, Some(dom)));
                    }
                    Op::Set { name, .. } if name == attr::MODE && dom.root().is_some_and(|root| root.id == patch.node) => ctx.composer.set_mode(mode(dom)),
                    _ => {}
                }
                job_task
            }
            SessionEvent::TurnStarted { session, .. } if ctx.runtime.sessions().is_active(session.as_str()) => {
                self.sync_active_parent(ctx);
                let refresh = self.refresh_selected(ctx, false);
                Task::batch([self.tree.refresh(ctx), refresh])
            }
            SessionEvent::DecisionWaiting { session, decision } => {
                let Some(open) = ctx.runtime.sessions().get(session.as_str()) else { return Task::none() };
                let (Some(node), Some(harness)) = (open.dom().get(*decision), open.harness().cloned()) else { return Task::none() };
                let Some(answer) = self.gate.verdict(session.as_str(), node) else { return Task::none() };
                let decision = *decision;
                perform(async move { harness.answer(decision, answer).await }, Message::Done)
            }
            SessionEvent::TurnEnded { session, turn, status } => {
                let switch = self.pending_roles.remove(session.as_str()).map_or_else(Task::none, |role| self.switch_role(ctx, session.to_string(), role));
                if *status != TurnStatus::Done {
                    return switch;
                }
                if self.gate.active(session.as_str()) {
                    self.submit_plan(ctx, session, *turn);
                }
                Task::batch([switch, self.advise(ctx, session, *turn)])
            }
            SessionEvent::Closed(id) => {
                self.forget(id.as_str());
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let running = self.agents.jobs().chain(self.jobs.jobs()).any(|job| job.status() == JobStatus::Running);
        if running || self.should_poll_subagent() { iced::time::every(TICK).map(|_| Message::Tick(loa_core::now_ms())) } else { Subscription::none() }
    }
}
