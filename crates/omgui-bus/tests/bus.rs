use omgui_bus::{Authorize, Event, JournalOptions, Listing, NodeKey, Parent, Persist, Policy, SessionId, SessionWriter, Store, WriterConfig};
use omgui_core::{Dom, DomWriter, Draft, ElementKind, NodeId, Op, Patch, PatchSink, Role, TextUpdate, Value, attr};
use omgui_util::error::{Errc, Result, fail};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MSG: NodeId = NodeId(3);

fn draft(i: u64) -> Draft {
    match i {
        0 => Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [(attr::ID, Value::from("s")), (attr::HARNESS, Value::from("omp")), (attr::NODE, Value::from("k")), (attr::CREATED, Value::from(1i64))], ""),
        1 => Draft::insert(NodeId(1), ElementKind::Turn, std::iter::empty::<(&str, Value)>(), ""),
        2 => Draft::insert(NodeId(2), ElementKind::Message, [(attr::ROLE, Value::from(Role::Assistant))], ""),
        _ => Draft::append(MSG, format!("t{i} ")),
    }
}

fn history(n: u64) -> Vec<Patch> {
    let mut dom = Dom::new();
    (0..n).map(|i| dom.commit(draft(i), 1_700_000_000_000 + i as i64).unwrap()).collect()
}

fn replay(patches: &[Patch], seq: u64) -> Dom {
    let mut dom = Dom::new();
    patches[..seq as usize].iter().for_each(|p| dom.apply(p).unwrap());
    dom
}

fn store(n: u64, patches: &[Patch]) -> (tempfile::TempDir, Store) {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::new(tmp.path(), JournalOptions { snapshot_every: n, keep_snapshots: 2 }).unwrap();
    let (journal, mut dom) = (store.create("s").unwrap(), Dom::new());
    for patch in patches {
        dom.apply(patch).unwrap();
        journal.append_applied(patch, &dom).unwrap();
    }
    (tmp, store)
}

fn flip(path: &Path, offset: u64) {
    let mut bytes = fs::read(path).unwrap();
    bytes[offset as usize] ^= 0x5a;
    fs::write(path, bytes).unwrap();
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| !p.ends_with("lock")).collect();
    files.sort();
    files
}

fn snapshot_path(root: &Path, seq: u64) -> PathBuf {
    root.join("s").join(format!("snap-{seq:020}.loas"))
}

fn journal_writer(journal: Arc<omgui_bus::Journal>) -> SessionWriter {
    let owner = NodeKey([1; 32]);
    SessionWriter::new(WriterConfig {
        session: "s".into(), owner, local: owner, dom: Dom::new(),
        persist: Box::new(journal), authorize: Arc::new(TextOnly),
    })
}

#[test]
fn full_text_reconciliation_persists_only_changes_and_preserves_patch_semantics() {
    let (_dir, store) = store(0, &[]);
    let journal = Arc::new(store.open("s").unwrap());
    let writer = journal_writer(journal.clone());
    for i in 0..3 { writer.commit(draft(i)).unwrap(); }
    let w = DomWriter::new(&writer).at(42);
    w.append(MSG, "hé").unwrap();
    w.reconcile_text(MSG, TextUpdate::Growing("hé")).unwrap();
    w.reconcile_text(MSG, TextUpdate::Growing("héllo")).unwrap();
    w.reconcile_text(MSG, TextUpdate::Final("héllo".into())).unwrap();
    w.reconcile_text(MSG, TextUpdate::Final("héllo!".into())).unwrap();
    w.reconcile_text(MSG, TextUpdate::Growing("hello!")).unwrap();
    assert_eq!(writer.seq(), 7);
    let patches = journal.patches(5).unwrap().collect::<Result<Vec<_>>>().unwrap();
    assert_eq!(patches[0].op, Op::Append { text: "llo".into() });
    assert!(matches!(patches[1].op, Op::Set { .. }));
    assert!(patches.iter().all(|patch| patch.ts == 42));
    assert_eq!(journal.load().unwrap().get(MSG).unwrap().text, "hello!");
    assert_eq!(w.reconcile_text(NodeId(99), TextUpdate::Growing("")).unwrap_err().code, Errc::NotFound);
    writer.close();
    assert_eq!(w.reconcile_text(MSG, TextUpdate::Growing("hello!")).unwrap_err().code, Errc::Closed);
}

