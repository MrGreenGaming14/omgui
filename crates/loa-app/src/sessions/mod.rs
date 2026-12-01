//! Every session the app knows: open ones (local, a peer's mirror, a subagent's transcript, a read-only copy) and
//! the ones on disk. Each open session's DOM is its state: busy, waiting, status and summary are read from it.
//! Every per-session fact of every feature is a field of [`Session`]; operations live in [`ops`].

pub mod branch;
pub mod feed;
mod hooks;
mod ops;
pub mod plan;
pub mod remote;
mod roles;
pub use roles::model_roles;
pub mod transfer;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use iced::{Subscription, Task};
use loa_bus::{Event, SessionId, SessionWriter};
use loa_contracts::harness::{Capabilities, HarnessSession, Prompt, SessionConfig};
use loa_contracts::session::SessionSummary;
use loa_contracts::tools::ToolSpec;
use loa_core::{DecisionStatus, Dom, Draft, ElementKind, NodeId, Op, Patch, PatchSink, SessionMode, TurnStatus, attr};
use loa_session::hooks::TurnHooks;
use loa_util::error::{Errc, Error, fail};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::{chat, decisions, panels, sandbox, settings, surfaces, tools};
pub use feed::Feed;
pub use ops::{Spawn, SpawnStart, close, delete, first_line, interrupt, journal, load_child, new_session_id, open, open_copy, read_turns, release_worker, replace, restart_for_access, scan, send, spawn, start};

/// What happened to a session, as every reacting feature sees it.
#[derive(Clone, Debug)]
pub enum Change {
    /// The session the chat shows; `None` when none is.
    Activated(Option<SessionId>),
    /// The DOM was replaced wholesale: started, opened, or resynced.
    Loaded(SessionId),
    Patch(SessionId, Arc<Patch>),
    TurnStarted { session: SessionId, turn: NodeId },
    TurnEnded { session: SessionId, turn: NodeId, status: TurnStatus },
    DecisionWaiting { session: SessionId, decision: NodeId },
    DecisionAnswered { session: SessionId, decision: NodeId },
    Compaction { session: SessionId, node: NodeId },
    Closed(SessionId),
}

/// How a harness came to run a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How { New, Spawned, Resumed }

type Started = Result<Arc<dyn HarnessSession>, Error>;

/// A session's turn rows for the Session tree: (turn, seq), with the first prompt line when read from disk.
pub type Turns = Vec<(NodeId, u64, String)>;

#[derive(Clone)]
pub enum Msg {
    Feed(SessionId, Feed),
    Started { id: SessionId, how: How, prompt: Option<Prompt>, result: Started },
    Sent(SessionId, Result<(), String>),
    Interrupted(SessionId, Result<(), String>),
    ShutDown(Result<(), String>),
    /// The sessions on disk, read at startup; `empty` lists sessions with no turns.
    Stored { rows: Vec<(SessionId, Stored)>, problems: Vec<String>, empty: Vec<String> },
    /// Turn rows read from the journals for the Session tree.
    Turns(Vec<(SessionId, Vec<(NodeId, u64)>, Option<Turns>)>),
    /// Where omp's `config.yml` is, for `/role` and the palette's roles.
    ConfigLocated(Result<PathBuf, String>),
    RoleSet { session: SessionId, result: Result<(String, loa_session::RoleSelected), String> },
    Advised { session: SessionId, turn: NodeId, result: Result<Option<String>, String> },
    Plan(plan::Msg),
    Branch(branch::Msg),
    Transfer(transfer::Msg),
    Remote(remote::Msg),
}

impl std::fmt::Debug for Msg { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("sessions::Msg") } }

/// The harness and session a config is being built for.
pub struct Target<'a> {
    pub session: &'a SessionId,
    pub harness: &'a str,
    pub capabilities: Capabilities,
    pub resume: bool,
}

/// Where an open session's DOM comes from.
pub enum Source {
    /// A session in this machine's library.
    Local,
    /// A peer's session, mirrored over the network.
    Remote(remote::Remote),
    /// A subagent's transcript, read from the harness of session `parent`.
    Child { parent: SessionId },
    /// A read-only copy shown in a window of its own, named by `title` or its summary.
    Copy { title: Option<String> },
}

/// A session on disk and not open: its sidebar row and its place in the fork family.
#[derive(Clone, Debug)]
pub struct Stored {
    pub summary: SessionSummary,
    pub parent: Option<String>,
    pub forked_at: Option<u64>,
    /// Read when the Session tree needs them.
    pub turns: Option<Turns>,
}

