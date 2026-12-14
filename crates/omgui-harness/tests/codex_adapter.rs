use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Adapter, Answer, Prompt, SessionConfig};
use omgui_contracts_account::{McpServerSpec, McpTransport};
use omgui_core::{ElementKind, MemorySink, answer, attr};
use omgui_harness::{codex::CodexAdapter, testing::{FakeProcess, WatchSink}};
use omgui_util::error::Errc;
use serde_json::{Value as Json, json};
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
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(cfg, sink.clone()).await.unwrap();
    assert_eq!(session.effective_approval_mode().as_deref(), Some("auto"));
    assert_eq!(session.delegation_approval_mode(), None);
    let models = session.models().await.unwrap();
    let listed: Vec<_> = models.iter().map(|m| (m.id.as_str(), m.name.as_str(), m.efforts.iter().map(String::as_str).collect::<Vec<_>>())).collect();
    assert_eq!(listed, [("gpt-invented", "GPT Invented", vec!["low", "high"]), ("gpt-mini", "GPT Mini", vec![])]);
    session.set_effort("high".into()).await.unwrap();
    assert_eq!(sink.inner.dom().root().and_then(|root| root.str_attr(attr::EFFORT)), Some("high"));
    session.send(Prompt { text: "Ask inventory".into(), by: "person".into(), ..Prompt::default() }).await.unwrap();
    sink.until("Codex message delta before completion", |dom| {
        dom.iter().any(|n| n.kind == ElementKind::Message && n.text == "Invented ")
    }).await;
    std::fs::write(dir.path().join("finish-turn"), "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    let dom = sink.inner.dom();
    assert!(dom.iter().any(|n| n.kind == ElementKind::Message && n.text == "Invented answer"));
    assert_eq!(dom.iter().find(|n| n.kind == ElementKind::Turn).and_then(|n| n.str_attr(attr::STATUS)), Some("done"));
    let args = fake.args();
    assert!(args.iter().any(|a| a == "mcp_servers.inventory.command=\"inventory-mcp\""));
    assert!(args.iter().any(|a| a == "mcp_servers.loa.url=\"http://127.0.0.1:9/loa\""));
    assert!(args.iter().any(|a| a == "mcp_servers.loa.http_headers={\"Authorization\"=\"Bearer loa-token\"}"));
    assert!(args.windows(3).any(|w| w == ["app-server", "--listen", "stdio://"]));
    session.shutdown().await.unwrap();
    let sent = fake.received();
    assert_eq!(sent.iter().find(|line| line["method"] == "thread/start").unwrap()["params"]["model"], "gpt-invented");
    assert_eq!(sent.iter().find(|line| line["method"] == "turn/start").unwrap()["params"], json!({
        "threadId": "thread-fake", "model": "gpt-invented", "effort": "high",
        "input": [{"type":"text","text":"Ask inventory","text_elements":[]}],
    }));
    assert_eq!(sent.iter().filter(|line| line["method"] == "model/list").nth(1).unwrap()["params"]["cursor"], "page-2");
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
        ("spawn", None, Errc::NotFound),
        ("initialize", Some("stderr private-startup-value\nexit 3\n"), Errc::Closed),
        ("thread/start", Some(rejected), Errc::Rejected),
    ];
    for (stage, script, code) in cases {
        let dir = tempfile::tempdir().unwrap();
        let executable = match script {
            Some(script) => FakeProcess::install(dir.path(), script).unwrap().executable().to_owned(),
            None => dir.path().join("no-such-codex"),
        };
        let adapter = CodexAdapter::new("local-node").with_executable(executable);
        let cfg = SessionConfig { session_id: "session-failed".into(), cwd: dir.path().into(), ..SessionConfig::default() };
        let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, code, "{stage}");
        assert!(error.msg.contains(stage), "{stage}: {error}");
        if script.is_some() {
            assert!(!error.msg.contains("private-startup-value"), "{stage}: {error}");
        }
    }
}

fn scripted_open(method: &str, mut report: Json, after: &str) -> String {
    if report.get("thread").is_none() {
        report["thread"] = json!({ "id": if method == "thread/fork" { "fork" } else { "source" } });
    }
    format!(r#"< initialize init
> {{"id":{{{{init}}}},"result":{{}}}}
< initialized
< {method} thread
> {{"id":{{{{thread}}}},"result":{report}}}
{after}"#)
}

#[tokio::test]
async fn settings_can_only_lower_the_ceiling_and_command_approval_does_not_restore_it() {
    let full = json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"},"approvalsReviewer":"user"});
    let script = scripted_open("thread/start", full, r#"> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"untrusted","sandboxPolicy":{"type":"workspaceWrite"},"approvalsReviewer":"user"}}}
< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"method":"thread/settings/updated","params":{"threadId":"other","threadSettings":{}}}
> {"id":"escalate","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"echo hello"}}
< escalate
> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"approvalsReviewer":"user"}}}
> {"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}
< thread/compact/start compact
> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"never"}}}
> {"id":{{compact}},"result":{}}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let cfg = SessionConfig {
        session_id: "settings".into(), cwd: dir.path().into(), approval_mode: Some("full".into()), ..Default::default()
    };
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Say hello".into(), by: "person".into(), ..Default::default() }).await.unwrap();
    sink.until("command approval", |dom| dom.iter().any(|n| n.kind == ElementKind::Decision)).await;
    let decision = sink.inner.dom().iter().find(|n| n.kind == ElementKind::Decision).unwrap().id;
    assert_eq!(session.effective_approval_mode().as_deref(), Some("ask"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("ask"));
    session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "person".into(), ..Default::default() }).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    assert_eq!(session.effective_approval_mode().as_deref(), Some("full"));
    assert_eq!(session.delegation_approval_mode().as_deref(), Some("ask"));
    session.compact(None).await.unwrap();
    assert_eq!(session.effective_approval_mode(), None);
    assert_eq!(session.delegation_approval_mode(), None);
    session.shutdown().await.unwrap();
    let sent = fake.received();
    assert_eq!(sent.iter().find(|frame| frame["id"] == "escalate").unwrap()["result"], json!({"decision":"accept"}));
}

