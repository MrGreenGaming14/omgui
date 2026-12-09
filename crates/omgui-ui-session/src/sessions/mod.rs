pub mod branch;
pub mod btw;
pub mod goal;
pub mod delegation;
pub mod jobs;
pub mod mcp_auth;
pub mod title;
pub mod plan;
pub mod remote;
pub mod rewind;
pub mod roles;
pub mod subagents;
pub mod transfer;

use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Weak};

use iced::Task;
use omgui_bus::{Event, SessionId, SessionWriter};
use omgui_contracts_harness::{BtwRecord, Capabilities, Feature, HarnessSession, NoticeSender, Prompt, SessionConfig, SessionEvent, SessionState};
use omgui_contracts_base::session::SessionSummary;
use omgui_core::{Dom, Draft, ElementKind, JobKind, JobStatus, Node, NodeId, Patch, PatchSink, SessionMode, TurnStatus, attr};
use omgui_session::hooks::TurnHooks;
use omgui_session::library::Library;
use omgui_settings::models::selector::Selector;
use omgui_util::error::{Errc, Error, fail};

use omgui_ui_core::app::{App, Message};
use crate::hooks::lifecycle;

/// What a session's journal feed delivers: a fresh snapshot, a batch of events, or its end.
#[derive(Clone, Debug)]
pub enum Feed {
    Synced(Arc<Dom>),
    Events(Vec<Event>),
    Ended,
}

pub type SpawnStart = Arc<dyn Fn(SessionConfig) -> Pin<Box<dyn Future<Output = Result<Arc<dyn HarnessSession>, String>> + Send>> + Send + Sync>;

/// A session to start in the background: its id, harness, how to start it and its first prompt.
#[derive(Clone)]
pub struct Spawn {
    pub id: SessionId,
    pub harness: String,
    pub start: SpawnStart,
    pub prompt: Option<Prompt>,
    pub delegated: Option<(SessionConfig, String)>,
}

pub fn new_session_id() -> String { omgui_util::text::unique("omgui") }

pub fn journal(app: &App) -> impl Fn(&str) -> omgui_util::error::Result<Arc<SessionWriter>> + Send + Sync + 'static {
    use omgui_util::error::Context;
    let library = Arc::clone(&app.services.library);
    move |id: &str| {
        let live = library.create(id).with_context(|| format!("can't create the worker session {id}"))?;
        Ok(live.writer)
    }
}

