//! Live sessions: the open sessions, their DOM copies, feeds and derived events.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use loa_bus::{Event, Listing, Policy, SessionId, SessionWriter};
use loa_contracts::harness::HarnessSession;
use loa_contracts::session::SessionSummary;
use loa_core::{DecisionStatus, Dom, ElementKind, NodeId, Op, Patch, TurnStatus, attr};
use loa_session::library::{Library, Live};

use crate::runtime::feed::Source;
use crate::runtime::lifecycle::RuntimeEvent;

/// How long a feed gathers events: one frame, so a streamed burst reaches the app as one update.
const FRAME: Duration = Duration::from_millis(16);

/// What happened to a session, as every app area sees it.
#[derive(Clone, Debug)]
pub enum SessionEvent {
    /// The session the chat shows; `None` when none is.
    Activated(Option<SessionId>),
    /// The DOM was replaced wholesale: started, opened, or resynced after the feed fell behind.
    Loaded(SessionId),
    Patch(SessionId, Arc<Patch>),
    TurnStarted { session: SessionId, turn: NodeId },
    /// A turn ended `done`, `error` or `cancelled`.
    TurnEnded { session: SessionId, turn: NodeId, status: TurnStatus },
    DecisionWaiting { session: SessionId, decision: NodeId },
    DecisionAnswered { session: SessionId, decision: NodeId },
    Compaction { session: SessionId, node: NodeId },
    /// The session was closed and its harness stopped.
    Closed(SessionId),
}

/// What a session writer's feed delivers.
#[derive(Clone, Debug)]
pub enum Feed {
    /// The writer's DOM when the feed (re)subscribed; events follow it.
    Synced(Arc<Dom>),
    /// The events that arrived within one frame, oldest first.
    Events(Vec<Event>),
    /// The writer closed; nothing follows.
    Ended,
}

/// The DOM of `writer`, then each frame's events as one batch; resubscribes after falling behind.
pub struct WriterFeed {
    writer: Arc<SessionWriter>,
    policy: Policy,
    subscription: Option<loa_bus::Subscription>,
    ended: bool,
}

impl WriterFeed {
    pub fn new(writer: Arc<SessionWriter>, policy: Policy) -> Self { Self { writer, policy, subscription: None, ended: false } }
}

impl Source for WriterFeed {
    type Item = Feed;

    async fn next(&mut self) -> Option<Feed> {
        loop {
            if self.ended {
                return None;
            }
            let Some(subscription) = &mut self.subscription else {
                let (dom, subscription) = self.writer.subscribe(self.policy);
                self.subscription = Some(subscription);
                return Some(Feed::Synced(Arc::new(dom)));
            };
            let first = match subscription.recv().await {
                None => {
                    self.ended = true;
                    return Some(Feed::Ended);
                }
                Some(Event::Lagged { .. }) => {
                    self.subscription = None;
                    continue;
                }
                Some(event) => event,
            };
            // Appends that arrive during the frame merge in the bus queue.
            let mut batch = vec![first];
            tokio::time::sleep(FRAME).await;
            loop {
                match subscription.try_recv() {
                    // The batch goes out first; the next call resubscribes from the writer's DOM.
                    Some(Event::Lagged { .. }) => {
                        self.subscription = None;
                        break;
                    }
                    Some(event) => batch.push(event),
                    // Empty or closed: a closed writer ends the feed on the next call.
                    None => break,
                }
            }
            return Some(Feed::Events(batch));
        }
    }
}

/// One open session.
pub struct Session {
    id: SessionId,
    writer: Arc<SessionWriter>,
    /// The UI's copy of the writer's DOM.
    dom: Dom,
    /// The sidebar entry of `dom`; `None` until the DOM has a session root.
    summary: Option<SessionSummary>,
    /// The running harness; `None` until started or resumed.
    harness: Option<Arc<dyn HarnessSession>>,
    /// A turn runs or waits, or a prompt was sent and its turn hasn't started.
    pub(super) busy: bool,
}