impl Stored {
    fn of(dom: &Dom, summary: SessionSummary) -> Self {
        let root = dom.root();
        let parent = root.and_then(|r| r.str_attr(attr::PARENT_SESSION)).map(str::to_owned);
        let forked_at = root.and_then(|r| r.int_attr(attr::FORKED_AT)).and_then(|s| u64::try_from(s).ok());
        Self { summary, parent, forked_at, turns: None }
    }
}

pub struct Session {
    pub source: Source,
    /// `None` for sessions read into memory.
    pub writer: Option<Arc<SessionWriter>>,
    pub dom: Dom,
    pub harness: Option<Arc<dyn HarnessSession>>,
    /// A prompt went out (or the session starts for one) and its turn hasn't ended.
    pub sent: bool,
    summary: Option<SessionSummary>,
    /// The composer's unsent content while another session is shown.
    pub draft: Option<chat::composer::Draft>,
    /// The transcript view of this session where it is shown outside the center: a window, a peer screen, a subagent tab.
    pub view: Option<chat::transcript::State>,
    /// Saved transcript scroll offset while another session or screen is shown (`None` = following the end).
    pub scroll: Option<f32>,
    pub cards: decisions::Cards,
    pub plan: Option<plan::Plan>,
    pub role: roles::Role,
    hooks: Option<TurnHooks>,
    pub subagents: panels::subagents::Tabs,
    /// Turn rows for the Session tree, once read; turns started since are added.
    pub turns: Option<Vec<(NodeId, u64)>>,
    /// Its project was offered a project tab.
    pub tabbed: bool,
    /// A model or effort picked while its harness wasn't running, applied when it resumes.
    pub model_pick: std::cell::RefCell<Option<settings::models::Pending>>,
    /// The `<surface>` elements recorded in it, by surface.
    pub surfaces: Vec<(loa_contracts::surface::SurfaceUri, NodeId)>,
}

impl Session {
    fn new(source: Source, writer: Option<Arc<SessionWriter>>, dom: Dom) -> Self {
        let summary = SessionSummary::from_dom(&dom, false);
        Self {
            source, writer, dom, harness: None, sent: false, summary, draft: None, view: None, scroll: None, cards: decisions::Cards::default(), plan: None,
            role: roles::Role::default(), hooks: None, subagents: panels::subagents::Tabs::default(), turns: None, tabbed: false, surfaces: Vec::new(), model_pick: Default::default(),
        }
    }
    /// The running harness's id, else the `harness` attribute of its `<session>`.
    pub fn harness_id(&self) -> Option<&str> { self.harness.as_ref().map(|h| h.harness()).or_else(|| self.dom.root()?.str_attr(attr::HARNESS)) }
    /// Whether a turn runs or waits in the DOM.
    pub fn turn_busy(&self) -> bool { busy(&self.dom) }
    /// Whether a turn runs, waits, or was asked for.
    pub fn busy(&self) -> bool { self.sent || self.turn_busy() }
    pub fn summary(&self) -> Option<&SessionSummary> { self.summary.as_ref() }
    pub fn cwd(&self) -> Option<PathBuf> { self.dom.root()?.str_attr(attr::CWD).map(PathBuf::from) }
    pub fn mode(&self) -> SessionMode { self.dom.root().and_then(|root| root.str_attr(attr::MODE)).and_then(SessionMode::parse).unwrap_or(SessionMode::Normal) }
    pub fn is_local(&self) -> bool { matches!(self.source, Source::Local) }
    /// Commits `draft` to the session's journal; a session read into memory takes none.
    pub fn commit(&self, draft: Draft) -> loa_util::error::Result<Patch> { self.writer.as_ref().map_or_else(|| fail(Errc::Unsupported, "this session is read only"), |w| w.commit(draft)) }
    /// Reads the journal's DOM, which may be ahead of [`Session::dom`] by the patches its feed hasn't delivered.
    pub fn with_journal<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { if let Some(writer) = &self.writer { writer.with_dom(read) } else { read(&self.dom) } }
    pub fn remote(&self) -> Option<&remote::Remote> { if let Source::Remote(remote) = &self.source { Some(remote) } else { None } }
    /// Re-reads the summary; `true` when it changed.
    fn resummarize(&mut self) -> bool {
        let summary = SessionSummary::from_dom(&self.dom, false);
        summary != std::mem::replace(&mut self.summary, summary.clone())
    }
}

