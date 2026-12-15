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
> {"id":{{resume}},"result":{"thread":{"id":"thread-fake"}}}
"#).unwrap();
    let adapter = CodexAdapter::new("local-node").with_executable(resumed.executable());
    let session = adapter.resume(cfg, &sink.dom(), Arc::new(MemorySink::new())).await.unwrap();
    assert_eq!(session.delegation_approval_mode(), None);
    let sent = resumed.received();
    assert!(sent.iter().any(|frame| frame["method"] == "thread/resume" && frame["params"]["threadId"] == "thread-fake"), "{sent:?}");
    assert!(!sent.iter().any(|frame| frame["method"] == "turn/start"), "{sent:?}");
    session.shutdown().await.unwrap();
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
async fn presets_are_applied_and_confirmed_on_each_thread_open() {
    let cases = [
        (None, "on-request", "workspace-write", "workspaceWrite"),
        (Some("read-only"), "on-request", "read-only", "readOnly"),
        (Some("ask"), "untrusted", "workspace-write", "workspaceWrite"),
        (Some("auto"), "on-request", "workspace-write", "workspaceWrite"),
        (Some("full"), "never", "danger-full-access", "dangerFullAccess"),
    ];
    for (selection, policy, sandbox, kind) in cases {
        let dir = tempfile::tempdir().unwrap();
        let cfg = SessionConfig {
            session_id: "selected".into(), cwd: dir.path().into(), approval_mode: selection.map(str::to_owned), ..Default::default()
        };
        let sink = Arc::new(MemorySink::new());
        for method in ["thread/start", "thread/resume", "thread/fork"] {
            let report = json!({"approvalPolicy": policy, "sandbox": {"type":kind}, "approvalsReviewer":"user"});
            let fake = FakeProcess::install(dir.path(), &scripted_open(method, report, "")).unwrap();
            let adapter = CodexAdapter::new("local").with_executable(fake.executable());
            let session = match method {
                "thread/start" => adapter.start(cfg.clone(), sink.clone()).await,
                "thread/resume" => adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await,
                _ => adapter.fork(cfg.clone(), &sink.dom(), sink.clone()).await,
            }.unwrap();
            let sent = fake.received();
            let params = &sent.iter().find(|frame| frame["method"] == method).unwrap()["params"];
            assert_eq!(params["approvalPolicy"], policy, "{method}");
            assert_eq!(params["sandbox"], sandbox, "{method}");
            assert_eq!(params["approvalsReviewer"], "user", "{method}");
            if method != "thread/start" { assert_eq!(params["threadId"], "source"); }
            assert_eq!(session.effective_approval_mode().as_deref(), Some(selection.unwrap_or("auto")), "{method}");
            assert_eq!(session.delegation_approval_mode().as_deref(), selection, "{method}");
            session.shutdown().await.unwrap();
        }
        assert_eq!(sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("fork"));
    }
}