impl Session {
    fn new(id: SessionId, live: Live, dom: Dom) -> Self {
        let mut session = Self { id, writer: live.writer, dom: Dom::new(), summary: None, harness: None, busy: false };
        session.reload(dom);
        session
    }

    pub fn id(&self) -> &SessionId { &self.id }
    /// The session as the UI last saw it.
    pub fn dom(&self) -> &Dom { &self.dom }
    /// The session's single writer, which harnesses write through.
    pub fn writer(&self) -> &Arc<SessionWriter> { &self.writer }
    pub fn harness(&self) -> Option<&Arc<dyn HarnessSession>> { self.harness.as_ref() }
    /// Id of the harness the session runs on: the running one, else the `harness` attribute of its `<session>`.
    pub fn harness_id(&self) -> Option<&str> { self.harness.as_ref().map(|harness| harness.harness()).or_else(|| self.dom.root()?.str_attr(attr::HARNESS)) }
    pub fn is_busy(&self) -> bool { self.busy }
    pub fn has_turns(&self) -> bool { dom_turns(&self.dom).next().is_some() }
    /// The sidebar entry of the session, kept in step with the DOM.
    pub fn summary(&self) -> Option<&SessionSummary> { self.summary.as_ref() }

    fn reload(&mut self, dom: Dom) {
        self.dom = dom;
        self.busy = dom_busy(&self.dom);
        self.summary = SessionSummary::from_dom(&self.dom, false);
    }

    /// Attaches the harness that now drives the session and catches the DOM up with what it wrote while starting.
    pub fn attach(&mut self, harness: Arc<dyn HarnessSession>) {
        self.harness = Some(harness);
        self.reload(self.writer.with_dom(Dom::clone));
    }

    /// Takes the running harness off the session; the next send resumes it on a fresh harness.
    pub fn detach(&mut self) -> Option<Arc<dyn HarnessSession>> { self.harness.take() }

    /// Applies one feed event; the patch it applied, if any.
    fn apply(&mut self, event: Event) -> loa_util::error::Result<Option<Arc<Patch>>> {
        let seq = self.dom.seq();
        match event {
            Event::Patch(patch) if patch.seq <= seq => Ok(None),
            Event::Patch(patch) => {
                self.dom.apply(&patch)?;
                Ok(Some(patch))
            }
            Event::Appends(appends) if appends.last_seq <= seq => Ok(None),
            Event::Appends(appends) => {
                let patch = Patch { seq: appends.first_seq, node: appends.node, ts: appends.ts, op: Op::Append { text: appends.text } };
                self.dom.apply(&patch)?;
                // The other merged patches carry no text of their own.
                for seq in appends.first_seq + 1..=appends.last_seq {
                    self.dom.apply(&Patch { seq, node: patch.node, ts: patch.ts, op: Op::Append { text: String::new() } })?;
                }
                Ok(Some(Arc::new(patch)))
            }
            Event::Lagged { .. } => Ok(None),
        }
    }
}

/// The open sessions, the active one and the harness new ones start on.
#[derive(Default)]
pub struct Sessions {
    open: HashMap<SessionId, Session>,
    active: Option<SessionId>,
    /// The session whose harness is starting or resuming.
    pub(super) starting: Option<SessionId>,
    /// Harness new sessions start on.
    pub harness: Option<String>,
}

impl Sessions {
    pub fn get(&self, id: &str) -> Option<&Session> { self.open.get(id) }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Session> { self.open.get_mut(id) }
    /// The session the chat shows.
    pub fn active(&self) -> Option<&Session> { self.open.get(self.active.as_ref()?) }
    pub(super) fn active_mut(&mut self) -> Option<&mut Session> { self.open.get_mut(self.active.as_ref()?) }
    pub fn active_id(&self) -> Option<&SessionId> { self.active.as_ref() }
    pub fn is_active(&self, id: &str) -> bool { self.active.as_ref().is_some_and(|active| active.as_str() == id) }
    pub fn starting(&self) -> Option<&SessionId> { self.starting.as_ref() }
    /// Every open session, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = &Session> { self.open.values() }
    pub(super) fn set_active(&mut self, id: Option<SessionId>) { self.active = id }