pub struct State {
    pub open: HashMap<SessionId, Session>,
    pub active: Option<SessionId>,
    /// The session whose harness is starting or resuming.
    pub starting: Option<SessionId>,
    /// Sessions on disk that aren't open, and peers' sessions offered to this node.
    pub stored: HashMap<SessionId, Stored>,
    /// The approval mode changed while a turn ran: the active session restarts once it ends.
    restart_for_access: bool,
    /// The turn hooks of the session starting, kept until it runs.
    starting_hooks: Option<TurnHooks>,
    /// The branch being started.
    branching: Option<(SessionId, branch::Branching)>,
    /// The import and export screen.
    pub transfer: transfer::State,
    gate: Arc<loa_session::plan::PlanGate>,
    roles: roles::Cache,
}

impl Default for State {
    fn default() -> Self {
        let (open, stored, gate) = (HashMap::new(), HashMap::new(), loa_session::plan::PlanGate::new());
        Self { open, active: None, starting: None, stored, restart_for_access: false, starting_hooks: None, branching: None, transfer: Default::default(), gate, roles: Default::default() }
    }
}

impl State {
    pub fn active(&self) -> Option<&Session> { self.open.get(self.active.as_ref()?) }
    pub fn active_mut(&mut self) -> Option<&mut Session> { self.open.get_mut(self.active.as_ref()?) }
    pub fn get(&self, id: &str) -> Option<&Session> { self.open.get(id) }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Session> { self.open.get_mut(id) }
    pub fn is_active(&self, id: &str) -> bool { self.active.as_ref().is_some_and(|active| active.as_str() == id) }
    /// The session whose harness is starting.
    pub fn starting(&self) -> Option<&Session> { self.open.get(self.starting.as_ref()?) }
    /// Whether session `id` runs a turn on a live or starting harness.
    pub fn running(&self, id: &str) -> bool { self.open.get(id).is_some_and(|s| s.busy() && (s.harness.is_some() || self.starting.as_ref().is_some_and(|st| st.as_str() == id))) }
    /// The summary of session `id`, open or stored.
    pub fn summary(&self, id: &str) -> Option<&SessionSummary> { self.open.get(id).filter(|s| s.is_local()).and_then(Session::summary).or_else(|| self.stored.get(id).map(|s| &s.summary)) }
    /// The sidebar's rows: open local sessions and every stored one not open here.
    pub fn rows(&self) -> impl Iterator<Item = &SessionSummary> {
        let open = self.open.values().filter(|s| s.is_local()).filter_map(Session::summary);
        let stored = self.stored.iter().filter(|(id, _)| !self.open.get(id.as_str()).is_some_and(Session::is_local)).map(|(_, s)| &s.summary);
        open.chain(stored)
    }
}

/// The `<turn>` children of the session root, oldest first.
pub fn turns(dom: &Dom) -> impl Iterator<Item = &loa_core::Node> { dom.root().into_iter().flat_map(|root| dom.children_of_kind(root.id, ElementKind::Turn)) }

/// Whether a turn runs or waits.
pub fn busy(dom: &Dom) -> bool { turns(dom).any(|turn| matches!(turn.str_attr(attr::STATUS).and_then(TurnStatus::parse), Some(TurnStatus::Running | TurnStatus::Waiting))) }

/// The top bar status: the latest turn's state unless it finished normally.
pub fn turn_status(dom: &Dom) -> Option<&'static str> {
    match turns(dom).last()?.str_attr(attr::STATUS).and_then(TurnStatus::parse)? {
        TurnStatus::Running => Some("Running"),
        TurnStatus::Waiting => Some("Waiting"),
        TurnStatus::Cancelled => Some("Interrupted"),
        TurnStatus::Error => Some("Error"),
        TurnStatus::Done => None,
    }
}

/// The change `patch` (applied to `dom`) stands for, besides itself.
fn derive(session: &SessionId, dom: &Dom, patch: &Patch) -> Option<Change> {
    let session = session.clone();
    let node = dom.get(patch.node)?;
    let status = || node.str_attr(attr::STATUS);
    match (&patch.op, node.kind) {
        (Op::Insert { .. }, ElementKind::Turn) => Some(Change::TurnStarted { session, turn: node.id }),
        (Op::Insert { .. }, ElementKind::Compaction) => Some(Change::Compaction { session, node: node.id }),
        (Op::Set { name, .. }, ElementKind::Decision) if name != attr::STATUS => None,
        (Op::Insert { .. } | Op::Set { .. }, ElementKind::Decision) => match status().and_then(DecisionStatus::parse)? {
            DecisionStatus::Waiting => Some(Change::DecisionWaiting { session, decision: node.id }),
            DecisionStatus::Answered => Some(Change::DecisionAnswered { session, decision: node.id }),
            DecisionStatus::Expired | DecisionStatus::Cancelled => None,
        },
        (Op::Set { name, .. }, ElementKind::Turn) if name == attr::STATUS => match status().and_then(TurnStatus::parse)? {
            status @ (TurnStatus::Done | TurnStatus::Error | TurnStatus::Cancelled) => Some(Change::TurnEnded { session, turn: node.id, status }),
            TurnStatus::Running | TurnStatus::Waiting => None,
        },
        _ => None,
    }
}

