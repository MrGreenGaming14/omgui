//! Live sessions: each one's single writer and its subscribers' bounded queues.

use crate::{NodeKey, SessionId};
use loa_core::{Dom, Draft, NodeId, Op, Patch, PatchSink};
use loa_util::LockExt;
use loa_util::error::{Context, Errc, Result, fail};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::Notify;

/// Stores each patch before it is applied (an error fails the commit); `applied` follows with the new DOM.
pub trait Persist: Send {
    fn append(&mut self, patch: &Patch) -> Result<()>;
    fn applied(&mut self, _dom: &Dom) {}
}

/// Decides under the writer lock whether a peer may make a change; refusals are [`Errc::PermissionDenied`].
pub trait Authorize: Send + Sync {
    fn authorize(&self, session: &SessionId, requester: &NodeKey, draft: &Draft, dom: &Dom) -> Result<()>;
}

/// The live sessions of this node.
#[derive(Default)]
pub struct Bus {
    sessions: Mutex<HashMap<SessionId, Arc<SessionWriter>>>,
}

impl Bus {
    pub fn new() -> Self { Self::default() }

    /// Starts the writer of a session; [`Errc::AlreadyExists`] when it is already open.
    pub fn open(&self, config: WriterConfig) -> Result<Arc<SessionWriter>> {
        let mut sessions = self.sessions.locked();
        if sessions.contains_key(&config.session) {
            return fail(Errc::AlreadyExists, format!("session {} is already open", config.session));
        }
        let writer = Arc::new(SessionWriter::new(config));
        sessions.insert(writer.session.clone(), Arc::clone(&writer));
        Ok(writer)
    }

    pub fn get(&self, session: &str) -> Option<Arc<SessionWriter>> { self.sessions.locked().get(session).cloned() }
    /// Ids of the open sessions, in no particular order.
    pub fn ids(&self) -> Vec<SessionId> { self.sessions.locked().keys().cloned().collect() }

    /// Closes a session's writer and ends its subscriptions; `None` if it wasn't open.
    pub fn close(&self, session: &str) -> Option<Arc<SessionWriter>> {
        let writer = self.sessions.locked().remove(session)?;
        writer.close();
        Some(writer)
    }
}

/// Everything a [`SessionWriter`] starts from: `owner` orders the patches, `local` is this node.
pub struct WriterConfig {
    pub session: SessionId,
    pub owner: NodeKey,
    pub local: NodeKey,
    pub dom: Dom,
    pub persist: Box<dyn Persist>,
    pub authorize: Arc<dyn Authorize>,
}

/// The [`PatchSink`] of one live session: checks, persists, applies and publishes each patch under one lock.
pub struct SessionWriter {
    session: SessionId,
    owner: NodeKey,
    local: NodeKey,
    authorize: Arc<dyn Authorize>,
    inner: Mutex<Inner>,
}

struct Inner {
    dom: Dom,
    persist: Box<dyn Persist>,
    subs: Vec<Arc<Queue>>,
    closed: bool,
}

impl SessionWriter {
    pub fn new(config: WriterConfig) -> Self {
        let WriterConfig { session, owner, local, dom, persist, authorize } = config;
        Self { session, owner, local, authorize, inner: Mutex::new(Inner { dom, persist, subs: Vec::new(), closed: false }) }
    }

    pub fn session(&self) -> &SessionId { &self.session }
    /// Whether this node orders the session's patches.
    pub fn is_writer(&self) -> bool { self.owner == self.local }
    /// Sequence of the last committed patch.
    pub fn seq(&self) -> u64 { self.inner.locked().dom.seq() }
    /// Reads the current DOM without copying it; commits wait meanwhile.
    pub fn with_dom<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { read(&self.inner.locked().dom) }

    /// The current DOM and a subscription starting with the patch right after it.
    pub fn subscribe(&self, policy: Policy) -> (Dom, Subscription) {
        let mut inner = self.inner.locked();
        let queue = Queue::new(policy);
        if inner.closed { queue.close() } else { inner.subs.push(Arc::clone(&queue)) }
        (inner.dom.clone(), Subscription { queue })
    }

    /// Orders a peer's change once [`Authorize`] allows it; [`Errc::Conflict`] when not at `expected_seq`.
    pub fn request(&self, requester: &NodeKey, expected_seq: Option<u64>, draft: Draft, ts: i64) -> Result<Patch> {
        let mut inner = self.writable()?;
        let actual = inner.dom.seq();
        if let Some(expected) = expected_seq.filter(|e| *e != actual) {
            return fail(Errc::Conflict, format!("stale session revision: expected {expected}, actual {actual}"));
        }
        self.authorize.authorize(&self.session, requester, &draft, &inner.dom)?;
        let patch = inner.dom.prepare(draft, ts);
        inner.write(patch)
    }

    /// Mirrors a patch the owner ordered, in sequence; refused on the owner itself.
    pub fn replicate(&self, patch: Patch) -> Result<()> {
        if self.is_writer() { return fail(Errc::PermissionDenied, "this node owns the session"); }
        let mut inner = self.inner.locked();
        if inner.closed { return fail(Errc::Closed, "the session is closed"); }
        inner.write(patch).map(drop)
    }

    /// Ends the session: later commits fail with [`Errc::Closed`]; subscriptions end after what they hold.
    pub fn close(&self) { self.inner.locked().shut() }

