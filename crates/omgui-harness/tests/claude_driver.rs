use futures::FutureExt;
use omgui_contracts::harness::{Adapter, Answer, McpServerSpec, McpTransport, ModelSelection, Prompt, SessionConfig, SessionState};
use omgui_contracts::tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_core::{Dom, ElementKind, MemorySink, Node, SessionMode, answer, attr};
use omgui_harness::claude::{ClaudeAdapter, HOST_SERVER};
use omgui_harness::testing::WatchSink;
use omgui_util::error::Errc;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

static FAKE_CLAUDE: LazyLock<(tempfile::TempDir, PathBuf)> = LazyLock::new(|| {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("claude");
    omgui_util::exec::write_executable(&path, include_str!("../fixtures/claude/fake-cli.sh")).unwrap();
    let path = omgui_util::exec::resolve(&path);
    (dir, path)
});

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
            executable: Some(FAKE_CLAUDE.1.clone()),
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
        config.env.insert("LOG_FILE".into(), self.dir.path().join("stdin").display().to_string());
        config
    }
}

fn claude() -> ClaudeAdapter {
    ClaudeAdapter::with_executable(FAKE_CLAUDE.1.clone())
}

fn prompt(text: &str) -> Prompt {
    Prompt { text: text.into(), attachments: Vec::new(), by: "alice".into() }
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

#[tokio::test]
async fn a_turn_with_approval_and_a_host_tool_runs_end_to_end() {
    let files = Files::new();
    let calls = Calls::default();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(Some(calls.clone())), sink.clone()).await.unwrap();

    let args = files.args();
    let pair = |flag: &str| args.iter().position(|a| a == flag).map(|i| args[i + 1].clone());
    let flags = [("--input-format", "stream-json"), ("--output-format", "stream-json"), ("--permission-prompt-tool", "stdio"), ("--model", "fake-model")];
    for (flag, value) in flags.into_iter().chain([("--append-system-prompt", "Project digest: uses SQLite."), ("--disallowedTools", "WebFetch")]) {
        assert_eq!(pair(flag).as_deref(), Some(value), "{flag}");
    }
    let mcp: Value = serde_json::from_str(&pair("--mcp-config").unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"][HOST_SERVER]["type"], "sdk");
    assert_eq!((&mcp["mcpServers"]["browser"]["command"], &mcp["mcpServers"]["browser"]["args"][0]), (&json!("browser-mcp"), &json!("--headless")));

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
async fn interrupt_model_and_mode_go_through_control_requests() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(None), sink.clone()).await.unwrap();
    let models = session.models().await.unwrap();
    let listed: Vec<(&str, &str, Vec<&str>)> = models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.efforts.iter().map(String::as_str).collect())).collect();
    assert_eq!(listed, [("default", "Default (recommended)", vec![]), ("haiku", "Haiku", vec!["low", "medium", "high"])]);
    assert!(models.iter().all(|m| m.provider == "anthropic"));

    session.send(prompt("hang please")).await.unwrap();
    assert_eq!(session.send(prompt("another")).await.unwrap_err().code, Errc::Busy);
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
    assert_eq!(subtypes, ["initialize", "interrupt", "set_model", "set_model", "set_permission_mode"]);
    assert_eq!(stdin.iter().find(|l| l["request"]["subtype"] == "set_permission_mode").unwrap()["request"]["mode"], "plan");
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
async fn resume_and_fork_pass_the_native_session_to_the_cli() {
    let files = Files::new();
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(files.config(Some(Calls::default())), sink.clone()).await.unwrap();
    session.send(prompt("use the tool")).await.unwrap();
    sink.until("the approval", |dom| status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")).await;
    session.shutdown().await.unwrap();
    let dom = sink.inner.dom();
    let sink_from = |dom: &Dom| Arc::new(WatchSink { inner: MemorySink::from_dom(dom.clone()), ..WatchSink::default() });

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
async fn permission_modes_follow_claude_startup_and_runtime_policy() {
    const NATIVE_MODE: &str = "x-claude-permission-mode";
    for mode in ["default", "plan", "dontAsk", "acceptEdits", "bypassPermissions", "auto"] {
        let files = Files::new();
        let mut config = files.config(None);
        config.approval_mode = Some(mode.into());
        let sink = Arc::<WatchSink>::default();
        let session = claude().start(config, sink.clone()).await.unwrap();
        assert_eq!(root_attr(&sink, NATIVE_MODE).as_deref(), Some(mode));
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
    assert!(files.args().contains(&"--allow-dangerously-skip-permissions".to_owned()));
    session.set_mode(SessionMode::Normal).await.unwrap();
    assert_eq!(root_attr(&sink, NATIVE_MODE).as_deref(), Some("default"));
    let stdin = files.stdin();
    let modes = stdin.iter().filter(|frame| frame["request"]["subtype"] == "set_permission_mode")
        .filter_map(|frame| frame["request"]["mode"].as_str()).collect::<Vec<_>>();
    assert_eq!(modes, ["bypassPermissions", "default"]);
    sink.inner.with_dom(|dom| assert!(find(dom, ElementKind::Ext).iter().any(|node| node.text.contains("Managed Claude settings"))));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn permission_denials_protect_bypass_and_restore_plan_mode() {
    let files = Files::new();
    let mut config = files.config(None);
    config.approval_mode = Some("bypassPermissions".into());
    let sink = Arc::<WatchSink>::default();
    let session = claude().start(config, sink.clone()).await.unwrap();
    session.send(prompt("request unsafe removal")).await.unwrap();
    session.wait_idle().await.unwrap();
    assert!(sink.inner.with_dom(|dom| find(dom, ElementKind::Decision).is_empty()));
    assert!(files.stdin().iter().any(|frame| frame["response"]["request_id"] == "rm-1" && frame["response"]["response"]["behavior"] == "deny"));

    session.set_mode(SessionMode::Plan).await.unwrap();
    session.send(prompt("review the plan")).await.unwrap();
    sink.until("the plan approval", |dom| status_of(dom, ElementKind::Decision).as_deref() == Some("waiting")).await;
    let decision = sink.inner.with_dom(|dom| find(dom, ElementKind::Decision)[0].id);
    session.answer(decision, Answer { values: vec![answer::REJECT.into()], reason: None, by: "alice".into() }).await.unwrap();
    assert_eq!(root_attr(&sink, "x-claude-permission-mode").as_deref(), Some("plan"));
    let stdin = files.stdin();
    let denied = stdin.iter().position(|frame| frame["response"]["request_id"] == "exit-plan" && frame["response"]["response"]["behavior"] == "deny").unwrap();
    assert_eq!(stdin[denied + 1]["request"]["subtype"], "set_permission_mode");
    assert_eq!(stdin[denied + 1]["request"]["mode"], "plan");
    session.shutdown().await.unwrap();
}
