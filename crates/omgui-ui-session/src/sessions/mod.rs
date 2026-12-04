pub mod branch;
pub mod btw;
pub mod delegation;
pub mod feed;
mod hooks;
pub mod jobs;
pub mod mcp_auth;
mod ops;
mod title;
pub mod plan;
pub mod remote;
pub mod rewind;
mod roles;
pub use roles::{candidates as roles_candidates, locate_if_missing as locate_roles};
pub mod subagents;
pub mod transfer;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use iced::{Subscription, Task};
use omgui_bus::{Event, SessionId, SessionWriter};
use omgui_contracts::harness::{BtwRecord, Capabilities, Feature, HarnessSession, Prompt, SessionConfig, SessionEvent, SessionState};
use omgui_contracts::session::SessionSummary;
use omgui_contracts::tools::ToolSpec;
use omgui_core::{DecisionStatus, Dom, Draft, ElementKind, JobKind, JobStatus, Node, NodeId, Op, Patch, PatchSink, SessionMode, TurnStatus, attr};
use omgui_session::hooks::TurnHooks;
use omgui_util::error::{Errc, Error, fail};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use crate::harness;
pub use feed::Feed;
pub use ops::{reserve_notice, resume, send_notice, send_recovered};
pub use ops::start_from_center;
pub use ops::{Spawn, SpawnStart, close, delete, interrupt, journal, load_child, new_session_id, open, open_copy, read_turns, release_worker, replace, restart_for_access, scan, spawn, start};
#[doc(hidden)]
pub use ops::activate;
pub use ops::interrupt_and_close;

#[derive(Clone, Debug)]
pub enum Change {
    Activated(Option<SessionId>),
    Loaded(SessionId),
    Patch(SessionId, Arc<Patch>),
    TurnStarted { session: SessionId, turn: NodeId },
    TurnEnded { session: SessionId, turn: NodeId, status: TurnStatus },
    DecisionWaiting { session: SessionId, decision: NodeId },
    DecisionAnswered { session: SessionId, decision: NodeId },
    Compaction { session: SessionId, node: NodeId },
    Closed(SessionId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How { New, Spawned, RecoveryFork, Delegated, Resumed }

type Started = Result<Arc<dyn HarnessSession>, Error>;

pub type Turns = Vec<(NodeId, u64, String)>;

#[derive(Clone)]
pub enum Msg {
    Feed(SessionId, u64, Feed),
    Event(usize, SessionId, SessionEvent),
    QueueEnded(usize, SessionId),
    BtwHistory { token: usize, session: SessionId, result: Result<Vec<BtwRecord>, String> },
    Started { id: SessionId, attempt: u64, how: How, prompt: Option<Prompt>, events: Option<Events>, access: Option<omgui_settings::app::ApprovalPreference>, result: Started },
    Renamed(SessionId, title::Operation, Result<(), String>),
    Sent(SessionId, Weak<dyn HarnessSession>, Prompt, Result<(), String>),
    NoticeReady(SessionId, Weak<dyn HarnessSession>),
    NoticeFailed(SessionId, Weak<dyn HarnessSession>, Option<crate::sessions::delegation::DelegatedSend>, String),
    DelegatedSendFailed(SessionId, Weak<dyn HarnessSession>, crate::sessions::delegation::DelegatedSend, Prompt, String),
    ShellDone(SessionId, Weak<dyn HarnessSession>, Prompt, Result<(), String>),
    DraftSent { session: SessionId, delivery: rewind::Delivery, shell: bool, rename: Option<title::Operation>, result: Result<(), String> },
    Interrupted(SessionId, Weak<dyn HarnessSession>, Result<(), String>),
    Stored { rows: Vec<(SessionId, Stored)>, problems: Vec<String>, empty: Vec<String> },
    Turns(Vec<(SessionId, Vec<(NodeId, u64)>, Option<Turns>)>),
    ConfigLocated(Result<PathBuf, String>),
    McpAuth(mcp_auth::Msg),
    RoleSet { session: SessionId, result: Result<(String, omgui_session::RoleSelected), String> },
    Advised { session: SessionId, turn: NodeId, result: Result<Option<String>, String> },
    Plan(plan::Msg),
    Transfer(transfer::Msg),
    Remote(remote::Msg),
    Rewound { session: SessionId, writer: Arc<SessionWriter>, result: rewind::Finished },
    RecoverRewind { session: SessionId, fork: bool },
    ResolveDraftDelivery { session: SessionId, restore: bool },
    StatsLoaded { session: SessionId, result: Result<omgui_contracts::harness::SessionStats, String> },
    StopSubagents(SessionId),
    Notify(Result<String, String>),
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


impl std::fmt::Debug for Msg { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("sessions::Msg") } }

pub struct Target<'a> {
    pub session: &'a SessionId,
    pub harness: &'a str,
    pub capabilities: Capabilities,
    pub resume: bool,
}

pub enum Source {
    Local,
    Remote(remote::Remote),
    Child { parent: SessionId },
    Copy { title: Option<String> },
}

#[derive(Clone, Debug)]
pub struct Stored {
    pub summary: SessionSummary,
    pub parent: Option<String>,
    pub forked_at: Option<u64>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub delegated: bool,
    attached_delegation: bool,
    pub turns: Option<Turns>,
}

fn attached_delegation(dom: &Dom) -> bool {
    dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()
        && root.bool_attr(attr::DELEGATION_DETACHED) != Some(true))
}

