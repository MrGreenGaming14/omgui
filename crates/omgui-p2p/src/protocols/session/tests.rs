use super::*;
use omgui_core::{Attrs, PatchSink, Value, attr};
use omgui_trust::{Resource, Scope};
use std::time::Duration;

async fn next(rx: &mut RecvHalf) -> Body {
    tokio::time::timeout(Duration::from_secs(5), wire::expect::<Frame>(rx)).await.unwrap().unwrap().body.unwrap()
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
    // Default protobuf fields encode the original two-field Subscribe on the wire.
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
