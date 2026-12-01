//! ACP on the engine against a scripted agent: handshake, a streamed turn, a file read the agent asks for, and
//! a permission answered as a decision.

use loa_contracts::harness::{Adapter, Answer, Prompt, SessionConfig};
use loa_core::{ElementKind as K, answer, attr};
use loa_harness::acp::DIALECT;
use loa_harness::kit::EngineAdapter;
use loa_harness::testing::{FakeProcess, WatchSink};
use std::sync::Arc;

const SCRIPT: &str = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1"}}
< session/prompt prompt
> {"jsonrpc":"2.0","id":"r1","method":"fs/read_text_file","params":{"sessionId":"native-1","path":"note.txt"}}
< r1
> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","title":"Run ls"},"options":[{"optionId":"yes","name":"Allow","kind":"allow_once"},{"optionId":"no","name":"Deny","kind":"reject_once"}]}}
< p1
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Hello"}}}}
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"end_turn"}}
"#;

#[tokio::test]
async fn a_turn_reads_a_file_waits_on_a_permission_and_ends() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "from disk").unwrap();
    let fake = FakeProcess::install(dir.path(), SCRIPT).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Say hello".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    let waiting = |dom: &loa_core::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
    sink.until("the permission", |dom| waiting(dom).is_some()).await;
    let decision = sink.inner.with_dom(waiting).unwrap();
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "owner".into() }).await.unwrap();
    sink.until("the turn's end", |dom| dom.iter().any(|n| n.kind == K::Turn && n.str_attr(attr::STATUS) == Some("done"))).await;
    session.shutdown().await.unwrap();

    let dom = sink.inner.dom();
    assert_eq!(dom.root().unwrap().str_attr(attr::NATIVE_ID), Some("native-1"));
    assert!(dom.iter().any(|n| n.kind == K::Message && n.text == "Hello"));
    let sent = fake.received();
    let methods: Vec<_> = sent.iter().filter_map(|frame| frame["method"].as_str()).collect();
    assert_eq!(methods, ["initialize", "session/new", "session/prompt"]);
    assert_eq!((&sent[2]["params"]["sessionId"], &sent[2]["params"]["prompt"][0]["text"]), (&"native-1".into(), &"Say hello".into()));
    let reply = |id: &str| sent.iter().find(|frame| frame["id"] == id).unwrap_or_else(|| panic!("no answer to {id} in {sent:?}"));
    assert_eq!(reply("r1")["result"]["content"], "from disk");
    assert_eq!(reply("p1")["result"]["outcome"]["optionId"], "yes");
}

#[tokio::test]
async fn canonical_answer_matches_kind_before_option_id() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1"}}
< session/prompt prompt
> {"jsonrpc":"2.0","id":"p1","method":"session/request_permission","params":{"sessionId":"native-1","toolCall":{"toolCallId":"c1","title":"Run ls"},"options":[{"optionId":"allow_once","name":"Always","kind":"allow_always"},{"optionId":"once","name":"Once","kind":"allow_once"}]}}
< p1
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"end_turn"}}
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-2".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Run".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    let waiting = |dom: &loa_core::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
    sink.until("the permission", |dom| waiting(dom).is_some()).await;
    let decision = sink.inner.with_dom(waiting).unwrap();
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "owner".into() }).await.unwrap();
    sink.until("the turn's end", |dom| dom.iter().any(|n| n.kind == K::Turn && n.str_attr(attr::STATUS) == Some("done"))).await;
    session.shutdown().await.unwrap();

    let sent = fake.received();
    let reply = sent.iter().find(|frame| frame["id"] == "p1").unwrap();
    assert_eq!(reply["result"]["outcome"]["optionId"], "once");
}
