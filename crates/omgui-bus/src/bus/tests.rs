use super::*;
use crate::{Journal, JournalOptions, Store};
use omgui_core_api::{ElementKind, Value, attr};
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
    let root = writer.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session,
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