#[test]
fn checked_in_journals_open_and_rewrite_byte_for_byte() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/journal");
    // Format 1 snapshots predate node insert times; opening them must still match a full replay.
    let v1 = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/journal-v1");
    let bytes = |root: &Path| ["s", "f"].map(|id| files(&root.join(id)).iter().map(|p| fs::read(p).unwrap()).collect::<Vec<_>>());
    let old = tempfile::tempdir().unwrap();
    for path in ["s", "f"].iter().flat_map(|id| files(&v1.join(id))) {
        let to = old.path().join(path.strip_prefix(&v1).unwrap());
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(&path, to).unwrap();
    }
    let old_store = Store::new(old.path(), JournalOptions { snapshot_every: 16, keep_snapshots: 2 }).unwrap();
    let s = old_store.open("s").unwrap();
    let patches: Vec<_> = s.patches(1).unwrap().map(Result::unwrap).collect();
    assert_eq!((s.last_seq(), s.load().unwrap(), s.load_at(20).unwrap()), (40, replay(&patches, 40), replay(&patches, 20)));
    assert_eq!(old_store.inspect("f").unwrap().parent, Some(Parent { session_id: "s".into(), forked_at: 0 }));
    let (new, store) = store(16, &patches);
    drop(store.open("s").unwrap().fork(0, "f").unwrap());
    assert_eq!(bytes(new.path()), bytes(&fixtures));
}

#[test]
fn torn_tails_are_cut_and_other_damage_is_refused() {
    let set_len = |p: &Path, len| OpenOptions::new().write(true).open(p).unwrap().set_len(len).unwrap();
    let cases: [(&str, &dyn Fn(&Path, u64, u64), Option<Errc>); 7] = [
        ("half a record", &|p, o, e| set_len(p, (o + e) / 2), None),
        ("torn record header", &|p, o, _| set_len(p, o + 3), None),
        ("zero filled tail", &|p, o, _| { set_len(p, o); set_len(p, o + 4096); }, None),
        ("bad checksum on the last record", &|p, o, e| flip(p, (o + e) / 2), None),
        ("damage before the last record", &|p, o, _| flip(p, o - 1), Some(Errc::Corrupt)),
        ("future version", &|p, _, _| flip(p, 8), Some(Errc::Unsupported)),
        ("not a journal", &|p, _, _| fs::write(p, b"hello").unwrap(), Some(Errc::Corrupt)),
    ];
    let patches = history(5);
    let before = replay(&patches, 4);
    let after = replay(&patches, 5);
    for (name, damage, refused) in cases {
        let (tmp, store) = store(0, &patches[..4]);
        let path = tmp.path().join("s/journal.loaj");
        let start = path.metadata().unwrap().len();
        store.open("s").unwrap().append(&patches[4]).unwrap();
        damage(&path, start, path.metadata().unwrap().len());
        if refused.is_some() {
            assert_eq!(store.open("s").err().map(|e| e.code), refused, "{name}");
            continue;
        }
        let bytes = fs::read(&path).unwrap();
        assert_eq!(store.read("s").unwrap(), before, "{name}");
        assert_eq!(fs::read(&path).unwrap(), bytes, "{name}: reads repair nothing");
        let journal = store.open("s").unwrap();
        assert_eq!((journal.last_seq(), path.metadata().unwrap().len()), (4, start), "{name}");
        journal.append(&patches[4]).unwrap();
        drop(journal);
        assert_eq!(store.open("s").unwrap().load().unwrap(), after, "{name}");
    }
}

#[test]
fn damaged_snapshots_fall_back_to_older_ones_then_to_a_full_replay() {
    let patches = history(9);
    let (tmp, store) = store(4, &patches[..2]);
    let path = tmp.path().join("s/journal.loaj");
    let early = path.metadata().unwrap().len() - 1;
    let journal = store.open("s").unwrap();
    let mut dom = replay(&patches, 2);
    for patch in &patches[2..] {
        dom.apply(patch).unwrap();
        journal.append_applied(patch, &dom).unwrap();
    }
    drop(journal);
    let load = || store.open("s").unwrap().load().map_err(|e| e.code);
    let older = snapshot_path(tmp.path(), 4);
    let latest = snapshot_path(tmp.path(), 8);
    flip(&path, early); // Only a working checkpoint can recover the session now.
    for offset in [13, latest.metadata().unwrap().len() - 1] {
        flip(&latest, offset);
        assert_eq!(load().unwrap(), dom, "older checkpoint after damage at {offset}");
        flip(&latest, offset);
    }
    flip(&older, older.metadata().unwrap().len() - 1);
    flip(&latest, latest.metadata().unwrap().len() - 1);
    assert_eq!(load(), Err(Errc::Corrupt));
    flip(&path, early);
    assert_eq!(load().unwrap(), dom, "full replay without usable checkpoints");
}

