use crate::{NodeKey, SessionId};
use omgui_core::{Dom, Draft, NodeId, Op, Patch, PatchSink};
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Result, fail};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{Notify, watch};

pub trait Persist: Send {
    fn append(&mut self, patch: &Patch) -> Result<()>;
    /// Publish the entire batch or leave the log unchanged.
    fn append_batch(&mut self, _patches: &[Patch]) -> Result<()> {
        fail(Errc::Unsupported, "this session log does not support atomic batches")
    }
    fn applied(&mut self, _dom: &Dom) {}
}

pub trait Authorize: Send + Sync {
    fn authorize(&self, session: &SessionId, requester: &NodeKey, draft: &Draft, dom: &Dom) -> Result<()>;
}

pub struct WriterConfig {
    pub session: SessionId,
    pub owner: NodeKey,
    pub local: NodeKey,
    pub dom: Dom,
    pub persist: Box<dyn Persist>,
    pub authorize: Arc<dyn Authorize>,
}

pub struct SessionWriter {
    session: SessionId,
    owner: NodeKey,
    local: NodeKey,
    authorize: Arc<dyn Authorize>,
    inner: Mutex<Inner>,
}

// None prunes retired observers on rebind even if the journal has been idle.
type Observer = Box<dyn FnMut(Option<(&Dom, &Patch)>) -> bool + Send>;

/// Single-consumer projection. Never expose a watch borrow to code that might
/// take the writer lock: publication holds that lock while updating the batch.
pub struct Changes<T>(watch::Receiver<Mutex<T>>);

impl<T: Default> Changes<T> {
    pub async fn recv(&mut self) -> Option<T> {
        self.0.changed().await.ok()?;
        Some(std::mem::take(&mut *self.0.borrow_and_update().locked()))
    }
}

struct Inner {
    dom: Dom,
    projection_revision: u64,
    projection_neutral: Option<fn(&Patch) -> bool>,
    persist: Box<dyn Persist>,
    subs: Vec<Arc<Queue>>,
    observers: Vec<Observer>,
    closed: bool,
}

impl SessionWriter {
    pub fn new(config: WriterConfig) -> Self {
        let WriterConfig { session, owner, local, dom, persist, authorize } = config;
        let projection_revision = dom.seq();
        let inner = Inner { dom, projection_revision, projection_neutral: None, persist, subs: Vec::new(), observers: Vec::new(), closed: false };
        Self { session, owner, local, authorize, inner: Mutex::new(inner) }
    }

    /// Track the last commit that could affect a consumer's projection.
    /// The filter must return true only for patches that cannot change it.
    pub fn with_projection_filter(mut self, is_neutral: fn(&Patch) -> bool) -> Self {
        self.inner.get_mut().unwrap_or_else(PoisonError::into_inner).projection_neutral = Some(is_neutral);
        self
    }

    pub fn session(&self) -> &SessionId { &self.session }
    pub fn is_writer(&self) -> bool { self.owner == self.local }
    pub fn seq(&self) -> u64 { self.inner.locked().dom.seq() }
    pub fn with_dom<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { read(&self.inner.locked().dom) }

    /// Read the snapshot and its projection's revision under the same lock.
    pub fn with_dom_and_projection_revision<R>(&self, read: impl FnOnce(&Dom, u64) -> R) -> R {
        let inner = self.inner.locked();
        read(&inner.dom, inner.projection_revision)
    }

    pub fn into_dom(mut self) -> Dom {
        std::mem::take(&mut self.inner.get_mut().unwrap_or_else(PoisonError::into_inner).dom)
    }

    pub fn subscribe(&self, policy: Policy) -> (Dom, Subscription) {
        let mut inner = self.inner.locked();
        let queue = Queue::new(policy);
        if inner.closed { queue.close() } else { inner.subs.push(Arc::clone(&queue)) }
        (inner.dom.clone(), Subscription { queue })
    }

