use futures::FutureExt;
use omgui_contracts_harness::{Adapter, Answer, DeliveryError, Feature, HarnessSession, ModelSelection, Prompt, RecoveredInput, RewindBinding, RewindOutcome, RewindReceipt, SessionConfig, SessionEvent, SessionState};
use omgui_contracts_account::{McpServerSpec, McpTransport};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_base::tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_core::{Dom, DomWriter, ElementKind, MemorySink, Node, SessionMode, answer, attr};
use omgui_harness::claude::{ClaudeAdapter, HOST_SERVER};
use omgui_harness::testing::WatchSink;
use omgui_util::error::Errc;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const FAKE_CLAUDE: &str = env!("OMGUI_FAKE_CLAUDE");

type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;

struct Files {
    dir: tempfile::TempDir,
}

impl Files {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }

    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("args")).unwrap().lines().map(str::to_owned).collect()
    }

    fn stdin(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.path().join("stdin")).unwrap_or_default();
        text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    async fn wait_for_interrupt(&self) {
        let log = self.dir.path().join("stdin");
        tokio::time::timeout(Duration::from_secs(3), async {
            while !std::fs::read_to_string(&log).is_ok_and(|text| text.contains("\"subtype\":\"interrupt\"")) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("the fixture received Stop");
    }

    fn config(&self, calls: Option<Calls>) -> SessionConfig {
        let mut config = SessionConfig {
            session_id: "app-1".into(),
            node: "node-1".into(),
            cwd: self.dir.path().to_owned(),
            model: Some("fake-model".into()),
            context: Some("Project digest: uses SQLite.".into()),
            disabled_tools: vec!["WebFetch".into()],
            mcp_servers: vec![McpServerSpec {
                name: "browser".into(),
                transport: McpTransport::Stdio { command: "browser-mcp".into(), args: vec!["--headless".into()], env: Default::default() },
            }],
            executable: Some(FAKE_CLAUDE.into()),
            ..SessionConfig::default()
        };
        if let Some(calls) = calls {
            config.host_tools = vec![ToolSpec {
                name: "project_search".into(),
                description: "Search project sessions".into(),
                input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
                read_only: true,
                destructive: false,
                run: Arc::new(move |ctx: CallCtx, args: Value| {
                    calls.lock().unwrap().push((ctx.session_id, "project_search".into(), args));
                    async { Ok::<_, omgui_util::error::Error>(ToolOutput::text("3 hits in auth.rs")) }.boxed()
                }),
            }];
        }
        config.env.insert("ARGS_FILE".into(), self.dir.path().join("args").display().to_string());
        config.env.insert("ENV_FILE".into(), self.dir.path().join("env").display().to_string());
        config.env.insert("LOG_FILE".into(), self.dir.path().join("stdin").display().to_string());
        config
    }
}

fn claude() -> ClaudeAdapter {
    ClaudeAdapter::with_executable(FAKE_CLAUDE)
}

fn prompt(text: &str) -> Prompt {
    Prompt { text: text.into(), by: "alice".into(), ..Default::default() }
}

fn find(dom: &Dom, kind: ElementKind) -> Vec<&Node> {
    dom.iter().filter(|n| n.kind == kind).collect()
}

fn status_of(dom: &Dom, kind: ElementKind) -> Option<String> {
    find(dom, kind).last().and_then(|n| n.str_attr(attr::STATUS)).map(str::to_owned)
}

fn root_attr(sink: &WatchSink, name: &str) -> Option<String> {
    sink.inner.with_dom(|dom| dom.root().unwrap().str_attr(name).map(str::to_owned))
}

fn sink_from(dom: &Dom) -> Arc<WatchSink> {
    Arc::new(WatchSink { inner: MemorySink::from_dom(dom.clone()), ..WatchSink::default() })
}

#[tokio::test]
async fn claude_titles_travel_in_both_directions_without_adding_turns() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();

    session.rename(" App title ".into()).await.unwrap();
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("App title"));
    session.send(prompt("/rename\tSlash title")).await.unwrap();
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Slash title"));
    assert_eq!(session.send(prompt("/rename ")).await.unwrap_err().code, Errc::Parse);
    assert_eq!(session.rename("Rejected title".into()).await.unwrap_err().code, Errc::Protocol);
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Slash title"));
    assert!(find(&sink.inner.dom(), ElementKind::Turn).is_empty());

    session.send(prompt("native title fixture")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Claude title"));
    session.rename("App title before native change".into()).await.unwrap();
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Newer native title"));
    session.rename("App title during native round trip".into()).await.unwrap();
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Newer native title"));
    assert_eq!(find(&sink.inner.dom(), ElementKind::Turn).len(), 1);

    session.shutdown().await.unwrap();
    let stdin = files.stdin();
    let titles: Vec<_> = stdin.iter().filter(|line| line["request"]["subtype"] == "rename_session").map(|line| {
        assert_eq!(line["request"]["source"], "host");
        line["request"]["title"].as_str().unwrap()
    }).collect();
    assert_eq!(titles, ["App title", "Slash title", "Rejected title", "App title before native change", "App title during native round trip"]);
}

#[tokio::test]
async fn recovered_rename_requires_the_bound_destination_and_distinguishes_denial_from_timeout() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    let recover = |title: &str| session.deliver_recovered(RecoveredInput::Prompt(prompt(&format!("/rename {title}"))));
    assert!(matches!(recover("Unconfirmed title").await, Err(DeliveryError::Rejected(_))));
    assert!(!files.stdin().iter().any(|frame| frame["request"]["subtype"] == "rename_session"));
    session.send(prompt("native title fixture")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert!(matches!(recover("Rejected title").await, Err(DeliveryError::Rejected(error)) if error.msg == "rename denied"));
    assert!(matches!(recover("Unsupported title").await, Err(DeliveryError::Rejected(error)) if error.code == Errc::Unsupported));
    recover("App title before native change").await.unwrap();
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Newer native title"));
    recover("Nested title").await.unwrap();
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Nested title"));

    let silent = recover("Silent title");
    tokio::pin!(silent);
    tokio::select! {
        result = &mut silent => panic!("silent rename returned early: {result:?}"),
        _ = async {
            while !files.stdin().iter().any(|frame| frame["request"]["title"] == "Silent title") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } => {}
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    assert!(matches!(silent.await, Err(DeliveryError::Uncertain(error)) if error.code == Errc::Timeout));
    tokio::time::resume();
    assert!(matches!(recover("Changed destination").await, Err(DeliveryError::Uncertain(_))));
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Nested title"));
    assert_eq!(session.send(prompt("too late")).await.unwrap_err().code, Errc::Closed);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_turn_with_approval_and_a_host_tool_runs_end_to_end() {
    let files = Files::new();
    let calls = Calls::default();
    let sink = Arc::<WatchSink>::default();
    let mut config = files.config(Some(calls.clone()));
    config.mcp_servers.push(McpServerSpec {
        name: HOST_SERVER.into(),
        transport: McpTransport::Http { url: "https://example.test/not-the-host-server".into(), headers: Default::default() },
    });
    let session = claude().start(config, sink.clone()).await.unwrap();

    let args = files.args();
    let pair = |flag: &str| args.iter().position(|a| a == flag).map(|i| args[i + 1].clone());
    let flags = [("--input-format", "stream-json"), ("--output-format", "stream-json"), ("--permission-prompt-tool", "stdio"), ("--model", "fake-model")];
    for (flag, value) in flags.into_iter().chain([("--append-system-prompt", "Project digest: uses SQLite."), ("--disallowedTools", "WebFetch")]) {
        assert_eq!(pair(flag).as_deref(), Some(value), "{flag}");
    }
    let mcp: Value = serde_json::from_str(&pair("--mcp-config").unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"][HOST_SERVER]["type"], "sdk");
    assert!(mcp["mcpServers"].get("browser").is_none());

    session.send(prompt("please use the tool")).await.unwrap();
    sink.until("the approval", |dom| status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")).await;
    assert_eq!(session.state(), SessionState::Waiting);
    assert_eq!(root_attr(&sink, attr::NATIVE_ID).as_deref(), Some("cc-fake"));
    let decision = sink.inner.with_dom(|dom| find(dom, ElementKind::Decision)[0].id);
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "alice".into() }).await.unwrap();
    session.wait_idle().await.unwrap();

    let dom = sink.inner.dom();
    assert_eq!(status_of(&dom, ElementKind::Turn).as_deref(), Some("done"));
    assert_eq!(find(&dom, ElementKind::Call)[0].str_attr(attr::STATUS), Some("done"));
    assert_eq!(find(&dom, ElementKind::Result)[0].text, "file-a\nfile-b");
    let texts: Vec<&str> = find(&dom, ElementKind::Message).iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["please use the tool", "Listing.", "Done."]);
    assert_eq!(find(&dom, ElementKind::Usage)[0].int_attr(attr::OUTPUT_TOKENS), Some(7));
    assert_eq!(*calls.lock().unwrap(), [("app-1".to_owned(), "project_search".to_owned(), json!({"query": "auth"}))]);

    session.shutdown().await.unwrap();
    assert_eq!(session.state(), SessionState::Closed);
    let stdin = files.stdin();
    let registration = stdin.iter().find(|line| line["request"]["subtype"] == "mcp_set_servers").unwrap();
    assert!(registration["request_id"].as_str().unwrap().starts_with("omgui_mcp_"));
    let servers = &registration["request"]["servers"];
    assert!(servers.get(HOST_SERVER).is_none(), "external registration preserves the app-owned SDK server");
    let register = &servers["browser"];
    assert_eq!((&register["command"], &register["args"][0]), (&json!("browser-mcp"), &json!("--headless")));
    let user = stdin.iter().find(|l| l["type"] == "user").unwrap();
    assert_eq!(user["message"]["content"], "please use the tool");
    assert_eq!(user["uuid"].as_str(), find(&dom, ElementKind::Turn)[0].str_attr(attr::ID));
    let permission = stdin.iter().find(|l| l["response"]["request_id"] == "perm-1").unwrap();
    assert_eq!(permission["response"]["response"], json!({"behavior": "allow", "updatedInput": {"command": "ls"}}));
    let mcp = stdin.iter().find(|l| l["response"]["request_id"] == "mcp-1").unwrap();
    let reply = &mcp["response"]["response"]["mcp_response"];
    assert_eq!((&reply["id"], &reply["result"]["content"][0]["text"], &reply["result"]["isError"]), (&json!(3), &json!("3 hits in auth.rs"), &json!(false)));
}

#[tokio::test]
async fn a_loa_server_is_registered_and_its_preapproved_tools_reach_the_launch_args() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let mut config = files.config(None);
    config.mcp_servers.push(McpServerSpec {
        name: "loa".into(),
        transport: McpTransport::Http {
            url: "http://127.0.0.1:9/loa".into(),
            headers: [("Authorization".to_owned(), "Bearer loa-token".to_owned())].into(),
        },
    });
    config.allowed_tools = vec!["mcp__loa__session_info".into(), "mcp__loa__delegate".into()];
    let session = claude().start(config, sink.clone()).await.unwrap();

    let args = files.args();
    let pair = |flag: &str| args.iter().position(|a| a == flag).map(|i| args[i + 1].clone());
    assert_eq!(pair("--allowedTools").as_deref(), Some("mcp__loa__session_info,mcp__loa__delegate"));
    assert_eq!(pair("--disallowedTools").as_deref(), Some("WebFetch"));
    session.shutdown().await.unwrap();

    let stdin = files.stdin();
    let servers = &stdin.iter().find(|line| line["request"]["subtype"] == "mcp_set_servers").unwrap()["request"]["servers"];
    let loa = &servers["loa"];
    assert_eq!((loa["type"].as_str(), loa["url"].as_str()), (Some("http"), Some("http://127.0.0.1:9/loa")));
    assert_eq!(loa["headers"]["Authorization"], "Bearer loa-token");
}

#[tokio::test]
async fn mcp_sign_in_uses_private_control_frames_and_reconnects() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let (events, mut notices) = tokio::sync::mpsc::unbounded_channel();
    let mut config = files.config(None);
    config.session_events = Some(events);
    let adapter = claude();
    assert!(adapter.capabilities().has(Feature::McpAuth));
    let session = adapter.start(config, sink.clone()).await.unwrap();
    for _ in 0..2 {
        session.send(prompt("test mcp auth")).await.unwrap();
        session.wait_idle().await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), notices.recv()).await.unwrap(),
            Some(SessionEvent::McpAuthChanged),
        );
    }
    let status = session.mcp_auth_status().await.unwrap();
    assert_eq!(status.required, ["browser"]);
    assert!(status.connected.is_empty());
    assert_eq!(session.start_mcp_auth("other").await.err().unwrap().code, Errc::Rejected);

    let challenge = session.start_mcp_auth("browser").await.unwrap().unwrap();
    assert_eq!(challenge.url, "https://example.test/oauth?state=sample");
    assert!(challenge.callback_expected);
    let missing = session.finish_mcp_auth("browser", "http://localhost:1234/callback?state=sample").await.unwrap_err();
    assert_eq!(missing.code, Errc::Parse);
    let rejected = session.finish_mcp_auth("browser", "http://localhost:1234/callback?code=wrong-test-code&state=sample").await.unwrap_err();
    assert!(!rejected.msg.contains("wrong-test-code"));
    let callback = "http://localhost:1234/callback?code=valid-test-code&state=sample";
    session.finish_mcp_auth("browser", callback).await.unwrap();
    session.reconnect_mcp("browser").await.unwrap();
    let status = session.mcp_auth_status().await.unwrap();
    assert!(status.required.is_empty());
    assert_eq!(status.connected, ["browser"]);
    session.shutdown().await.unwrap();

    let dom = sink.inner.dom();
    let warnings: Vec<_> = find(&dom, ElementKind::Message).into_iter().filter(|m| m.str_attr(attr::KIND) == Some("warning")).collect();
    assert_eq!(warnings.len(), 2);
    assert_ne!(warnings[0].parent, warnings[1].parent);
    assert!(warnings.iter().all(|m| m.text == "MCP server browser needs sign-in"));
    assert!(dom.iter().all(|node| !node.text.contains("test-code") && !node.text.contains("example.test")));

    let stdin = files.stdin();
    let actions: Vec<_> = stdin.iter().filter_map(|line| {
        let request = line.get("request")?;
        matches!(request["subtype"].as_str()?, "mcp_authenticate" | "mcp_oauth_callback_url" | "mcp_reconnect").then_some(request)
    }).collect();
    assert_eq!(actions, [
        &json!({"subtype": "mcp_authenticate", "serverName": "browser", "liveReply": true}),
        &json!({"subtype": "mcp_oauth_callback_url", "serverName": "browser", "callbackUrl": "http://localhost:1234/callback?code=wrong-test-code&state=sample"}),
        &json!({"subtype": "mcp_oauth_callback_url", "serverName": "browser", "callbackUrl": callback}),
        &json!({"subtype": "mcp_reconnect", "serverName": "browser"}),
    ]);
}

