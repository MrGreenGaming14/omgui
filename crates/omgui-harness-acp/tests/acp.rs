use omgui_harness_runtime::{Adapter, SessionConfig};
use omgui_harness_api::{Answer, ModelSelection, ModelSwitch, Prompt};
use omgui_core_api::writer::DomWriter;
use omgui_core::MemorySink;
use omgui_core_api::{ElementKind as K, attr};
use omgui_core_api::answer;
use omgui_acp::DIALECT;
use omgui_engine::{Dialect, EngineAdapter, Probe};
use omgui_harness::testing::{FakeProcess, WatchSink};
use omgui_util_api::error::Errc;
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
    let waiting = |dom: &omgui_core_api::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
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
    let waiting = |dom: &omgui_core_api::Dom| dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("waiting")).map(|n| n.id);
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

fn select(id: &str, category: &str, current: &str, choices: &[(&str, &str)]) -> String {
    let choices: Vec<_> = choices.iter().map(|(value, name)| serde_json::json!({ "value": value, "name": name })).collect();
    serde_json::json!({ "id": id, "name": id, "type": "select", "category": category, "currentValue": current, "options": choices }).to_string()
}

fn options(model: &str, effort: &str) -> String {
    let models = select("engine", "model", model, &[("g-flash", "Gemini 3.8 Flash"), ("g-pro", "Gemini 3.8 Pro")]);
    let efforts = select("reasoning", "thought_level", effort, &[("low", "Low"), ("high", "High")]);
    format!("[{models},{efforts}]")
}

fn config_script(created: &str, replies: &[String]) -> String {
    let mut script = format!(
        "< initialize init\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{init}}}},\"result\":{{\"protocolVersion\":1,\"agentCapabilities\":{{}}}}}}\n< session/new new\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{new}}}},\"result\":{{\"sessionId\":\"native-1\",\"configOptions\":{created}}}}}\n"
    );
    for (n, reply) in replies.iter().enumerate() {
        script += &format!("< session/set_config_option set{n}\n> {{\"jsonrpc\":\"2.0\",\"id\":{{{{set{n}}}}},\"result\":{{\"configOptions\":{reply}}}}}\n");
    }
    script
}

fn set_params(fake: &FakeProcess) -> Vec<serde_json::Value> {
    fake.received().iter().filter(|f| f["method"] == "session/set_config_option").map(|f| f["params"].clone()).collect()
}

async fn start_with(script: &str, model: Option<&str>, effort: Option<&str>) -> (omgui_util_api::error::Result<Box<dyn omgui_harness_runtime::HarnessSession>>, FakeProcess, Arc<WatchSink>) {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = EngineAdapter::new(const { &Dialect { harness: "test-acp", probe: Probe::Handshake, ..DIALECT } }, fake.executable());
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-4".into(), cwd: dir.path().to_owned(), model: model.map(Into::into), effort: effort.map(Into::into), ..Default::default() };
    let started = adapter.start(config, sink.clone()).await;
    std::mem::forget(dir);
    (started, fake, sink)
}

#[tokio::test]
async fn human_friendly_names_resolve_to_option_values() {
    let script = config_script(&options("g-pro", "low"), &[options("g-flash", "low"), options("g-flash", "high"), options("g-pro", "high")]);
    let (session, fake, sink) = start_with(&script, Some("gemini-3.8-flash"), Some("HIGH")).await;
    let session = session.unwrap();
    sink.inner.with_dom(|dom| {
        let root = dom.root().unwrap();
        assert_eq!((root.str_attr(attr::MODEL), root.str_attr(attr::EFFORT)), (Some("g-flash"), Some("high")));
    });
    session.set_model(ModelSelection { model: "Gemini 3.8 Pro".into(), role: None }).await.unwrap();
    sink.inner.with_dom(|dom| assert_eq!(dom.root().unwrap().str_attr(attr::MODEL), Some("g-pro")));
    session.shutdown().await.unwrap();
    let values: Vec<_> = set_params(&fake).iter().map(|p| (p["configId"].as_str().unwrap().to_owned(), p["value"].as_str().unwrap().to_owned())).collect();
    assert_eq!(values, [("engine".to_owned(), "g-flash".to_owned()), ("reasoning".to_owned(), "high".to_owned()), ("engine".to_owned(), "g-pro".to_owned())]);
}

#[tokio::test]
async fn an_unknown_model_fails_the_start_and_lists_the_choices() {
    let (session, fake, _) = start_with(&config_script(&options("g-pro", "low"), &[]), Some("gemini-9"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("doesn't offer model gemini-9"), "{error}");
    assert!(error.contains("g-flash (Gemini 3.8 Flash), g-pro (Gemini 3.8 Pro)"), "{error}");
    assert!(set_params(&fake).is_empty());
}

#[tokio::test]
async fn an_unknown_effort_fails_the_start_and_lists_the_choices() {
    let (session, _, _) = start_with(&config_script(&options("g-pro", "low"), &[]), None, Some("extreme")).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("doesn't offer effort extreme") && error.contains("low (Low), high (High)"), "{error}");
}