    /// Take a seed and start the next batch at the same revision. Both functions
    /// run under the writer lock; keep the projection bounded and nonblocking.
    pub fn watch<S, T: Default + Send + 'static>(&self, seed: fn(&Dom) -> S, apply: fn(&mut T, &Dom, &Patch)) -> (S, Changes<T>) {
        let mut inner = self.inner.locked();
        let (tx, rx) = watch::channel(Mutex::<T>::default());
        if !inner.closed {
            inner.observers.retain_mut(|observe| observe(None));
            inner.observers.push(Box::new(move |commit| {
                if tx.is_closed() { return false; }
                if let Some((dom, patch)) = commit {
                    tx.send_modify(|batch| apply(batch.get_mut().unwrap_or_else(PoisonError::into_inner), dom, patch));
                }
                true
            }));
        }
        (seed(&inner.dom), Changes(rx))
    }

    pub fn request(&self, requester: &NodeKey, expected_seq: Option<u64>, draft: Draft, ts: i64) -> Result<Patch> {
        let mut inner = self.writable()?;
        inner.check_revision(expected_seq)?;
        self.authorize.authorize(&self.session, requester, &draft, &inner.dom)?;
        let patch = inner.dom.prepare(draft, ts);
        inner.write(patch)
    }

    /// Commit a local edit only if the snapshot used to prepare it is still current.
    pub fn commit_if_revision(&self, revision: u64, draft: Draft) -> Result<Patch> {
        let mut inner = self.writable()?;
        inner.check_revision(Some(revision))?;
        let patch = inner.dom.prepare(draft, omgui_util::time::now_ms());
        inner.write(patch)
    }

    /// Project a sequence of local edits under a single revision check.
    pub fn commit_batch_if_revision(&self, revision: u64, drafts: impl IntoIterator<Item = Draft>) -> Result<()> {
        let mut inner = self.writable()?;
        inner.check_revision(Some(revision))?;
        let mut dom = inner.dom.clone();
        let patches = drafts.into_iter()
            .map(|draft| dom.commit(draft, omgui_util::time::now_ms()))
            .collect::<Result<Vec<_>>>()?;
        if patches.is_empty() { return Ok(()); }
        inner.persist.append_batch(&patches).context("journal batch write")?;
        inner.persist.applied(&dom);
        // Observers need the DOM at each patch, but nothing may escape before
        // the atomic append succeeds. Advance the old DOM only for watched
        // intermediate revisions; the validated DOM supplies the final one.
        let mut patches = patches.into_iter();
        let last = patches.next_back().expect("nonempty batch");
        for patch in patches {
            if !inner.observers.is_empty() {
                inner.dom.apply(&patch).expect("batch validated against this revision");
            }
            inner.publish(patch);
        }
        inner.dom = dom;
        inner.publish(last);
        Ok(())
    }

    pub fn replicate(&self, patch: Patch) -> Result<()> {
        if self.is_writer() { return fail(Errc::PermissionDenied, "this node owns the session"); }
        let mut inner = self.inner.locked();
        if inner.closed { return fail(Errc::Closed, "the session is closed"); }
        inner.write(patch).map(drop)
    }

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
    fn check_revision(&self, expected: Option<u64>) -> Result<()> {
        let actual = self.dom.seq();
        if let Some(expected) = expected.filter(|e| *e != actual) {
            return fail(Errc::Conflict, format!("stale session revision: expected {expected}, actual {actual}"));
        }
        Ok(())
    }

    fn shut(&mut self) {
        self.closed = true;
        self.subs.drain(..).for_each(|queue| queue.close());
        self.observers.clear();
    }

    fn write(&mut self, patch: Patch) -> Result<Patch> {
        self.dom.check(&patch)?;
        self.persist.append(&patch).context("journal write")?;
        self.dom.apply(&patch)?;
        self.persist.applied(&self.dom);
        Ok(self.publish(patch))
    }

    fn publish(&mut self, patch: Patch) -> Patch {
        if !self.projection_neutral.is_some_and(|is_neutral| is_neutral(&patch)) {
            self.projection_revision = patch.seq;
        }
        self.observers.retain_mut(|observe| observe(Some((&self.dom, &patch))));
        if self.subs.is_empty() { return patch; }
        let shared = Arc::new(patch);
        self.subs.retain(|queue| queue.push(&shared));
        Arc::try_unwrap(shared).unwrap_or_else(|shared| Patch::clone(&shared))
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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub capacity: usize,
    pub coalesce_appends: bool,
}

impl Policy {
    pub const fn every_patch(capacity: usize) -> Self { Self { capacity, coalesce_appends: false } }
    pub const fn coalescing(capacity: usize) -> Self { Self { capacity, coalesce_appends: true } }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Appends {
    pub node: NodeId,
    pub first_seq: u64,
    pub last_seq: u64,
    pub ts: i64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Patch(Arc<Patch>),
    Appends(Appends),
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

    fn push(&self, patch: &Arc<Patch>) -> bool {
        let mut state = self.state.locked();
        if state.closed || state.lagged.is_some() { return false; }
        if self.policy.coalesce_appends
            && let Op::Append { text } = &patch.op
            && let Some(last) = state.items.back_mut()
            && coalesce(last, patch, text)
        {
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

pub struct Subscription {
    queue: Arc<Queue>,
}

impl Subscription {
    pub fn try_recv(&mut self) -> Option<Event> { self.queue.take().0 }

    pub async fn recv(&mut self) -> Option<Event> {
        loop {
            match self.queue.take() {
                (Some(event), _) => return Some(event),
                (None, true) => return None,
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

#[cfg(test)]
mod tests;