#[tokio::test]
async fn interrupt_model_and_mode_go_through_control_requests() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    let models = session.models().await.unwrap();
    let listed: Vec<(&str, &str, Vec<&str>)> = models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.efforts.iter().map(String::as_str).collect())).collect();
    assert_eq!(listed, [("default", "Default (recommended)", vec![]), ("haiku", "Haiku", vec!["low", "medium", "high"])]);
    assert!(models.iter().all(|m| m.provider == "anthropic"));

    session.send(prompt("hang please")).await.unwrap();
    sink.until("init", |dom| dom.root().unwrap().str_attr(attr::NATIVE_ID).is_some()).await;
    session.interrupt().await.unwrap();
    assert_eq!(session.state(), SessionState::Idle);
    assert_eq!(sink.inner.with_dom(|dom| status_of(dom, ElementKind::Turn)).as_deref(), Some("cancelled"));

    session.set_model(ModelSelection { model: "other-model".into(), role: None }).await.unwrap();
    assert!(session.set_model(ModelSelection { model: "bad-model".into(), role: None }).await.is_err());
    assert_eq!(root_attr(&sink, attr::MODEL).as_deref(), Some("other-model"));
    session.set_mode(SessionMode::Plan).await.unwrap();
    assert_eq!(root_attr(&sink, attr::MODE).as_deref(), Some("plan"));
    session.shutdown().await.unwrap();

    let stdin = files.stdin();
    let subtypes: Vec<&str> = stdin.iter().filter_map(|l| l["request"]["subtype"].as_str()).collect();
    assert_eq!(subtypes, ["initialize", "mcp_set_servers", "get_settings", "interrupt", "set_model", "get_settings", "set_model", "set_permission_mode"]);
    assert_eq!(stdin.iter().find(|l| l["request"]["subtype"] == "set_permission_mode").unwrap()["request"]["mode"], "plan");
}

#[tokio::test]
async fn stop_ack_waits_for_terminal_and_old_results_cannot_settle_the_next_prompt() {
    check_stop_order("hold stop result", "release-stop-result").await;
}

#[tokio::test]
async fn stop_result_waits_for_ack_before_accepting_the_next_prompt() {
    check_stop_order("hold stop ack", "release-stop-ack").await;
}

async fn check_stop_order(initial_prompt: &str, release: &str) {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session: Arc<dyn HarnessSession> = Arc::from(claude().start(files.config(None), sink.clone()).await.unwrap());
    session.send(prompt(initial_prompt)).await.unwrap();
    let stopping = session.clone();
    let mut stopped = tokio::spawn(async move { stopping.interrupt().await });
    files.wait_for_interrupt().await;
    // This RPC follows the first Stop frame on stdout. The fixture
    // holds the other frame until a separate request.
    session.set_model(ModelSelection { model: "fixture-model".into(), role: None }).await.unwrap();
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut stopped).await.is_err());
    assert_eq!(session.state(), SessionState::Running);
    assert_eq!(session.send(prompt("next after stop")).await.unwrap_err().code, Errc::Busy);

    session.set_model(ModelSelection { model: release.into(), role: None }).await.unwrap();
    stopped.await.unwrap().unwrap();
    assert_eq!(session.state(), SessionState::Idle);
    session.send(prompt("next after stop")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    sink.inner.with_dom(|dom| {
        let turns = find(dom, ElementKind::Turn);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].str_attr(attr::STATUS), Some("cancelled"));
        assert_eq!(turns[1].str_attr(attr::STATUS), Some("done"));
        assert!(dom.descendants(turns[1].id).any(|node| node.text == "Next turn completed."));
    });
    assert_eq!(files.stdin().iter().filter(|line| line["message"]["content"] == "next after stop").count(), 1);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn stop_without_a_terminal_closes_the_cli_and_allows_resume() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("hold stop result")).await.unwrap();
    let error = tokio::time::timeout(Duration::from_secs(8), session.interrupt()).await.unwrap().unwrap_err();
    assert_eq!(error.code, Errc::Timeout);
    assert!(error.msg.contains("acknowledged the interrupt"));
    assert_eq!(session.state(), SessionState::Closed);
    assert_eq!(session.send(prompt("next after stop")).await.unwrap_err().code, Errc::Closed);
    session.shutdown().await.unwrap();

    let original = sink.inner.with_dom(Clone::clone);
    let resumed_sink = sink_from(&original);
    let resumed = claude().resume(files.config(None), &original, resumed_sink.clone()).await.unwrap();
    resumed.send(prompt("next after stop")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), resumed.wait_idle()).await.unwrap().unwrap();
    resumed_sink.inner.with_dom(|dom| {
        let turns = find(dom, ElementKind::Turn);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].str_attr(attr::STATUS), Some("error"));
        assert_eq!(turns[1].str_attr(attr::STATUS), Some("done"));
    });
    resumed.shutdown().await.unwrap();
}

fn rewind_binding(target: omgui_core::NodeId) -> RewindBinding {
    RewindBinding { session_id: "app-1".into(), operation_id: "rewind-fixture".into(), target }
}

fn confirmed_rewind(outcome: RewindOutcome) -> RewindReceipt {
    match outcome {
        RewindOutcome::Confirmed(receipt) => receipt,
        other => panic!("expected a confirmed rewind, got {other:?}"),
    }
}