#[test]
fn forks_copy_their_history_and_link_their_parent() {
    let patches = history(50);
    let (_tmp, store) = store(16, &patches);
    let s = store.open("s").unwrap();
    let b = s.fork(20, "b").unwrap();
    let root = b.load().unwrap().root().unwrap().clone();
    assert_eq!((b.parent(), b.last_seq()), (Some(&Parent { session_id: "s".into(), forked_at: 20 }), 23));
    assert_eq!([attr::ID, attr::PARENT_SESSION, attr::FORKED_AT].map(|a| root.attr(a).cloned()), [Some("b".into()), Some("s".into()), Some(Value::Int(20))]);
    let c = b.fork(22, "c").unwrap();
    assert_eq!((b.load_at(20).unwrap(), c.load_at(20).unwrap()), (replay(&patches, 20), replay(&patches, 20)));
    let refusals = [
        (s.fork(51, "x").map(drop), Errc::InvalidArgument),
        (s.fork(10, "c").map(drop), Errc::AlreadyExists),
        (store.create("../x").map(drop), Errc::InvalidArgument),
        (store.open("s").map(drop), Errc::Locked),
        (store.delete("b"), Errc::Locked),
        (store.open("nope").map(drop), Errc::NotFound),
    ];
    for (i, (result, code)) in refusals.into_iter().enumerate() {
        assert_eq!(result.map_err(|e| e.code), Err(code), "refusal {i}");
    }
    c.close().unwrap();
    assert_eq!(c.append(&patches[0]).map_err(|e| e.code), Err(Errc::Closed));
    drop((s, b));
    let lineage = store.list().unwrap().into_iter().map(|l| match l {
        Listing::Session(i) => format!("{} {:?} {}", i.id, i.parent.map(|p| (p.session_id, p.forked_at)), i.last_seq),
        Listing::Unreadable { id, error } => panic!("{id}: {error}"),
    });
    assert_eq!(lineage.collect::<Vec<_>>(), [r#"b Some(("s", 20)) 23"#, r#"c Some(("b", 22)) 25"#, "s None 50"]);
    store.delete("s").unwrap();
    assert_eq!(store.open("c").unwrap().load_at(20).unwrap(), replay(&patches, 20), "forks outlive their source");
}

struct TextOnly;
impl Authorize for TextOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, d: &Draft, _: &Dom) -> Result<()> {
        if matches!(d, Draft::Append { .. }) { Ok(()) } else { fail(Errc::PermissionDenied, "text only") }
    }
}

#[test]
fn writers_order_persist_and_publish_patches() {
    let (tmp, store) = store(5, &[]);
    let (owner, peer, journal) = (NodeKey([1; 32]), NodeKey([2; 32]), Arc::new(store.open("s").unwrap()));
    let open = |id: &str, local, persist: Box<dyn Persist>| Arc::new(SessionWriter::new(WriterConfig { session: id.into(), owner, local, dom: Dom::new(), persist, authorize: Arc::new(TextOnly) }));
    let writer = open("s", owner, Box::new(Arc::clone(&journal)));
    let ((_, mut view), (_, mut lagging)) = (writer.subscribe(Policy::coalescing(8)), writer.subscribe(Policy::every_patch(4)));
    let mut committed: Vec<_> = (0..3).map(|i| writer.commit_at(draft(i), 0).unwrap()).collect();
    committed.extend(["a", "b", "c"].map(|text| writer.request(&peer, None, Draft::append(MSG, text), 0).unwrap()));
    let refused = [(Some(1), Draft::append(MSG, "x"), Errc::Conflict), (None, Draft::set(MSG, attr::MODEL, "m"), Errc::PermissionDenied), (None, Draft::append(NodeId(9), "x"), Errc::NotFound)];
    for (expected, draft, code) in refused {
        assert_eq!(writer.request(&peer, expected, draft, 0).map_err(|e| e.code), Err(code));
    }
    assert_eq!(writer.replicate(committed[0].clone()).map_err(|e| e.code), Err(Errc::PermissionDenied));
    let seqs = |sub: &mut omgui_bus::Subscription| {
        let key = |e: Event| match e { Event::Patch(p) => (p.seq, p.seq), Event::Appends(a) => (a.first_seq, a.last_seq), Event::Lagged { resync_from } => (resync_from, 0) };
        std::iter::from_fn(|| sub.try_recv()).map(key).collect::<Vec<_>>()
    };
    assert_eq!(seqs(&mut view), [(1, 1), (2, 2), (3, 3), (4, 6)]);
    assert_eq!(seqs(&mut lagging), [(1, 1), (2, 2), (3, 3), (4, 4), (5, 0)]);
    let mirror = open("m", peer, Box::new(Arc::new(store.create("m").unwrap())));
    committed.iter().for_each(|p| mirror.replicate(p.clone()).unwrap());
    assert_eq!(mirror.commit(Draft::append(MSG, "x")).map_err(|e| e.code), Err(Errc::PermissionDenied));
    assert_eq!(mirror.with_dom(Dom::clone), writer.with_dom(Dom::clone));
    writer.close();
    assert_eq!((writer.commit(Draft::append(MSG, "x")).map_err(|e| e.code), view.try_recv()), (Err(Errc::Closed), None));
    assert_eq!((files(&tmp.path().join("s")).len() - 1, journal.patches(1).unwrap().count()), (1, 6));
    journal.close().unwrap();
    assert_eq!(store.open("s").unwrap().load().unwrap(), writer.with_dom(Dom::clone));
}