    /// Creates a new session's journal in `library` and its writer.
    pub(super) fn create(&mut self, library: &Library) -> Result<(SessionId, Arc<SessionWriter>), String> {
        let id = new_session_id();
        let live = library.create(&id).map_err(|error| format!("Can't create session {id}: {error}"))?;
        let writer = Arc::clone(&live.writer);
        let id = SessionId::from(id);
        self.open.insert(id.clone(), Session::new(id.clone(), live, Dom::new()));
        Ok((id, writer))
    }

    /// Opens a session from its journal in `library` unless it is open already.
    pub(super) fn load(&mut self, library: &Library, id: &str) -> Result<(), String> {
        if self.open.contains_key(id) {
            return Ok(());
        }
        let live = library.open(id).map_err(|error| format!("Can't open session {id}: {error}"))?;
        let dom = live.writer.with_dom(Dom::clone);
        let id = SessionId::from(id);
        self.open.insert(id.clone(), Session::new(id, live, dom));
        Ok(())
    }

    /// Closes a session's writer and releases its journal in `library`, deleting the journal too when `delete` is set.
    pub(super) fn close(&mut self, library: &Library, id: &str, delete: bool) -> (Option<Session>, Option<String>) {
        let session = self.open.remove(id);
        if self.is_active(id) {
            self.active = None;
        }
        if self.starting.as_ref().is_some_and(|starting| starting.as_str() == id) {
            self.starting = None;
        }
        let closed = if delete { library.delete(id) } else { library.close(id).map(drop) };
        (session, closed.err().map(|error| format!("Can't close session {id}: {error}")))
    }

    /// Takes the writer's `dom` when it is newer than the runtime's copy.
    pub(super) fn sync(&mut self, id: &SessionId, dom: Arc<Dom>, out: &mut Vec<RuntimeEvent>) {
        let Some(session) = self.open.get_mut(id.as_str()).filter(|session| session.dom.seq() != dom.seq()) else { return };
        session.reload(Arc::unwrap_or_clone(dom));
        out.push(RuntimeEvent::Session(SessionEvent::Loaded(id.clone())));
    }

    /// Applies one feed event to the runtime's copy: the sidebar entry and status follow first, then the patch, then the event it stands for.
    pub(super) fn apply(&mut self, id: &SessionId, event: Event, out: &mut Vec<RuntimeEvent>) {
        let Some(session) = self.open.get_mut(id.as_str()) else { return };
        let patch = match session.apply(event) {
            Ok(Some(patch)) => patch,
            Ok(None) => return,
            Err(_) => {
                // The copy fell out of step: take the writer's DOM.
                session.reload(session.writer.with_dom(Dom::clone));
                return out.push(RuntimeEvent::Session(SessionEvent::Loaded(id.clone())));
            }
        };
        let dom = &session.dom;
        let turn_changed = match &patch.op {
            Op::Insert { kind, .. } => *kind == ElementKind::Turn,
            Op::Set { name, .. } => name == attr::STATUS && dom.get(patch.node).is_some_and(|node| node.kind == ElementKind::Turn),
            Op::Remove => true,
            Op::Append { .. } => false,
        };
        let summary_changed = match session.summary.as_mut() {
            Some(summary) => summary.apply(dom, &patch),
            None => {
                session.summary = SessionSummary::from_dom(dom, false);
                session.summary.is_some()
            }
        };
        if summary_changed {
            out.push(RuntimeEvent::SummaryChanged(id.clone()));
        }
        if turn_changed {
            session.busy = dom_busy(&session.dom);
            out.push(RuntimeEvent::StatusChanged(id.clone()));
        }
        let derived = derive(id, &session.dom, &patch);
        out.push(RuntimeEvent::Session(SessionEvent::Patch(id.clone(), patch)));
        out.extend(derived.map(RuntimeEvent::Session));
    }
}