impl Stored {
    fn of(dom: &Dom, summary: SessionSummary) -> Self {
        let root = dom.root();
        let parent = root.and_then(|r| r.str_attr(attr::PARENT_SESSION)).map(str::to_owned);
        let forked_at = root.and_then(|r| r.int_attr(attr::FORKED_AT)).and_then(|s| u64::try_from(s).ok());
        let harness = root.and_then(|r| r.str_attr(attr::HARNESS)).map(str::to_owned);
        let model = root.and_then(|r| r.str_attr(attr::MODEL)).map(str::to_owned);
        let delegated = root.is_some_and(|r| r.attr(attr::DELEGATED_ACCESS).is_some());
        Self { summary, parent, forked_at, harness, model, delegated, attached_delegation: attached_delegation(dom), turns: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Queue {
    pub steering: Vec<String>,
    pub follow_up: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dictation {
    pub capture: String,
    pub state: String,
    pub preview: String,
    pub stopping: bool,
    pub confirmed: bool,
    pub cancelled: bool,
}

pub type Events = Arc<tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<SessionEvent>>>;

impl Queue {
    pub fn is_empty(&self) -> bool { self.steering.is_empty() && self.follow_up.is_empty() }
}

pub struct Session {
    pub source: Source,
    pub writer: Option<Arc<SessionWriter>>,
    pub feed_generation: u64,
    pub dom: Dom,
    pub harness: Option<Arc<dyn HarnessSession>>,
    mcp_auth: mcp_auth::State,
    pub events: Option<Events>,
    pub queue: Queue,
    pub dictation: Option<Dictation>,
    pub btw: Vec<BtwRecord>,
    pub btw_draft: String,
    pub btw_target: Option<String>,
    pub restart_for_access: bool,
    pub sent: bool,
    pending_renames: usize,
    waiting_to_notify: bool,
    pub stop: bool,
    #[doc(hidden)]
    pub rewinding: bool,
    rewind_recovery: Option<rewind::Recovery>,
    rewind_draft: Option<NodeId>,
    draft_delivery: Option<rewind::Delivery>,
    summary: Option<SessionSummary>,
    attached_delegation: bool,
    pub scroll: Option<f32>,
    pub cards: Cards,
    pub plan: Option<plan::Plan>,
    pub role: roles::Role,
    hooks: Option<TurnHooks>,
    pub subagents: subagents::Tabs,
    pub turns: Option<Vec<(NodeId, u64)>>,
    pub tabbed: bool,
    pub model_pick: std::cell::RefCell<Option<ModelPick>>,
    pub surfaces: Vec<(omgui_contracts::surface::SurfaceUri, NodeId)>,
    pub stats: Option<omgui_contracts::harness::SessionStats>,
}

/// A session's decision cards; the decisions feature owns what is inside and creates it on first use.
#[derive(Default)]
pub struct Cards(Option<Box<dyn std::any::Any>>);

impl Cards {
    pub fn get<T: 'static>(&self) -> Option<&T> { self.0.as_ref()?.downcast_ref() }
    pub fn get_mut<T: Default + 'static>(&mut self) -> &mut T {
        let cards = self.0.get_or_insert_with(|| Box::new(T::default()));
        if !cards.is::<T>() { *cards = Box::new(T::default()) }
        cards.downcast_mut().expect("decision cards hold one type")
    }
}

/// Identifies one harness instance: a session's microphone guard never outlives the process it belongs to.
pub fn harness_instance(harness: &Arc<dyn HarnessSession>) -> usize { Arc::as_ptr(harness) as *const () as usize }

/// A model, role or effort pick made before the session's harness can take it; applied once it can.
#[derive(Clone, Debug, Default)]
pub struct ModelPick { pub harness: String, pub model: Option<(String, Option<String>)>, pub effort: Option<String> }

impl Session {
    fn new(source: Source, writer: Option<Arc<SessionWriter>>, dom: Dom) -> Self {
        static NEXT_FEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let feed_generation = NEXT_FEED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let summary = SessionSummary::from_dom(&dom);
        Self {
            attached_delegation: attached_delegation(&dom), source, writer, feed_generation, dom, harness: None, events: None, queue: Queue::default(), dictation: None,
            btw: Vec::new(), btw_draft: String::new(), btw_target: None, restart_for_access: false,
            pending_renames: 0, waiting_to_notify: false, sent: false, stop: false, rewinding: false, rewind_recovery: None, rewind_draft: None, draft_delivery: None, summary, scroll: None, cards: Cards::default(), plan: None,
            role: roles::Role::default(), hooks: None, subagents: subagents::Tabs::default(), turns: None, tabbed: false, surfaces: Vec::new(), model_pick: Default::default(),
            stats: None, mcp_auth: mcp_auth::State::default(),
        }
    }
    pub fn harness_id(&self) -> Option<&str> { self.harness.as_ref().map(|h| h.harness()).or_else(|| self.dom.root()?.str_attr(attr::HARNESS)) }
    pub fn events_id(&self) -> Option<usize> { self.events.as_ref().map(|events| Arc::as_ptr(events) as usize) }
    pub fn turn_busy(&self) -> bool { dom_busy(&self.dom) }
    pub fn live_harness(&self) -> Option<&Arc<dyn HarnessSession>> {
        self.harness.as_ref().filter(|harness| harness.state() != SessionState::Closed)
    }
    pub fn running(&self) -> bool {
        match self.live_harness() {
            // A submitted prompt can still be draining after the previous DOM turn finished.
            Some(harness) => self.turn_busy() || harness.has_pending_input(),
            None => !self.is_local() && self.turn_busy(),
        }
    }
    pub fn busy(&self) -> bool {
        // A send can outlive a process that crashed before publishing its first turn event.
        let send_pending = self.sent && self.harness.as_ref().is_none_or(|harness| harness.state() != SessionState::Closed);
        send_pending || self.running()
    }
    #[doc(hidden)]
    pub fn rewind_block(&self) -> Option<&'static str> {
        if self.rewinding { Some("Wait for the rewind to finish") }
        else { self.rewind_recovery.as_ref().and_then(rewind::Recovery::block_reason) }
    }
    /// Gate every prompt routed through this live process, including its child conversations.
    pub fn binding_send_block(&self) -> Option<&'static str> {
        self.rewind_block().or(self.restart_for_access.then_some("Wait for the session to apply the new access mode"))
    }
    pub fn summary(&self) -> Option<&SessionSummary> { self.summary.as_ref() }
    pub fn cwd(&self) -> Option<PathBuf> { self.cwd_attr().map(PathBuf::from) }
    /// The session's `cwd` attribute, when it names one.
    pub fn cwd_attr(&self) -> Option<&str> { self.dom.root()?.str_attr(attr::CWD).filter(|cwd| !cwd.is_empty()) }
    pub fn mode(&self) -> SessionMode { self.dom.root().and_then(|root| root.str_attr(attr::MODE)).and_then(SessionMode::parse).unwrap_or(SessionMode::Normal) }
    fn is_delegated(&self) -> bool { self.dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()) }
    pub fn is_local(&self) -> bool { matches!(self.source, Source::Local) }
    pub fn commit(&self, draft: Draft) -> omgui_util::error::Result<Patch> { self.writer.as_ref().map_or_else(|| fail(Errc::Unsupported, "this session is read only"), |w| w.commit(draft)) }
    pub fn with_journal<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { if let Some(writer) = &self.writer { writer.with_dom(read) } else { read(&self.dom) } }
    pub fn remote(&self) -> Option<&remote::Remote> { if let Source::Remote(remote) = &self.source { Some(remote) } else { None } }
    pub fn apply_btw(&mut self, record: BtwRecord) {
        match self.btw.iter_mut().find(|slot| slot.id == record.id) {
            Some(slot) => *slot = record,
            None => self.btw.insert(0, record),
        }
    }
    pub fn btw_running(&self) -> bool { self.btw.iter().any(BtwRecord::running) }
    pub fn merge_btw(&mut self, records: Vec<BtwRecord>) {
        for record in records.into_iter().rev() {
            match self.btw.iter_mut().find(|slot| slot.id == record.id) {
                Some(slot) if record.updated_at > slot.updated_at => *slot = record,
                Some(_) => {}
                None => self.btw.insert(0, record),
            }
        }
    }
    pub fn interrupt_btw(&mut self) {
        for record in &mut self.btw {
            match record.follow_ups.last_mut() {
                Some(turn) if turn.status == "running" => turn.status = "interrupted".into(),
                None if record.status == "running" => record.status = "interrupted".into(),
                _ => {}
            }
        }
    }
    pub fn btw_delta(&mut self, id: &str, delta: &str) {
        let Some(record) = self.btw.iter_mut().find(|record| record.id == id) else { return };
        match record.follow_ups.last_mut() {
            Some(turn) => turn.answer.push_str(delta),
            None => record.answer.push_str(delta),
        }
    }
    fn resummarize(&mut self) -> bool {
        let summary = SessionSummary::from_dom(&self.dom);
        let attached = attached_delegation(&self.dom);
        let was_attached = std::mem::replace(&mut self.attached_delegation, attached);
        summary != std::mem::replace(&mut self.summary, summary.clone()) || attached != was_attached
    }
}