/// Applies one feed event to `dom`; the patch applied, if any.
fn apply(dom: &mut Dom, event: Event) -> loa_util::error::Result<Option<Arc<Patch>>> {
    let seq = dom.seq();
    match event {
        Event::Patch(patch) if patch.seq <= seq => Ok(None),
        Event::Patch(patch) => dom.apply(&patch).map(|()| Some(patch)),
        Event::Appends(appends) if appends.last_seq <= seq => Ok(None),
        Event::Appends(appends) => {
            let patch = Patch { seq: appends.first_seq, node: appends.node, ts: appends.ts, op: Op::Append { text: appends.text } };
            dom.apply(&patch)?;
            for seq in appends.first_seq + 1..=appends.last_seq {
                dom.apply(&Patch { seq, node: patch.node, ts: patch.ts, op: Op::Append { text: String::new() } })?;
            }
            Ok(Some(Arc::new(patch)))
        }
        Event::Lagged { .. } => Ok(None),
    }
}

/// Hands `change` to the reacting features: appended text only to the views that draw it; a session not run here
/// only to its transcript and cards.
pub fn react(app: &mut App, change: &Change) -> Task<Message> {
    if let Change::Patch(_, patch) = change
        && matches!(patch.op, Op::Append { .. })
    {
        return Task::batch([chat::changed(app, change), panels::subagents::changed(app, change)]);
    }
    let id = match change {
        Change::Activated(_) => None,
        Change::Loaded(id) | Change::Patch(id, _) | Change::Closed(id) => Some(id),
        Change::TurnStarted { session, .. } | Change::TurnEnded { session, .. } | Change::DecisionWaiting { session, .. } | Change::DecisionAnswered { session, .. } | Change::Compaction { session, .. } => Some(session),
    };
    if id.and_then(|id| app.sessions.get(id.as_str())).is_some_and(|s| !s.is_local()) {
        return Task::batch([chat::changed(app, change), decisions::changed(app, change)]);
    }
    if let Change::Loaded(id) | Change::Patch(id, _) | Change::Activated(Some(id)) = change { sync_summary(app, id) }
    if let Change::Activated(Some(_)) = change { app.shell.screen = None }
    Task::batch([
        changed(app, change),
        chat::changed(app, change),
        panels::agents::changed(app, change),
        panels::subagents::changed(app, change),
        panels::tree::changed(app, change),
        decisions::changed(app, change),
        settings::projects::changed(app, change),
        tools::changed(app, change),
        surfaces::changed(app, change),
        settings::models::changed(app, change),
        settings::peers::changed(app, change),
        settings::updates::changed(app, change),
        sandbox::changed(app, change),
        settings::harness::changed(app, change),
        settings::workflows::changed(app, change),
    ])
}

/// Re-reads the summary of session `id`; the sidebar reorders when it changed.
fn sync_summary(app: &mut App, id: &SessionId) { if app.sessions.get_mut(id.as_str()).is_some_and(Session::resummarize) { crate::shell::sidebar::reorder(app) } }

/// The sessions' own reactions: the plan gate, roles and advisor at turn ends, compacted successors and branches.
fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(Some(id)) => {
            plan::restore(app);
            Task::batch([roles::locate_if_missing(app), branch::activated(app, id)])
        }
        Change::Activated(None) => roles::locate_if_missing(app),
        Change::Loaded(id) if app.sessions.is_active(id.as_str()) => {
            plan::restore(app);
            Task::none()
        }
        Change::Patch(id, patch) => {
            // Notes a turn the session just gained, so the Session tree shows it before the next journal read.
            if let Op::Insert { parent, kind: ElementKind::Turn, .. } = &patch.op
                && let Some(session) = app.sessions.get_mut(id.as_str())
                && session.dom.root().is_some_and(|root| root.id == *parent)
                && let Some(turns) = session.turns.as_mut().filter(|t| !t.iter().any(|(n, _)| *n == patch.node))
            {
                turns.push((patch.node, patch.seq));
            }
            Task::none()
        }
        Change::DecisionWaiting { session, decision } => plan::gate(app, session, *decision),
        Change::TurnEnded { session, turn, status } => {
            let plan = if *status == TurnStatus::Done { plan::review(app, session, *turn) } else { Task::none() };
            let role = roles::turn_ended(app, session);
            let advise = if *status == TurnStatus::Done { hooks::advise(app, session, *turn) } else { Task::none() };
            Task::batch([plan, role, advise])
        }
        _ => Task::none(),
    }
}