/// Lists the library's sessions for Recents, newest first: their summaries, read problems, and the ids of empty sessions.
pub fn recents(library: &Library) -> (Vec<SessionSummary>, Vec<String>, Vec<String>) {
    let (mut summaries, mut problems, mut empty) = (Vec::new(), Vec::new(), Vec::new());
    // A session keeps history when it holds turns or continues another session.
    let keeps_history = |dom: &Dom| dom_turns(dom).next().is_some() || dom.root().is_some_and(|root| root.attr(attr::PARENT_SESSION).is_some());
    let listings = match library.store().list() {
        Ok(listings) => listings,
        Err(error) => return (summaries, vec![format!("Can't list sessions: {error}")], empty),
    };
    for listing in listings {
        let info = match listing {
            Listing::Session(info) => info,
            Listing::Unreadable { id, error } => {
                problems.push(format!("Session {id} can't be read: {error}"));
                continue;
            }
        };
        match library.load(&info.id) {
            Ok(dom) => match SessionSummary::from_dom(&dom, false).filter(|_| keeps_history(&dom)) {
                Some(summary) => summaries.push(summary),
                None => empty.push(info.id),
            },
            Err(error) => problems.push(format!("Session {} can't be read: {error}", info.id)),
        }
    }
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary.updated));
    (summaries, problems, empty)
}

/// The `<turn>` children of the session root, oldest first.
pub fn dom_turns(dom: &Dom) -> impl Iterator<Item = &loa_core::Node> { dom.root().into_iter().flat_map(|root| dom.children_of_kind(root.id, ElementKind::Turn)) }

/// Whether a turn runs or waits.
fn dom_busy(dom: &Dom) -> bool {
    dom_turns(dom).any(|turn| matches!(turn.str_attr(attr::STATUS).and_then(TurnStatus::parse), Some(TurnStatus::Running | TurnStatus::Waiting)))
}

/// The event `patch` (already applied to `dom`) stands for, besides itself.
fn derive(session: &SessionId, dom: &Dom, patch: &Patch) -> Option<SessionEvent> {
    let session = session.clone();
    let node = dom.get(patch.node)?;
    let status = || node.str_attr(attr::STATUS);
    match (&patch.op, node.kind) {
        (Op::Insert { .. }, ElementKind::Turn) => Some(SessionEvent::TurnStarted { session, turn: node.id }),
        (Op::Insert { .. }, ElementKind::Compaction) => Some(SessionEvent::Compaction { session, node: node.id }),
        (Op::Set { name, .. }, ElementKind::Decision) if name != attr::STATUS => None,
        (Op::Insert { .. } | Op::Set { .. }, ElementKind::Decision) => match status().and_then(DecisionStatus::parse)? {
            DecisionStatus::Waiting => Some(SessionEvent::DecisionWaiting { session, decision: node.id }),
            DecisionStatus::Answered => Some(SessionEvent::DecisionAnswered { session, decision: node.id }),
            DecisionStatus::Expired | DecisionStatus::Cancelled => None,
        },
        (Op::Set { name, .. }, ElementKind::Turn) if name == attr::STATUS => match status().and_then(TurnStatus::parse)? {
            status @ (TurnStatus::Done | TurnStatus::Error | TurnStatus::Cancelled) => Some(SessionEvent::TurnEnded { session, turn: node.id, status }),
            TurnStatus::Running | TurnStatus::Waiting => None,
        },
        _ => None,
    }
}

/// A unique session id: creation time, process and a counter.
pub fn new_session_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!("loa-{}-{}-{}", loa_core::now_ms(), std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}