#[tokio::test]
async fn projections_keep_the_subscription_cut_and_never_consume_a_peers_patches() {
    let (_dir, store) = store(0, &[]);
    let writer = journal_writer(Arc::new(store.open("s").unwrap()));
    for i in 0..3 { writer.commit(draft(i)).unwrap(); }
    let (seed, mut changes) = writer.watch(|dom| (dom.seq(), dom.seq()), |dom, _| Some(dom.seq()), |seqs: &mut Vec<u64>, cursor, dom, patches, events| {
        assert_eq!(*cursor + 1, patches[0].seq);
        assert_eq!(dom.seq(), patches.last().unwrap().seq);
        *cursor = dom.seq();
        for &(seq, projected) in events.iter() {
            assert_eq!(seq, projected);
            seqs.push(projected);
        }
    });
    let (mut replica, mut peer) = writer.subscribe(Policy::every_patch(4));
    assert_eq!(seed, replica.seq());
    writer.commit_batch_if_revision(seed, [draft(3), draft(4)]).unwrap();
    assert_eq!(writer.commit_if_revision(seed, draft(5)).unwrap_err().code, Errc::Conflict);
    assert_eq!(changes.recv().await.unwrap(), [4, 5]);
    writer.commit(draft(5)).unwrap();
    writer.close();
    assert_eq!(changes.recv().await.unwrap(), [6]);
    assert!(changes.recv().await.is_none());
    while let Some(event) = peer.recv().await {
        let Event::Patch(patch) = event else { panic!("missing peer patch") };
        replica.apply(&patch).unwrap();
    }
    assert_eq!(replica, writer.with_dom(Dom::clone));
}

