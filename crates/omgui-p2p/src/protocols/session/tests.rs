use super::*;
use omgui_core::{Attrs, PatchSink, Value, attr};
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
    let root = writer.commit(Draft::insert(DomNodeId::DOCUMENT, ElementKind::Session, attrs, "")).unwrap().node;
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
    let root = source.commit(Draft::insert(DomNodeId::DOCUMENT, ElementKind::Session, attrs, ""), 1).unwrap();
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