pub struct State {
    pub open: HashMap<SessionId, Session>,
    pub active: Option<SessionId>,
    pub starting: Option<SessionId>,
    pub stored: HashMap<SessionId, Stored>,
    starting_hooks: Option<TurnHooks>,
    branching: Option<(SessionId, branch::Branching)>,
    pub transfer: transfer::State,
    roles: roles::Cache,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn sessions(&self) -> &State;
    fn sessions_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn sessions(&self) -> &State { self.state() }
    fn sessions_mut(&mut self) -> &mut State { self.state_mut() }
}


impl Default for State {
    fn default() -> Self {
        let (open, stored) = (HashMap::new(), HashMap::new());
        Self { open, active: None, starting: None, stored, starting_hooks: None, branching: None, transfer: Default::default(), roles: Default::default() }
    }
}

impl State {
    pub fn active(&self) -> Option<&Session> { self.open.get(self.active.as_ref()?) }
    pub fn active_mut(&mut self) -> Option<&mut Session> { self.open.get_mut(self.active.as_ref()?) }
    pub fn get(&self, id: &str) -> Option<&Session> { self.open.get(id) }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Session> { self.open.get_mut(id) }
    pub fn is_active(&self, id: &str) -> bool { self.active.as_ref().is_some_and(|active| active.as_str() == id) }
    pub fn starting(&self) -> Option<&Session> { self.open.get(self.starting.as_ref()?) }
    pub fn summary(&self, id: &str) -> Option<&SessionSummary> { self.open.get(id).filter(|s| s.is_local()).and_then(Session::summary).or_else(|| self.stored.get(id).map(|s| &s.summary)) }
    pub fn is_delegated(&self, id: &str) -> bool {
        self.get(id).filter(|s| s.is_local()).map_or_else(
            || self.stored.get(id).is_some_and(|s| s.delegated),
            |s| s.dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()),
        )
    }
    pub fn is_attached_delegation(&self, id: &str) -> bool {
        self.get(id).filter(|s| s.is_local()).map_or_else(
            || self.stored.get(id).is_some_and(|s| s.attached_delegation),
            |s| s.attached_delegation,
        )
    }
    pub fn harness_model(&self, id: &str) -> (Option<&str>, Option<&str>) {
        if let Some(session) = self.get(id).filter(|s| s.is_local()) {
            return (session.harness_id(), session.dom.root().and_then(|root| root.str_attr(attr::MODEL)));
        }
        self.stored.get(id).map_or((None, None), |s| (s.harness.as_deref(), s.model.as_deref()))
    }
    pub fn rows(&self) -> impl Iterator<Item = &SessionSummary> {
        let open = self.open.values().filter(|s| s.is_local()).filter_map(Session::summary);
        let stored = self.stored.iter().filter(|(id, _)| !self.open.get(id.as_str()).is_some_and(Session::is_local)).map(|(_, s)| &s.summary);
        open.chain(stored)
    }
}