#[test]
fn dropping_an_unread_projection_releases_its_payload_on_an_idle_writer() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    struct Item;
    impl Drop for Item {
        fn drop(&mut self) { LIVE.fetch_sub(1, Ordering::Relaxed); }
    }

    let (_dir, store) = store(0, &[]);
    let writer = journal_writer(Arc::new(store.open("s").unwrap()));
    let (_, changes) = writer.watch(|_| ((), ()), |_, _| Some(()), |items: &mut Vec<Item>, _, _, _, events| {
        for _ in events {
            LIVE.fetch_add(1, Ordering::Relaxed);
            items.push(Item);
        }
    });
    writer.commit(draft(0)).unwrap();
    writer.commit_batch_if_revision(1, [draft(1), draft(2)]).unwrap();
    assert_eq!(LIVE.load(Ordering::Relaxed), 3);
    drop(changes);
    assert_eq!(LIVE.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn failed_batches_leave_pending_projections_and_peer_history_untouched() {
    let (_dir, store) = store(0, &[]);
    let journal = Arc::new(store.open("s").unwrap());
    let writer = journal_writer(journal.clone());
    for i in 0..3 { writer.commit(draft(i)).unwrap(); }
    let (_, mut peer) = writer.subscribe(Policy::every_patch(8));
    let (_, mut changes) = writer.watch(|dom| ((), dom.seq()), |dom, _| Some(dom.get(MSG)?.text.clone()),
        |texts: &mut Vec<String>, cursor, dom, patches, events| {
            assert_eq!(*cursor + 1, patches[0].seq);
            *cursor = dom.seq();
            texts.extend(events.iter_mut().map(|(_, text)| std::mem::take(text)));
        });
    writer.commit(Draft::append(MSG, "kept")).unwrap();
    assert_eq!(writer.commit_batch_if_revision(4, [draft(4), Draft::remove(NodeId(99))]).unwrap_err().code, Errc::NotFound);
    writer.commit_batch_if_revision(4, [Draft::append(MSG, "!")]).unwrap();
    assert_eq!(changes.recv().await.unwrap(), ["kept", "kept!"]);
    journal.close().unwrap();
    assert_eq!(writer.commit_batch_if_revision(5, [draft(5), draft(6)]).unwrap_err().code, Errc::Closed);
    assert_eq!(writer.with_dom_and_projection_revision(|dom, seq| (dom.seq(), seq)), (5, 5));
    assert_eq!(store.read("s").unwrap(), writer.with_dom(Dom::clone));
    for seq in [4, 5] {
        assert!(matches!(peer.try_recv(), Some(Event::Patch(p)) if p.seq == seq));
    }
    assert!(peer.try_recv().is_none());
    writer.close();
    assert!(changes.recv().await.is_none());
}

#[test]
fn failed_checkpoints_back_off_without_losing_patches() {
    let (tmp, store) = store(4, &[]);
    let snapshot = |seq| snapshot_path(tmp.path(), seq);
    // The snapshot rename fails, but the journal and batch lock remain writable.
    fs::create_dir(snapshot(4)).unwrap();
    fs::create_dir(snapshot(68)).unwrap();
    let journal = Arc::new(store.open("s").unwrap());
    let writer = journal_writer(Arc::clone(&journal));
    let (_, mut feed) = writer.subscribe(Policy::every_patch(160));
    // Exercise both ends of each cooldown, without forcing a disk sync on every interior patch.
    for i in 0..5 { writer.commit_at(draft(i), 0).unwrap(); }
    writer.commit_batch_if_revision(5, (5..67).map(draft)).unwrap();
    for i in 67..69 { writer.commit_at(draft(i), 0).unwrap(); }
    writer.commit_batch_if_revision(69, (69..130).map(draft)).unwrap();
    for seq in [5, 67, 69, 130] { assert!(!snapshot(seq).exists(), "early retry at {seq}"); }
    assert_eq!(store.read("s").unwrap(), writer.with_dom(Dom::clone));
    writer.commit_batch_if_revision(130, (130..132).map(draft)).unwrap();
    assert!(!snapshot(131).exists());
    assert!(snapshot(132).is_file(), "the first eligible batch must retry at its final revision");
    for seq in 1..=132 {
        assert!(matches!(feed.try_recv(), Some(Event::Patch(patch)) if patch.seq == seq));
    }
    assert_eq!(feed.try_recv(), None);
    let expected = writer.with_dom(Dom::clone);
    drop((writer, journal));
    assert_eq!(store.open("s").unwrap().load().unwrap(), expected);
}

#[test]
fn writing_a_checkpoint_explicitly_bypasses_the_automatic_backoff() {
    let (tmp, store) = store(4, &[]);
    let snapshot = |seq| snapshot_path(tmp.path(), seq);
    fs::create_dir(snapshot(4)).unwrap();
    let journal = store.open("s").unwrap();
    let patches = history(9);
    let mut dom = Dom::new();
    for patch in &patches[..3] {
        dom.apply(patch).unwrap();
        journal.append_applied(patch, &dom).unwrap();
    }
    dom.apply(&patches[3]).unwrap();
    assert!(journal.append_applied(&patches[3], &dom).unwrap_err().msg.contains("snap-"));
    assert_eq!(journal.load().unwrap(), dom, "the returned error did not roll back the append");
    dom.apply(&patches[4]).unwrap();
    journal.append_applied(&patches[4], &dom).unwrap();
    assert!(!snapshot(5).exists());
    journal.write_snapshot(&dom).unwrap();
    assert!(snapshot(5).is_file());
    for patch in &patches[5..] {
        dom.apply(patch).unwrap();
        journal.append_applied(patch, &dom).unwrap();
    }
    assert!(snapshot(9).is_file(), "success restores the ordinary checkpoint schedule");
}

#[test]
fn failed_checkpoint_pruning_does_not_delay_later_checkpoints() {
    let (tmp, store) = store(4, &[]);
    let snapshot = |seq| snapshot_path(tmp.path(), seq);
    let writer = journal_writer(Arc::new(store.open("s").unwrap()));
    for i in 0..8 { writer.commit_at(draft(i), 0).unwrap(); }
    fs::remove_file(snapshot(4)).unwrap();
    fs::create_dir(snapshot(4)).unwrap();
    for i in 8..16 { writer.commit_at(draft(i), 0).unwrap(); }
    assert!(snapshot(12).is_file(), "the checkpoint was written before pruning failed");
    assert!(snapshot(16).is_file(), "the next checkpoint is still due on schedule");
}

#[test]
#[ignore = "manual checkpoint fault measurement, no timing assertion"]
fn measure_checkpoint_fault_cost() {
    use std::time::Instant;

    for blocked in [false, true] {
        let (tmp, store) = store(4, &[]);
        let writer = journal_writer(Arc::new(store.open("s").unwrap()));
        writer.commit_at(draft(0), 0).unwrap();
        writer.commit_at(draft(1), 0).unwrap();
        writer.commit_at(Draft::insert(NodeId(2), ElementKind::Message,
            [(attr::ROLE, Role::Assistant)], "x".repeat(2 * 1024 * 1024)), 0).unwrap();
        if blocked {
            for seq in 4..36 { fs::create_dir(snapshot_path(tmp.path(), seq)).unwrap(); }
        }
        let start = Instant::now();
        for seq in 4..36 {
            writer.commit_at(Draft::set(NodeId(1), attr::TITLE, format!("Title {seq}")), 0).unwrap();
        }
        eprintln!("2 MiB, blocked={blocked}: {:?}/patch", start.elapsed() / 32);
    }
}

#[test]
fn committed_batch_keeps_sequences_available_for_replay_and_fork() {
    let patches = history(12);
    let (dir, store) = store(4, &patches[..4]);
    let mut journal = Arc::new(store.open("s").unwrap());
    let path = dir.path().join("s/journal.loaj");
    let legacy = fs::read(&path).unwrap();
    assert_eq!(journal.append_batch(&patches[5..]).unwrap_err().code, Errc::Conflict);
    assert_eq!(fs::read(&path).unwrap(), legacy);
    journal.append_batch(&patches[4..]).unwrap();
    journal.write_snapshot(&replay(&patches, 12)).unwrap();
    journal.close().unwrap();
    let journal = store.open("s").unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 2);
    for seq in 4..=12 {
        assert_eq!(journal.load_at(seq).unwrap(), replay(&patches, seq));
        assert_eq!(journal.patches(seq).unwrap().map(Result::unwrap).collect::<Vec<_>>(), patches[(seq - 1) as usize..]);
    }
    for seq in [4, 5, 8, 12] {
        let id = format!("fork-{seq}");
        let fork = journal.fork(seq, &id).unwrap();
        assert_eq!(fork.load_at(seq).unwrap(), replay(&patches, seq));
        assert_eq!(fork.load().unwrap().root().unwrap().str_attr(attr::ID), Some(id.as_str()));
    }
    journal.close().unwrap();
    flip(&path, bytes.len() as u64 - 1);
    let repaired = store.open("s").unwrap();
    assert_eq!(repaired.load().unwrap(), replay(&patches, 4));
    assert_eq!(path.metadata().unwrap().len(), legacy.len() as u64);
}

