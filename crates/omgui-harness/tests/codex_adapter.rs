use omgui_contracts_harness::{Adapter, Prompt, SessionConfig};
use omgui_contracts_account::{McpServerSpec, McpTransport};
use omgui_core::{ElementKind, MemorySink, attr};
use omgui_harness::{codex::CodexAdapter, testing::FakeProcess};
use omgui_util::error::Errc;
use std::sync::Arc;

#[tokio::test]
async fn fake_codex_process_drives_turn_and_receives_session_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), include_str!("../fixtures/codex/driver.script")).unwrap();
    let cfg = SessionConfig {
        session_id: "session-invented".into(), node: "local-node".into(), cwd: dir.path().into(),
        model: Some("gpt-invented".into()),
        mcp_servers: vec![
            McpServerSpec { name: "inventory".into(), transport: McpTransport::Stdio {
                command: "inventory-mcp".into(), args: vec!["--stdio".into()], env: Default::default(),
            }},
            McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
                url: "http://127.0.0.1:9/loa".into(),
                headers: [("Authorization".to_owned(), "Bearer loa-token".to_owned())].into(),
            }},
        ], ..SessionConfig::default()
    };
    let adapter = CodexAdapter::new("local-node").with_executable(fake.executable());
    let sink = Arc::new(MemorySink::new());
    let session = adapter.start(cfg, sink.clone()).await.unwrap();
    let models = session.models().await.unwrap();
    let listed: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.efforts.iter().map(String::as_str).collect::<Vec<_>>())).collect();
    assert_eq!(listed, [("gpt-invented", "GPT Invented", vec!["low", "high"]), ("gpt-mini", "GPT Mini", vec![])]);
    session.set_effort("high".into()).await.unwrap();
    assert_eq!(sink.dom().root().and_then(|root| root.str_attr(attr::EFFORT)), Some("high"));
    session.send(Prompt { text: "Ask inventory".into(), by: "person".into(), ..Prompt::default() }).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    let dom = sink.dom();
    assert!(dom.iter().any(|n| n.kind == ElementKind::Message && n.text == "Invented answer"));
    assert_eq!(dom.iter().find(|n| n.kind == ElementKind::Turn).and_then(|n| n.str_attr(attr::STATUS)), Some("done"));
    let args = fake.args();
    assert!(args.iter().any(|a| a == "mcp_servers.inventory.command=\"inventory-mcp\""));
    assert!(args.iter().any(|a| a == "mcp_servers.loa.url=\"http://127.0.0.1:9/loa\""));
    assert!(args.iter().any(|a| a == "mcp_servers.loa.http_headers={\"Authorization\"=\"Bearer loa-token\"}"));
    assert!(args.iter().any(|a| a == "mcp_servers.loa.tool_timeout_sec=90"));
    assert!(args.windows(3).any(|w| w == ["app-server", "--listen", "stdio://"]));
    let sent = fake.received();
    assert_eq!(sent.iter().find(|line| line["method"] == "turn/start").unwrap()["params"]["effort"], "high");
    assert_eq!(sent.iter().filter(|line| line["method"] == "model/list").nth(1).unwrap()["params"]["cursor"], "page-2");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn startup_errors_name_the_stage_and_hide_codex_output() {
    let rejected = r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/start thread
> {"id":{{thread}},"error":{"code":-32602,"message":"private-startup-value"}}
"#;
    let cases = [
        ("spawn", String::new(), Errc::NotFound, true),
        ("initialize", "stderr private-startup-value\nexit 3\n".to_owned(), Errc::Closed, false),
        ("thread/start", rejected.to_owned(), Errc::Rejected, false),
    ];
    for (stage, script, code, missing) in cases {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let executable = if missing { dir.path().join("no-such-codex") } else { fake.executable().to_owned() };
        let adapter = CodexAdapter::new("local-node").with_executable(executable);
        let cfg = SessionConfig { session_id: "session-failed".into(), cwd: dir.path().into(), ..SessionConfig::default() };
        let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, code, "{stage}");
        assert!(error.msg.contains(stage), "{stage}: {error}");
        assert!(!error.msg.contains("private-startup-value"), "{stage}: {error}");
    }
}

#[tokio::test]
async fn resume_reopens_the_stored_thread_without_prompting() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), include_str!("../fixtures/codex/driver.script")).unwrap();
    let cfg = SessionConfig { session_id: "session-resumed".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let sink = Arc::new(MemorySink::new());
    let adapter = CodexAdapter::new("local-node").with_executable(fake.executable());
    adapter.start(cfg.clone(), sink.clone()).await.unwrap().shutdown().await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let resumed = FakeProcess::install(dir.path(), r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/resume resume
> {"id":{{resume}},"result":{"thread":{"id":"thread-resumed"}}}
"#).unwrap();
    let adapter = CodexAdapter::new("local-node").with_executable(resumed.executable());
    let session = adapter.resume(cfg, &sink.dom(), Arc::new(MemorySink::new())).await.unwrap();
    let sent = resumed.received();
    assert!(sent.iter().any(|frame| frame["method"] == "thread/resume" && frame["params"]["threadId"] == "thread-fake"), "{sent:?}");
    assert!(!sent.iter().any(|frame| frame["method"] == "turn/start"), "{sent:?}");
    session.shutdown().await.unwrap();
}

// Windows reads child pipes on blocking threads, which stop paused time from auto-advancing.
#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn a_silent_codex_times_out_during_startup() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "# never answers\n").unwrap();
    let adapter = CodexAdapter::new("local-node").with_executable(fake.executable());
    let cfg = SessionConfig { session_id: "session-silent".into(), cwd: dir.path().into(), ..SessionConfig::default() };
    let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
    assert_eq!(error.code, Errc::Timeout);
    assert!(error.msg.contains("startup"), "{error}");
}
