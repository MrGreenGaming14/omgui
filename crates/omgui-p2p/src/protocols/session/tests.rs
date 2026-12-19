use super::*;
use omgui_core_api::{Attrs, PatchSink, Value, attr};
use omgui_trust::{PublicKey, Resource, Scope};
use std::time::Duration;

async fn next(rx: &mut RecvHalf) -> Body {
    tokio::time::timeout(Duration::from_secs(5), wire::expect::<Frame>(rx)).await.unwrap().unwrap().body.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_incoming_session_list_delivers_a_waiting_grant_without_a_presence_probe() {
    use crate::test_peers::{addresses, peer};
    use crate::{NearbyPeer, NearbySource};

    let (owner, guest) = (peer("owner").await, peer("guest").await);
    let scope = Scope::new(Resource::Session { id: "shared".into() }, [Action::View]).unwrap();
    let id = owner.node.issue_grant(&guest.node.key().to_string(), vec![scope], None, false).await.unwrap();
    assert!(guest.node.grants().is_empty());

    for (local, remote) in [(&owner.node, &guest.node), (&guest.node, &owner.node)] {
        local.0.peers.found(NearbyPeer::new(remote.key(), NearbySource::Mdns, None, vec![addresses(remote).0]));
    }
    let mut events = guest.node.events();
    guest.node.list_remote(&owner.node.key().to_string()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !guest.node.grants().iter().any(|grant| grant.id == id) {
            events.recv().await.unwrap();
        }
    }).await.expect("the issuer did not deliver the pending grant on session contact");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_subscription_keeps_decisions_and_updates_after_call_link_changes() {
    let (owner, guest) = crate::test_peers::pair("owner", "legacy").await;
    let session = "legacy-calls";
    let writer = owner.library.create(session).unwrap().writer;
    let attrs = [(attr::ID, Value::from(session)), (attr::HARNESS, "omp".into()),
        (attr::NODE, owner.node.key().to_string().as_str().into()), (attr::CREATED, 1i64.into())];
    let root = writer.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "")).unwrap().node;
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, Attrs::new(), "")).unwrap().node;
    let add_call = || writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "bash")], "")).unwrap();
    let initial = add_call().node;
    let decision = writer.commit(Draft::insert(turn, ElementKind::Decision, [
        (attr::KIND, Value::from("approval")), (attr::STATUS, "waiting".into()), (attr::CALL, initial.into())
    ], "allow?")).unwrap().node;
    let scope = Scope::new(Resource::Session { id: session.into() }, [Action::Drive]).unwrap();
    owner.node.issue_grant(&guest.node.key().to_string(), vec![scope], None, false).await.unwrap();
    assert_eq!(owner.grants.issued().unwrap().len(), 1);
    let request_body = Body::Subscribe(Subscribe { session: session.into(), ..Default::default() });
    let (_conn, mut stream) = request(&guest.node, owner.node.key(), request_body).await.unwrap();
    let Body::Seed(seed) = next(&mut stream.recv).await else { panic!("expected seed") };
    let mut replica = Dom::new();
    for patch in seed.patches {
        replica.apply(&wire::replica_patch(&replica, patch).unwrap()).unwrap();
    }
    let visible = replica.iter().find(|n| n.kind == ElementKind::Decision).unwrap().id;
    assert!(replica.get(visible).unwrap().attr(attr::CALL).is_none());

    let future = writer.with_dom(Dom::next_id);
    let retarget = writer.commit(Draft::set(decision, attr::CALL, future)).unwrap();
    let call = add_call();
    assert_eq!(call.node, future);
    let remove = writer.commit(Draft::remove(call.node)).unwrap();
    let later = writer.commit(Draft::set(decision, attr::TITLE, "Review request")).unwrap();
    for seq in [retarget.seq, call.seq, remove.seq, later.seq] {
        let Body::Update(update) = next(&mut stream.recv).await else { panic!("expected a legacy Update") };
        assert_eq!(update.source_seq, seq);
        assert!(!update.more);
        if let Some(patch) = update.patch {
            replica.apply(&wire::replica_patch(&replica, patch).unwrap()).unwrap();
        }
        assert!(replica.get(visible).unwrap().attr(attr::CALL).is_none());
    }
    assert_eq!(replica.get(visible).unwrap().str_attr(attr::TITLE), Some("Review request"));
    let mut events = owner.node.events();
    send(&mut stream.send, Body::Answer(Answer { session: session.into(), decision: visible.0,
        values: vec!["allow".into()], reason: None })).await.unwrap();
    assert!(matches!(next(&mut stream.recv).await, Body::Ack(Ack { error }) if error.is_empty()));
    let answered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let NodeEvent::AnswerRequested { decision, origin, .. } = events.recv().await.unwrap() {
                assert!(origin.ptr_eq(&Arc::downgrade(&writer)));
                break decision;
            }
        }
    }).await.unwrap();
    assert_eq!(answered, decision);
}

