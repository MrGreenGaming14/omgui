//! An ACP session against a scripted agent.

use loa_contracts::harness::{Adapter, Prompt, SessionConfig};
use loa_core::{ElementKind, attr};
use loa_harness::acp::AcpAdapter;
use loa_harness::testing::{FakeProcess, WatchSink};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn session_streams_and_settles_against_a_fake_agent() {
    let script = concat!(
        "< initialize init\n",
        "> {\"jsonrpc\":\"2.0\",\"id\":\"{{init}}\",\"result\":{\"protocolVersion\":1,\"agentCapabilities\":{}}}\n",
        "< session/new new\n",
        "> {\"jsonrpc\":\"2.0\",\"id\":\"{{new}}\",\"result\":{\"sessionId\":\"native-1\"}}\n",
        "< session/prompt prompt\n",
        "> {\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"native-1\",\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"Hello\"}}}}\n",
        "> {\"jsonrpc\":\"2.0\",\"id\":\"{{prompt}}\",\"result\":{\"stopReason\":\"end_turn\"}}\n",
    );
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = AcpAdapter::new(fake.executable(), std::iter::empty::<String>());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Say hello".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), session.wait_idle()).await.unwrap().unwrap();
    let dom = sink.inner.dom();
    assert_eq!(dom.root().unwrap().str_attr(attr::NATIVE_ID), Some("native-1"));
    assert!(dom.iter().any(|n| n.kind == ElementKind::Message && n.text == "Hello"));
    assert!(dom.iter().any(|n| n.kind == ElementKind::Turn && n.str_attr(attr::STATUS) == Some("done")));
    session.shutdown().await.unwrap();
    let sent = fake.received();
    let methods: Vec<_> = sent.iter().map(|frame| frame["method"].as_str().unwrap_or_default()).collect();
    assert_eq!(methods[..3], ["initialize", "session/new", "session/prompt"]);
    assert_eq!(sent[2]["params"]["sessionId"], "native-1");
    assert_eq!(sent[2]["params"]["prompt"][0]["text"], "Say hello");
}