/// The full config of a session on `target`: the base from the workspace and settings (and `dom` when resumed), then every feature's part.
pub fn config(app: &App, target: &Target<'_>, dom: Option<&Dom>) -> SessionConfig {
    let workspace = &app.shell.workspace;
    let attr = |name| dom.and_then(Dom::root).and_then(|root| root.str_attr(name));
    let mut c = SessionConfig {
        session_id: target.session.to_string(),
        node: app.services.node.key.clone(),
        cwd: attr(attr::CWD).map_or_else(|| workspace.cwd.clone(), PathBuf::from),
        project: attr(attr::PROJECT).map(str::to_owned).or_else(|| workspace.project.clone()),
        mode: Some(attr(attr::MODE).and_then(SessionMode::parse).unwrap_or(SessionMode::Normal)),
        executable: app.services.harnesses.get(target.harness).and_then(|h| h.executable.clone()),
        approval_mode: app.harness.access.clone(),
        ..SessionConfig::default()
    };
    plan::contribute(app, &mut c, target);
    tools::contribute(app, &mut c, target);
    surfaces::contribute(app, &mut c, target);
    settings::models::contribute(app, &mut c, target);
    settings::projects::contribute(app, &mut c, target);
    settings::updates::contribute(app, &mut c, target);
    settings::workflows::contribute(app, &mut c, target);
    let host: [Vec<ToolSpec>; 4] = [tools::host_tools(app, target), surfaces::host_tools(app, target), settings::projects::host_tools(app, target), sandbox::host_tools(app, target)];
    c.host_tools.extend(host.into_iter().flatten());
    c
}

/// Locates omp's config and reads the sessions on disk.
pub fn boot(app: &mut App) -> Task<Message> { Task::batch([roles::locate(app), ops::read_stored(app)]) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::ConfigLocated(result) => roles::located(app, result),
        Msg::RoleSet { session, result } => roles::set(app, session, result),
        Msg::Advised { session, turn, result } => hooks::advised(app, &session, turn, result),
        Msg::Plan(msg) => plan::update(app, msg),
        Msg::Branch(msg) => branch::update(app, msg),
        Msg::Transfer(msg) => transfer::update(app, msg),
        Msg::Remote(msg) => remote::update(app, msg),
        msg => ops::update(app, msg),
    }
}

/// Rewrites `prompt` before it goes to `session`: the role note, the rules and advisor note, plan mode, then the updater's part.
fn before_send(app: &mut App, session: &SessionId, prompt: &mut Prompt) {
    roles::before_send(app, session, prompt);
    hooks::before_send(app, session, prompt);
    plan::before_send(app, session, prompt);
    settings::updates::before_send(app, session, prompt);
}

/// The active session's turn ended: queued prompts go out unless a role switch is due first.
fn turn_ended(app: &mut App) -> Task<Message> { if roles::hold(app) { Task::none() } else { chat::composer::release(app) } }

pub fn subscription(app: &App) -> Subscription<Message> { feed::subscription(app) }

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.model", "", "", |app, model| {
        if model.is_empty() {
            app.notify("Name the model: /model <provider/model>, or pick one in the model picker");
            return Task::none();
        }
        settings::models::set_model(app, model)
    })
    .hidden()
    .slash("model", "Switch this session's model: /model <provider/model>"),
    Command::new("sessions.role", "", "", |app, name| roles::role(app, name.to_owned())).hidden().slash("role", "Switch to one of omp's model roles: /role <name>"),
    Command::new("sessions.delete", "Delete session", "Session", |app, _| app.sessions.active.clone().map_or_else(Task::none, |id| delete(app, id.as_str()))).session(),
    Command::new("sessions.role.", "", "Model roles", |app, name| roles::role(app, name.to_owned())).each(roles::rows),
];