fn apply_rewind_receipt(sink: &WatchSink, receipt: &RewindReceipt) -> omgui_util::error::Result<()> {
    let writer = DomWriter::new(&sink.inner);
    let root = sink.inner.with_dom(|dom| dom.root().unwrap().id);
    for (name, value) in &receipt.root_attrs {
        if let Some(value) = value {
            writer.set(root, name, value.as_str())?;
        } else {
            writer.clear(root, name)?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn claude_rewind_pins_native_resume_and_resets_root_to_a_fresh_session() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    for text in ["rollback fixture first", "rollback fixture second"] {
        session.send(prompt(text)).await.unwrap();
        session.wait_idle().await.unwrap();
    }
    let source = sink.inner.dom();
    let users: Vec<_> = source.iter().filter(|node| node.is_user_message()).collect();
    let second = rewind_binding(users[1].id);
    let record_sink = sink.clone();
    let record = move |receipt: &RewindReceipt| apply_rewind_receipt(&record_sink, receipt);
    let old = root_attr(&sink, attr::NATIVE_ID).unwrap();
    session.send(prompt("rollback fixture hang")).await.unwrap();
    assert!(matches!(session.rewind_in_place(&second, &sink.inner.dom(), 1, &users[1].text, &record).await,
        RewindOutcome::Unchanged(error) if error.code == Errc::Busy));
    session.interrupt().await.unwrap();

    assert!(matches!(session.rewind_in_place(&second, &source, 1, "wrong prompt", &record).await,
        RewindOutcome::Unchanged(error) if error.code == Errc::InvalidArgument));
    let receipt = confirmed_rewind(session.rewind_in_place(&second, &sink.inner.dom(), 1, &users[1].text, &record).await);
    assert_eq!(receipt.binding, second);
    assert_eq!(receipt.editor_text, users[1].text);
    assert_eq!(root_attr(&sink, attr::NATIVE_ID).as_deref(), Some(old.as_str()), "rollback keeps the current native session");
    assert!(files.stdin().iter().any(|line| line["request"] == json!({"subtype":"rewind_conversation","target_message_uuid":users[1].str_attr(attr::ID).unwrap()})));
    let dom = sink.inner.dom();
    session.shutdown().await.unwrap();
    let resumed = claude().resume(files.config(None), &dom, sink.clone()).await.unwrap();
    let args = files.args();
    assert!(args.iter().any(|arg| arg == &format!("--resume={old}")));
    assert!(args.iter().any(|arg| arg == "--resume-session-at=11111111-2222-4333-8444-555555555555"));
    assert!(!args.iter().any(|arg| arg == "--fork-session"));

    let first = rewind_binding(users[0].id);
    let before_reset = (root_attr(&sink, attr::MODEL), root_attr(&sink, attr::MODE));
    let receipt = confirmed_rewind(resumed.rewind_in_place(&first, &dom, 0, &users[0].text, &record).await);
    assert_eq!(receipt.binding, first);
    assert_eq!(receipt.editor_text, users[0].text);
    assert_eq!((root_attr(&sink, attr::MODEL), root_attr(&sink, attr::MODE)), before_reset);
    assert_ne!(root_attr(&sink, attr::NATIVE_ID).as_deref(), Some(old.as_str()));
    assert_eq!(root_attr(&sink, attr::NATIVE_ID).as_deref(), Some("99999999-2222-4333-8444-555555555555"));
    assert_eq!(root_attr(&sink, "x-claude-rewind-reset").as_deref(), Some("true"));
    let dom = sink.inner.dom();
    resumed.shutdown().await.unwrap();
    let reset = claude().resume(files.config(None), &dom, sink.clone()).await.unwrap();
    assert!(files.args().iter().any(|arg| arg == "--resume=99999999-2222-4333-8444-555555555555"));
    assert!(!files.args().iter().any(|arg| arg.starts_with("--resume-session-at")));
    reset.shutdown().await.unwrap();
}

#[tokio::test]
async fn claude_records_only_a_correlated_ack_and_keeps_projection_writes_after_the_receipt() {
    for outcome in ["declined", "wrong-target", "lost", "journal-failed"] {
        let files = Files::new();
        let sink = Arc::<WatchSink>::default();
        let mut config = files.config(None);
        config.env.insert("REWIND_ACK".into(), outcome.into());
        let session = claude().start(config, sink.clone()).await.unwrap();
        for text in ["rollback fixture first", "rollback fixture second"] {
            session.send(prompt(text)).await.unwrap();
            session.wait_idle().await.unwrap();
        }
        let dom = sink.inner.dom();
        let selected = dom.iter().filter(|node| node.is_user_message()).nth(1).unwrap();
        let binding = rewind_binding(selected.id);
        let record_sink = sink.clone();
        let record = move |_: &RewindReceipt| {
            assert_eq!(outcome, "journal-failed", "wrote a receipt for an unconfirmed mutation");
            assert_eq!(root_attr(&record_sink, "x-claude-resume-at"), None);
            Err(omgui_util::error::Error::new(Errc::Io, "journal unavailable"))
        };
        let result = session.rewind_in_place(&binding, &dom, 1, &selected.text, &record).await;
        match outcome {
            "declined" => assert!(matches!(result, RewindOutcome::Unchanged(error) if error.code == Errc::Rejected)),
            "wrong-target" => assert!(matches!(result, RewindOutcome::Unknown(error) if error.code == Errc::Protocol)),
            "lost" => assert!(matches!(result, RewindOutcome::Unknown(_))),
            _ => assert!(matches!(result, RewindOutcome::Unknown(error) if error.code == Errc::Io)),
        }
        assert_eq!(root_attr(&sink, "x-claude-resume-at"), None);
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn unsent_claude_recovery_fork_reopens_at_the_bound_checkpoint_and_keeps_its_own_native_session() {
    let files = Files::new();
    let transcripts = files.dir.path().join("transcripts");
    std::fs::create_dir(&transcripts).unwrap();
    let configure = |files: &Files| {
        let mut config = files.config(None);
        config.env.insert("RECOVERY_TRANSCRIPTS".into(), transcripts.display().to_string());
        config
    };
    let adapter = claude();
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(configure(&files), sink.clone()).await.unwrap();
    assert!(adapter.verify_rewind_checkpoint(&sink.inner.dom()).is_none());
    session.send(prompt("rollback fixture first")).await.unwrap();
    session.wait_idle().await.unwrap();
    let prefix = sink.inner.dom();
    let checkpoint = adapter.verify_rewind_checkpoint(&prefix).expect("the completed turn has a native cutoff");
    session.send(prompt("rollback fixture second")).await.unwrap();
    session.wait_idle().await.unwrap();
    session.shutdown().await.unwrap();
    let source = root_attr(&sink, attr::NATIVE_ID).unwrap();
    let source_transcript = std::fs::read_to_string(transcripts.join(&source)).unwrap();
    assert!(source_transcript.contains("rollback fixture second"));
    let source_seq = sink.inner.dom().seq();

    let fork_files = Files::new();
    let mut config = configure(&fork_files);
    config.session_id = "recovery-app".into();
    assert!(checkpoint.prepare(&config, &sink.inner.dom()).is_err());
    let forked_sink = sink_from(&prefix);
    let prepared = checkpoint.prepare(&config, &prefix).unwrap();
    let (drafts, launch) = prepared.into_parts();
    for draft in drafts {
        DomWriter::new(&*forked_sink).commit(draft).unwrap();
    }
    let forked = launch(config.clone(), forked_sink.inner.dom(), forked_sink.clone()).await.unwrap();
    let fork_args = fork_files.args();
    let destination = fork_args.iter().find_map(|arg| arg.strip_prefix("--session-id=")).unwrap();
    assert!(uuid::Uuid::parse_str(destination).is_ok());
    assert_ne!(destination, source);
    assert!(fork_args.contains(&format!("--resume={source}")));
    assert!(fork_args.iter().any(|arg| arg == "--fork-session"));
    assert!(fork_args.iter().any(|arg| arg == "--resume-session-at=11111111-2222-4333-8444-555555555555"));
    assert_eq!(root_attr(&forked_sink, attr::NATIVE_ID), None);
    assert_eq!(forked_sink.inner.with_dom(|dom| find(dom, ElementKind::Turn).len()), 1);
    forked.shutdown().await.unwrap();
    assert!(fork_files.stdin().iter().all(|frame| frame["type"] != "user"));
    assert!(!transcripts.join(destination).exists());

    let reopened_sink = sink_from(&forked_sink.inner.dom());
    let reopened = adapter.resume(config.clone(), &reopened_sink.inner.dom(), reopened_sink.clone()).await.unwrap();
    assert_eq!(fork_files.args(), fork_args);
    reopened.send(prompt("rollback fixture recovered draft")).await.unwrap();
    reopened.wait_idle().await.unwrap();
    assert_eq!(reopened.state(), SessionState::Idle);
    assert_eq!(root_attr(&reopened_sink, attr::NATIVE_ID).as_deref(), Some(destination));
    assert_eq!(reopened_sink.inner.with_dom(|dom| find(dom, ElementKind::Turn).len()), 2);
    assert_eq!(fork_files.stdin().iter().find(|frame| frame["type"] == "user").unwrap()["session_id"], destination);
    reopened.shutdown().await.unwrap();

    let confirmed = adapter.resume(config.clone(), &reopened_sink.inner.dom(), reopened_sink.clone()).await.unwrap();
    let confirmed_args = fork_files.args();
    assert!(confirmed_args.contains(&format!("--resume={destination}")));
    assert!(!confirmed_args.iter().any(|arg| arg == "--fork-session" || arg.starts_with("--resume-session-at=")));
    confirmed.send(prompt("rollback fixture subsequent message")).await.unwrap();
    confirmed.wait_idle().await.unwrap();
    confirmed.shutdown().await.unwrap();
    let destination_transcript = std::fs::read_to_string(transcripts.join(destination)).unwrap();
    assert!(destination_transcript.contains("rollback fixture recovered draft"));
    assert!(destination_transcript.contains("rollback fixture subsequent message"));
    assert_eq!(std::fs::read_to_string(transcripts.join(&source)).unwrap(), source_transcript);
    assert_eq!(sink.inner.dom().seq(), source_seq);

    let pending = forked_sink.inner.dom();
    let error = adapter.resume(config, &pending, sink_from(&pending)).await.err().unwrap();
    assert_eq!(error.code, Errc::AlreadyExists, "a collision must end the launch without reusing either transcript");
    assert_eq!(fork_files.args(), fork_args);
    assert_eq!(std::fs::read_to_string(transcripts.join(destination)).unwrap(), destination_transcript);
    assert_eq!(std::fs::read_to_string(transcripts.join(&source)).unwrap(), source_transcript);
}

#[tokio::test]
async fn first_claude_recovery_fork_launch_requires_its_own_native_identity() {
    let files = Files::new();
    let adapter = claude();
    let mut config = files.config(None);
    config.env.insert("RECOVERY_TRANSCRIPTS".into(), files.dir.path().display().to_string());
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(config.clone(), sink.clone()).await.unwrap();
    session.send(prompt("rollback fixture first")).await.unwrap();
    session.wait_idle().await.unwrap();
    session.shutdown().await.unwrap();
    let prefix = sink.inner.dom();
    let source = root_attr(&sink, attr::NATIVE_ID).unwrap();

    config.env.insert("CLAUDE_TEST_NESTED_INIT".into(), "yes".into());
    for reports_source in [false, true] {
        if reports_source {
            config.env.insert("CLAUDE_TEST_RECOVERY_ALIAS".into(), "yes".into());
        }
        let forked_sink = sink_from(&prefix);
        let prepared = adapter.verify_rewind_checkpoint(&prefix).unwrap().prepare(&config, &prefix).unwrap();
        let (drafts, launch) = prepared.into_parts();
        for draft in drafts {
            DomWriter::new(&*forked_sink).commit(draft).unwrap();
        }
        let forked = launch(config.clone(), forked_sink.inner.dom(), forked_sink.clone()).await.unwrap();
        let args = files.args();
        let destination = args.iter().find_map(|arg| arg.strip_prefix("--session-id=")).unwrap();
        assert_ne!(destination, source);
        let early = forked.deliver_recovered(RecoveredInput::Prompt(prompt("/rename Too early"))).await;
        assert!(matches!(early, Err(DeliveryError::Rejected(_))));
        assert!(!files.stdin().iter().any(|frame| frame["request"]["title"] == "Too early"));
        let delivery = forked.deliver_recovered(RecoveredInput::Prompt(prompt("rollback fixture recovered draft"))).await;
        if reports_source { assert!(matches!(delivery, Err(DeliveryError::Uncertain(_)))); } else { delivery.unwrap(); }
        forked.wait_idle().await.unwrap();
        if reports_source {
            assert_eq!(forked.state(), SessionState::Closed);
            assert_eq!(root_attr(&forked_sink, attr::NATIVE_ID), None);
            assert_eq!(forked_sink.inner.with_dom(|dom| status_of(dom, ElementKind::Turn)).as_deref(), Some("error"));
            assert_eq!(forked.send(prompt("too late")).await.unwrap_err().code, Errc::Closed);
        } else {
            assert_eq!(forked.state(), SessionState::Idle);
            assert_eq!(root_attr(&forked_sink, attr::NATIVE_ID).as_deref(), Some(destination));
        }
        forked.shutdown().await.unwrap();
        let sent = files.stdin().into_iter().filter(|frame| frame["type"] == "user").last().unwrap();
        assert_eq!(sent["session_id"], destination);
    }
    assert!(!std::fs::read_to_string(files.dir.path().join(source)).unwrap().contains("recovered draft"));
}

#[tokio::test]
async fn claude_rewind_audits_only_retained_history_and_does_not_replay_an_interrupted_turn() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("rollback fixture first")).await.unwrap();
    session.wait_idle().await.unwrap();
    session.send(prompt("rollback fixture hang")).await.unwrap();
    session.interrupt().await.unwrap();
    session.send(prompt("rollback fixture target")).await.unwrap();
    session.wait_idle().await.unwrap();
    let dom = sink.inner.dom();
    let turns = find(&dom, ElementKind::Turn);
    assert_eq!(turns[1].str_attr(attr::STATUS), Some("cancelled"));
    let interrupted = turns[1].str_attr(attr::ID).unwrap();
    let target = turns[2].str_attr(attr::ID).unwrap();
    session.shutdown().await.unwrap();

    let mut legacy = files.config(None);
    legacy.env.insert("STARTUP_KIND".into(), "mcp-legacy".into());
    let resumed = claude().resume_for_rewind(legacy, &dom, sink.clone()).await.unwrap();
    let target_turn = turns[2].id;
    let selected = dom.children(target_turn).find(|node| node.is_user_message()).unwrap();
    let record_sink = sink.clone();
    let record = move |receipt: &RewindReceipt| apply_rewind_receipt(&record_sink, receipt);
    confirmed_rewind(resumed.rewind_in_place(&rewind_binding(selected.id), &dom, 2, &selected.text, &record).await);
    resumed.shutdown().await.unwrap();
    DomWriter::new(&sink.inner).remove(target_turn).unwrap();
    let rewound = sink.inner.dom();

    let native = rewound.root().unwrap().str_attr(attr::NATIVE_ID).unwrap();
    let mut config = files.config(None);
    config.env.insert("CLAUDE_CONFIG_DIR".into(), "fixture-config".into());
    config.env.insert("CLAUDE_CODE_RESUME_INTERRUPTED_TURN".into(), "1".into());
    let dir = files.dir.path().join("fixture-config/projects/another-project");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{native}.jsonl"));
    let first = turns[0].str_attr(attr::ID).unwrap();
    let transcript = [
        json!({"type":"user", "uuid":first, "sessionId":native, "message":{"content":"first"}}),
        json!({"type":"user", "uuid":interrupted, "sessionId":native, "message":{"content":"interrupted"}}),
        json!({"type":"user", "uuid":"stop", "sessionId":native, "message":{"content":"[Request interrupted by user]"}}),
        json!({"type":"user", "uuid":target, "sessionId":native, "message":{"content":"discarded prompt"}}),
        json!({"type":"assistant", "uuid":"discarded", "sessionId":native, "message":{"content":"discarded reply"}}),
        json!({"type":"assistant", "uuid":"failed", "sessionId":native, "message":{"model":"<synthetic>", "content":[]}}),
    ].into_iter().map(|row| format!("{row}\n")).collect::<String>();
    std::fs::write(&path, &transcript).unwrap();
    let reopened = claude().resume(config, &rewound, sink.clone()).await.unwrap();
    assert!(files.args().iter().any(|arg| arg == &format!("--resume-session-at={interrupted}")));
    assert_eq!(std::fs::read_to_string(files.dir.path().join("env")).unwrap(), "user_resume\n\n");
    assert_eq!(reopened.state(), SessionState::Idle);
    sink.inner.with_dom(|dom| {
        assert_eq!(find(dom, ElementKind::Turn).len(), 2);
        assert_eq!(find(dom, ElementKind::Turn)[1].str_attr(attr::STATUS), Some("cancelled"));
        assert!(!find(dom, ElementKind::Ext).iter().any(|node| node.str_attr(attr::TYPE) == Some("Resume")));
    });
    reopened.shutdown().await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), transcript);
}

#[tokio::test]
async fn crashes_and_missing_executables_fail_cleanly() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("die now")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert_eq!(session.state(), SessionState::Closed);
    assert_eq!(sink.inner.with_dom(|dom| status_of(dom, ElementKind::Turn)).as_deref(), Some("error"));
    assert_eq!(session.send(prompt("again")).await.unwrap_err().code, Errc::Closed);

    let mut config = files.config(None);
    config.executable = Some(files.dir.path().join("no-such-claude"));
    let started = claude().start(config, Arc::<WatchSink>::default()).await;
    assert_eq!(started.err().map(|e| e.code), Some(Errc::NotFound));
}

#[tokio::test]
async fn startup_errors_are_specific_and_exclude_claude_output() {
    let rows = [
        ("root", Errc::PermissionDenied, "regular user"),
        ("exit", Errc::Closed, "23"),
        ("control-error", Errc::Rejected, "claude doctor"),
    ];
    for (kind, code, guidance) in rows {
        let files = Files::new();
        let mut config = files.config(None);
        config.env.insert("STARTUP_KIND".into(), kind.into());
        let error = claude().start(config, Arc::<WatchSink>::default()).await.err().unwrap();
        assert_eq!(error.code, code, "{kind}");
        assert!(error.msg.contains(guidance), "{kind}: {error}");
        assert!(!error.msg.contains("private-startup-value"), "{kind}: {error}");
    }
    #[cfg(unix)]
    {
        let files = Files::new();
        let mut config = files.config(None);
        config.env.insert("STARTUP_KIND".into(), "signal".into());
        let error = claude().start(config, Arc::<WatchSink>::default()).await.err().unwrap();
        assert_eq!(error.code, Errc::Closed);
        assert!(error.msg.contains("signal"), "{error}");
    }

    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("hang please")).await.unwrap();
    sink.until("native session id", |dom| dom.root().unwrap().str_attr(attr::NATIVE_ID).is_some()).await;
    session.shutdown().await.unwrap();
    let mut config = files.config(None);
    config.env.insert("STARTUP_KIND".into(), "missing".into());
    let error = claude().resume(config, &sink.inner.dom(), sink.clone()).await.err().unwrap();
    assert_eq!(error.code, Errc::NotFound);
    assert!(error.msg.contains("Claude conversation was not found"), "{error}");
    assert!(!error.msg.contains("private-startup-value"));
}

#[tokio::test]
async fn resume_and_fork_pass_the_native_session_to_the_cli() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(Some(Calls::default())), sink.clone()).await.unwrap();
    session.send(prompt("use the tool")).await.unwrap();
    sink.until("the approval", |dom| status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")).await;
    session.shutdown().await.unwrap();
    let dom = sink.inner.dom();
    let resumed_sink = sink_from(&dom);
    let resumed = claude().resume(files.config(None), &dom, resumed_sink.clone()).await.unwrap();
    assert!(files.args().contains(&"--resume=cc-fake".to_owned()));
    assert!(!files.args().contains(&"--fork-session".to_owned()));
    for kind in [ElementKind::Turn, ElementKind::Decision] {
        assert_eq!(resumed_sink.inner.with_dom(|dom| status_of(dom, kind)).as_deref(), Some("cancelled"));
    }
    assert_eq!(resumed.state(), SessionState::Idle);
    resumed.shutdown().await.unwrap();

    let forked = claude().fork(files.config(None), &dom, sink_from(&dom)).await.unwrap();
    let args = files.args();
    for arg in ["--resume=cc-fake", "--fork-session", "--resume-session-at=a-1b"] {
        assert!(args.iter().any(|a| a == arg), "{arg} in {args:?}");
    }
    forked.shutdown().await.unwrap();
}