pub fn turns(dom: &Dom) -> impl Iterator<Item = &omgui_core::Node> { dom.root().into_iter().flat_map(|root| dom.children_of_kind(root.id, ElementKind::Turn)) }

pub fn dom_busy(dom: &Dom) -> bool {
    turns(dom).any(omgui_core::Node::is_open_turn)
        || dom.root().into_iter().flat_map(|root| dom.children_of_kind(root.id, ElementKind::Job)).any(|job| {
            job.str_attr(attr::KIND) == Some(JobKind::Shell.as_str()) && job.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str())
        })
}

pub fn turn_status(dom: &Dom) -> Option<&'static str> {
    match turns(dom).last()?.str_attr(attr::STATUS).and_then(TurnStatus::parse)? {
        TurnStatus::Running => Some("Running"),
        TurnStatus::Waiting => Some("Waiting"),
        TurnStatus::Cancelled => Some("Interrupted"),
        TurnStatus::Error => Some("Error"),
        TurnStatus::Done => None,
    }
}

fn derive(session: &SessionId, dom: &Dom, patch: &Patch) -> Option<Change> {
    let session = session.clone();
    let node = dom.get(patch.node)?;
    let status = || node.str_attr(attr::STATUS);
    match (&patch.op, node.kind) {
        (Op::Insert { .. }, ElementKind::Turn) => Some(Change::TurnStarted { session, turn: node.id }),
        (Op::Set { name, .. }, ElementKind::Compaction) if name != attr::STATUS => None,
        (Op::Insert { .. } | Op::Set { .. }, ElementKind::Compaction) if status().is_none_or(|s| s == JobStatus::Done.as_str()) => Some(Change::Compaction { session, node: node.id }),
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

fn apply(dom: &mut Dom, event: Event) -> omgui_util::error::Result<Option<Arc<Patch>>> {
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

pub fn react(app: &mut App, change: &Change) -> Task<Message> {
    if let Change::Patch(_, patch) = change
        && matches!(patch.op, Op::Append { .. })
    {
        let mut tasks = crate::hooks::changed_chat(app, change);
        tasks.extend(crate::hooks::changed_appended(app, change));
        return Task::batch(tasks);
    }
    let id = match change {
        Change::Activated(_) => None,
        Change::Loaded(id) | Change::Patch(id, _) | Change::Closed(id) => Some(id),
        Change::TurnStarted { session, .. } | Change::TurnEnded { session, .. } | Change::DecisionWaiting { session, .. } | Change::DecisionAnswered { session, .. } | Change::Compaction { session, .. } => Some(session),
    };
    if let Change::Loaded(id) | Change::Patch(id, _) | Change::Activated(Some(id)) = change { sync_summary(app, id) }
    if id.and_then(|id| app.sessions().get(id.as_str())).is_some_and(|s| !s.is_local()) {
        let mut tasks = crate::hooks::changed_chat(app, change);
        tasks.extend(crate::hooks::changed_decisions(app, change));
        return Task::batch(tasks);
    }
    if let Change::Activated(Some(_)) = change { app.shell.screen = None }
    let mut tasks = vec![changed(app, change), mcp_auth::changed(app, change)];
    tasks.extend(crate::hooks::changed_chat(app, change));
    tasks.extend(crate::hooks::changed_panels(app, change));
    tasks.extend(crate::hooks::changed_decisions(app, change));
    tasks.extend(crate::hooks::changed(app, change));
    tasks.push(harness::changed(app, change));
    Task::batch(tasks)
}

fn sync_summary(app: &mut App, id: &SessionId) { if app.sessions_mut().get_mut(id.as_str()).is_some_and(Session::resummarize) { omgui_ui_core::shell::sidebar::reorder(app) } }

fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(Some(id)) => {
            plan::restore(app);
            Task::batch([maybe_restart(app, id), roles::locate_if_missing(app), branch::activated(app, id), follow_active(app), branch::refresh_stats(app, id)])
        }
        Change::Activated(None) => Task::batch([roles::locate_if_missing(app), follow_active(app)]),
        Change::Loaded(id) if app.sessions().is_active(id.as_str()) => {
            plan::restore(app);
            follow_active(app)
        }
        Change::Patch(id, patch) => {
            if app.shell.ask.as_ref().is_some_and(|ask| &ask.session == id) && cancellable_subagents(app, id).next().is_none() {
                app.shell.ask = None;
            }
            if let Op::Insert { parent, kind: ElementKind::Turn, .. } = &patch.op
                && let Some(session) = app.sessions_mut().get_mut(id.as_str())
                && session.dom.root().is_some_and(|root| root.id == *parent)
                && let Some(turns) = session.turns.as_mut().filter(|t| !t.iter().any(|(n, _)| *n == patch.node))
            {
                turns.push((patch.node, patch.seq));
            }
            if matches!(&patch.op, Op::Set { name, .. } if name == "x-advisor-cost") {
                return branch::refresh_stats(app, id);
            }
            Task::none()
        }
        Change::DecisionWaiting { session, decision } => plan::gate(app, session, *decision),
        Change::TurnStarted { session, .. } => {
            if app.shell.ask.as_ref().is_some_and(|ask| &ask.session == session) {
                app.shell.ask = None;
            }
            Task::none()
        }
        Change::TurnEnded { session, turn, status } => {
            let stopped = app.sessions_mut().get_mut(session.as_str()).is_some_and(|s| std::mem::take(&mut s.stop));
            let plan = if *status == TurnStatus::Done { plan::review(app, session, *turn) } else { Task::none() };
            let role = roles::turn_ended(app, session);
            let advise = if *status == TurnStatus::Done { hooks::advise(app, session, *turn) } else { Task::none() };
            if *status == TurnStatus::Cancelled && stopped { ask_stop_subagents(app, session) }
            Task::batch([plan, role, advise, branch::refresh_stats(app, session)])
        }
        _ => Task::none(),
    }
}

pub fn folder(app: &App, id: Option<&str>) -> PathBuf {
    id.and_then(|id| app.sessions().get(id)).and_then(Session::cwd).unwrap_or_else(|| app.shell.workspace.cwd.clone())
}

fn follow_active(app: &mut App) -> Task<Message> {
    let cwd = folder(app, app.sessions().active.as_ref().map(SessionId::as_str));
    sync_project_tabs(app);
    crate::hooks::follow(app, cwd)
}

/// Opens a project tab for every newly opened session that names a project.
pub fn sync_project_tabs(app: &mut App) {
    let mut fresh = Vec::new();
    for session in app.sessions_mut().open.values_mut().filter(|s| !s.tabbed) {
        let Some(root) = session.dom.root() else { continue };
        fresh.extend(root.str_attr(attr::PROJECT).filter(|project| !project.is_empty()).map(str::to_owned));
        session.tabbed = true;
    }
    for project in fresh {
        omgui_ui_core::shell::workspace::add_project_tab(app, &project);
    }
}

pub fn send(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> {
    match app.sessions().get(id.as_str()).map(|s| &s.source) {
        None | Some(Source::Local) => ops::send(app, id, prompt),
        Some(Source::Remote(_)) => remote::send(app, &id, prompt),
        Some(Source::Child { .. }) => crate::hooks::subagents_send(app, &id, prompt),
        Some(Source::Copy { .. }) => {
            app.notify("This transcript is a read-only copy");
            crate::hooks::unsent(app, Some(&id), &prompt.text)
        }
    }
}

pub fn can_send(app: &App, key: Option<&SessionId>) -> Result<(), String> {
    let Some(session) = key.and_then(|id| app.sessions().get(id.as_str())) else { return Ok(()) };
    match &session.source {
        Source::Local => session.rewind_block().map_or(Ok(()), |reason| Err(reason.to_owned())),
        Source::Remote(remote) => remote.can_send(),
        Source::Child { .. } => key.map_or(Ok(()), |key| crate::hooks::subagents_can_send(app, key)),
        Source::Copy { .. } => Err(String::new()),
    }
}

pub fn busy(app: &App, key: Option<&SessionId>) -> bool {
    let Some(id) = key else { return app.sessions().starting().is_some_and(|s| s.sent) };
    app.sessions().get(id.as_str()).is_some_and(Session::busy)
}

pub fn running(app: &App, key: Option<&SessionId>) -> bool {
    key.and_then(|id| app.sessions().get(id.as_str())).is_some_and(Session::running)
}

pub fn steerable(app: &App, key: Option<&SessionId>) -> bool {
    let harness = key.and_then(|id| app.sessions().get(id.as_str())).filter(|session| !session.restart_for_access).and_then(Session::live_harness).map(|h| h.harness());
    harness.is_some_and(|id| app.services.harnesses.get(id).is_some_and(|h| h.adapter.capabilities().queue_mid_turn))
}

pub fn rewindable(app: &App, session: &Session) -> impl Fn(NodeId) -> bool {
    let remote = matches!(session.source, Source::Remote(_));
    let adapter = session.harness_id().and_then(|id| app.services.harnesses.adapter(id))
        .filter(|adapter| session.is_local() && session.rewind_block().is_none() && adapter.capabilities().has(Feature::RewindInPlace));
    move |node| remote || adapter.as_ref().is_some_and(|adapter| adapter.can_rewind_message(&session.dom, node))
}

pub fn rewind(app: &mut App, id: &SessionId, node: NodeId) -> Task<Message> {
    match app.sessions().get(id.as_str()).map(|s| &s.source) {
        Some(Source::Local) => rewind::start(app, id, node),
        Some(Source::Remote(_)) => {
            app.notify("Only the owner rewinds this session; fork it to rewind a copy on this node");
            Task::none()
        }
        _ => Task::none(),
    }
}

pub const COMMANDS_EXT: &str = "available_commands_update";

pub fn harness_commands(dom: &Dom) -> Vec<(String, String)> {
    let Some(listed) = dom.iter().filter(|node| node.kind == ElementKind::Ext && node.str_attr(attr::TYPE) == Some(COMMANDS_EXT)).max_by_key(|node| node.id) else { return Vec::new() };
    let harness = listed.str_attr(attr::HARNESS).unwrap_or("harness");
    let json = serde_json::from_str::<serde_json::Value>(&listed.text).unwrap_or_default();
    let list = json.get("commands").or_else(|| json.get("availableCommands")).and_then(serde_json::Value::as_array);
    list.into_iter().flatten().filter_map(|command| {
        let name = command.get("name")?.as_str()?;
        let description = command.get("description").and_then(serde_json::Value::as_str).unwrap_or_default();
        Some((name.to_owned(), format!("{harness}: {description}")))
    }).collect()
}

pub fn config(app: &App, target: &Target<'_>, dom: Option<&Dom>) -> SessionConfig {
    let workspace = &app.shell.workspace;
    let attr = |name| dom.and_then(Dom::root).and_then(|root| root.str_attr(name));
    let access = harness::configured_access(app, target.harness);
    let base = SessionConfig {
        session_id: target.session.to_string(),
        node: app.services.node.key.clone(),
        cwd: attr(attr::CWD).map_or_else(|| workspace.cwd.clone(), PathBuf::from),
        project: attr(attr::PROJECT).map(str::to_owned).or_else(|| workspace.project.clone()),
        executable: app.services.harnesses.get(target.harness).and_then(|h| h.executable.clone()),
        approval_mode: access.map(|pref| pref.mode.clone()),
        approval_selection: access.map(|pref| pref.selection.clone()).filter(|id| !id.is_empty()),
        ..SessionConfig::default()
    };
    if let Some(access) = attr(attr::DELEGATED_ACCESS) {
        let mut config = SessionConfig {
            delegated_access: Some(omgui_contracts::harness::AccessLevel::parse(access).unwrap_or(omgui_contracts::harness::AccessLevel::ReadOnly)),
            approval_mode: None, model: attr(attr::MODEL).map(str::to_owned), effort: attr(attr::EFFORT).map(str::to_owned),
            named: true, ..base
        };
        crate::hooks::contribute_delegated(app, &mut config, target, attr(attr::PARENT_SESSION).map(str::to_owned));
        return config;
    }
    let projected = attr(attr::MODE).and_then(SessionMode::parse);
    let mode = app.services.harnesses.adapter(target.harness).and_then(|adapter| adapter.launch_session_mode(projected));
    let mut c = SessionConfig { mode, ..base.clone() };
    crate::hooks::contribute(app, &mut c, target);
    let host: Vec<ToolSpec> = crate::hooks::host_tools(app, &base, target).collect();
    c.host_tools.extend(host);
    c
}

pub fn boot(app: &mut App) -> Task<Message> { Task::batch([roles::locate(app), ops::read_stored(app)]) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::ConfigLocated(result) => roles::located(app, result),
        Msg::McpAuth(msg) => mcp_auth::update(app, msg),
        Msg::RoleSet { session, result } => roles::set(app, session, result),
        Msg::Advised { session, turn, result } => hooks::advised(app, &session, turn, result),
        Msg::Plan(msg) => plan::update(app, msg),
        Msg::Transfer(msg) => transfer::update(app, msg),
        Msg::Remote(msg) => remote::update(app, msg),
        Msg::Rewound { session, writer, result } => rewind::finished(app, session, writer, result),
        Msg::RecoverRewind { session, fork } => rewind::recover_to_new(app, session, fork),
        Msg::ResolveDraftDelivery { session, restore } => rewind::resolve_delivery(app, &session, restore),
        Msg::StatsLoaded { session, result } => {
            if let (Ok(stats), Some(open)) = (result, app.sessions_mut().get_mut(session.as_str())) {
                open.stats = Some(stats);
            }
            Task::none()
        }
        Msg::Notify(result) => {
            app.notify(match result { Ok(msg) | Err(msg) => msg });
            Task::none()
        }
        msg => ops::update(app, msg),
    }
}

fn before_send(app: &mut App, session: &SessionId, prompt: &mut Prompt) {
    roles::before_send(app, session, prompt);
    hooks::before_send(app, session, prompt);
    plan::before_send(app, session, prompt);
    crate::hooks::before_send(app, session, prompt);
}

fn running_job(job: &Node) -> bool { job.kind == ElementKind::Job && job.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()) }

