use crate::{NodeKey, SessionId};
use omgui_core::{Dom, Draft, NodeId, Op, Patch, PatchSink, TextUpdate};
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

enum Observation<'a> {
    Prune,
    Single(&'a Dom, &'a Patch),
    Stage(&'a Dom, &'a Patch),
    Finish(&'a Dom, &'a [Patch]),
}

type Observer = Box<dyn FnMut(Observation<'_>) -> bool + Send>;

/// Single-consumer projection. Never expose a watch borrow to code that might
/// take the writer lock: publication holds that lock while updating the batch.
pub struct Changes<T>(watch::Receiver<Mutex<Option<T>>>);

impl<T> Drop for Changes<T> {
    fn drop(&mut self) {
        // The writer can stay idle indefinitely. Leave a tombstone so a
        // publication racing teardown cannot refill the abandoned batch.
        let pending = self.0.borrow().locked().take();
        drop(pending);
    }
}

impl<T: Default> Changes<T> {
    pub async fn recv(&mut self) -> Option<T> {
        self.0.changed().await.ok()?;
        self.0.borrow_and_update().locked().as_mut().map(std::mem::take)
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

    /// Project ordered events from intermediate DOMs during validation. Apply
    /// them once per successful commit, with the final DOM and the full patch
    /// slice (including patches with no event). Only `apply` advances the
    /// producer cursor. All callbacks run under the writer lock; never block.
    pub fn watch<S, C: Send + 'static, T: Default + Send + 'static, E: Send + 'static>(&self, seed: impl FnOnce(&Dom) -> (S, C),
        project: fn(&Dom, &Patch) -> Option<E>, apply: fn(&mut T, &mut C, &Dom, &[Patch], &mut [(u64, E)])) -> (S, Changes<T>)
    {
        let mut inner = self.inner.locked();
        let (initial, mut cursor) = seed(&inner.dom);
        let (tx, rx) = watch::channel(Mutex::new(Some(T::default())));
        let sender = tx.clone();
        inner.observe(project, move || !tx.is_closed(), move |dom, patches, events| {
            sender.send_modify(|batch| {
                if let Some(batch) = batch.get_mut().unwrap_or_else(PoisonError::into_inner) {
                    apply(batch, &mut cursor, dom, patches, events);
                }
            });
        });
        (initial, Changes(rx))
    }

    /// A writer-lifetime projection, including commits between subscriptions.
    pub fn track<E: Send + 'static>(&self, project: fn(&Dom, &Patch) -> Option<E>,
        apply: impl FnMut(&Dom, &[Patch], &mut [(u64, E)]) + Send + 'static)
    {
        self.inner.locked().observe(project, || true, apply);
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
        let result = drafts.into_iter().map(|draft| {
            let patch = dom.commit(draft, omgui_util::time::now_ms())?;
            inner.observers.retain_mut(|observe| observe(Observation::Stage(&dom, &patch)));
            Ok(patch)
        }).collect::<Result<Vec<_>>>().and_then(|patches| {
            if !patches.is_empty() {
                inner.persist.append_batch(&patches).context("journal batch write")?;
                inner.persist.applied(&dom);
                inner.dom = dom;
            }
            Ok(patches)
        });
        // An empty slice discards staged facts without touching pending changes.
        let committed = result.as_deref().unwrap_or_default();
        let Inner { observers, dom, .. } = &mut *inner;
        observers.retain_mut(|observe| observe(Observation::Finish(dom, committed)));
        let patches = result?;
        for patch in patches { inner.publish(patch); }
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
    fn observe<E: Send + 'static>(&mut self, project: fn(&Dom, &Patch) -> Option<E>,
        active: impl Fn() -> bool + Send + 'static, mut apply: impl FnMut(&Dom, &[Patch], &mut [(u64, E)]) + Send + 'static)
    {
        if self.closed { return; }
        self.observers.retain_mut(|observe| observe(Observation::Prune));
        let mut staged = Vec::new();
        self.observers.push(Box::new(move |observation| {
            if !active() { return false; }
            match observation {
                Observation::Prune => {}
                Observation::Single(dom, patch) => {
                    let mut event = project(dom, patch).map(|event| (patch.seq, event));
                    apply(dom, std::slice::from_ref(patch), event.as_mut_slice());
                }
                Observation::Stage(dom, patch) => {
                    if let Some(event) = project(dom, patch) { staged.push((patch.seq, event)); }
                }
                Observation::Finish(_, []) => staged = Vec::new(),
                Observation::Finish(dom, patches) => apply(dom, patches, &mut std::mem::take(&mut staged)),
            }
            true
        }));
    }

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
        self.observers.retain_mut(|observe| observe(Observation::Single(&self.dom, &patch)));
        Ok(self.publish(patch))
    }

    fn publish(&mut self, patch: Patch) -> Patch {
        if !self.projection_neutral.is_some_and(|is_neutral| is_neutral(&patch)) {
            self.projection_revision = patch.seq;
        }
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

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        let mut inner = self.writable()?;
        let Some(draft) = update.draft(&inner.dom, node)? else { return Ok(None) };
        let patch = inner.dom.prepare(draft, ts);
        Ok(Some(inner.write(patch)?.seq))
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