#[test]
fn recent_suffix_seeks_to_its_first_frame_and_checks_the_whole_batch() {
    let patches = history(530);
    let (dir, store) = store(0, &patches[..4]);
    let path = dir.path().join("s/journal.loaj");
    let mut journal = Arc::new(store.open("s").unwrap());
    for patch in &patches[4..525] { journal.append(patch).unwrap(); }
    let batch = path.metadata().unwrap().len();
    journal.append_batch(&patches[525..529]).unwrap();
    journal.append(&patches[529]).unwrap();
    journal.sync().unwrap();

    for reopen in [false, true] {
        if reopen {
            journal.close().unwrap();
            journal = Arc::new(store.open("s").unwrap());
        }
        let suffix = |seq| journal.patches(seq)?.collect::<Result<Vec<_>>>();
        assert_eq!(suffix(19).unwrap(), patches[18..]);
        // Damage outside the requested frames must not be read to find the suffix.
        flip(&path, batch - 1);
        assert_eq!(suffix(529).unwrap(), patches[528..]);
        assert_eq!(suffix(525).unwrap_err().code, Errc::Corrupt);
        flip(&path, batch - 1);
        // Starting inside the batch must still validate its prefix.
        flip(&path, batch + 8);
        assert_eq!(suffix(529).unwrap_err().code, Errc::Corrupt);
        flip(&path, batch + 8);
    }
}