pub fn running_jobs(dom: &Dom, kind: JobKind) -> impl Iterator<Item = &Node> {
    dom.iter().filter(move |job| running_job(job) && job.str_attr(attr::KIND) == Some(kind.as_str()) && job.bool_attr(attr::DELEGATION_DETACHED) != Some(true))
}

pub fn allows_cancel(job: &Node) -> bool { job.bool_attr(attr::CANCELLABLE) != Some(false) }

pub fn can_stop_job(job: &Node) -> bool { running_job(job) && allows_cancel(job) }

enum StopTarget<'a> {
    Native(&'a Arc<dyn HarnessSession>, &'a str),
    Delegated(&'a str),
}

fn cancellable_subagents<'a>(app: &'a App, parent: &'a SessionId) -> impl Iterator<Item = StopTarget<'a>> {
    let session = app.sessions().get(parent.as_str());
    let native = session.and_then(Session::live_harness).filter(|h| app.services.harnesses.has(h.harness(), Feature::CancelSubagent));
    session.into_iter().flat_map(|session| running_jobs(&session.dom, JobKind::Subagent)).filter(|job| allows_cancel(job)).filter_map(move |job| {
        if job.attr(attr::DELEGATED_ACCESS).is_some() {
            let id = job.str_attr(attr::SESSION)?;
            crate::hooks::is_active_child(app, parent.as_str(), id).then_some(StopTarget::Delegated(id))
        } else {
            let id = job.str_attr(attr::ID).filter(|id| !id.is_empty())?;
            Some(StopTarget::Native(native?, id))
        }
    })
}