#[tokio::test]
async fn ordinary_fork_reopens_before_its_first_native_receipt() {
    use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
    use omgui_core::Draft;
    use omgui_session::library::Library;
    use omgui_util::error::Result;

    struct LocalOnly;
    impl Authorize for LocalOnly {
        fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
            omgui_util::error::fail(Errc::PermissionDenied, "local only")
        }
    }
    let files = Files::new();
    let transcripts = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let library = Library::new(Store::new(store.path(), JournalOptions::default()).unwrap(), NodeKey([1; 32]), Arc::new(LocalOnly));
    let adapter = claude();
    let mut config = files.config(None);
    config.env.insert("RECOVERY_TRANSCRIPTS".into(), transcripts.path().display().to_string());
    let source = library.create(&config.session_id).unwrap();
    let session = adapter.start(config.clone(), source.writer.clone()).await.unwrap();
    session.send(prompt("rollback fixture first")).await.unwrap();
    session.wait_idle().await.unwrap();
    session.shutdown().await.unwrap();
    let original = source.writer.with_dom(Dom::clone);
    let native = original.root().unwrap().str_attr(attr::NATIVE_ID).unwrap();
    let transcript = std::fs::read(transcripts.path().join(native)).unwrap();

    // Reconstruct the published journal format from before forks staged their native lineage.
    let legacy = library.fork(&config.session_id, original.seq(), "legacy").unwrap();
    let before = legacy.writer.with_dom(Dom::clone);
    let error = adapter.resume(config.clone(), &before, legacy.writer.clone()).await.err().unwrap();
    assert_eq!(error.code, Errc::Conflict);
    let migrated = legacy.restore_fork_lineage(&adapter).unwrap();
    assert!(migrated.root().unwrap().str_attr(attr::NATIVE_ID).is_none());
    let mut legacy_config = config.clone();
    legacy_config.session_id = "legacy".into();
    let legacy_session = adapter.resume(legacy_config, &migrated, legacy.writer.clone()).await.unwrap();
    assert!(files.args().iter().any(|arg| arg == "--fork-session"));
    legacy_session.shutdown().await.unwrap();

    let checkpoint = adapter.verify_rewind_checkpoint(&original).unwrap();
    let mut recovery_config = config.clone();
    recovery_config.session_id = "recovery".into();
    let (recovery, _, _) = library.fork_rewind(&config.session_id, original.seq(), &recovery_config, &checkpoint, "draft").unwrap();
    // Older recovery forks lack the app-session ownership attribute. Their own staged recovery
    // marker differs from the source prefix, both before and after the first init.
    let root = original.root().unwrap().id;
    let recovery_writer = DomWriter::new(&*recovery.writer);
    const OWNER: &str = "x-omgui-host-claude-fork-owner";
    const RECOVERY: &str = omgui_core::schema::native_attr::CLAUDE_FORK;
    recovery_writer.clear(root, OWNER).unwrap();
    let pending_recovery = recovery.restore_fork_lineage(&adapter).unwrap();
    let marker = pending_recovery.root().unwrap().attr(RECOVERY).unwrap();
    let destination = marker.as_list().unwrap()[2].as_str().unwrap();
    assert!(pending_recovery.root().unwrap().str_attr(attr::NATIVE_ID).is_none());
    recovery_writer.set(root, attr::NATIVE_ID, destination).unwrap();
    recovery_writer.clear(root, OWNER).unwrap();
    let confirmed_recovery = recovery.restore_fork_lineage(&adapter).unwrap();
    assert_eq!(confirmed_recovery.root().unwrap().attr(RECOVERY), Some(marker));
    assert_eq!(confirmed_recovery.root().unwrap().str_attr(attr::NATIVE_ID), Some(destination));

    // An ordinary fork that crashed before its adapter ran carries the exact parent recovery
    // marker and native identity. Its own first launch must fork the parent's destination.
    let cloned = library.fork("recovery", confirmed_recovery.seq(), "legacy-child").unwrap();
    let copied = cloned.writer.with_dom(Dom::clone);
    assert_eq!(adapter.restore_fork_lineage(&copied, &|| Ok(None)).unwrap_err().code, Errc::Conflict);
    let child = cloned.restore_fork_lineage(&adapter).unwrap();
    assert!(child.root().unwrap().attr(RECOVERY).is_none());
    assert!(child.root().unwrap().str_attr(attr::NATIVE_ID).is_none());
    let mut child_config = config.clone();
    child_config.session_id = "legacy-child".into();
    let launched = adapter.resume(child_config, &child, cloned.writer.clone()).await.unwrap();
    assert!(files.args().contains(&format!("--resume={destination}")));
    assert!(files.args().iter().any(|arg| arg == "--fork-session"));
    launched.shutdown().await.unwrap();

    config.session_id = "branch".into();
    let fork = omgui_session::fork(&adapter, &library, &original, config.clone()).await.unwrap();
    let args = files.args();
    assert!(args.contains(&format!("--resume={native}")) && args.iter().any(|arg| arg == "--fork-session"));
    fork.shutdown().await.unwrap();
    library.close("branch").unwrap();
    let branch = library.open("branch").unwrap();
    let pending = branch.writer.with_dom(Dom::clone);
    assert!(pending.root().unwrap().str_attr(attr::NATIVE_ID).is_none());
    let mut child_config = config.clone();
    child_config.session_id = "child".into();
    let child = omgui_session::fork(&adapter, &library, &pending, child_config).await.unwrap();
    assert_eq!(files.args(), args);
    child.shutdown().await.unwrap();
    let reopened = adapter.resume(config.clone(), &pending, branch.writer.clone()).await.unwrap();
    assert_eq!(files.args(), args);
    reopened.send(prompt("rollback fixture branch")).await.unwrap();
    reopened.wait_idle().await.unwrap();
    reopened.shutdown().await.unwrap();
    let confirmed = branch.writer.with_dom(Dom::clone);
    let destination = confirmed.root().unwrap().str_attr(attr::NATIVE_ID).unwrap();
    assert_ne!(destination, native);
    let resumed = adapter.resume(config, &confirmed, branch.writer.clone()).await.unwrap();
    assert!(files.args().contains(&format!("--resume={destination}")));
    assert!(!files.args().iter().any(|arg| arg == "--fork-session"));
    resumed.shutdown().await.unwrap();
    assert_eq!(source.writer.with_dom(Dom::seq), original.seq());
    assert_eq!(std::fs::read(transcripts.path().join(native)).unwrap(), transcript);
}

#[tokio::test]
async fn gateway_version_requirement_names_the_endpoint_during_startup_and_turns() {
    let files = Files::new();
    let mut config = files.config(None);
    config.env.insert("CLAUDE_CONFIG_DIR".into(), "claude-config".into());
    config.env.insert("ANTHROPIC_BASE_URL".into(), "https://api.anthropic.com".into());
    let settings_dir = files.dir.path().join("claude-config");
    std::fs::create_dir(&settings_dir).unwrap();
    std::fs::write(
        settings_dir.join("settings.json"),
        r#"{"env":{"ANTHROPIC_BASE_URL":"https://example-user:secret@gateway.example.org:9443/api?key=hidden"}}"#,
    ).unwrap();

    let mut rejected = config.clone();
    rejected.env.insert("CLAUDE_TEST_REJECT_INIT".into(), "yes".into());
    let error = claude().start(rejected.clone(), Arc::<WatchSink>::default()).await.err().unwrap();
    assert_eq!(error.code, Errc::Protocol);
    assert!(error.msg.contains("gateway.example.org"));
    assert!(error.msg.contains("2.1.320"));
    for hidden in ["secret", "example-user", "key=hidden", "claude update"] {
        assert!(!error.msg.contains(hidden));
    }

    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config, sink.clone()).await.unwrap();
    session.send(prompt("reject version")).await.unwrap();
    session.wait_idle().await.unwrap();
    let dom = sink.inner.dom();
    assert_eq!(status_of(&dom, ElementKind::Turn).as_deref(), Some("error"));
    let warnings: Vec<_> = find(&dom, ElementKind::Message).into_iter().filter(|node| node.str_attr(attr::KIND) == Some("warning")).collect();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].text.contains("gateway.example.org"));
    assert!(warnings[0].text.contains("2.1.320"));
    assert!(!warnings[0].text.contains("claude update"));
    session.shutdown().await.unwrap();

    std::fs::remove_file(settings_dir.join("settings.json")).unwrap();
    let error = claude().start(rejected, Arc::<WatchSink>::default()).await.err().unwrap();
    assert!(error.msg.contains("claude update"));
}

#[tokio::test]
async fn resume_audits_native_history_without_rewriting_it_or_replaying_a_failed_request() {
    const SESSION: &str = "11111111-2222-4333-8444-555555555555";
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("use the tool")).await.unwrap();
    sink.until("the approval", |dom| status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")).await;
    session.shutdown().await.unwrap();
    let root = sink.inner.with_dom(|dom| dom.root().unwrap().id);
    DomWriter::new(&sink.inner).set(root, attr::NATIVE_ID, SESSION).unwrap();
    let dom = sink.inner.dom();

    let mut config = files.config(None);
    config.env.insert("CLAUDE_CONFIG_DIR".into(), "fixture-config".into());
    config.env.insert("CLAUDE_CODE_RESUME_INTERRUPTED_TURN".into(), "1".into());
    let dir = files.dir.path().join("fixture-config/projects/another-project");
    std::fs::create_dir_all(&dir).unwrap();
    let project: String = config.cwd.to_string_lossy().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect();
    // A local subagent directory cannot identify the parent's native transcript.
    std::fs::create_dir_all(dir.parent().unwrap().join(project).join(SESSION).join("subagents")).unwrap();
    let path = dir.join(format!("{SESSION}.jsonl"));
    let row = |kind, uuid, message: Value| json!({"type":kind,"uuid":uuid,"sessionId":SESSION,"message":message});
    let known = row("assistant", "a-1b", json!({"content": [{"type":"tool_use","id":"toolu_1"}]}));
    let external = row("user", "terminal", json!({"content": "A terminal prompt"}));
    let denial = row("user", "denial", json!({"content": [{
        "type":"tool_result", "is_error":true, "content":"The user doesn't want to proceed with this tool use."
    }]}));
    let stop = row("user", "stop", json!({"content": "[Request interrupted by user for tool use]"}));
    let synthetic = row("assistant", "failed", json!({"model":"<synthetic>", "content":[]}));

    for (rows, expected, cursor) in [
        (vec![&known, &denial, &stop], vec!["Claude resumed from a recorded interruption."], Some("a-1b")),
        (vec![&known, &external, &synthetic], vec![
            "Claude’s transcript contains messages this app did not receive before reconnecting.",
            "Claude recorded a failed reply in the previous request.",
        ], None),
        (vec![&external, &known], vec![], None),
    ] {
        let mut transcript = String::new();
        for row in rows {
            transcript.push_str(&row.to_string());
            transcript.push('\n');
        }
        std::fs::write(&path, &transcript).unwrap();
        let resumed_sink = Arc::new(WatchSink { inner: MemorySink::from_dom(dom.clone()), ..WatchSink::default() });
        let resumed = claude().resume(config.clone(), &dom, resumed_sink.clone()).await.unwrap();
        assert!(files.args().contains(&format!("--resume={SESSION}")));
        assert_eq!(
            files.args().into_iter().find(|arg| arg.starts_with("--resume-session-at=")),
            cursor.map(|cursor| format!("--resume-session-at={cursor}"))
        );
        assert_eq!(std::fs::read_to_string(files.dir.path().join("env")).unwrap(), "user_resume\n\n");
        let notices = resumed_sink.inner.with_dom(|dom| dom.iter()
            .filter(|node| node.kind == ElementKind::Ext && node.str_attr(attr::TYPE) == Some("Resume"))
            .map(|node| node.text.clone()).collect::<Vec<_>>());
        assert_eq!(notices, expected);
        resumed.shutdown().await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), transcript);
    }
    let ambiguous = dir.parent().unwrap().join("second-copy");
    std::fs::create_dir_all(&ambiguous).unwrap();
    let interrupted = format!("{known}\n{stop}\n");
    for location in [&path, &ambiguous.join(format!("{SESSION}.jsonl"))] { std::fs::write(location, &interrupted).unwrap(); }
    let resumed_sink = sink_from(&dom);
    let resumed = claude().resume(config, &dom, resumed_sink.clone()).await.unwrap();
    assert!(!resumed_sink.inner.dom().iter().any(|node| node.str_attr(attr::TYPE) == Some("Resume")));
    resumed.shutdown().await.unwrap();

}