#[tokio::test]
async fn a_fork_uses_only_its_own_filtered_seed_even_while_an_older_view_updates() {
    let (peer, local) = (PublicKey([1; 32]), PublicKey([2; 32]));
    let mut source = Dom::new();
    let attrs = [(attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "owner".into()), (attr::CREATED, 1i64.into())];
    let root = source.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, ""), 1).unwrap();
    let message = source.commit(Draft::insert(root.node, ElementKind::Message, [(attr::ROLE, "user")], "start"), 2).unwrap();
    let seed = |action: Action| Seed {
        source_seq: 8, patches: vec![(&root).into(), (&message).into()], actions: vec![action.as_str().into()],
    };
    let view = Arc::new(seed(Action::Fork).replica("s", peer, local, ReplicaLog(None)).unwrap());
    let (_, mut events) = view.subscribe(Policy::every_patch(4));
    let temp = tempfile::tempdir().unwrap();
    let store = Store::new(temp.path(), Default::default()).unwrap();
    let fork = |cut: Seed| cut.fork(&store, "copy", peer, local);
    assert_eq!(fork(seed(Action::View)).err().unwrap().code, Errc::PermissionDenied);
    let mut invalid = seed(Action::Fork);
    invalid.patches[1].seq += 1;
    assert_eq!(fork(invalid).err().unwrap().code, Errc::Conflict);
    assert!(store.list().unwrap().is_empty());

    let private = source.commit(Draft::set(message.node, attr::EDITOR_FILES, "private"), 3).unwrap();
    let append = source.commit(Draft::append(message.node, " next"), 4).unwrap();
    let (tx, rx) = tokio::io::duplex(4096);
    let mut tx: SendHalf = Box::new(tx);
    for (source_seq, patch, more) in [(9, None, false), (10, Some(&private), true), (10, Some(&append), false), (12, None, false)] {
        send(&mut tx, Body::Update(WireUpdate { source_seq, patch: patch.map(Into::into), more })).await.unwrap();
    }
    drop(tx);
    let seq = Arc::new(AtomicU64::new(8));
    let ended = Arc::new(Mutex::new(None));
    pump(Box::new(rx), view.clone(), seq.clone(), Pending::default(), ended.clone()).await;
    assert_eq!(seq.load(Ordering::Acquire), 10);
    assert_eq!(ended.locked().as_deref(), Some("patch 12 is not next after 10"));
    for expected in [3, 4] {
        assert!(matches!(events.try_recv(), Some(Event::Patch(p)) if p.seq == expected));
    }
    assert_eq!(events.recv().await, None);
    view.with_dom(|dom| assert_eq!(dom.get(message.node).unwrap().text, "start next"));

    let mut fresh = seed(Action::Fork);
    fresh.patches.push((&private).into());
    let journal = fork(fresh).unwrap();
    let dom = journal.load().unwrap();
    assert_eq!(dom.get(message.node).unwrap().text, "start");
    assert_eq!(dom.root().unwrap().int_attr(attr::FORKED_AT), Some(3));
    assert_eq!(dom.root().unwrap().str_attr(attr::PARENT_SESSION), Some("s"));
    assert_eq!(dom.root().unwrap().str_attr(attr::NODE), Some(local.to_string().as_str()));
    assert!(journal.patches(1).unwrap().all(|p| !format!("{:?}", p.unwrap()).contains("private")));
    assert_eq!(fork(seed(Action::Fork)).err().unwrap().code, Errc::AlreadyExists);
    assert_eq!(store.read("copy").unwrap(), dom);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn valid_idle_subscription_survives_past_io_deadlines_and_reclaims_on_disconnect() {
    let owner = crate::test_peers::peer_with("owner", |cfg| {
        cfg.limits.handshake_idle_timeout = Duration::from_millis(80);
        cfg.limits.io_idle_timeout = Duration::from_millis(80);
        cfg.limits.max_inactive_grant_peers = 1;
    })
    .await;
    let guest = crate::test_peers::peer("guest").await;
    crate::test_peers::meet(&owner.node, &guest.node).await;

    let session = "long-lived-idle";
    let writer = owner.library.create(session).unwrap().writer;
    let attrs = [
        (attr::ID, Value::from(session)),
        (attr::HARNESS, "omp".into()),
        (attr::NODE, owner.node.key().to_string().as_str().into()),
        (attr::CREATED, 1i64.into()),
    ];
    let root = writer.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "")).unwrap().node;
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, Attrs::new(), "")).unwrap().node;
    let msg = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "user")], "hello")).unwrap().node;
    let scope = Scope::new(Resource::Session { id: session.into() }, [Action::Drive]).unwrap();
    owner.node.issue_grant(&guest.node.key().to_string(), vec![scope], None, false).await.unwrap();

    let view = open(&guest.node, owner.node.key(), session).await.unwrap();
    assert_eq!(owner.node.0.grants.access.cache_counts(), (1, 0));
    assert_eq!(owner.node.0.protocols.streams.used(), (1, 1));

    tokio::time::sleep(Duration::from_millis(220)).await;
    assert!(view.ended().is_none());

    writer.commit(Draft::append(msg, " world")).unwrap();
    for _ in 0..100 {
        if view.source_seq() == writer.seq() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(view.source_seq(), writer.seq());
    let visible_msg = view.writer().with_dom(|d| d.iter().find(|n| n.kind == ElementKind::Message).unwrap().id);
    assert!(matches!(view.drive(Draft::append(visible_msg, "!")).await.unwrap(), DriveOutcome::Applied { .. }));

    drop(view);
    for _ in 0..100 {
        if owner.node.0.protocols.streams.used() == (0, 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(owner.node.0.protocols.streams.used(), (0, 0));
    assert_eq!(owner.node.0.grants.access.cache_counts(), (0, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn partial_frame_stall_on_subscription_reader_times_out_and_reclaims_stream() {
    use tokio::io::AsyncWriteExt;

    let owner = crate::test_peers::peer_with("owner", |cfg| {
        cfg.limits.handshake_idle_timeout = Duration::from_millis(100);
        cfg.limits.io_idle_timeout = Duration::from_millis(80);
    })
    .await;
    let guest = crate::test_peers::peer("guest").await;
    crate::test_peers::meet(&owner.node, &guest.node).await;

    let session = "half-frame-stall";
    let writer = owner.library.create(session).unwrap().writer;
    let attrs = [
        (attr::ID, Value::from(session)),
        (attr::HARNESS, "omp".into()),
        (attr::NODE, owner.node.key().to_string().as_str().into()),
        (attr::CREATED, 1i64.into()),
    ];
    writer.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "")).unwrap();
    let scope = Scope::new(Resource::Session { id: session.into() }, [Action::View]).unwrap();
    owner.node.issue_grant(&guest.node.key().to_string(), vec![scope], None, false).await.unwrap();

    let (conn, mut stream) = request(&guest.node, owner.node.key(), Body::Subscribe(Subscribe { session: session.into(), ..Default::default() })).await.unwrap();
    let Body::Seed(_) = next(&mut stream.recv).await else { panic!("expected seed") };

    stream.send.write_all(&[0x00]).await.unwrap();
    stream.send.flush().await.unwrap();

    let ended = tokio::time::timeout(Duration::from_secs(2), wire::recv::<Frame>(&mut stream.recv)).await.unwrap();
    assert!(!matches!(ended, Ok(Some(_))));
    conn.close(0, b"done");

    for _ in 0..100 {
        if owner.node.0.protocols.streams.used() == (0, 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(owner.node.0.protocols.streams.used(), (0, 0));
}

async fn wait_streams_reclaimed(node: &Node) {
    for _ in 0..100 {
        if node.0.protocols.streams.used() == (0, 0) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(node.0.protocols.streams.used(), (0, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_remote_view_call_reclaims_stream_quota() {
    let owner = crate::test_peers::peer_with("owner", |cfg| {
        cfg.limits.max_streams_per_peer = 1;
        cfg.limits.max_streams_global = 2;
    })
    .await;
    let guest = crate::test_peers::peer("guest").await;
    crate::test_peers::meet(&owner.node, &guest.node).await;

    let session = "call-quota-reclaim";
    let writer = owner.library.create(session).unwrap().writer;
    let attrs = [
        (attr::ID, Value::from(session)),
        (attr::HARNESS, "omp".into()),
        (attr::NODE, owner.node.key().to_string().as_str().into()),
        (attr::CREATED, 1i64.into()),
    ];
    let root = writer.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "")).unwrap().node;
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, Attrs::new(), "")).unwrap().node;
    writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "user")], "hello")).unwrap();
    let scope = Scope::new(Resource::Session { id: session.into() }, [Action::Drive]).unwrap();
    owner.node.issue_grant(&guest.node.key().to_string(), vec![scope], None, false).await.unwrap();

    let owner_key = owner.node.key().to_string();

    let view = open(&guest.node, owner.node.key(), session).await.unwrap();
    assert_eq!(owner.node.0.protocols.streams.used(), (1, 1));
    assert!(guest.node.list_remote(&owner_key).await.is_err());

    let visible_msg = view.writer().with_dom(|d| d.iter().find(|n| n.kind == ElementKind::Message).unwrap().id);
    let (entered_rx, release_tx) = test_hooks::install_drive_barrier(session);
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut drive_fut = Box::pin(view.drive(Draft::append(visible_msg, " cancelled")));
        tokio::select! {
            biased;
            entered = entered_rx => entered.unwrap(),
            res = &mut drive_fut => panic!("drive finished before cancellation: {res:?}"),
        }
        drop(drive_fut);
    })
    .await
    .unwrap();

    assert!(view.ended().is_some());
    assert!(view.prompt("after-cancel").await.is_err());
    let _ = release_tx.send(());

    wait_streams_reclaimed(&owner.node).await;
    let listed = guest.node.list_remote(&owner_key).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, session);
    wait_streams_reclaimed(&owner.node).await;

    let view2 = open(&guest.node, owner.node.key(), session).await.unwrap();
    view2.prompt("after-reclaim").await.unwrap();

    drop(view2);
    drop(view);
    wait_streams_reclaimed(&owner.node).await;
}