fn ask_stop_subagents(app: &mut App, id: &SessionId) {
    let running = cancellable_subagents(app, id).count();
    if running == 0 || !app.sessions().is_active(id.as_str()) {
        return;
    }
    let (agent, are) = if running == 1 { ("agent", "is") } else { ("agents", "are") };
    app.ask(id.clone(), format!("{running} {agent} {are} still running. Stop them too?"), Message::from(Msg::StopSubagents(id.clone())));
}

fn turn_ended(app: &mut App, id: &SessionId) -> Task<Message> {
    if app.sessions().get(id.as_str()).is_some_and(|session| session.restart_for_access) {
        return maybe_restart(app, id);
    }
    if app.sessions().is_active(id.as_str()) && roles::hold(app) { return Task::none() }
    let queued = crate::hooks::release(app, id);
    Task::batch([queued, crate::hooks::release_delegation_results(app, id)])
}

#[doc(hidden)]
pub fn maybe_restart(app: &mut App, id: &SessionId) -> Task<Message> {
    let Some(retire) = ops::retire_for_access(app, id) else { return Task::none() };
    Task::batch([retire, crate::hooks::release(app, id), crate::hooks::release_delegation_results(app, id)])
}

fn undelivered(app: &mut App, id: &SessionId, prompt: Prompt, notice: String) -> Task<Message> {
    if let Some(session) = app.sessions_mut().get_mut(id.as_str()) { session.sent = false }
    app.notify(notice);
    let restored = crate::hooks::unsent_prompt(app, Some(id), prompt);
    Task::batch([restored, maybe_restart(app, id)])
}