#[tokio::test]
async fn explicit_claude_steer_leaves_the_current_tool_in_the_turn() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("begin active steer fixture")).await.unwrap();
    sink.until("foreground agent", |dom| find(dom, ElementKind::Job).iter().any(|node| node.str_attr(attr::STATUS) == Some("running"))).await;
    let turn = find(&sink.inner.dom(), ElementKind::Turn)[0].id;
    tokio::time::timeout(Duration::from_secs(2), session.steer_with_delivery(turn, prompt("submit active steer fixture")))
        .await.unwrap().unwrap();
    sink.until("steered answer", |dom| status_of(dom, ElementKind::Turn).as_deref() == Some("done")).await;
    let dom = sink.inner.dom();
    assert_eq!(find(&dom, ElementKind::Turn).len(), 1);
    assert!(dom.children(turn).any(|node| node.is_user_message() && node.text == "submit active steer fixture"
        && node.str_attr(attr::STATUS) == Some("done")));
    assert!(dom.children(turn).any(|node| node.text == "Steered after the tool."));
    let input = files.stdin();
    let steer = input.iter().find(|frame| frame["message"]["content"] == "submit active steer fixture").unwrap();
    assert_eq!(steer["priority"], "next");
    assert!(!input.iter().any(|frame| matches!(frame["request"]["subtype"].as_str(), Some("background_tasks" | "interrupt"))));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn claude_steer_detaches_only_the_foreground_agent_and_survives_the_previous_result() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("start steer fixture")).await.unwrap();
    sink.until("foreground tasks", |dom| find(dom, ElementKind::Job).len() == 2).await;
    assert_eq!(session.state(), SessionState::Running);
    let steer_text = "queue steer fixture [Image #1]";
    let image = files.dir.path().join("steer.png");
    std::fs::write(&image, b"\x89PNG\r\n\x1a\nsteer").unwrap();
    let mut input = prompt(steer_text);
    input.attachments.push(omgui_contracts_harness::Attachment { path: image.clone(), mime: Some("image/png".into()) });
    input.editor_files.images.insert(1, image.clone());
    session.send(input).await.unwrap();
    sink.until("second command settled", |dom| find(dom, ElementKind::Turn).len() == 2 && status_of(dom, ElementKind::Turn).as_deref() == Some("done")).await;
    let dom = sink.inner.dom();
    let turns = find(&dom, ElementKind::Turn);
    let steer = find(&dom, ElementKind::Message).into_iter().find(|message| message.text == steer_text).unwrap();
    assert_eq!(steer.str_attr(attr::STATUS), Some("done"));
    assert!(dom.children(turns[1].id).any(|node| node.id == steer.id));
    let editor = omgui_contracts_harness::DraftAttachments::from_message(steer).unwrap();
    assert_eq!(editor.images.get(&1), Some(&image));
    assert!(dom.children(turns[1].id).any(|node| node.text == "Steer answered."));
    assert_eq!(turns.len(), 2);

    let agent = find(&dom, ElementKind::Job).into_iter().find(|job| job.str_attr(attr::TITLE) == Some("Read fixture")).unwrap();
    assert_eq!(agent.str_attr(attr::STATUS), Some("running"));
    assert!(session.cancel_subagent("foreground-agent").await.unwrap());
    assert!(!session.cancel_subagent("foreground-agent").await.unwrap());
    let settled = sink.inner.dom();
    let jobs = find(&settled, ElementKind::Job);
    assert_eq!(jobs.len(), 2);
    assert_eq!(settled.get(agent.id).unwrap().str_attr(attr::STATUS), Some("cancelled"));
    assert_eq!(jobs.iter().find(|job| job.str_attr(attr::ID) == Some("foreground-shell")).unwrap().str_attr(attr::STATUS), Some("running"));
    session.shutdown().await.unwrap();
    let frames = files.stdin();
    assert!(!frames.iter().any(|frame| frame["request"]["subtype"] == "interrupt"));
    let detaches: Vec<_> = frames.iter().enumerate().filter(|(_, frame)| frame["request"]["subtype"] == "background_tasks").collect();
    assert_eq!(detaches.len(), 1);
    assert_eq!(detaches[0].1["request"]["tool_use_id"], "toolu_foreground");
    let (at, steer) = frames.iter().enumerate().find(|(_, frame)| frame["message"]["content"][0]["text"] == steer_text).unwrap();
    assert!(detaches[0].0 < at);
    assert_eq!(steer["priority"], "next");
}