#[tokio::test]
async fn unconfirmed_and_mismatched_reports_cannot_grant_authority() {
    let full = json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"},"approvalsReviewer":"user"});
    let ask = json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"user"});
    for (selection, report, effective, caller) in [
        (None, full.clone(), Some("full"), None),
        (Some("unknown"), full.clone(), Some("full"), None),
        (Some("ask"), full, Some("full"), None),
        (Some("full"), ask, Some("ask"), Some("ask")),
        (Some("full"), json!({}), None, None),
        (Some("full"), json!({"approvalPolicy":"never","sandbox":"danger-full-access","approvalsReviewer":"user"}), None, None),
        (Some("full"), json!({"approvalPolicy":"never","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"user"}), None, None),
        (Some("full"), json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"}}), None, None),
        (Some("ask"), json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"auto_review"}), None, None),
        (Some("auto"), json!({"approvalPolicy":"on-request","sandbox":{"type":"workspaceWrite","networkAccess":"yes"},"approvalsReviewer":"user"}), None, None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &scripted_open("thread/start", report, "")).unwrap();
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        let cfg = SessionConfig {
            session_id: "unconfirmed".into(), cwd: dir.path().into(), approval_mode: selection.map(str::to_owned), ..Default::default()
        };
        let session = adapter.start(cfg, Arc::new(MemorySink::new())).await.unwrap();
        assert_eq!(session.effective_approval_mode().as_deref(), effective);
        assert_eq!(session.delegation_approval_mode().as_deref(), caller);
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn settings_can_only_lower_the_ceiling_and_command_approval_does_not_restore_it() {
    let full = json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"},"approvalsReviewer":"user"});
    let script = scripted_open("thread/start", full, r#"> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"untrusted","sandboxPolicy":{"type":"workspaceWrite"},"approvalsReviewer":"user"}}}
< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"id":"escalate","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"echo hello"}}
< escalate
> {"method":"thread/settings/updated","params":{"threadId":"other","threadSettings":{}}}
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
        let fake = FakeProcess::install(dir.path(), &scripted_open(method, report, "")).unwrap();
        let adapter = CodexAdapter::new("local").with_executable(fake.executable());
        let session = match method {
            "thread/start" => adapter.start(cfg.clone(), sink.clone()).await,
            "thread/resume" => adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await,
            _ => adapter.fork(cfg.clone(), &sink.dom(), Arc::new(MemorySink::from_dom(sink.dom()))).await,
        }.unwrap();
        assert_eq!(session.delegation_approval_mode().as_deref(), expected, "{method}");
        session.shutdown().await.unwrap();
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
    std::fs::remove_file(cwd.join(".codex/hooks.json")).unwrap();
    std::fs::create_dir(cwd.join(".codex/hooks.json")).unwrap();
    assert_eq!(adapter.launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
    std::fs::remove_dir(cwd.join(".codex/hooks.json")).unwrap();
    std::fs::write(&config, vec![b'x'; 64 * 1024 + 1]).unwrap();
    assert_eq!(adapter.launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
    #[cfg(unix)]
    {
        std::fs::remove_file(&config).unwrap();
        std::os::unix::fs::symlink(cwd.join("AGENTS.md"), &config).unwrap();
        assert_eq!(adapter.launch_review(&cwd).unwrap_err().code, Errc::InvalidArgument);
    }
}

#[tokio::test]
async fn codex_refuses_unqualified_delegated_launches_before_spawn() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "exit 1\n").unwrap();
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let _ = adapter.availability().await;
    assert!(adapter.delegation_access().is_empty());
    for level in AccessLevel::ALL {
        let cfg = SessionConfig { delegated_access: Some(level), cwd: dir.path().into(), ..Default::default() };
        let error = adapter.start(cfg, Arc::new(MemorySink::new())).await.err().unwrap();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(fake.args().is_empty(), "an unqualified app-server was started");
    }
}

// Use separate processes rather than changing HOME while other tests run.
#[cfg(target_os = "linux")]
fn isolated_codex_home(test: &str) -> Option<std::path::PathBuf> {
    const HOME: &str = "OMGUI_CODEX_ADAPTER_TEST_HOME";
    if let Some(home) = std::env::var_os(HOME) { return Some(home.into()); }
    let dir = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(dir.path()).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(HOME, &home).env("HOME", &home).env_remove("CODEX_HOME")
        .output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stdout));
    None
}

#[cfg(target_os = "linux")]
fn delegated_report(cwd: &std::path::Path, id: &str, policy: &str, sandbox: Json) -> Json {
    json!({
        "approvalPolicy": policy, "approvalsReviewer": "user", "sandbox": sandbox,
        "cwd": cwd, "runtimeWorkspaceRoots": [cwd], "activePermissionProfile": null,
        "thread": {"id": id, "environments": [{"environmentId": "local", "cwd": cwd, "runtimeWorkspaceRoots": [cwd]}]}
    })
}

#[cfg(target_os = "linux")]
fn qualified_fake(dir: &std::path::Path, transcript: &str) -> FakeProcess {
    let fake = FakeProcess::install(dir, transcript).unwrap();
    std::fs::write(dir.join("version"), "codex-cli 0.177.3\n").unwrap();
    fake
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn delegated_codex_reapplies_the_grant_on_all_opens() {
    let Some(dir) = isolated_codex_home("delegated_codex_reapplies_the_grant_on_all_opens") else { return };
    let cwd = dir.join("work");
    std::fs::create_dir(&cwd).unwrap();
    for (grant, preference, policy, mode, sandbox) in [
        (AccessLevel::ReadOnly, "full", "on-request", "read-only", json!({"type":"readOnly","networkAccess":false})),
        (AccessLevel::Ask, "full", "untrusted", "workspace-write", json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true})),
        (AccessLevel::Full, "full", "never", "danger-full-access", json!({"type":"dangerFullAccess"})),
        (AccessLevel::Full, "read-only", "on-request", "read-only", json!({"type":"readOnly","networkAccess":false})),
    ] {
        let cfg = SessionConfig {
            session_id: "delegated".into(), cwd: cwd.clone(), private_dir: Some(dir.join("private")),
            approval_mode: Some(preference.into()), delegated_access: Some(grant),
            env: [("CODEX_HOME".into(), "/not-the-native-account".into()), ("OPENAI_API_KEY".into(), "test-only".into())].into(),
            ..Default::default()
        };
        let sink = Arc::new(MemorySink::new());
        for method in ["thread/start", "thread/resume", "thread/fork"] {
            let id = if method == "thread/fork" { "fork" } else { "source" };
            let report = delegated_report(&cwd, id, policy, sandbox.clone());
            let fake = qualified_fake(&dir, &scripted_open(method, report, ""));
            let adapter = CodexAdapter::new("local").with_executable(fake.executable());
            adapter.availability().await;
            assert_eq!(adapter.delegation_access(), &[AccessLevel::ReadOnly, AccessLevel::Ask, AccessLevel::Full]);
            let session = match method {
                "thread/start" => adapter.start(cfg.clone(), sink.clone()).await,
                "thread/resume" => adapter.resume(cfg.clone(), &sink.dom(), sink.clone()).await,
                _ => adapter.fork(cfg.clone(), &sink.dom(), sink.clone()).await,
            }.unwrap();
            let frames = fake.received();
            let params = &frames.iter().find(|frame| frame["method"] == method).unwrap()["params"];
            assert_eq!(params["approvalPolicy"], policy);
            assert_eq!(params["sandbox"], mode);
            assert_eq!(params["approvalsReviewer"], "user");
            assert_eq!(params["runtimeWorkspaceRoots"], json!([cwd]));
            let env = fake.env();
            assert!(!env.contains_key("OPENAI_API_KEY"));
            assert!(!env.contains_key("CODEX_HOME"));
            assert_eq!(env["TMPDIR"], dir.join("private").to_str().unwrap());
            session.shutdown().await.unwrap();
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn delegated_codex_ask_approves_only_one_action_and_stops_on_policy_drift() {
    let Some(dir) = isolated_codex_home("delegated_codex_ask_approves_only_one_action_and_stops_on_policy_drift") else { return };
    let workspace = json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true});
    let report = delegated_report(&dir, "source", "untrusted", workspace);
    let fake = qualified_fake(&dir, &scripted_open("thread/start", report, r#"< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"id":"permissions","method":"item/permissions/requestApproval","params":{"threadId":"source","turnId":"t","permissions":{"network":{"enabled":true}}}}
< permissions
> {"id":"shell","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"printf safe"}}
< shell
> {"method":"thread/settings/updated","params":{"threadId":"source","threadSettings":{"approvalPolicy":"never","sandboxPolicy":{"type":"dangerFullAccess"},"approvalsReviewer":"user"}}}
"#));
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let cfg = SessionConfig {
        session_id: "ringfenced-codex".into(), cwd: dir.clone(), private_dir: Some(dir.join("private")),
        delegated_access: Some(AccessLevel::Ask), ..Default::default()
    };
    let sink = Arc::<WatchSink>::default();
    let session = adapter.start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Print a line".into(), ..Default::default() }).await.unwrap();
    sink.until("shell approval", |dom| dom.iter().any(|node| node.kind == ElementKind::Decision)).await;
    let decision = sink.inner.dom().iter().find(|node| node.kind == ElementKind::Decision).unwrap().id;
    let reply = |value: &str| Answer { values: vec![value.into()], by: "person".into(), ..Default::default() };
    assert_eq!(session.answer(decision, reply(answer::ALLOW_SESSION)).await.unwrap_err().code, Errc::InvalidArgument);
    session.answer(decision, reply(answer::ALLOW_ONCE)).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_closed()).await.unwrap();
    assert!(session.send(Prompt::default()).await.is_err());
    let frames = fake.received();
    assert!(frames.iter().any(|frame| frame["id"] == "permissions" && frame["result"] == json!({"permissions":{},"scope":"turn"})));
    assert!(frames.iter().any(|frame| frame["id"] == "shell" && frame["result"] == json!({"decision":"accept"})));
    assert_eq!(session.delegation_approval_mode(), None);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn delegated_codex_does_not_open_with_extra_native_write_paths() {
    let Some(dir) = isolated_codex_home("delegated_codex_does_not_open_with_extra_native_write_paths") else { return };
    let report = delegated_report(&dir, "source", "untrusted", json!({
        "type":"workspaceWrite","writableRoots":[dir.join("outside")],
        "networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true,
    }));
    let fake = qualified_fake(&dir, &scripted_open("thread/start", report, ""));
    let cfg = SessionConfig {
        delegated_access: Some(AccessLevel::Ask), cwd: dir.clone(), private_dir: Some(dir.join("private")),
        ..Default::default()
    };
    let sink = Arc::new(MemorySink::new());
    let result = CodexAdapter::new("local").with_executable(fake.executable()).start(cfg, sink.clone()).await;
    assert_eq!(result.err().unwrap().code, Errc::Protocol);
    assert!(sink.dom().root().is_none(), "an unconfirmed native policy exposed a session");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn delegated_codex_refuses_unsafe_native_startup_settings() {
    let Some(dir) = isolated_codex_home("delegated_codex_refuses_unsafe_native_startup_settings") else { return };
    let native = dir.join(".codex");
    std::fs::create_dir(&native).unwrap();
    let fake = qualified_fake(&dir, "exit 1\n");
    let adapter = CodexAdapter::new("local").with_executable(fake.executable());
    let cfg = SessionConfig {
        delegated_access: Some(AccessLevel::ReadOnly), cwd: dir.clone(), private_dir: Some(dir.join("private")),
        ..Default::default()
    };
    let config = native.join("config.toml");
    std::fs::write(&config, "[mcp_servers.unasked]\ncommand = 'never-run'\n").unwrap();
    let sink = Arc::new(MemorySink::new());
    assert_eq!(adapter.start(cfg.clone(), sink.clone()).await.err().unwrap().code, Errc::Rejected);
    std::fs::remove_file(config).unwrap();
    let rules = native.join("rules");
    std::fs::create_dir(&rules).unwrap();
    std::fs::write(rules.join("defaults.rules"), "prefix_rule(pattern=['touch'],decision='allow')").unwrap();
    assert_eq!(adapter.start(cfg, sink).await.err().unwrap().code, Errc::Rejected);
    assert!(fake.args().is_empty(), "rejected native settings started the app-server");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn delegated_codex_read_only_refuses_escalated_commands() {
    let Some(dir) = isolated_codex_home("delegated_codex_read_only_refuses_escalated_commands") else { return };
    let report = delegated_report(&dir, "source", "on-request", json!({"type":"readOnly","networkAccess":false}));
    let fake = qualified_fake(&dir, &scripted_open("thread/start", report, r#"< turn/start turn
> {"id":{{turn}},"result":{"turn":{"id":"t"}}}
> {"id":"escape","method":"item/commandExecution/requestApproval","params":{"threadId":"source","turnId":"t","command":"write outside the workspace"}}
< escape
> {"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}
"#));
    let cfg = SessionConfig {
        session_id: "read-only-codex".into(), cwd: dir.clone(), private_dir: Some(dir.join("private")),
        delegated_access: Some(AccessLevel::ReadOnly), ..Default::default()
    };
    let sink = Arc::new(MemorySink::new());
    let session = CodexAdapter::new("local").with_executable(fake.executable()).start(cfg, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Try to write".into(), ..Default::default() }).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), session.wait_idle()).await.unwrap().unwrap();
    assert!(fake.received().iter().any(|frame| frame["id"] == "escape" && frame["result"]["decision"] == "decline"));
    assert!(!sink.dom().iter().any(|node| node.kind == ElementKind::Decision));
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