const SMALL_MODEL: &str = "@smol";

fn small_model_available() -> bool { !cfg!(any(test, feature = "testing")) && omgui_util::exec::which("omp").is_some() }

pub fn subscription(app: &App) -> Subscription<Message> {
    Subscription::batch([feed::subscription(app), feed::events(app), mcp_auth::subscription(app)])
}

/// Whether a session is open: the `shown` predicate of commands that act on the active session.
pub fn has_active(app: &App) -> bool { app.sessions().active.is_some() }

pub const COMMANDS: &[Command] = &[
    Command::new("sessions.model", "", "", |app, model| {
        if model.is_empty() {
            app.notify("Name the model: /model <provider/model>, or pick one in the model picker");
            return Task::none();
        }
        crate::hooks::set_model(app, model)
    })
    .hidden()
    .slash("model", "Switch this session's model: /model <provider/model>"),
    Command::new("sessions.rename", "", "", ops::rename_active).hidden().slash("rename", "Rename this session: /rename <name>"),
    Command::new("sessions.clear", "Clear context", "Session", |app, _| ops::clear_context(app))
        .shown(|app| ops::active_has(app, Feature::ClearContext))
        .slash("clear", "Clear the conversation context in place"),
    Command::new("sessions.role", "", "", |app, name| roles::role(app, name.to_owned())).hidden().slash("role", "Switch to one of omp's model roles: /role <name>"),
    Command::new("sessions.delete", "Delete session", "Session", |app, _| app.sessions().active.clone().map_or_else(Task::none, |id| delete(app, id.as_str()))).shown(crate::sessions::has_active),
    Command::new("sessions.role.", "", "Model roles", |app, name| roles::role(app, name.to_owned())).each(roles::rows),
    Command::new("sessions.btw.", "", "", crate::hooks::btw_ask)
        .hidden()
        .when(crate::sessions::btw::available)
        .slash("btw", "Ask a side question about this session: /btw <question>"),
    Command::new("sessions.option.", "", "Session options", ops::set_option).each(ops::option_rows),
];

/// The harness that hosts a session's MCP apps: a live local one.
pub fn mcp_app_harness(session: &Session) -> Option<&Arc<dyn HarnessSession>> {
    session.harness.as_ref().filter(|h| session.is_local() && h.state() != SessionState::Closed)
}

/// The tool results that carry a session's MCP apps.
pub fn mcp_app_results(session: &Session) -> Vec<NodeId> {
    mcp_app_harness(session).and_then(|h| h.mcp_apps()).map_or_else(Vec::new, |apps| apps.borrow().iter().map(|app| app.result).collect())
}