#[tokio::test]
async fn an_ambiguous_name_fails_the_start() {
    let models = select("engine", "model", "a", &[("a", "Gemini Flash"), ("b", "gemini-flash"), ("c", "Gemini Pro")]);
    let (session, _, _) = start_with(&config_script(&format!("[{models}]"), &[]), Some("GEMINI flash"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("ambiguous") && error.contains("a (Gemini Flash)") && error.contains("b (gemini-flash)") && !error.contains("Gemini Pro"), "{error}");
}

#[tokio::test]
async fn a_reply_that_keeps_the_old_value_fails_the_start() {
    let script = config_script(&options("g-pro", "low"), &[options("g-pro", "low")]);
    let (session, fake, _) = start_with(&script, Some("gemini-3.8-flash"), None).await;
    let error = session.err().expect("the start must fail").to_string();
    assert!(error.contains("didn't apply model gemini-3.8-flash"), "{error}");
    assert_eq!(set_params(&fake).len(), 1);
}

#[tokio::test]
async fn a_configured_model_without_a_model_option_fails_the_start() {
    let efforts = format!("[{}]", select("reasoning", "thought_level", "low", &[("low", "Low"), ("high", "High")]));
    let (session, _, _) = start_with(&config_script(&efforts, &[]), Some("gemini-3.8-flash"), None).await;
    let error = session.err().expect("the start must fail");
    assert_eq!(error.code, omgui_util_api::error::Errc::Unsupported);
    assert!(error.message.contains("gemini-3.8-flash"), "{}", error.message);
}

#[tokio::test]
async fn a_configured_effort_without_an_effort_option_is_skipped() {
    let models = format!("[{}]", select("engine", "model", "g-flash", &[("g-flash", "Gemini 3.8 Flash")]));
    let (session, fake, _) = start_with(&config_script(&models, &[]), Some("g-flash"), Some("high")).await;
    session.unwrap().shutdown().await.unwrap();
    assert!(set_params(&fake).is_empty());
}

#[tokio::test]
async fn http_mcp_servers_the_agent_cannot_take_are_left_out() {
    use omgui_account_api::{McpServerSpec, McpTransport};
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1"}}
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let adapter = EngineAdapter::new(&DIALECT, fake.executable());
    let mcp_servers = vec![
        McpServerSpec { name: "surfaces".into(), transport: McpTransport::Http { url: "http://127.0.0.1:1/mcp".into(), headers: Default::default() } },
        McpServerSpec { name: "files".into(), transport: McpTransport::Stdio { command: "files-mcp".into(), args: Vec::new(), env: Default::default() } },
    ];
    let config = SessionConfig { session_id: "app-4".into(), cwd: dir.path().to_owned(), mcp_servers, ..Default::default() };
    adapter.start(config, Arc::new(WatchSink::default())).await.unwrap().shutdown().await.unwrap();
    let sent = fake.received();
    let new = sent.iter().find(|frame| frame["method"] == "session/new").unwrap();
    let names: Vec<_> = new["params"]["mcpServers"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["files"]);
}

#[tokio::test]
async fn startup_errors_name_the_stage_and_hide_agent_output() {
    let rejected = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"error":{"code":-32603,"message":"private-startup-value"}}
"#;
    for (stage, script, code) in [
        ("initialize", "stderr private-startup-value\nexit 3\n", Errc::Closed),
        ("session/new", rejected, Errc::Rejected),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), script).unwrap();
        let adapter = EngineAdapter::new(&DIALECT, fake.executable());
        let config = SessionConfig { session_id: "app-6".into(), cwd: dir.path().to_owned(), ..Default::default() };
        let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().unwrap();
        assert_eq!(error.code, code, "{stage}");
        assert!(error.message.contains(stage), "{stage}: {error}");
        assert!(!error.message.contains("private-startup-value"), "{stage}: {error}");
    }
    let dir = tempfile::tempdir().unwrap();
    let adapter = EngineAdapter::new(&DIALECT, dir.path().join("no-such-agent"));
    let config = SessionConfig { session_id: "app-6".into(), cwd: dir.path().to_owned(), ..Default::default() };
    assert_eq!(adapter.start(config, Arc::new(WatchSink::default())).await.err().unwrap().code, Errc::NotFound);
}

#[tokio::test]
async fn resume_loads_the_stored_session_without_a_new_one_or_a_prompt() {
    let loaded = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}
< session/load load
> {"jsonrpc":"2.0","id":{{load}},"result":{}}
"#;
    let rejected = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}
< session/load load
> {"jsonrpc":"2.0","id":{{load}},"error":{"code":-32002,"message":"private-startup-value"}}
"#;
    for (script, resumed) in [(loaded, true), (rejected, false)] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), script).unwrap();
        let adapter = EngineAdapter::new(&DIALECT, fake.executable());
        let sink = Arc::new(MemorySink::new());
        let attrs: Vec<(&str, omgui_core_api::Value)> = vec![
            (attr::ID, "app-7".into()), (attr::HARNESS, "acp".into()), (attr::NODE, "owner".into()),
            (attr::CREATED, 1_i64.into()), (attr::SCHEMA, 1_i64.into()), (attr::NATIVE_ID, "native-1".into()),
        ];
        DomWriter::new(&*sink).insert(omgui_core_api::DOCUMENT, K::Session, attrs, "").unwrap();
        let config = SessionConfig { session_id: "app-7".into(), cwd: dir.path().to_owned(), ..Default::default() };
        let session = adapter.resume(config, &sink.dom(), Arc::new(WatchSink::default())).await;
        let sent = fake.received();
        assert!(sent.iter().any(|frame| frame["method"] == "session/load" && frame["params"]["sessionId"] == "native-1"), "{sent:?}");
        assert!(!sent.iter().any(|frame| matches!(frame["method"].as_str(), Some("session/new" | "session/prompt"))), "{sent:?}");
        if resumed {
            session.unwrap().shutdown().await.unwrap();
        } else {
            let error = session.err().unwrap();
            assert_eq!(error.code, Errc::Rejected);
            assert!(error.message.contains("session/load"), "{error}");
            assert!(!error.message.contains("private-startup-value"), "{error}");
        }
    }
}