#[tokio::test]
async fn reopen_requires_fresh_confirmation_for_the_right_thread() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = SessionConfig {
        session_id: "reopen".into(), cwd: dir.path().into(), approval_mode: Some("full".into()), ..Default::default()
    };
    let sink = Arc::new(MemorySink::new());
    let full = json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"},"approvalsReviewer":"user"});
    for (method, report, expected) in [
        ("thread/start", full.clone(), Some("full")),
        ("thread/resume", json!({}), None),
        ("thread/fork", json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"user"}), Some("ask")),
    ] {
        let bin = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(bin.path(), &scripted_open(method, report, "")).unwrap();
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        let target = if method == "thread/fork" { Arc::new(MemorySink::from_dom(sink.dom())) } else { sink.clone() };
        let session = match method {
            "thread/start" => adapter.start(cfg.clone(), target.clone()).await,
            "thread/resume" => adapter.resume(cfg.clone(), &sink.dom(), target.clone()).await,
            _ => adapter.fork(cfg.clone(), &sink.dom(), target.clone()).await,
        }.unwrap();
        assert_eq!(session.effective_approval_mode().as_deref(), expected, "{method}");
        assert_eq!(session.delegation_approval_mode().as_deref(), expected, "{method}");
        let target_dom = target.dom();
        let native_id = if method == "thread/fork" { "fork" } else { "source" };
        assert_eq!(target_dom.root().unwrap().str_attr(attr::NATIVE_ID), Some(native_id), "{method}");
        session.shutdown().await.unwrap();
        let sent = fake.received();
        let methods: Vec<_> = sent.iter().filter_map(|frame| frame["method"].as_str()).collect();
        assert_eq!(methods, ["initialize", "initialized", method], "{sent:?}");
        let params = &sent.last().unwrap()["params"];
        assert_eq!(params["approvalPolicy"], "never", "{method}");
        assert_eq!(params["sandbox"], "danger-full-access", "{method}");
        assert_eq!(params["approvalsReviewer"], "user", "{method}");
        if method != "thread/start" { assert_eq!(params["threadId"], "source", "{method}"); }
    }
    for (method, wrong_id) in [("thread/resume", "other"), ("thread/fork", "source")] {
        let mut report = full.clone();
        report["thread"] = json!({"id":wrong_id});
        // A rejected open has no session handle to await before starting the next process.
        let bin = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(bin.path(), &scripted_open(method, report, "")).unwrap();
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        let result = if method == "thread/resume" {
            adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await
        } else {
            adapter.fork(cfg.clone(), &sink.dom(), sink.clone()).await
        };
        assert_eq!(result.err().unwrap().code, Errc::Protocol);
    }
}

#[test]
fn review_includes_parent_codex_servers_and_local_hooks_but_not_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    let config = dir.path().join(".codex/config.toml");
    std::fs::create_dir(dir.path().join(".codex")).unwrap();
    std::fs::create_dir_all(cwd.join(".codex")).unwrap();
    std::fs::write(&config, "[mcp_servers.example]").unwrap();
    std::fs::write(cwd.join(".codex/hooks.json"), r#"{"hooks":{}}"#).unwrap();
    std::fs::write(cwd.join("AGENTS.md"), "Context only").unwrap();
    let adapter = CodexAdapter::new("local");
    let review = adapter.launch_review(&cwd).unwrap();
    let entries: Vec<_> = review.iter().filter(|file| file.level <= 1)
        .map(|file| (file.level, file.path.file_name().unwrap().to_str().unwrap(), file.content.as_str())).collect();
    assert_eq!(entries, [(0, "hooks.json", r#"{"hooks":{}}"#), (1, "config.toml", "[mcp_servers.example]")]);
}

#[tokio::test]
async fn codex_refuses_delegated_launches_before_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = CodexAdapter::new("local").with_executable(dir.path().join("not-installed"));
    assert!(adapter.delegation_access().is_empty());
    for level in AccessLevel::ALL {
        let cfg = SessionConfig { delegated_access: Some(level), cwd: dir.path().into(), ..Default::default() };
        let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.msg.contains("target_access_unsupported"));
    }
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
