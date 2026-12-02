use omgui_contracts::harness::{Adapter, Answer, ModelSelection, ModelSwitch, Prompt, SessionConfig};
use omgui_core::{ElementKind as K, answer, attr};
use omgui_harness::acp::DIALECT;
use omgui_harness::kit::{Dialect, EngineAdapter, Probe};
use omgui_harness::testing::{FakeProcess, WatchSink};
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
    let waiting = |dom: &omgui_core::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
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
    let waiting = |dom: &omgui_core::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
    sink.until("the permission", |dom| waiting(dom).is_some()).await;
    let decision = sink.inner.with_dom(waiting).unwrap();
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "owner".into() }).await.unwrap();
    sink.until("the turn's end", |dom| dom.iter().any(|n| n.kind == K::Turn && n.str_attr(attr::STATUS) == Some("done"))).await;
    session.shutdown().await.unwrap();

    let sent = fake.received();
    let reply = sent.iter().find(|frame| frame["id"] == "p1").unwrap();
    assert_eq!(reply["result"]["outcome"]["optionId"], "once");
}

#[tokio::test]
async fn config_options_drive_model_and_effort() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1","configOptions":[@models@,"currentValue":"quick"},@efforts@,"currentValue":"low"}]}}
< session/set_config_option start
> {"jsonrpc":"2.0","id":{{start}},"result":{"configOptions":[@models@,"currentValue":"smart"},@efforts@,"currentValue":"low"}]}}
< session/set_config_option start_effort
> {"jsonrpc":"2.0","id":{{start_effort}},"result":{"configOptions":[@models@,"currentValue":"smart"},@efforts@,"currentValue":"high"}]}}
< session/set_config_option model
> {"jsonrpc":"2.0","id":{{model}},"result":{"configOptions":[@models@,"currentValue":"quick"},@efforts@,"currentValue":"low"}]}}
< session/set_config_option effort
> {"jsonrpc":"2.0","id":{{effort}},"result":{"configOptions":[@models@,"currentValue":"quick"},@efforts@,"currentValue":"high"}]}}
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-1","update":{"sessionUpdate":"config_option_update","configOptions":[{"id":"model","name":"Model","type":"select","currentValue":"smart","options":[{"value":"smart","name":"Smart"}]},{"id":"reasoning","name":"Reasoning","type":"select","category":"thought_level","currentValue":"high","options":[{"value":"high","name":"High"}]}]}}}
"#
    .replace("@models@", r#"{"id":"engine","name":"Model","type":"select","category":"model","options":[{"group":"default","name":"Default","options":[{"value":"quick","name":"Quick"}]},{"group":"advanced","name":"Advanced","options":[{"value":"smart","name":"Smart"}]}]"#)
    .replace("@efforts@", r#"{"id":"reasoning","name":"Reasoning","type":"select","category":"thought_level","options":[{"value":"low","name":"Low"},{"value":"high","name":"High"}]"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = EngineAdapter::new(const { &Dialect { harness: "test-acp", probe: Probe::Handshake, ..DIALECT } }, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-3".into(), cwd: dir.path().to_owned(), model: Some("smart".into()), effort: Some("high".into()), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();

    let caps = adapter.capabilities();
    assert_eq!(caps.model_switch, ModelSwitch::PerTurn);
    assert!(caps.effort);
    let models = session.models().await.unwrap();
    assert_eq!(models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.provider.as_str())).collect::<Vec<_>>(), [("quick", "Quick", session.harness()), ("smart", "Smart", session.harness())]);
    assert!(models[0].efforts.is_empty());
    assert_eq!(models[1].efforts, ["low", "high"]);
    let settings = |model, effort| sink.inner.with_dom(|dom| {
        let root = dom.root().unwrap();
        assert_eq!(root.str_attr(attr::MODEL), Some(model));
        assert_eq!(root.str_attr(attr::EFFORT), Some(effort));
    });
    settings("smart", "high");
    session.set_model(ModelSelection { model: "quick".into(), role: None }).await.unwrap();
    settings("quick", "low");
    session.set_effort("high".into()).await.unwrap();
    sink.until("the config option update", |dom| dom.root().unwrap().str_attr(attr::MODEL) == Some("smart")).await;
    settings("smart", "high");
    let models = session.models().await.unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "smart");
    assert_eq!(models[0].efforts, ["high"]);
    session.shutdown().await.unwrap();

    let sent = fake.received();
    let params: Vec<_> = sent.iter().filter(|f| f["method"] == "session/set_config_option").map(|f| &f["params"]).collect();
    assert_eq!(params.len(), 4);
    for (params, (id, value)) in params.into_iter().zip([("engine", "smart"), ("reasoning", "high"), ("engine", "quick"), ("reasoning", "high")]) {
        assert_eq!(params, &serde_json::json!({ "sessionId": "native-1", "configId": id, "value": value }));
    }
}