    fn writable(&self) -> Result<std::sync::MutexGuard<'_, Inner>> {
        let inner = self.inner.locked();
        match (inner.closed, self.is_writer()) {
            (true, _) => fail(Errc::Closed, "the session is closed"),
            (_, false) => fail(Errc::PermissionDenied, "only the owner node writes this session"),
            _ => Ok(inner),
        }
    }
}

impl Inner {
    fn shut(&mut self) {
        self.closed = true;
        self.subs.drain(..).for_each(|queue| queue.close());
    }

    fn write(&mut self, patch: Patch) -> Result<Patch> {
        self.dom.check(&patch)?;
        self.persist.append(&patch).context("journal write")?;
        self.dom.apply(&patch)?;
        self.persist.applied(&self.dom);
        if self.subs.is_empty() { return Ok(patch); }
        let shared = Arc::new(patch);
        self.subs.retain(|queue| queue.push(&shared));
        Ok(Arc::try_unwrap(shared).unwrap_or_else(|shared| Patch::clone(&shared)))
    }
}

impl PatchSink for SessionWriter {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        let mut inner = self.writable()?;
        let patch = inner.dom.prepare(draft, ts);
        inner.write(patch)
    }
}

impl Drop for SessionWriter {
    fn drop(&mut self) { self.inner.get_mut().unwrap_or_else(PoisonError::into_inner).shut() }
}

/// How a subscriber is fed: events it may hold before it lags, and whether queued appends merge (views only).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub capacity: usize,
    pub coalesce_appends: bool,
}

impl Policy {
    pub const fn every_patch(capacity: usize) -> Self { Self { capacity, coalesce_appends: false } }
    pub const fn coalescing(capacity: usize) -> Self { Self { capacity, coalesce_appends: true } }
}

/// Consecutive appends to one node merged for a coalescing subscriber; `ts` is the last one's.
#[derive(Clone, Debug, PartialEq)]
pub struct Appends {
    pub node: NodeId,
    pub first_seq: u64,
    pub last_seq: u64,
    pub ts: i64,
    pub text: String,
}

/// What a subscriber receives.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Patch(Arc<Patch>),
    Appends(Appends),
    /// The subscriber fell behind and was detached after everything before `resync_from`. Last event.
    Lagged { resync_from: u64 },
}

struct Queue {
    state: Mutex<QueueState>,
    notify: Notify,
    policy: Policy,
}

struct QueueState {
    items: VecDeque<Event>,
    lagged: Option<u64>,
    closed: bool,
}

impl Queue {
    fn new(policy: Policy) -> Arc<Self> {
        let policy = Policy { capacity: policy.capacity.max(1), ..policy };
        let items = VecDeque::with_capacity(policy.capacity.min(1024));
        Arc::new(Self { state: Mutex::new(QueueState { items, lagged: None, closed: false }), notify: Notify::new(), policy })
    }

    /// Offers `patch` without waiting; `false` once the queue takes no more and can be forgotten.
    fn push(&self, patch: &Arc<Patch>) -> bool {
        let mut state = self.state.locked();
        if state.closed || state.lagged.is_some() { return false; }
        if self.policy.coalesce_appends
            && let Op::Append { text } = &patch.op
            && let Some(last) = state.items.back_mut()
            && coalesce(last, patch, text)
        {
            // The receiver was already woken for the event this merged into.
            return true;
        }
        let taken = state.items.len() < self.policy.capacity;
        if taken { state.items.push_back(Event::Patch(Arc::clone(patch))) } else { state.lagged = Some(patch.seq) }
        drop(state);
        self.notify.notify_one();
        taken
    }

    fn close(&self) {
        self.state.locked().closed = true;
        self.notify.notify_one();
    }

    fn take(&self) -> (Option<Event>, bool) {
        let mut state = self.state.locked();
        if let Some(item) = state.items.pop_front() { return (Some(item), false); }
        if let Some(resync_from) = state.lagged.take() {
            state.closed = true;
            return (Some(Event::Lagged { resync_from }), false);
        }
        (None, state.closed)
    }
}

/// Merges an append into the last queued event when both act on one node with adjacent seqs.
fn coalesce(last: &mut Event, patch: &Patch, text: &str) -> bool {
    let (node, seq, ts) = (patch.node, patch.seq, patch.ts);
    match last {
        Event::Patch(prev) if prev.node == node && prev.seq + 1 == seq => {
            let Op::Append { text: prev_text } = &prev.op else { return false };
            let text = format!("{prev_text}{text}");
            *last = Event::Appends(Appends { node, first_seq: prev.seq, last_seq: seq, ts, text });
            true
        }
        Event::Appends(appends) if appends.node == node && appends.last_seq + 1 == seq => {
            appends.text.push_str(text);
            (appends.last_seq, appends.ts) = (seq, ts);
            true
        }
        _ => false,
    }
}

/// A subscriber to one session; works with any async runtime. Dropping it detaches it.
pub struct Subscription {
    queue: Arc<Queue>,
}

impl Subscription {
    /// The next event without waiting; `None` when none is queued or the subscription ended.
    pub fn try_recv(&mut self) -> Option<Event> { self.queue.take().0 }

    /// Waits for the next event; `None` once the session closed and all was delivered, or after a lag.
    pub async fn recv(&mut self) -> Option<Event> {
        loop {
            match self.queue.take() {
                (Some(event), _) => return Some(event),
                (None, true) => return None,
                // A push between `take` and `notified` leaves a permit, so this can't miss it.
                (None, false) => self.queue.notify.notified().await,
            }
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut state = self.queue.state.locked();
        state.closed = true;
        state.items.clear();
    }
}