pub fn scan(library: &Library) -> (Vec<(SessionId, Stored)>, Vec<String>, Vec<String>) {
    let (mut rows, mut problems, mut empty) = (Vec::new(), Vec::new(), Vec::new());
    let keeps_history = |dom: &Dom| turns(dom).next().is_some() || omgui_session::rewind::has_recovery_state(dom)
        || dom.root().is_some_and(|root| root.attr(omgui_core::attr::PARENT_SESSION).is_some());
    let listings = match library.store().list() {
        Ok(listings) => listings,
        Err(error) => return (rows, vec![format!("Can't list sessions: {error}")], empty),
    };
    for listing in listings {
        let info = match listing {
            omgui_bus::Listing::Session(info) => info,
            omgui_bus::Listing::Unreadable { id, error } => { problems.push(format!("Session {id} can't be read: {error}")); continue }
        };
        match library.load(&info.id) {
            Ok(dom) => match SessionSummary::from_dom(&dom).filter(|_| keeps_history(&dom)) {
                Some(summary) => rows.push((SessionId::from(info.id), Stored::of(&dom, summary))),
                None => empty.push(info.id),
            },
            Err(error) => problems.push(format!("Session {} can't be read: {error}", info.id)),
        }
    }
    (rows, problems, empty)
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> { let f = lifecycle(app).update; f(app, msg) }
pub fn react(app: &mut App, change: &Change) -> Task<Message> { let f = lifecycle(app).react; f(app, change) }
pub fn send(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> { let f = lifecycle(app).send; f(app, id, prompt) }
pub fn rewind(app: &mut App, id: &SessionId, node: NodeId) -> Task<Message> { let f = lifecycle(app).rewind; f(app, id, node) }
pub fn start(app: &mut App, prompt: Option<Prompt>) -> Task<Message> { let f = lifecycle(app).start; f(app, prompt) }
pub fn start_from_center(app: &mut App, prompt: Option<Prompt>) -> Task<Message> { let f = lifecycle(app).start_from_center; f(app, prompt) }
pub fn spawn(app: &mut App, spawn: Spawn) -> Task<Message> { let f = lifecycle(app).spawn; f(app, spawn) }
pub fn open(app: &mut App, id: SessionId) -> Task<Message> { let f = lifecycle(app).open; f(app, id) }
pub fn open_copy(app: &mut App, id: &str, title: Option<String>) -> Result<(SessionId, Task<Message>), String> { let f = lifecycle(app).open_copy; f(app, id, title) }
pub fn load_child(app: &mut App, key: &SessionId, parent: &SessionId, dom: Dom) -> Task<Message> { let f = lifecycle(app).load_child; f(app, key, parent, dom) }
#[doc(hidden)]
pub fn activate(app: &mut App, id: Option<SessionId>) -> Task<Message> { let f = lifecycle(app).activate; f(app, id) }
pub fn resume(app: &mut App, id: SessionId, prompt: Option<Prompt>) -> Task<Message> { let f = lifecycle(app).resume; f(app, id, prompt) }
pub fn reserve_notice(app: &mut App, id: &SessionId) -> Result<NoticeSender, Task<Message>> { let f = lifecycle(app).reserve_notice; f(app, id) }
pub fn send_notice(app: &mut App, id: SessionId, prompt: Prompt, send: NoticeSender) -> Task<Message> { let f = lifecycle(app).send_notice; f(app, id, prompt, send) }
pub fn send_recovered(app: &mut App, id: SessionId, prompt: Prompt) -> Task<Message> { let f = lifecycle(app).send_recovered; f(app, id, prompt) }
pub fn interrupt(app: &mut App, id: &SessionId) -> Task<Message> { let f = lifecycle(app).interrupt; f(app, id) }
pub fn interrupt_and_close(app: &mut App, id: &str) -> Task<Message> { let f = lifecycle(app).interrupt_and_close; f(app, id) }
pub fn close(app: &mut App, id: &str, delete: bool) -> Task<Message> { let f = lifecycle(app).close; f(app, id, delete) }
pub fn replace(app: &mut App, id: &str, successor: Option<SessionId>, delete: bool) -> Task<Message> { let f = lifecycle(app).replace; f(app, id, successor, delete) }
pub fn delete(app: &mut App, id: &str) -> Task<Message> { let f = lifecycle(app).delete; f(app, id) }
pub fn release_worker(app: &mut App, id: &str) { let f = lifecycle(app).release_worker; f(app, id) }
pub fn read_turns(app: &mut App, ids: Vec<SessionId>) -> Task<Message> { let f = lifecycle(app).read_turns; f(app, ids) }
pub fn restart_for_access(app: &mut App, adapter: &str) -> (bool, Task<Message>) { let f = lifecycle(app).restart_for_access; f(app, adapter) }
#[doc(hidden)]
pub fn maybe_restart(app: &mut App, id: &SessionId) -> Task<Message> { let f = lifecycle(app).maybe_restart; f(app, id) }
pub fn locate_roles(app: &App) -> Task<Message> { (lifecycle(app).locate_roles)(app) }
pub fn roles_candidates(app: &App, role: &str) -> Option<Result<Vec<Selector>, String>> { (lifecycle(app).roles_candidates)(app, role) }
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

pub type Started = Result<Arc<dyn HarnessSession>, Error>;

pub type Turns = Vec<(NodeId, u64, String)>;
pub type TurnRows = Vec<(SessionId, Vec<(NodeId, u64)>, Option<Turns>)>;

#[derive(Clone)]
pub enum Msg {
    Feed(SessionId, u64, Feed),
    Event(usize, SessionId, SessionEvent),
    QueueEnded(usize, SessionId),
    BtwHistory { token: usize, session: SessionId, result: Result<Vec<BtwRecord>, String> },
    Started { id: SessionId, attempt: u64, how: How, prompt: Option<Prompt>, events: Option<Events>, access: Option<omgui_settings::app::ApprovalPreference>, launch_mode: Option<SessionMode>, result: Started },
    Renamed(SessionId, title::Operation, Result<(), String>),
    RenamedStored(SessionId, Result<String, String>),
    Sent(SessionId, Weak<dyn HarnessSession>, Prompt, Result<(), String>),
    NoticeReady(SessionId, Weak<dyn HarnessSession>),
    NoticeFailed(SessionId, Weak<dyn HarnessSession>, Option<crate::sessions::delegation::DelegatedSend>, String),
    DelegatedSendFailed(SessionId, Weak<dyn HarnessSession>, crate::sessions::delegation::DelegatedSend, Prompt, String),
    ShellDone(SessionId, Weak<dyn HarnessSession>, Prompt, Result<(), String>),
    DraftSent { session: SessionId, delivery: rewind::Delivery, shell: bool, rename: Option<title::Operation>, result: Result<(), String> },
    Interrupted(SessionId, Weak<dyn HarnessSession>, Result<(), String>),
    CloseReady { close: Arc<omgui_session::library::Closing>, delete: bool, released: Option<(usize, Option<String>)> },
    Stored { rows: Vec<(SessionId, Stored)>, problems: Vec<String>, empty: Vec<String> },
    Turns(TurnRows),
    ConfigLocated(Result<PathBuf, String>),
    McpAuth(mcp_auth::Msg),
    RoleSet { session: SessionId, result: Result<(String, omgui_session::RoleSelected), String> },
    Advised { session: SessionId, generation: (u64, u64), turn: NodeId, result: Result<Option<String>, String> },
    Plan(plan::Msg),
    Transfer(transfer::Msg),
    Remote(remote::Msg),
    Rewound { session: SessionId, writer: Arc<SessionWriter>, result: rewind::Finished },
    RecoverRewind { session: SessionId, fork: bool },
    ResolveDraftDelivery { session: SessionId, restore: bool },
    StatsLoaded { session: SessionId, result: Result<omgui_contracts_harness::SessionStats, String> },
    GoalLoaded { session: SessionId, announce: bool, result: Result<Option<omgui_contracts_harness::GoalInfo>, String> },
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
    pub attached_delegation: bool,
    pub turns: Option<Turns>,
}

pub fn attached_delegation(dom: &Dom) -> bool {
    dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()
        && root.bool_attr(attr::DELEGATION_DETACHED) != Some(true))
}

impl Stored {
    pub fn of(dom: &Dom, summary: SessionSummary) -> Self {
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

/// A harness start's event queue. `id` is unique per start: an address would be
/// reused once the previous queue is freed, letting a restarted harness inherit
/// the ended subscription of the one it replaced and lose its events.
#[derive(Clone, Debug)]
pub struct Events {
    pub id: usize,
    pub rx: Arc<tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<SessionEvent>>>,
}

impl Events {
    pub fn new(rx: tokio::sync::mpsc::UnboundedReceiver<SessionEvent>) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        Self { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), rx: Arc::new(tokio::sync::Mutex::new(rx)) }
    }
}

impl Queue {
    pub fn is_empty(&self) -> bool { self.steering.is_empty() && self.follow_up.is_empty() }
}

pub type Retirement = iced::futures::future::Shared<iced::futures::future::BoxFuture<'static, Result<(), Error>>>;

pub struct Session {
    pub source: Source,
    pub writer: Option<Arc<SessionWriter>>,
    pub feed_generation: u64,
    pub dom: Dom,
    pub harness: Option<Arc<dyn HarnessSession>>,
    pub retiring: Option<Retirement>,
    pub mcp_auth: mcp_auth::State,
    pub events: Option<Events>,
    pub queue: Queue,
    pub dictation: Option<Dictation>,
    pub btw: Vec<BtwRecord>,
    pub btw_draft: String,
    pub btw_target: Option<String>,
    pub btw_follow_up_draft: String,
    pub restart_for_access: bool,
    pub sent: bool,
    pub pending_renames: usize,
    pub waiting_to_notify: bool,
    pub stop: bool,
    #[doc(hidden)]
    pub rewinding: bool,
    pub rewind_recovery: Option<rewind::Recovery>,
    pub rewind_draft: Option<NodeId>,
    pub draft_delivery: Option<rewind::Delivery>,
    pub summary: Option<SessionSummary>,
    pub attached_delegation: bool,
    pub scroll: Option<f32>,
    pub cards: Cards,
    pub plan: Option<plan::Plan>,
    pub role: roles::Role,
    pub hooks: Option<TurnHooks>,
    pub advisor_failure_notified: bool,
    pub advisor_revision: u64,
    pub subagents: subagents::Tabs,
    pub turns: Option<Vec<(NodeId, u64)>>,
    pub tabbed: bool,
    pub model_pick: std::cell::RefCell<Option<ModelPick>>,
    pub surfaces: Vec<(omgui_contracts_base::surface::SurfaceUri, NodeId)>,
    pub stats: Option<omgui_contracts_harness::SessionStats>,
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
    #[doc(hidden)]
    pub fn new(source: Source, writer: Option<Arc<SessionWriter>>, dom: Dom) -> Self {
        static NEXT_FEED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let feed_generation = NEXT_FEED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let summary = SessionSummary::from_dom(&dom);
        Self {
            attached_delegation: attached_delegation(&dom), source, writer, feed_generation, dom, harness: None, retiring: None, events: None, queue: Queue::default(), dictation: None,
            btw: Vec::new(), btw_draft: String::new(), btw_target: None, btw_follow_up_draft: String::new(), restart_for_access: false,
            pending_renames: 0, waiting_to_notify: false, sent: false, stop: false, rewinding: false, rewind_recovery: None, rewind_draft: None, draft_delivery: None, summary, scroll: None, cards: Cards::default(), plan: None,
            role: roles::Role::default(), hooks: None, subagents: subagents::Tabs::default(), turns: None, tabbed: false, surfaces: Vec::new(), model_pick: Default::default(),
            advisor_failure_notified: false, advisor_revision: 0,
            stats: None, mcp_auth: mcp_auth::State::default(),
        }
    }
    pub fn harness_id(&self) -> Option<&str> { self.harness.as_ref().map(|h| h.harness()).or_else(|| self.dom.root()?.str_attr(attr::HARNESS)) }
    pub fn events_id(&self) -> Option<usize> { self.events.as_ref().map(|events| events.id) }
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
    pub fn is_delegated(&self) -> bool { self.dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()) }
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
    pub fn resummarize(&mut self) -> bool {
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
    pub starting_hooks: Option<TurnHooks>,
    pub branching: Option<(SessionId, branch::Branching)>,
    pub transfer: transfer::State,
    pub roles: roles::Cache,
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

pub fn folder(app: &App, id: Option<&str>) -> PathBuf {
    id.and_then(|id| app.sessions().get(id)).and_then(Session::cwd).unwrap_or_else(|| app.shell.workspace.cwd.clone())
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

pub const COMMANDS_EXT: &str = "available_commands_update";

struct Advertised { name: String, aliases: Vec<String>, description: String }

/// The newest `available_commands_update` of an omp session, whose RPC prompt dispatch executes skill,
/// builtin, extension, custom and file commands.
fn advertised(dom: &Dom) -> Vec<Advertised> {
    let Some(listed) = dom.iter().filter(|node| node.kind == ElementKind::Ext && node.str_attr(attr::TYPE) == Some(COMMANDS_EXT)).max_by_key(|node| node.id) else { return Vec::new() };
    if listed.str_attr(attr::HARNESS) != Some(omgui_harness::omp::HARNESS) { return Vec::new() }
    let json = serde_json::from_str::<serde_json::Value>(&listed.text).unwrap_or_default();
    let list = json.get("commands").or_else(|| json.get("availableCommands")).and_then(serde_json::Value::as_array);
    list.into_iter().flatten().filter_map(|command| {
        let name = command.get("name")?.as_str()?;
        let aliases = command.get("aliases").and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(|alias| alias.as_str().map(str::to_owned)).collect();
        let description = command.get("description").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
        Some(Advertised { name: name.to_owned(), aliases, description })
    }).collect()
}

/// The advertised `/` names and their descriptions, for the composer's list.
pub fn harness_commands(dom: &Dom) -> Vec<(String, String)> {
    advertised(dom).into_iter().map(|command| (command.name, format!("{}: {}", omgui_harness::omp::HARNESS, command.description))).collect()
}

/// The advertised names and aliases, for deciding collisions with the app's wrappers.
pub fn native_command_names(dom: &Dom) -> Vec<String> {
    advertised(dom).into_iter().flat_map(|command| std::iter::once(command.name).chain(command.aliases)).collect()
}

/// Whether `text` starts with a `/` name (or alias) that omp executes itself from prompt text. Skill
/// names may contain `/`, so only whitespace ends the name.
pub fn native_command(dom: &Dom, text: &str) -> bool {
    let Some(rest) = text.trim_start().strip_prefix('/') else { return false };
    let name = rest.split(char::is_whitespace).next().unwrap_or_default();
    !name.is_empty() && advertised(dom).iter().any(|command| command.name == name || command.aliases.iter().any(|alias| alias == name))
}

pub fn config(app: &App, target: &Target<'_>, dom: Option<&Dom>) -> SessionConfig {
    (lifecycle(app).config)(app, target, dom)
}

fn running_job(job: &Node) -> bool { job.kind == ElementKind::Job && job.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()) }

pub fn running_jobs(dom: &Dom, kind: JobKind) -> impl Iterator<Item = &Node> {
    dom.iter().filter(move |job| running_job(job) && job.str_attr(attr::KIND) == Some(kind.as_str()) && job.bool_attr(attr::DELEGATION_DETACHED) != Some(true))
}

pub fn allows_cancel(job: &Node) -> bool { job.bool_attr(attr::CANCELLABLE) != Some(false) }

pub fn can_stop_job(job: &Node) -> bool { running_job(job) && allows_cancel(job) }

/// Whether a session is open: the `shown` predicate of commands that act on the active session.
pub fn has_active(app: &App) -> bool { app.sessions().active.is_some() }

/// The harness that hosts a session's MCP apps: a live local one.
pub fn mcp_app_harness(session: &Session) -> Option<&Arc<dyn HarnessSession>> {
    session.harness.as_ref().filter(|h| session.is_local() && h.state() != SessionState::Closed)
}

/// The tool results that carry a session's MCP apps.
pub fn mcp_app_results(session: &Session) -> Vec<NodeId> {
    mcp_app_harness(session).and_then(|h| h.mcp_apps()).map_or_else(Vec::new, |apps| apps.borrow().iter().map(|app| app.result).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{DomWriter, MemorySink, Value};

    fn advertised(harness: &str) -> Dom {
        let sink = MemorySink::new();
        let writer = DomWriter::new(&sink);
        let root = writer.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from("s1")), (attr::HARNESS, Value::from(harness)),
            (attr::NODE, Value::from("n1")), (attr::CREATED, Value::from(1i64)),
            (attr::SCHEMA, Value::from(omgui_core::SCHEMA_VERSION as i64)),
        ], "").unwrap();
        let raw = r#"{"commands":[
            {"name":"frobnicate","aliases":["frob"],"description":"Does a thing"},
            {"name":"skill:docs/write","description":"Writes"}
        ]}"#;
        writer.ext(root, harness, COMMANDS_EXT, raw).unwrap();
        sink.dom()
    }

    #[test]
    fn only_an_omp_command_list_is_advertised_in_the_popup() {
        let omp = advertised(omgui_harness::omp::HARNESS);
        assert_eq!(harness_commands(&omp), vec![("frobnicate".to_owned(), "omp: Does a thing".to_owned()), ("skill:docs/write".to_owned(), "omp: Writes".to_owned())]);
        assert!(harness_commands(&advertised("acp")).is_empty());
    }

    #[test]
    fn native_commands_match_advertised_names_aliases_and_namespaced_skills() {
        let omp = advertised(omgui_harness::omp::HARNESS);
        for text in ["/frobnicate a b", "/frob a b", "/skill:docs/write now"] {
            assert!(native_command(&omp, text), "{text}");
        }
        for text in ["/tmp/x y", "/frobnicatex", "frobnicate", "/"] {
            assert!(!native_command(&omp, text), "{text}");
        }
        assert!(!native_command(&advertised("acp"), "/frobnicate"));
        assert_eq!(native_command_names(&omp), vec!["frobnicate", "frob", "skill:docs/write"]);
    }
}
