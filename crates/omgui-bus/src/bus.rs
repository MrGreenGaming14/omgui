use crate::{NodeKey, SessionId};
use omgui_core::{Dom, Draft, NodeId, Op, Patch, PatchSink};
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Result, fail};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::Notify;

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
    pub fn is_writer(&self) -> bool { self.owner == self.local }
    pub fn seq(&self) -> u64 { self.inner.locked().dom.seq() }
    pub fn with_dom<R>(&self, read: impl FnOnce(&Dom) -> R) -> R { read(&self.inner.locked().dom) }

    pub fn into_dom(mut self) -> Dom {
        std::mem::take(&mut self.inner.get_mut().unwrap_or_else(PoisonError::into_inner).dom)
    }

    pub fn subscribe(&self, policy: Policy) -> (Dom, Subscription) {
        let mut inner = self.inner.locked();
        let queue = Queue::new(policy);
        if inner.closed { queue.close() } else { inner.subs.push(Arc::clone(&queue)) }
        (inner.dom.clone(), Subscription { queue })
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
        inner.dom = dom;
        let Inner { persist, dom, .. } = &mut *inner;
        persist.applied(dom);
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
    }

    fn write(&mut self, patch: Patch) -> Result<Patch> {
        self.dom.check(&patch)?;
        self.persist.append(&patch).context("journal write")?;
        self.dom.apply(&patch)?;
        self.persist.applied(&self.dom);
        Ok(self.publish(patch))
    }

    fn publish(&mut self, patch: Patch) -> Patch {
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
mod tests {
    use super::*;
    use crate::{Journal, JournalOptions, Store};
    use omgui_core::{ElementKind, Value, attr};
    use std::sync::{TryLockError, mpsc};
    use std::time::Duration;

    struct OwnerOnly;

    impl Authorize for OwnerOnly {
        fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
            fail(Errc::PermissionDenied, "local only")
        }
    }

    struct PausedJournal {
        journal: Arc<Journal>,
        between_removals: Box<dyn FnMut() + Send>,
    }

    impl Persist for PausedJournal {
        fn append(&mut self, patch: &Patch) -> Result<()> { self.journal.append(patch) }

        fn append_batch(&mut self, patches: &[Patch]) -> Result<()> {
            let mut removals = 0;
            Journal::append_batch(&self.journal, patches.iter().inspect(|patch| {
                if patch.op == Op::Remove {
                    removals += 1;
                    if removals == 2 { (self.between_removals)(); }
                }
            }))
        }

        fn applied(&mut self, dom: &Dom) { self.journal.applied(dom); }
    }

    #[test]
    fn rewind_batch_excludes_a_writer_between_removals() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path(), JournalOptions { snapshot_every: 0, keep_snapshots: 2 }).unwrap();
        let journal = Arc::new(store.create("s").unwrap());
        let (paused, paused_rx) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let timeout = Duration::from_secs(5);
        let local = NodeKey([1; 32]);
        let writer = SessionWriter::new(WriterConfig {
            session: "s".into(), owner: local, local, dom: Dom::new(), authorize: Arc::new(OwnerOnly),
            persist: Box::new(PausedJournal { journal: journal.clone(), between_removals: Box::new(move || {
                paused.send(()).unwrap();
                resume_rx.recv_timeout(timeout).unwrap();
            }) }),
        });
        let root = writer.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session,
            [(attr::ID, Value::from("s")), (attr::HARNESS, "echo".into()), (attr::NODE, "local".into()), (attr::CREATED, 1i64.into())], "")).unwrap().node;
        let turn = || Draft::insert(root, ElementKind::Turn, [(attr::STATUS, Value::from("done"))], "");
        let [kept, first, second] = [(); 3].map(|()| writer.commit(turn()).unwrap().node);
        let (before, mut events) = writer.subscribe(Policy::every_patch(8));
        let revision = before.seq();
        let (attempted, attempted_rx) = mpsc::channel();
        let another_turn = std::thread::scope(|threads| {
            let rewind = threads.spawn(|| writer.commit_batch_if_revision(revision, [
                Draft::set(root, "x-test-cursor", "prefix"), Draft::remove(first), Draft::remove(second),
                Draft::set(root, "x-test-draft", "recovered"),
            ]));
            paused_rx.recv_timeout(timeout).unwrap();
            assert_eq!(store.read("s").unwrap(), before);
            assert!(events.try_recv().is_none());
            let other = threads.spawn(|| {
                assert!(matches!(writer.inner.try_lock(), Err(TryLockError::WouldBlock)));
                attempted.send(()).unwrap();
                writer.commit(turn()).unwrap()
            });
            attempted_rx.recv_timeout(timeout).unwrap();
            resume.send(()).unwrap();
            rewind.join().unwrap().unwrap();
            other.join().unwrap()
        });
        assert_eq!(another_turn.seq, revision + 5);
        let published: Vec<_> = std::iter::from_fn(|| events.try_recv()).map(|event| {
            let Event::Patch(patch) = event else { panic!("expected a patch") };
            patch.node
        }).collect();
        assert_eq!(published, [root, first, second, root, another_turn.node]);
        let after = writer.with_dom(Dom::clone);
        assert_eq!(after.children(root).map(|node| node.id).collect::<Vec<_>>(), [kept, another_turn.node]);
        assert_eq!(after.root().unwrap().str_attr("x-test-draft"), Some("recovered"));
        journal.close().unwrap();
        assert_eq!(store.open("s").unwrap().load().unwrap(), after);
    }
}
