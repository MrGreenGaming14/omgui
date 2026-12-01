//! omp2 on the engine against a scripted omp2: availability, handshake, models, effort, a streamed turn with an
//! approval, a frame kept as `<ext>`, and shutdown.

use loa_contracts::harness::{Adapter, Answer, AvailabilityStatus, Prompt, SessionConfig};
use loa_core::{ElementKind as K, answer, attr};
use loa_harness::kit::EngineAdapter;
use loa_harness::omp2::DIALECT;
use loa_harness::testing::{FakeProcess, WatchSink};
use serde_json::json;
use std::sync::Arc;

const HANDSHAKE: &str = r#"< set_dom_subscription sub
> {"type":"response","id":{{sub}},"success":true}
< get_state st
> {"type":"response","id":{{st}},"success":true,"data":{"sessionId":"native-7"}}
"#;

const TURN: &str = r#"< get_available_models m
> {"type":"response","id":{{m}},"success":true,"data":{"models":[{"id":"big","name":"Big","provider":"p","reasoning":true},{"id":"small","provider":"p"}]}}
< set_thinking_level t
> {"type":"response","id":{{t}},"success":true}
< prompt p
> {"type":"response","id":{{p}},"success":true}
> {"kind":"patch@1","data":{"ops":[["ins",3,null,{"tag":"turn","props":[["id","t1"]]}],["ins",5,null,{"tag":"user","props":[["text","hi"]]}],["ins",5,6,{"tag":"assistant"}],["ins",7,null,{"tag":"assistant-content","props":[["kind","text"],["text","Hello"]]}]]}}
> {"kind":"bogus@9"}
> {"type":"tool_approval_request","promptId":"p1","title":"Run ls?","scopes":["once"]}
< approve a
> {"type":"response","id":{{a}},"success":true}
> {"type":"agent_end"}
"#;

fn adapter(dir: &std::path::Path, script: &str) -> (FakeProcess, EngineAdapter<loa_harness::omp2::Omp2Mapper>) {
    let fake = FakeProcess::install(dir, script).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    (fake, adapter)
}

#[tokio::test]
async fn availability_needs_the_dom_subscription() {
    let refused = r#"< set_dom_subscription s
> {"type":"response","id":{{s}},"success":false,"error":"unknown command"}
"#;
    for (script, status) in [(HANDSHAKE, AvailabilityStatus::Ready), (refused, AvailabilityStatus::Incompatible)] {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(adapter(dir.path(), script).1.availability().await.status, status, "{script}");
    }
}

#[tokio::test]
async fn a_turn_streams_waits_on_an_approval_and_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, adapter) = adapter(dir.path(), &format!("{HANDSHAKE}{TURN}"));
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "s".into(), node: "owner".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    let models: Vec<_> = session.models().await.unwrap().into_iter().map(|m| (m.id, m.efforts.len())).collect();
    assert_eq!(models, [("p/big".to_owned(), 6), ("p/small".to_owned(), 0)]);
    session.set_effort("high".into()).await.unwrap();
    session.send(Prompt { text: "hi".into(), by: "owner".into(), ..Prompt::default() }).await.unwrap();
    let waiting = |dom: &loa_core::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
    sink.until("the approval", |dom| waiting(dom).is_some()).await;
    let decision = sink.inner.with_dom(waiting).unwrap();
    session.answer(decision, Answer { values: vec![answer::ALLOW_SESSION.into()], reason: None, by: "owner".into() }).await.unwrap();
    sink.until("the turn's end", |dom| dom.iter().any(|n| n.kind == K::Turn && n.str_attr(attr::STATUS) == Some("done"))).await;
    session.shutdown().await.unwrap();

    let dom = sink.inner.dom();
    let root = dom.root().unwrap();
    assert_eq!((root.str_attr(attr::NATIVE_ID), root.str_attr(attr::EFFORT)), (Some("native-7"), Some("high")));
    let turns: Vec<_> = dom.iter().filter(|n| n.kind == K::Turn).collect();
    assert_eq!(turns.len(), 1, "omp2's turn binds to the one the prompt opened");
    let messages: Vec<_> = dom.iter().filter(|n| n.kind == K::Message).map(|n| (n.text.as_str(), n.str_attr(attr::STATUS))).collect();
    assert_eq!(messages, [("hi", Some("done")), ("Hello", Some("done"))]);
    assert!(dom.iter().any(|n| n.kind == K::Ext && n.str_attr(attr::TYPE) == Some("unparsed")));
    assert_eq!(fake.args(), ["--mode", "rpc"]);
    let sent = fake.received();
    let of = |kind: &str| sent.iter().find(|f| f["type"] == kind).unwrap_or_else(|| panic!("no {kind} in {sent:?}"));
    assert_eq!(of("prompt")["message"], "hi");
    assert_eq!(of("set_thinking_level")["level"], "high");
    // Only `once` was offered, so a session-wide answer narrows to it.
    assert_eq!((&of("approve")["promptId"], &of("approve")["approved"], &of("approve")["scope"]), (&json!("p1"), &json!(true), &json!("once")));
    let recorded: Vec<_> = dom.iter().find(|n| n.id == decision).unwrap().attr(attr::ANSWER).unwrap().str_items().collect();
    assert_eq!(recorded, [answer::ALLOW_ONCE]);
    assert_eq!(of("quit")["id"], "loa-quit");
}