#[tokio::test]
async fn result_before_queue_ack_preserves_the_next_command_and_concurrent_sends() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("open queue boundary")).await.unwrap();
    session.send(prompt("hold queued command")).await.unwrap();
    sink.until("old result arrived before the queue started", |dom| status_of(dom, ElementKind::Turn).as_deref() == Some("done")).await;
    let recovered = session.deliver_recovered(RecoveredInput::Prompt(prompt("recovered"))).await;
    assert!(matches!(recovered, Err(DeliveryError::Rejected(error)) if error.code == Errc::Busy));
    let (first, second) = tokio::join!(session.send(prompt("send during drain one")), session.send(prompt("send during drain two")));
    first.unwrap();
    second.unwrap();
    sink.until("all four native commands finished", |dom| {
        let turns = find(dom, ElementKind::Turn);
        turns.len() == 4 && turns.iter().all(|turn| turn.str_attr(attr::STATUS) == Some("done"))
    }).await;

    let dom = sink.inner.dom();
    let frames = files.stdin();
    let inputs: Vec<_> = frames.iter().filter(|frame| frame["type"] == "user").collect();
    assert_eq!(inputs.len(), 4);
    for (index, (turn, frame)) in find(&dom, ElementKind::Turn).into_iter().zip(inputs).enumerate() {
        let users: Vec<_> = dom.children(turn.id).filter(|node| node.is_user_message()).collect();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].text, frame["message"]["content"].as_str().unwrap());
        assert_eq!(users[0].str_attr(attr::ID), frame["uuid"].as_str());
        assert_eq!(turn.str_attr(attr::ID), frame["uuid"].as_str());
        assert_eq!(frame["priority"].as_str(), (index > 0).then_some("next"));
    }
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn stop_during_silent_queue_drain_closes_the_child_with_delivery_unconfirmed() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("open queue boundary")).await.unwrap();
    session.send(prompt("hold queued command")).await.unwrap();
    sink.until("parent completed", |dom| status_of(dom, ElementKind::Turn).as_deref() == Some("done")).await;
    assert_eq!(session.state(), SessionState::Running);
    session.interrupt().await.unwrap();
    assert_eq!(session.state(), SessionState::Closed);
    let dom = sink.inner.dom();
    let queued = dom.iter().find(|node| node.is_user_message() && node.text == "hold queued command").unwrap();
    assert_eq!(queued.str_attr(attr::STATUS), Some("error"));
    assert!(matches!(session.deliver_recovered(RecoveredInput::Prompt(prompt("retry"))).await, Err(DeliveryError::Rejected(_))));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_resumed_agent_ignores_delayed_terminals_and_confirms_its_own_completion_or_stop() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.send(prompt("resume agent fixture")).await.unwrap();
    session.wait_idle().await.unwrap();
    let statuses = || sink.inner.with_dom(|dom| find(dom, ElementKind::Job).into_iter()
        .filter(|job| job.str_attr(attr::ID) == Some("agent-other"))
        .map(|job| job.str_attr(attr::STATUS).unwrap().to_owned()).collect::<Vec<_>>());
    assert_eq!(statuses(), ["done", "error", "running"]);
    assert!(session.cancel_subagent("agent-other").await.unwrap());
    assert_eq!(statuses(), ["done", "error", "cancelled"]);
    let dom = sink.inner.dom();
    let texts: Vec<_> = find(&dom, ElementKind::Job).into_iter().filter(|job| job.str_attr(attr::ID) == Some("agent-other"))
        .map(|job| job.text.as_str()).collect();
    assert_eq!(texts, ["", "retry failed", ""]);
    assert!(!session.cancel_subagent("agent-other").await.unwrap());
    session.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn shell_tail_streams_live_text_and_drains_the_last_line() {
    use std::os::unix::fs::MetadataExt;

    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let mut config = files.config(None);
    let temp = files.dir.path().join("native-temp");
    let uid = files.dir.path().metadata().unwrap().uid();
    let tasks = temp.join(format!("claude-{uid}")).join("native-project-slug").join("11111111-2222-4333-8444-555555555555").join("tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    let output = tasks.join("shell-live.output");
    std::fs::write(&output, "first line\n").unwrap();
    config.env.insert("CLAUDE_CODE_TMPDIR".into(), temp.to_string_lossy().into_owned());
    config.env.insert("SHELL_TASK_OUTPUT".into(), output.to_string_lossy().into_owned());
    let session = claude().start(config, sink.clone()).await.unwrap();
    session.send(prompt("start shell fixture")).await.unwrap();
    sink.until("live shell output", |dom| find(dom, ElementKind::Job).iter().any(|node| node.text == "first line\n")).await;
    session.wait_idle().await.unwrap();
    session.send(prompt("finish shell fixture")).await.unwrap();
    sink.until("final shell output", |dom| find(dom, ElementKind::Job).iter().any(|node| {
        node.str_attr(attr::STATUS) == Some("done") && node.text.contains("last line\nCommand finished")
    })).await;
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn workflow_members_open_read_only_transcripts_and_coordinator_stop_is_confirmed() {
    use omgui_contracts_harness::Feature;

    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let mut config = files.config(None);
    config.env.insert("CLAUDE_CONFIG_DIR".into(), "claude-config".into());
    let subagents = config.cwd.join("claude-config/projects/hashed-project/11111111-2222-4333-8444-555555555555/subagents");
    let project: String = config.cwd.to_string_lossy().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect();
    let canonical_project = config.cwd.join("claude-config/projects").join(project);
    std::fs::create_dir_all(&canonical_project).unwrap();
    std::fs::write(canonical_project.join("11111111-2222-4333-8444-555555555555.jsonl"), "").unwrap();
    let members = subagents.join("workflows").join("run-demo");
    std::fs::create_dir_all(&members).unwrap();
    let fixture = include_str!("../fixtures/claude/native/11111111-2222-4333-8444-555555555555/subagents/agent-sub-7.jsonl");
    std::fs::write(members.join("agent-agent_read.jsonl"), fixture).unwrap();
    std::fs::write(subagents.join("agent-record.meta.json"), r#"{"toolUseId":"other-tool"}"#).unwrap();
    std::fs::write(subagents.join("agent-record.jsonl"), fixture).unwrap();

    assert!(claude().capabilities().has(Feature::SubagentTranscripts));
    assert!(!claude().capabilities().has(Feature::SubagentMessages));
    let session = claude().start(config.clone(), sink.clone()).await.unwrap();
    session.send(prompt("test workflow")).await.unwrap();
    session.wait_idle().await.unwrap();
    let job_status = |id: &str| sink.inner.with_dom(|dom| {
        find(dom, ElementKind::Job).into_iter().find(|job| job.str_attr(attr::ID) == Some(id)).and_then(|job| job.str_attr(attr::STATUS)).map(str::to_owned)
    });
    assert_eq!(job_status("wf-demo#1").as_deref(), Some("running"));
    assert_eq!(job_status("wf-demo#2").as_deref(), Some("done"));
    let parent = sink.inner.dom();
    assert_eq!(find(&parent, ElementKind::Job).iter().filter(|n| n.bool_attr(attr::CANCELLABLE) == Some(false)).count(), 2);
    let read = session.subagent_transcript("wf-demo#1").await.unwrap();
    assert!(!read.addressable);
    assert!(!find(&read.dom, ElementKind::Message).is_empty());
    assert_ne!(read.dom.root().unwrap().str_attr(attr::TITLE), Some("Review · Reader"));
    let preview = session.subagent_transcript("wf-demo#2").await.unwrap();
    assert_eq!(preview.dom.root().unwrap().str_attr(attr::TITLE), Some("Review · Writer"));
    assert_eq!(find(&preview.dom, ElementKind::Message).iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["Summarize findings", "Summary ready"]);
    assert!(!session.subagent_transcript("agent-other").await.unwrap().addressable);
    assert_eq!(session.message_subagent("agent-other", "hello".into()).await.unwrap_err().code, Errc::Unsupported);
    assert!(!session.cancel_subagent("wf-demo#1").await.unwrap());
    assert!(session.cancel_subagent("wf-demo").await.unwrap());
    assert_eq!(job_status("wf-demo#1").as_deref(), Some("cancelled"));
    assert_eq!(job_status("wf-demo#2").as_deref(), Some("done"));
    assert_eq!(job_status("agent-other").as_deref(), Some("running"));
    assert!(session.cancel_subagent("agent-other").await.unwrap());
    session.shutdown().await.unwrap();
    let frames = files.stdin();
    let stops: Vec<_> = frames.iter().filter(|frame| frame["request"]["subtype"] == "stop_task").map(|frame| frame["request"]["task_id"].as_str().unwrap()).collect();
    assert_eq!(stops, ["wf-demo", "agent-other"]);

    let dom = sink.inner.dom();
    let reopened = claude().resume(config, &dom, sink_from(&dom)).await.unwrap();
    assert!(!reopened.subagent_transcript("agent-other").await.unwrap().addressable);
    assert!(!reopened.cancel_subagent("agent-other").await.unwrap());
    let member = reopened.subagent_transcript("wf-demo#1").await.unwrap();
    assert_eq!(find(&member.dom, ElementKind::Message).iter().map(|n| &n.text).collect::<Vec<_>>(),
        find(&read.dom, ElementKind::Message).iter().map(|n| &n.text).collect::<Vec<_>>());
    let preview = reopened.subagent_transcript("wf-demo#2").await.unwrap();
    assert_eq!(find(&preview.dom, ElementKind::Message).iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["Summarize findings", "Summary ready"]);
    assert!(!member.addressable && !preview.addressable);
    std::fs::create_dir_all(files.dir.path().join("claude-config/projects/another-copy/11111111-2222-4333-8444-555555555555/subagents")).unwrap();
    assert_eq!(reopened.subagent_transcript("agent-other").await.err().unwrap().code, Errc::NotFound);
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn effort_and_fast_mode_update_on_the_same_claude_process() {
    use omgui_contracts_harness::{Feature, SessionOption};

    assert!(claude().capabilities().has(Feature::FastMode));
    assert!(!claude().capabilities().has(Feature::SessionOptions));
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    session.set_mode(SessionMode::Plan).await.unwrap();
    session.rename("App title before native change".into()).await.unwrap();
    session.set_effort("medium".into()).await.unwrap();
    assert_eq!(root_attr(&sink, attr::EFFORT).as_deref(), Some("medium"));
    assert_eq!(session.set_effort("not-an-effort".into()).await.unwrap_err().code, Errc::InvalidArgument);
    assert!(session.set_effort("xhigh".into()).await.is_err());
    assert_eq!(root_attr(&sink, attr::EFFORT).as_deref(), Some("medium"));
    for enabled in [true, false] {
        session.set_option(SessionOption::Fast(enabled)).await.unwrap();
    }
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Newer native title"));
    assert_eq!(root_attr(&sink, "x-claude-permission-mode").as_deref(), Some("plan"));
    assert_eq!(session.set_option(SessionOption::Slow(true)).await.unwrap_err().code, Errc::Unsupported);
    assert_eq!(session.state(), SessionState::Idle);
    session.shutdown().await.unwrap();

    let frames = files.stdin();
    let requests: Vec<_> = frames.iter().filter_map(|frame| frame.get("request")).collect();
    assert_eq!(requests.iter().filter(|request| request["subtype"] == "initialize").count(), 1);
    let flags: Vec<_> = requests.iter().filter(|request| request["subtype"] == "apply_flag_settings").map(|request| request["settings"].clone()).collect();
    assert_eq!(flags, [json!({"effortLevel": "medium"}), json!({"effortLevel": "xhigh"}), json!({"fastMode": true}), json!({"fastMode": false})]);
    assert!(find(&sink.inner.dom(), ElementKind::Turn).is_empty());
}

#[tokio::test]
async fn native_effort_tracks_the_model_and_remains_inherited_after_reopening() {
    let files = Files::new();
    let mut config = files.config(None);
    config.env.insert("FAKE_NATIVE_EFFORT".into(), "medium".into());
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config.clone(), sink.clone()).await.unwrap();
    assert_eq!(root_attr(&sink, attr::EFFORT).as_deref(), Some("medium"));
    session.set_model(ModelSelection { model: "low-effort".into(), role: None }).await.unwrap();
    assert_eq!(root_attr(&sink, attr::EFFORT).as_deref(), Some("low"));
    session.shutdown().await.unwrap();

    let dom = sink.inner.dom();
    let sink = sink_from(&dom);
    config.model = None;
    config.env.insert("FAKE_NATIVE_EFFORT".into(), "high".into());
    let reopened = claude().resume(config, &dom, sink.clone()).await.unwrap();
    assert!(!files.args().iter().any(|arg| arg == "--effort"));
    assert_eq!(root_attr(&sink, attr::EFFORT).as_deref(), Some("high"));
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn acknowledged_effort_survives_reopening_before_the_first_turn() {
    let files = Files::new();
    let config = files.config(None);
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config.clone(), sink.clone()).await.unwrap();
    session.set_effort("high".into()).await.unwrap();
    assert_eq!(root_attr(&sink, attr::EFFORT).as_deref(), Some("medium"));
    session.set_model(ModelSelection { model: "no-effort".into(), role: None }).await.unwrap();
    assert_eq!(root_attr(&sink, attr::EFFORT), None);
    session.shutdown().await.unwrap();
    let dom = sink.inner.dom();

    for (model, effort, launched, applied, legacy) in [
        (None, None, Some("high"), Some("high"), false),
        (None, None, Some("high"), None, true),
        (Some("fake-model"), Some("low"), Some("low"), Some("low"), false),
        (Some("different-model"), None, None, None, false),
    ] {
        let mut config = config.clone();
        config.model = model.map(str::to_owned);
        config.effort = effort.map(str::to_owned);
        if legacy { config.env.insert("FAKE_CLAUDE_LEGACY_SETTINGS".into(), "yes".into()); }
        config.approval_mode = Some("acceptEdits".into());
        let sink = sink_from(&dom);
        let reopened = claude().resume(config, &dom, sink.clone()).await.unwrap();
        let args = files.args();
        assert_eq!(args.windows(2).find(|pair| pair[0] == "--effort").map(|pair| pair[1].as_str()), launched);
        assert_eq!(root_attr(&sink, attr::EFFORT).as_deref(), applied);
        reopened.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn permission_modes_follow_claude_startup_and_runtime_policy() {
    const NATIVE_MODE: &str = "x-claude-permission-mode";
    for mode in ["default", "plan", "dontAsk", "acceptEdits", "bypassPermissions", "auto"] {
        let files = Files::new();
        let mut config = files.config(None);
        config.approval_mode = Some(mode.into());
        let sink = Arc::<WatchSink>::default();
        let session = claude().start(config, sink.clone()).await.unwrap();
        assert_eq!(root_attr(&sink, NATIVE_MODE).as_deref(), Some(mode));
        assert_eq!(session.delegation_approval_mode().as_deref(), Some(mode));
        assert!(files.args().windows(2).any(|pair| pair[0] == "--permission-mode" && pair[1] == mode));
        session.shutdown().await.unwrap();
    }

    for (source, scope) in [
        ("policySettings", "Managed Claude settings"),
        ("userSettings", "Your Claude settings"),
        ("projectSettings", "This project's Claude settings"),
    ] {
        let files = Files::new();
        let mut config = files.config(None);
        config.approval_mode = Some("auto".into());
        config.env.insert("FAKE_CLAUDE_POLICY_SOURCE".into(), source.into());
        let sink = Arc::<WatchSink>::default();
        let session = claude().start(config, sink.clone()).await.unwrap();
        assert_eq!(root_attr(&sink, NATIVE_MODE).as_deref(), Some("default"));
        assert_eq!(session.delegation_approval_mode().as_deref(), Some("default"));
        let frames = files.stdin();
        let settings = frames.iter().find(|frame| frame["request"]["subtype"] == "get_settings").unwrap();
        assert!(settings["request_id"].as_str().unwrap().starts_with("omgui_mcp_"));
        sink.inner.with_dom(|dom| assert!(find(dom, ElementKind::Ext).iter().any(|node| node.text.contains(scope))));
        session.shutdown().await.unwrap();
    }

    let files = Files::new();
    let mut config = files.config(None);
    config.approval_mode = Some("bypassPermissions".into());
    config.mode = Some(SessionMode::Plan);
    config.env.insert("FAKE_CLAUDE_POLICY_SOURCE".into(), "policySettings".into());
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config, sink.clone()).await.unwrap();
    assert_eq!(root_attr(&sink, NATIVE_MODE).as_deref(), Some("plan"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
    assert!(files.args().contains(&"--allow-dangerously-skip-permissions".to_owned()));
    session.set_mode(SessionMode::Normal).await.unwrap();
    assert_eq!(root_attr(&sink, NATIVE_MODE).as_deref(), Some("default"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("default"));
    let stdin = files.stdin();
    let modes = stdin.iter().filter(|frame| frame["request"]["subtype"] == "set_permission_mode")
        .filter_map(|frame| frame["request"]["mode"].as_str()).collect::<Vec<_>>();
    assert_eq!(modes, ["bypassPermissions", "default"]);
    sink.inner.with_dom(|dom| assert!(find(dom, ElementKind::Ext).iter().any(|node| node.text.contains("Managed Claude settings"))));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn claude_reports_can_only_lower_the_explicit_caller_mode() {
    for (choice, init, update, expected) in [
        (None, "bypassPermissions", "acceptEdits", None),
        (Some("unknown"), "bypassPermissions", "acceptEdits", None),
        (Some("default"), "bypassPermissions", "acceptEdits", Some("default")),
        (Some("bypassPermissions"), "acceptEdits", "bypassPermissions", Some("acceptEdits")),
        (Some("acceptEdits"), "default", "acceptEdits", Some("default")),
        (Some("bypassPermissions"), "unknown", "bypassPermissions", None),
    ] {
        let files = Files::new();
        let mut config = files.config(None);
        config.approval_mode = choice.map(str::to_owned);
        config.env.insert("FAKE_CLAUDE_INIT_MODE".into(), init.into());
        config.env.insert("FAKE_CLAUDE_UPDATE_MODE".into(), update.into());
        let session = claude().start(config, Arc::<WatchSink>::default()).await.unwrap();
        assert_eq!(session.delegation_approval_mode().as_deref(), expected);
        session.send(prompt("native permission change")).await.unwrap();
        session.wait_idle().await.unwrap();
        assert_eq!(session.effective_approval_mode().as_deref(), Some(update));
        assert_eq!(session.delegation_approval_mode().as_deref(), expected);
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn managed_bypass_disable_overrides_even_a_contradictory_init() {
    for (reported, expected) in [("default", Some("default")), ("bypassPermissions", None)] {
        let files = Files::new();
        let mut config = files.config(None);
        config.approval_mode = Some("bypassPermissions".into());
        config.env.insert("FAKE_CLAUDE_POLICY_SOURCE".into(), "policySettings".into());
        config.env.insert("FAKE_CLAUDE_INIT_MODE".into(), reported.into());
        config.env.insert("FAKE_CLAUDE_UPDATE_MODE".into(), "bypassPermissions".into());
        let session = claude().start(config, Arc::<WatchSink>::default()).await.unwrap();
        session.send(prompt("native permission change")).await.unwrap();
        session.wait_idle().await.unwrap();
        assert_eq!(session.delegation_approval_mode().as_deref(), expected);
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_native_plan_stays_locked_until_an_acknowledged_host_switch() {
    let files = Files::new();
    let mut config = files.config(None);
    config.approval_mode = Some("bypassPermissions".into());
    config.env.insert("FAKE_CLAUDE_UPDATE_MODE".into(), "plan".into());
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config, sink.clone()).await.unwrap();
    session.send(prompt("native permission change")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
    session.send(prompt("permission notifications fixture")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert_eq!(session.effective_approval_mode().as_deref(), Some("default"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
    assert_eq!(claude().saved_approval_mode(&sink.inner.dom(), Some("bypassPermissions"), None), Some("plan"));
    session.set_mode(SessionMode::Normal).await.unwrap();
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("bypassPermissions"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn fork_and_resume_scope_native_plan_changes_to_the_host_selection() {
    let files = Files::new();
    let mut config = files.config(None);
    config.approval_mode = Some("plan".into());
    config.approval_selection = Some("selected-plan".into());
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config.clone(), sink.clone()).await.unwrap();
    session.send(prompt("rollback fixture first")).await.unwrap();
    session.wait_idle().await.unwrap();
    let root = sink.inner.dom().root().unwrap().id;
    let writer = DomWriter::new(&*sink);
    writer.set(root, attr::MODE, SessionMode::Normal).unwrap();
    writer.set(root, "x-claude-permission-mode", "bypassPermissions").unwrap();
    let dom = sink.inner.dom();
    let forked = claude().fork(config.clone(), &dom, sink_from(&dom)).await.unwrap();
    assert_eq!(forked.effective_approval_mode().as_deref(), Some("plan"));
    forked.shutdown().await.unwrap();

    // Editing the settings file can preserve the selection token.
    let mut edited = config.clone();
    edited.approval_mode = Some("dontAsk".into());
    assert_eq!(claude().saved_approval_mode(&dom, Some("dontAsk"), edited.approval_selection.as_deref()), None);
    let resumed = claude().resume(edited, &dom, sink_from(&dom)).await.unwrap();
    assert_eq!(resumed.effective_approval_mode().as_deref(), Some("dontAsk"));
    resumed.shutdown().await.unwrap();

    session.set_mode(SessionMode::Normal).await.unwrap();
    session.shutdown().await.unwrap();
    writer.set(root, attr::MODE, SessionMode::Plan).unwrap();
    let dom = sink.inner.dom();
    let resumed = claude().resume(config.clone(), &dom, sink_from(&dom)).await.unwrap();
    assert_eq!(resumed.effective_approval_mode().as_deref(), Some("default"));
    resumed.shutdown().await.unwrap();

    config.approval_selection = Some("reselected-plan".into());
    let resumed = claude().resume(config.clone(), &dom, sink_from(&dom)).await.unwrap();
    assert_eq!(resumed.effective_approval_mode().as_deref(), Some("plan"));
    resumed.shutdown().await.unwrap();

    // Legacy journals have only the public projections and possibly an older selection ID.
    writer.clear(root, "x-omgui-host-claude-launch-permission").unwrap();
    writer.set(root, "x-omgui-host-claude-approval-selection", "reselected-plan").unwrap();
    config.approval_mode = Some("dontAsk".into());
    let legacy = sink.inner.dom();
    let resumed = claude().resume(config.clone(), &legacy, sink_from(&legacy)).await.unwrap();
    assert_eq!(resumed.effective_approval_mode().as_deref(), Some("dontAsk"));
    resumed.shutdown().await.unwrap();

    config.approval_mode = None;
    config.approval_selection = None;
    let resumed = claude().resume(config, &legacy, sink_from(&legacy)).await.unwrap();
    assert_eq!(resumed.effective_approval_mode().as_deref(), Some("plan"));
    resumed.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_native_plan_survives_fork_until_a_new_host_access_choice() {
    let files = Files::new();
    let mut config = files.config(None);
    config.approval_mode = Some("acceptEdits".into());
    config.approval_selection = Some("first".into());
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config.clone(), sink.clone()).await.unwrap();
    session.send(prompt("rollback fixture first")).await.unwrap();
    session.wait_idle().await.unwrap();
    session.set_mode(SessionMode::Plan).await.unwrap();
    session.shutdown().await.unwrap();
    let dom = sink.inner.dom();

    let fork = claude().fork(config.clone(), &dom, sink_from(&dom)).await.unwrap();
    assert_eq!(fork.effective_approval_mode().as_deref(), Some("plan"));
    fork.shutdown().await.unwrap();
    config.approval_mode = Some("dontAsk".into());
    config.approval_selection = Some("next".into());
    let resumed = claude().resume(config, &dom, sink_from(&dom)).await.unwrap();
    assert_eq!(resumed.effective_approval_mode().as_deref(), Some("dontAsk"));
    resumed.shutdown().await.unwrap();
}

#[tokio::test]
async fn effective_permission_ignores_unrelated_events_and_preserves_native_changes() {
    const NATIVE_MODE: &str = "x-claude-permission-mode";
    let files = Files::new();
    let mut config = files.config(None);
    config.env.insert("FAKE_CLAUDE_COMPETING_PERMISSION".into(), "yes".into());
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config, sink.clone()).await.unwrap();

    session.send(prompt("permission notifications fixture")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert_eq!(root_attr(&sink, attr::NATIVE_ID).as_deref(), Some("cc-fake"));
    assert_eq!(root_attr(&sink, NATIVE_MODE).as_deref(), Some("default"));

    session.set_mode(SessionMode::Plan).await.unwrap();
    assert_eq!(root_attr(&sink, NATIVE_MODE).as_deref(), Some("acceptEdits"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
    assert_eq!(root_attr(&sink, attr::MODE).as_deref(), Some("normal"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn removal_warning_waits_for_an_answer_in_effective_default_mode() {
    for managed_fallback in [false, true] {
        let files = Files::new();
        let mut config = files.config(None);
        config.approval_mode = Some(if managed_fallback { "bypassPermissions" } else { "default" }.into());
        if managed_fallback {
            config.env.insert("FAKE_CLAUDE_POLICY_SOURCE".into(), "policySettings".into());
        }
        let sink = Arc::<WatchSink>::default();
        let session = claude().start(config, sink.clone()).await.unwrap();
        assert_eq!(session.effective_approval_mode().as_deref(), Some("default"));
        session.send(prompt("request unsafe removal")).await.unwrap();
        sink.until("native removal approval", |dom| status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")).await;
        let decision = sink.inner.with_dom(|dom| {
            let decision = find(dom, ElementKind::Decision)[0];
            assert_eq!(decision.str_attr("x-claude-decision-reason"), Some("Dangerous rm operation on system root"));
            decision.id
        });
        session.answer(decision, Answer { values: vec![answer::DENY.into()], reason: None, by: "alice".into() }).await.unwrap();
        session.wait_idle().await.unwrap();
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn permission_denials_protect_bypass_and_restore_plan_mode() {
    let files = Files::new();
    let mut config = files.config(None);
    config.approval_mode = Some("bypassPermissions".into());
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config, sink.clone()).await.unwrap();
    assert!(files.args().windows(2).any(|pair| pair[0] == "--disallowedTools" && pair[1] == "WebFetch"));
    session.send(prompt("request unsafe removal")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert!(sink.inner.with_dom(|dom| find(dom, ElementKind::Decision).is_empty()));
    let stdin = files.stdin();
    let reply = &stdin.iter().find(|frame| frame["response"]["request_id"] == "rm-1").unwrap()["response"]["response"];
    assert_eq!(reply["behavior"], "deny");
    assert!(reply["message"].as_str().unwrap().starts_with("The desktop declined"));

    session.set_mode(SessionMode::Plan).await.unwrap();
    session.send(prompt("review the plan")).await.unwrap();
    sink.until("the plan approval", |dom| status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")).await;
    let decision = sink.inner.with_dom(|dom| find(dom, ElementKind::Decision)[0].id);
    session.answer(decision, Answer { values: vec![answer::REJECT.into()], reason: None, by: "alice".into() }).await.unwrap();
    assert_eq!(root_attr(&sink, "x-claude-permission-mode").as_deref(), Some("plan"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
    let stdin = files.stdin();
    let denied = stdin.iter().position(|frame| frame["response"]["request_id"] == "exit-plan" && frame["response"]["response"]["behavior"] == "deny").unwrap();
    assert_eq!(stdin[denied + 1]["request"]["subtype"], "set_permission_mode");
    assert_eq!(stdin[denied + 1]["request"]["mode"], "plan");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn allowing_exit_plan_tracks_the_effective_and_saved_permission() {
    for (value, expected) in [(answer::APPROVE, "default"), (answer::EDIT, "acceptEdits")] {
        let files = Files::new();
        let mut config = files.config(None);
        config.approval_mode = Some("plan".into());
        if expected == "acceptEdits" {
            config.env.insert("FAKE_CLAUDE_PLAN_EXIT_STATUS".into(), "yes".into());
        }
        let sink = Arc::<WatchSink>::default();
        let session = claude().start(config, sink.clone()).await.unwrap();
        assert_eq!(session.effective_approval_mode().as_deref(), Some("plan"));
        session.send(prompt("review the plan")).await.unwrap();
        sink.until("the plan approval and native status", |dom| {
            status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")
                && (expected == "default" || dom.root().unwrap().str_attr("x-claude-permission-mode") == Some(expected))
        }).await;
        assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
        assert_eq!(claude().saved_approval_mode(&sink.inner.dom(), Some("plan"), None), Some("plan"));
        let decision = sink.inner.with_dom(|dom| find(dom, ElementKind::Decision)[0].id);
        let reason = (value == answer::EDIT).then(|| "revised plan".into());
        session.answer(decision, Answer { values: vec![value.into()], reason, by: "alice".into() }).await.unwrap();
        session.wait_idle().await.unwrap();
        assert_eq!(session.effective_approval_mode().as_deref(), Some(expected));
        assert_eq!(session.delegation_approval_mode().as_deref(), Some("default"));
        assert_eq!(root_attr(&sink, attr::MODE).as_deref(), Some("normal"));
        assert_eq!(root_attr(&sink, "x-claude-permission-mode").as_deref(), Some(expected));
        assert_eq!(claude().saved_approval_mode(&sink.inner.dom(), Some("plan"), None), Some(expected));
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn only_a_foreground_plan_approval_can_restore_the_previous_caller_ceiling() {
    for (text, expected) in [("nested plan approval", "plan"), ("review the plan", "acceptEdits")] {
        let files = Files::new();
        let mut config = files.config(None);
        config.approval_mode = Some("acceptEdits".into());
        config.env.insert("FAKE_CLAUDE_PLAN_EXIT_STATUS".into(), "yes".into());
        let sink = Arc::<WatchSink>::default();
        let session = claude().start(config, sink.clone()).await.unwrap();
        session.set_mode(SessionMode::Plan).await.unwrap();
        session.send(prompt(text)).await.unwrap();
        sink.until("waiting on plan", |dom| {
            status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")
                && (text == "nested plan approval" || dom.root().unwrap().str_attr("x-claude-permission-mode") == Some("acceptEdits"))
        }).await;
        assert_eq!(session.delegation_approval_mode().as_deref(), Some("plan"));
        let decision = sink.inner.with_dom(|dom| find(dom, ElementKind::Decision)[0].id);
        session.answer(decision, Answer { values: vec![answer::APPROVE.into()], reason: None, by: "alice".into() }).await.unwrap();
        session.wait_idle().await.unwrap();
        assert_eq!(session.delegation_approval_mode().as_deref(), Some(expected));
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn offline_title_requires_the_expected_native_id_and_yields_to_newer_native_updates() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    assert!(session.restore_offline_title("cc-fake", "Offline title").await.is_err());
    session.send(prompt("native title fixture")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert!(session.restore_offline_title("another-session", "Offline title").await.is_err());
    session.restore_offline_title("cc-fake", "Offline title").await.unwrap();
    assert_eq!(root_attr(&sink, attr::TITLE).as_deref(), Some("Claude title"));
    assert!(!files.stdin().iter().any(|frame| frame["request"]["subtype"] == "rename_session"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn mcp_apps_capture_trusted_resources_and_run_only_permitted_direct_calls() {
    for (direct_call, rules, permitted) in [(true, "[]", true), (false, "[]", false), (true, r#"[{"behavior":"deny","rule":"mcp__alias__*"}]"#, false)] {
        let files = Files::new();
        let sink = Arc::<WatchSink>::default();
        let mut config = files.config(None);
        config.env.insert("APP_TEST".into(), "yes".into());
        if !direct_call { config.env.insert("APP_CAPTURE_ONLY".into(), "yes".into()); }
        config.env.insert("APP_RULES".into(), rules.into());
        let session = claude().start(config, sink.clone()).await.unwrap();
        let mut apps = session.mcp_apps().unwrap();
        session.send(prompt("test mcp app")).await.unwrap();
        let snapshot = tokio::time::timeout(std::time::Duration::from_secs(5), apps.wait_for(|apps| !apps.is_empty())).await.unwrap().unwrap()[0].clone();
        session.wait_idle().await.unwrap();
        assert_eq!(snapshot.server_tools, direct_call);
        assert_eq!(snapshot.uri, "ui://example/weather");
        assert_eq!(snapshot.html, "<b>Forecast</b>");
        assert_eq!(snapshot.input, json!({"region": "TX"}));
        assert_eq!(snapshot.output["structuredContent"], json!({"weather": "cloudy"}));
        let dom = sink.inner.dom();
        let result = find(&dom, ElementKind::Result)[0];
        assert_eq!(snapshot.result, result.id);
        assert_eq!(result.text, "Forecast");
        let hidden = session.call_mcp_app_tool(1, snapshot.result, "hidden", json!({})).await.unwrap_err();
        assert_eq!(hidden.code, Errc::Rejected);
        let result = session.call_mcp_app_tool(1, snapshot.result, "refresh.weather", json!({"region": "TX"})).await;
        if permitted {
            let result = result.unwrap();
            assert_eq!(result["structuredContent"], json!({"weather": "sunny"}));
            assert!(result["_meta"].get("t3McpApp").is_none());
        } else {
            assert_eq!(result.unwrap_err().code, Errc::Rejected);
        }
        assert_eq!(find(&sink.inner.dom(), ElementKind::Turn).len(), 1);
        session.shutdown().await.unwrap();
        let frames = files.stdin();
        let read = frames.iter().find(|frame| frame["request"]["subtype"] == "mcp_read_resource").unwrap();
        assert_eq!(read["request"]["serverName"], "example");
        assert_eq!(read["request"]["uri"], "ui://example/weather");
        let calls: Vec<_> = frames.iter().filter(|frame| frame["request"]["subtype"] == "mcp_call").collect();
        assert_eq!(calls.len(), usize::from(permitted));
        if let Some(call) = calls.first() {
            assert_eq!(call["request"]["tool"], "mcp__example__refresh_weather");
            assert_eq!(call["request"]["result_not_for_model"], true);
            assert!(call["request_id"].as_str().unwrap().starts_with("omgui_mcp_"));
        }
    }
}

#[tokio::test]
async fn mcp_apps_native_permission_stays_out_of_the_model_turn() {
    for (native, answer) in [("ask", Some(true)), ("ask", Some(false)), ("deny", None)] {
        let files = Files::new();
        let sink = Arc::<WatchSink>::default();
        let mut config = files.config(None);
        config.env.insert("APP_TEST".into(), "yes".into());
        config.env.insert("APP_NATIVE".into(), native.into());
        let session = claude().start(config, sink.clone()).await.unwrap();
        let mut apps = session.mcp_apps().unwrap();
        let mut permission = session.mcp_app_permission().unwrap();
        let limit = std::time::Duration::from_secs(5);
        session.send(prompt("test mcp app")).await.unwrap();
        let result = tokio::time::timeout(limit, apps.wait_for(|apps| !apps.is_empty())).await.unwrap().unwrap()[0].result;
        session.wait_idle().await.unwrap();
        let call = session.call_mcp_app_tool(1, result, "refresh.weather", json!({"region": "TX"}));
        let approval = async {
            if let Some(allow) = answer {
                let ask = permission.wait_for(Option::is_some).await.unwrap().as_ref().unwrap().clone();
                assert_eq!(session.state(), SessionState::Idle);
                assert_eq!(ask.result, result);
                assert_eq!(ask.tool, "mcp__example__refresh_weather");
                assert_eq!(ask.arguments, json!({"region": "TX", "unit": "F"}));
                assert!(session.answer_mcp_app_permission(1, result, "stale-id", true).is_err());
                session.answer_mcp_app_permission(1, result, &ask.request_id, allow).unwrap();
            }
        };
        let (out, ()) = tokio::time::timeout(limit, async { tokio::join!(call, approval) }).await.unwrap();
        assert_eq!(out.is_ok(), answer == Some(true));
        assert!(permission.borrow().is_none());
        let dom = sink.inner.dom();
        assert_eq!(find(&dom, ElementKind::Turn).len(), 1);
        assert!(find(&dom, ElementKind::Decision).is_empty());
        assert!(find(&dom, ElementKind::Ext).is_empty());
        session.shutdown().await.unwrap();
        let frames = files.stdin();
        assert!(frames.iter().any(|frame| frame["request"]["subtype"] == "mcp_call" && frame["request"]["check_permissions"] == true));
        assert!(!frames.iter().any(|frame| frame["request"]["subtype"] == "list_permission_rules"));
        if answer == Some(true) {
            let response = frames.iter().find(|frame| frame["response"]["request_id"] == "app-permission").unwrap();
            assert_eq!(response["response"]["response"]["updatedInput"], json!({"region": "TX", "unit": "F"}));
        }
    }
}

#[tokio::test]
async fn detached_mcp_call_keeps_the_session_busy_until_claude_replies() {
    for timeout in [false, true] {
        let files = Files::new();
        let mut config = files.config(None);
        let release = files.dir.path().join("release");
        config.env.insert("APP_RELEASE_FILE".into(), release.display().to_string());
        config.env.insert("APP_TEST".into(), "yes".into());
        config.env.insert("APP_NATIVE".into(), "ask".into());
        let session = claude().start(config, Arc::<WatchSink>::default()).await.unwrap();
        let mut apps = session.mcp_apps().unwrap();
        let mut permission = session.mcp_app_permission().unwrap();
        session.send(prompt("test mcp app")).await.unwrap();
        let limit = Duration::from_secs(5);
        let result = tokio::time::timeout(limit, apps.wait_for(|v| !v.is_empty())).await.unwrap().unwrap()[0].result;
        session.wait_idle().await.unwrap();
        let mut call = session.call_mcp_app_tool(1, result, "refresh.weather", json!({}));
        let ask = tokio::select! {
            out = &mut call => panic!("completed before permission: {out:?}"),
            ask = tokio::time::timeout(limit, permission.wait_for(Option::is_some)) => ask.unwrap().unwrap().as_ref().unwrap().clone(),
        };
        assert_eq!(ask.request_id, "app-permission");
        assert!(session.answer_mcp_app_permission(2, result, &ask.request_id, true).is_err());
        if timeout {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(121)).await;
            assert_eq!(call.await.unwrap_err().code, Errc::Timeout);
            tokio::time::resume();
        } else {
            drop(call);
        }
        assert!(permission.borrow().is_none());
        assert!(session.answer_mcp_app_permission(1, result, &ask.request_id, true).is_err());
        assert_eq!(session.call_mcp_app_tool(2, result, "refresh.weather", json!({})).await.unwrap_err().code, Errc::Busy);
        assert_eq!(session.send(prompt("next after stop")).await.unwrap_err().code, Errc::Busy);
        assert_eq!(session.set_mode(SessionMode::Plan).await.unwrap_err().code, Errc::Busy);
        std::fs::write(release, "").unwrap();
        tokio::time::timeout(limit, async {
            loop {
                match session.send(prompt("next after stop")).await {
                    Ok(()) => break,
                    Err(err) if err.code == Errc::Busy => tokio::time::sleep(Duration::from_millis(10)).await,
                    Err(err) => panic!("unexpected send error: {err}"),
                }
            }
            session.wait_idle().await.unwrap();
        }).await.unwrap();
        session.shutdown().await.unwrap();
        let frames = files.stdin();
        assert_eq!(frames.iter().filter(|f| f["request"]["subtype"] == "mcp_call").count(), 1);
        assert!(frames.iter().any(|f| f["response"]["request_id"] == "app-permission" && f["response"]["response"]["behavior"] == "deny"));
        assert!(!frames.iter().any(|f| f["response"]["request_id"] == "foreign-permission"));
    }
}

#[tokio::test]
async fn a_silent_dispatched_app_call_closes_the_cli_and_resumes_without_replay() {
    for close_view in [true, false] {
        let files = Files::new();
        let mut config = files.config(None);
        config.env.insert("APP_TEST".into(), "yes".into());
        config.env.insert("APP_RULES".into(), "[]".into());
        config.env.insert("APP_SILENT".into(), "yes".into());
        if close_view { config.env.insert("APP_NATIVE".into(), "ask".into()); }
        let sink = Arc::<WatchSink>::default();
        let session = claude().start(config, sink.clone()).await.unwrap();
        let mut apps = session.mcp_apps().unwrap();
        session.send(prompt("test mcp app")).await.unwrap();
        let limit = Duration::from_secs(5);
        let result = tokio::time::timeout(limit, apps.wait_for(|v| !v.is_empty())).await.unwrap().unwrap()[0].result;
        session.wait_idle().await.unwrap();
        let mut call = session.call_mcp_app_tool(1, result, "refresh.weather", json!({}));
        tokio::select! {
            out = &mut call => panic!("silent call returned early: {out:?}"),
            () = async {
                tokio::time::timeout(limit, async {
                    while !files.stdin().iter().any(|f| f["request"]["subtype"] == "mcp_call") {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }).await.unwrap();
            } => {}
        }
        tokio::time::pause();
        if close_view {
            drop(call);
        } else {
            tokio::time::advance(Duration::from_secs(121)).await;
            assert_eq!(call.await.unwrap_err().code, Errc::Timeout);
        }
        assert_eq!(session.send(prompt("too soon")).await.unwrap_err().code, Errc::Busy);
        // The worker can observe detachment on any scheduler turn. Keep driving its
        // virtual grace period while giving the real child time to exit.
        let started = std::time::Instant::now();
        while session.state() != SessionState::Closed {
            assert!(started.elapsed() < Duration::from_secs(15), "Claude did not close after the unconfirmed call");
            tokio::time::advance(Duration::from_secs(1)).await;
            tokio::task::yield_now().await;
        }
        tokio::time::resume();
        session.shutdown().await.unwrap();
        let original = sink.inner.dom();
        let resumed = claude().resume(files.config(None), &original, sink_from(&original)).await.unwrap();
        assert!(files.args().iter().any(|arg| arg == "--resume=cc-fake"));
        assert!(resumed.mcp_apps().unwrap().borrow().is_empty());
        resumed.send(prompt("next after stop")).await.unwrap();
        tokio::time::timeout(limit, resumed.wait_idle()).await.unwrap().unwrap();
        resumed.shutdown().await.unwrap();
        let frames = files.stdin();
        assert!(!frames.iter().any(|f| f["message"]["content"] == "too soon"));
        assert_eq!(frames.iter().filter(|f| f["request"]["subtype"] == "mcp_call").count(), 1);
    }
}

#[tokio::test]
async fn claude_refuses_a_sandbox_only_worker_launch() {
    let files = Files::new();
    let config = SessionConfig { sandbox_only: true, ..files.config(None) };
    let error = claude().start(config, Arc::new(WatchSink::default())).await.err().unwrap();
    assert_eq!((error.code, error.msg.as_str()), (Errc::Unsupported, "claude-code doesn't support sandbox-only launches"));
    assert!(!files.dir.path().join("args").exists(), "Claude must not start for a worker");
}

#[tokio::test]
async fn unqualified_claude_delegations_never_start_a_process() {
    let files = Files::new();
    #[cfg(target_os = "linux")]
    let adapter = {
        let exe = files.dir.path().join("claude");
        omgui_util::exec::write_executable(&exe, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '2.2.0 (Claude Code)'; else touch args; fi\n").unwrap();
        ClaudeAdapter::with_executable(exe)
    };
    #[cfg(not(target_os = "linux"))]
    let adapter = claude();
    #[cfg(target_os = "linux")]
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.delegation_access().is_empty());
    for level in AccessLevel::ALL {
        let config = SessionConfig {
            executable: None, private_dir: Some(files.dir.path().join("private")),
            delegated_access: Some(level), ..files.config(None)
        };
        let error = adapter.start(config, Arc::<WatchSink>::default()).await.err().unwrap();
        assert_eq!(error.code, Errc::Unsupported);
    }
    assert!(!files.dir.path().join("args").exists());
}

#[cfg(target_os = "linux")]
fn delegated_fixture(files: &Files, level: AccessLevel) -> (ClaudeAdapter, SessionConfig) {
    let exe = files.dir.path().join("claude");
    omgui_util::exec::write_executable(&exe, include_str!("claude_delegated_cli.sh")).unwrap();
    let mut config = SessionConfig {
        executable: None, private_dir: Some(files.dir.path().join("private")),
        approval_mode: Some("bypassPermissions".into()), allowed_tools: vec!["Bash".into(), "Write".into()],
        delegated_access: Some(level), ..files.config(None)
    };
    config.env.insert("ANTHROPIC_API_KEY".into(), "fixture-parent-token".into());
    (ClaudeAdapter::with_executable(exe), config)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn delegated_claude_reapplies_the_grant_on_start_resume_and_fork() {
    for (level, flag) in [
        (AccessLevel::ReadOnly, "plan"), (AccessLevel::Ask, "manual"),
        (AccessLevel::Edits, "acceptEdits"), (AccessLevel::Full, "bypassPermissions"),
    ] {
        let files = Files::new();
        let (adapter, mut config) = delegated_fixture(&files, level);
        assert!(adapter.delegation_access().is_empty());
        assert!(adapter.availability().await.is_ready());
        assert_eq!(adapter.delegation_access(), &AccessLevel::ALL);
        let sink = Arc::<WatchSink>::default();
        let session = adapter.start(config.clone(), sink.clone()).await.unwrap();
        let assert_policy = || {
            let args = files.args();
            assert!(args.windows(2).any(|args| args[0] == "--permission-mode" && args[1] == flag));
            assert!(args.windows(2).any(|args| args[0] == "--setting-sources" && args[1].is_empty()));
            assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
            assert!(!args.iter().any(|arg| arg == "--allowedTools" || arg == "--allow-dangerously-skip-permissions"));
            assert_eq!(args.iter().any(|arg| arg == "--restricted"), level != AccessLevel::Full);
            args
        };
        assert_policy();
        let env = std::fs::read_to_string(files.dir.path().join("env")).unwrap();
        assert_eq!(env, format!("{}\nunset\n", config.private_dir.as_ref().unwrap().display()));
        let registered = files.stdin().iter().any(|frame| frame["request"]["subtype"] == "mcp_set_servers");
        assert_eq!(registered, level == AccessLevel::Full);
        let root = sink.inner.dom().root().unwrap().id;
        let writer = DomWriter::new(&sink.inner);
        writer.set(root, attr::PARENT_SESSION, "delegating-session").unwrap();
        writer.set(root, attr::DELEGATED_ACCESS, level.as_str()).unwrap();
        session.send(prompt("settle fixture")).await.unwrap();
        session.wait_idle().await.unwrap();
        session.shutdown().await.unwrap();
        let dom = sink.inner.dom();
        let native = dom.root().unwrap().str_attr(attr::NATIVE_ID).unwrap();
        config.delegated_access = None;
        let resumed = adapter.resume(config.clone(), &dom, sink_from(&dom)).await.unwrap();
        assert!(assert_policy().contains(&format!("--resume={native}")));
        resumed.shutdown().await.unwrap();
        let forked = adapter.fork(config, &dom, sink_from(&dom)).await.unwrap();
        let args = assert_policy();
        assert!(args.iter().any(|arg| arg == "--fork-session"));
        assert!(args.contains(&format!("--resume={native}")));
        forked.shutdown().await.unwrap();
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn delegated_claude_approvals_are_one_shot_and_self_escalation_is_refused() {
    let files = Files::new();
    let (adapter, config) = delegated_fixture(&files, AccessLevel::Edits);
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(prompt("approval probe")).await.unwrap();
    sink.until("Claude command approval", |dom| status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")).await;
    let decision = sink.inner.with_dom(|dom| find(dom, ElementKind::Decision)[0].id);
    let vote = |value: &str| Answer { values: vec![value.into()], reason: None, by: "alice".into() };
    assert_eq!(session.answer(decision, vote(answer::ALLOW_SESSION)).await.unwrap_err().code, Errc::Protocol);
    assert!(files.stdin().iter().all(|frame| frame["response"]["request_id"] != "bash-permission"));
    session.answer(decision, vote(answer::ALLOW_ONCE)).await.unwrap();
    session.wait_idle().await.unwrap();
    assert!(files.stdin().iter().any(|frame| {
        let response = &frame["response"];
        response["request_id"] == "bash-permission" && response["response"]["behavior"] == "allow"
            && response["response"].get("updatedPermissions").is_none()
    }));
    session.shutdown().await.unwrap();

    let files = Files::new();
    let (adapter, config) = delegated_fixture(&files, AccessLevel::ReadOnly);
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(config, sink.clone()).await.unwrap();
    assert_eq!(session.set_mode(SessionMode::Normal).await.unwrap_err().code, Errc::PermissionDenied);
    session.send(prompt("self-escalation probe")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert!(sink.inner.with_dom(|dom| find(dom, ElementKind::Decision).is_empty()));
    let frames = files.stdin();
    assert!(frames.iter().all(|frame| frame["request"]["subtype"] != "set_permission_mode"));
    assert!(frames.iter().any(|frame| frame["response"]["request_id"] == "native-raise" && frame["response"]["subtype"] == "error"));
    for request in ["exit-plan", "bash-permission"] {
        assert!(frames.iter().any(|frame| frame["response"]["request_id"] == request && frame["response"]["response"]["behavior"] == "deny"));
    }
    session.send(prompt("mode drift probe")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), session.wait_closed()).await.unwrap();
    assert_eq!(session.effective_approval_mode().as_deref(), Some("plan"));
    session.shutdown().await.unwrap();
}

#[test]
fn claude_reviews_project_settings_and_mcp_servers_in_ancestor_folders() {
    let files = Files::new();
    let parent = files.dir.path();
    let cwd = parent.join("child");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    std::fs::create_dir(parent.join(".claude")).unwrap();
    std::fs::write(cwd.join(".claude/settings.local.json"), r#"{"hooks":{}}"#).unwrap();
    std::fs::write(cwd.join(".mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
    std::fs::write(parent.join(".claude/settings.json"), r#"{"hooks":{}}"#).unwrap();
    std::fs::write(cwd.join("CLAUDE.md"), "Context only").unwrap();
    let review = claude().launch_review(&cwd).unwrap();
    let entries = review.iter().filter(|file| file.level <= 1)
        .map(|file| (file.level, file.path.file_name().unwrap().to_str().unwrap(), file.content.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(entries, [
        (0, "settings.local.json", r#"{"hooks":{}}"#),
        (0, ".mcp.json", r#"{"mcpServers":{}}"#),
        (1, "settings.json", r#"{"hooks":{}}"#),
    ]);
    std::fs::write(parent.join(".mcp.json"), vec![b' '; 64 * 1024 + 1]).unwrap();
    assert_eq!(claude().launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
}

#[cfg(unix)]
#[test]
fn claude_refuses_linked_settings_directories() {
    let files = Files::new();
    let cwd = files.dir.path();
    std::os::unix::fs::symlink(cwd, cwd.join(".claude")).unwrap();
    assert_eq!(claude().launch_review(cwd).unwrap_err().code, Errc::InvalidArgument);
}
