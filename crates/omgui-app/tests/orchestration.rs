mod common;

use common::{application, start, until};
use std::{sync::Arc, time::Duration};

use omgui_app::{Application, delegation::{Delegate, Operation, Reply, task_job, terminal}};
use omgui_bus_api::NodeKey;
use omgui_base_api::delegation::AccessLevel;
use omgui_tools_api::CallCtx;
use omgui_tools::call;
use omgui_harness_api::{Answer, Capabilities, LaunchReviewFile};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::{CallStatus, Draft, ElementKind, PatchSink, TurnStatus, Value, attr};
use omgui_core_api::{DecisionKind, answer};
use omgui_harness::testing::ScriptedAdapter;
use omgui_mcp::{Manager, Options, ServerSpec, Status, allow_all, to_output};
use omgui_util_api::error::Errc;
use serde_json::json;

#[tokio::test]
async fn delegated_launch_requires_user_review_and_parent_can_answer_the_child_question() {
    let directory = tempfile::tempdir().unwrap();
    let app = application(directory.path());
    let child_adapter = ScriptedAdapter::new("claude").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question()
        .with_launch_review(vec![LaunchReviewFile { level: 0, path: "startup.md".into(), content: "Review me".into() }]);
    app.register_adapter(Arc::new(child_adapter.clone()), &[]);
    start(&app, directory.path(), "parent").await;
    start(&app, directory.path(), "stranger").await;
    let parent = app.library().live("parent").unwrap().writer;
    let root = parent.with_dom(|dom| dom.root().unwrap().id);
    let turn = parent.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let call = parent.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, Value::from("mcp__loa__delegate")), (attr::STATUS, CallStatus::Running.into())], "")).unwrap().node;
    let args = json!({"task":"Choose a color", "harness":"claude", "access":"read-only", "answer_by":"parent", "mode":"async"});
    parent.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
    let request: Delegate = serde_json::from_value(args).unwrap();
    let (child, mut updates, _) = app.delegate("parent", request).await.unwrap();
    let review = parent.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval() && node.text.contains("startup.md")).unwrap().id);
    assert!(child_adapter.seen().configs.is_empty());
    assert!(app.binding(&child).is_none());
    app.answer("parent", review, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default() }).await.unwrap();
    let status = tokio::time::timeout(Duration::from_secs(4), updates.wait_for(|status| status["questions"].is_array())).await.unwrap().unwrap().clone();
    let decision = status["questions"][0]["decision"].as_u64().unwrap();
    let args = || serde_json::from_value(json!({"id":child, "decision":decision, "answer":"Blue"})).unwrap();
    assert!(matches!(app.interop("stranger", Operation::Answer(args())).await, Some(Reply::Answer(Err("task_not_found")))));
    assert!(matches!(app.interop("parent", Operation::Answer(args())).await, Some(Reply::Answer(Ok(_)))));
    let result = tokio::time::timeout(Duration::from_secs(4), updates.wait_for(terminal)).await.unwrap().unwrap().clone();
    assert_eq!(result["status"], "done");
    assert_eq!(result["text"], "ok");
    parent.with_dom(|dom| assert_eq!(task_job(dom, &child).unwrap().str_attr(attr::STATUS), Some("done")));
    let child_dom = app.snapshot(&child).unwrap();
    let question = child_dom.iter().find(|node| node.str_attr(attr::KIND) == Some(DecisionKind::Question.into())).unwrap();
    assert_eq!(question.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), ["Blue"]);
    assert_eq!(child_dom.root().unwrap().str_attr(attr::PARENT_SESSION), Some("parent"));
    app.shutdown().await.unwrap();
}

fn running_call(app: &Application, session: &str, tool: &str, args: &serde_json::Value) -> omgui_core_api::NodeId {
    let writer = app.library().live(session).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, tool), (attr::STATUS, CallStatus::Running.as_str())], "")).unwrap().node;
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
    call
}

#[tokio::test]
async fn native_callers_require_opt_in_and_cannot_grant_more_than_their_mode() {
    use AccessLevel::*;

    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let tools = Capabilities::builder().host_tools().build();
    let target = ScriptedAdapter::new("omp").with_delegation_access(&AccessLevel::ALL);
    app.register_adapter(Arc::new(target.clone()), &["always-ask"]);
    for (harness, modes) in [
        ("antigravity", &[("plan", ReadOnly), ("default", Ask), ("accept-edits", Edits), ("auto", Full), ("unknown", ReadOnly)][..]),
        ("claude-code", &[("plan", ReadOnly), ("default", Ask), ("dontAsk", Ask), ("acceptEdits", Edits),
            ("auto", Edits), ("bypassPermissions", Full), ("unknown", ReadOnly)][..]),
        ("codex", &[("read-only", ReadOnly), ("ask", Ask), ("auto", Edits), ("full", Full), ("unknown", ReadOnly)][..]),
    ] {
        app.register_adapter(Arc::new(ScriptedAdapter::new(harness).capabilities(tools.clone())), &[]);
        app.config().edit(|config| config.interop.allow(harness, true, true)).unwrap();
        for &(mode, expected) in modes {
            let id = format!("{harness}-{mode}");
            let args = |level: AccessLevel| json!({"harness":"omp", "task":"Review the orchard", "access":level.as_str()});
            app.config().edit(|config| config.interop.follow_caller_mode(harness, false)).unwrap();
            app.start(harness, SessionConfig { session_id: id.clone(), cwd: dir.path().into(),
                approval_mode: Some(mode.into()), ..Default::default() }).await.unwrap();
            let Some(Reply::Info(Ok(info))) = app.interop(&id, Operation::Info).await else { panic!("no caller info") };
            assert_eq!(info["caller_access"], "read-only");

            app.config().edit(|config| config.interop.follow_caller_mode(harness, true)).unwrap();
            let Some(Reply::Capabilities(caps)) = app.interop(&id, Operation::Capabilities).await else { panic!("no capabilities") };
            assert_eq!(caps["caller_access"], expected.as_str());
            assert_eq!(caps["targets"][0]["access"], json!(AccessLevel::ALL.iter()
                .filter(|&&access| access <= expected).map(|access| access.as_str()).collect::<Vec<_>>()));

            if let Some(&above) = AccessLevel::ALL.iter().find(|&&level| level > expected) {
                assert!(matches!(app.delegate(&id, serde_json::from_value(args(above)).unwrap()).await,
                    Err("access_escalation_denied")), "{harness} {mode} granted more than {expected:?}");
            }
            running_call(&app, &id, "delegate", &args(expected));
            let (worker, mut updates, _) = app.delegate(&id, serde_json::from_value(args(expected)).unwrap()).await.unwrap();
            tokio::time::timeout(Duration::from_secs(4), updates.wait_for(terminal)).await.unwrap().unwrap();
            let child = app.snapshot(&worker).unwrap();
            assert_eq!(child.root().unwrap().str_attr(attr::DELEGATED_ACCESS), Some(expected.as_str()));
            let seen = target.seen();
            let launch = seen.configs.last().unwrap();
            assert_eq!(launch.delegated_access, Some(expected));
            assert_eq!(launch.delegation_source_cwd.as_deref(), (expected != ReadOnly).then_some(dir.path()),
                "{harness} {mode}: writable OMP launches require the lead folder; native reads require OMP lineage");
        }
    }
    app.shutdown().await.unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn native_targets_hide_unqualified_versions_and_require_review_before_launch() {
    for (harness, version, startup) in [
        ("claude-code", "2.1.346 (Claude Code)", ".claude/settings.local.json"),
        ("codex", "codex-cli 0.177.3", ".codex/config.toml"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let app = application(dir.path());
        let exe = dir.path().join("cli");
        let entry = omgui_app::HARNESSES.find(harness).unwrap();
        let install = |version: &str| {
            omgui_exec::exec::write_executable(&exe, format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{version}'; else touch launched; exit 1; fi\n"
            )).unwrap();
            app.register_adapter((entry.build)(&Default::default(), Some(exe.clone())), entry.traits.approval_modes);
        };
        app.config().edit(|c| c.interop.allow(harness, false, true)).unwrap();
        app.start("omp", SessionConfig { session_id: "lead".into(), cwd: dir.path().into(),
            approval_mode: Some("yolo".into()), ..Default::default() }).await.unwrap();
        install(&format!("{version}-preview"));
        let Some(Reply::Capabilities(caps)) = app.interop("lead", Operation::Capabilities).await else { panic!() };
        assert_eq!(caps["targets"], json!([]));
        install(version);
        let Some(Reply::Capabilities(caps)) = app.interop("lead", Operation::Capabilities).await else { panic!() };
        assert_eq!(caps["targets"][0]["harness"], harness);
        assert!(caps["targets"][0]["access"].as_array().unwrap().contains(&json!("full")));
        if harness == "codex" {
            let request = json!({"harness":harness, "task":"Edit a file", "access":"edits"});
            running_call(&app, "lead", "delegate", &request);
            assert!(matches!(app.delegate("lead", serde_json::from_value(request).unwrap()).await, Err("target_access_unsupported")));
        }
        let path = dir.path().join(startup);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "first").unwrap();
        let request = json!({"harness":harness, "task":"Inspect a file", "access":"full"});
        running_call(&app, "lead", "delegate", &request);
        let (_, mut updates, _) = app.delegate("lead", serde_json::from_value(request).unwrap()).await.unwrap();
        let dom = app.snapshot("lead").unwrap();
        let review = dom.iter().find(|node| node.is_waiting_approval() && node.text.contains("first")).unwrap();
        std::fs::write(path, "changed").unwrap();
        app.answer("lead", review.id, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default() }).await.unwrap();
        let result = tokio::time::timeout(Duration::from_secs(4), updates.wait_for(terminal)).await.unwrap().unwrap();
        assert_eq!(result["status"], "failed");
        assert_eq!(result["text"], "launch_review_changed");
        assert!(!dir.path().join("launched").exists());
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn native_targets_require_opt_in_and_only_full_receives_session_tools() {
    use AccessLevel::*;
    for harness in ["claude-code", "codex"] {
        let dir = tempfile::tempdir().unwrap();
        let app = application(dir.path());
        app.ensure_interop_host().await.unwrap();
        let levels: &'static [AccessLevel] = if harness == "codex" { &[ReadOnly, Ask, Full] } else { &AccessLevel::ALL };
        let target = ScriptedAdapter::new(harness).with_delegation_access(levels)
            .capabilities(Capabilities::builder().host_tools().mcp_servers().build());
        app.register_adapter(Arc::new(target.clone()), &[]);
        start(&app, dir.path(), "ask").await;
        let args = |grant: AccessLevel| json!({"harness":harness, "task":"Inspect a file", "access":grant.as_str()});
        assert!(matches!(app.delegate("ask", serde_json::from_value(args(Ask)).unwrap()).await, Err("target_disabled")));
        app.config().edit(|config| config.interop.allow(harness, false, true)).unwrap();
        assert!(matches!(app.delegate("ask", serde_json::from_value(args(Edits)).unwrap()).await, Err("access_escalation_denied")));
        app.start("omp", SessionConfig { session_id: "lead".into(), cwd: dir.path().into(),
            approval_mode: Some("yolo".into()), ..Default::default() }).await.unwrap();
        for &grant in levels {
            let request = args(grant);
            running_call(&app, "lead", "delegate", &request);
            let (id, mut updates, _) = app.delegate("lead", serde_json::from_value(request).unwrap()).await.unwrap();
            let result = tokio::time::timeout(Duration::from_secs(4), updates.wait_for(terminal)).await.unwrap().unwrap();
            assert_eq!(result["status"], "done", "{result:?}");
            let child = app.snapshot(&id).unwrap();
            assert_eq!(child.root().unwrap().str_attr(attr::DELEGATED_ACCESS), Some(grant.as_str()));
            let seen = target.seen();
            let launch = seen.configs.last().unwrap();
            assert_eq!(launch.delegated_access, Some(grant));
            assert!(launch.host_tools.is_empty());
            assert_eq!(launch.mcp_servers.len(), usize::from(grant == Full));
            assert_eq!(launch.allowed_tools.is_empty(), grant != Full);
        }
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn native_child_reopen_cannot_restore_a_broader_grant_or_skip_a_new_review() {
    use AccessLevel::*;
    for harness in ["claude-code", "codex"] {
        let dir = tempfile::tempdir().unwrap();
        let app = application(dir.path());
        let target = ScriptedAdapter::new(harness).with_delegation_access(&[ReadOnly, Full]);
        app.register_adapter(Arc::new(target.clone()), &[]);
        app.config().edit(|config| config.interop.allow(harness, false, true)).unwrap();
        let launch = |level| SessionConfig { session_id: "worker".into(), cwd: dir.path().into(),
            delegated_access: Some(level), ..Default::default() };
        app.start(harness, launch(Full)).await.unwrap();
        app.close("worker", false).await.unwrap();
        assert!(matches!(app.resume("worker", launch(Ask)).await, Err(e) if e.message == "target_access_unsupported"));
        app.resume("worker", launch(ReadOnly)).await.unwrap();
        app.close("worker", false).await.unwrap();
        assert!(matches!(app.resume("worker", launch(Full)).await, Err(e) if e.message == "access_escalation_denied"));
        let reviewed = target.clone().with_launch_review(vec![LaunchReviewFile {
            path: dir.path().join("new-hook"), level: 0, content: "new startup command".into(),
        }]);
        app.register_adapter(Arc::new(reviewed), &[]);
        assert!(matches!(app.resume("worker", SessionConfig::default()).await, Err(e) if e.message.starts_with("launch_review_required")));
        assert_eq!(target.seen().configs.len(), 2);
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn native_caller_lineage_and_plan_override_the_mode() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    for (harness, mode) in [("antigravity", "auto"), ("claude-code", "bypassPermissions"), ("codex", "full")] {
        let fixture = ScriptedAdapter::new(harness).capabilities(Capabilities::builder().host_tools().build());
        app.register_adapter(Arc::new(fixture), &[]);
        app.config().edit(|config| {
            config.interop.allow(harness, true, true);
            config.interop.follow_caller_mode(harness, true);
        }).unwrap();
        app.start(harness, SessionConfig { session_id: harness.into(), cwd: dir.path().into(),
            approval_mode: Some(mode.into()), ..Default::default() }).await.unwrap();
        let writer = app.library().live(harness).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let access = async |expected: &str| {
            let Some(Reply::Info(Ok(info))) = app.interop(harness, Operation::Info).await else { panic!("no caller info") };
            assert_eq!(info["caller_access"], expected);
        };
        access("full").await;
        writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, "edits")).unwrap();
        access("read-only").await;
        writer.commit(Draft::set(root, attr::PARENT_SESSION, "parent")).unwrap();
        access("read-only").await;
        writer.commit(Draft::set(root, attr::PARENT_CALL, 1_i64)).unwrap();
        app.config().edit(|config| config.interop.follow_caller_mode(harness, false)).unwrap();
        access("edits").await;
        writer.commit(Draft::set(root, attr::MODE, "plan")).unwrap();
        access("read-only").await;
    }
    app.shutdown().await.unwrap();
}
#[cfg(unix)]
#[tokio::test]
async fn unknown_delegation_target_is_probed_again_on_the_next_request() {
    use omgui_harness_omp::{OmpAdapter, OmpAdapterConfig, OMP_APPROVAL_MODES};

    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    start(&app, dir.path(), "parent").await;

    let executable = dir.path().join("omp");
    omgui_exec::exec::write_executable(&executable, r#"#!/bin/sh
case "$1" in
    --version) printf '%s\n' '19.4.1' ;;
    --help)
        if [ ! -f "${0%/*}/probe-ready" ]; then
            printf '%s\n' 'help temporarily unavailable' >&2
            exit 1
        fi
        printf '%s\n' '  --no-tools    load no MCP, extensions or custom tools'
        ;;
    *) exit 88 ;;
esac
"#).unwrap();
    let config = OmpAdapterConfig { executable, ..OmpAdapterConfig::new("test-node", dir.path().join("state")) };
    app.register_adapter(Arc::new(OmpAdapter::new(config)), OMP_APPROVAL_MODES);
    let capabilities = || async {
        match tokio::time::timeout(Duration::from_secs(4), app.interop("parent", Operation::Capabilities)).await.unwrap() {
            Some(Reply::Capabilities(reply)) => reply,
            other => panic!("expected delegation capabilities, got {other:?}"),
        }
    };

    assert_eq!(capabilities().await["targets"], json!([]));
    std::fs::write(dir.path().join("probe-ready"), "").unwrap();
    assert_eq!(capabilities().await["targets"], json!([{"harness":"omp", "access":["read-only"], "models":[]}]));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn subagent_mcp_is_caller_scoped_and_attributes_same_harness_work() {
    let directory = tempfile::tempdir().unwrap();
    let app = application(directory.path());
    let omp = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().mcp_servers().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    let claude = ScriptedAdapter::new("claude").capabilities(Capabilities::builder().mcp_servers().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    app.register_adapter(Arc::new(omp.clone()), &[]);
    app.register_adapter(Arc::new(claude.clone()), &[]);
    app.ensure_interop_host().await.unwrap();
    start(&app, directory.path(), "omp-parent").await;
    app.start("claude", SessionConfig { session_id: "parent".into(), cwd: directory.path().into(), ..Default::default() }).await.unwrap();

    let manager = Manager::new(Options::default()).unwrap();
    for (name, config) in [("omp", &omp.seen().configs[0]), ("claude", &claude.seen().configs[0])] {
        let loa = config.mcp_servers.iter().find(|server| server.name == "loa").unwrap();
        manager.add(ServerSpec::new(name, loa.transport.clone()).unwrap()).unwrap();
        let mut status = manager.watch(name).unwrap();
        tokio::time::timeout(Duration::from_secs(4), status.wait_for(|status| *status == Status::Running)).await.unwrap().unwrap();
    }
    let tools = |name| manager.tools(name, &allow_all).unwrap();
    assert!(!tools("omp").iter().any(|tool| tool.name == "subagent"));
    assert!(!tools("claude").iter().any(|tool| tool.name == "task_question"));
    assert!(tools("omp").iter().any(|tool| tool.name == "delegate"));
    assert!(tools("claude").iter().any(|tool| tool.name == "subagent"));
    let args = json!({"task":"Review this", "mode":"wait", "request_id":"review"});
    let run = |server, tool, args: serde_json::Value| manager.call_tool(server, tool, args.as_object().cloned(), &allow_all);
    let error = run("omp", "subagent", args.clone()).await.unwrap_err();
    assert!(error.message.contains("unknown tool: subagent"), "{error}");
    let explicit = json!({"harness":"omp", "task":"Review this", "mode":"wait", "request_id":"review"});
    let explicit_call = running_call(&app, "parent", "mcp__loa__delegate", &explicit);
    let independent = to_output(run("claude", "delegate", explicit.clone()).await.unwrap());
    let independent: serde_json::Value = serde_json::from_str(&independent.joined_text()).unwrap();
    assert_eq!(independent["status"], "done", "{independent}");

    let invalid = to_output(run("claude", "subagent", explicit).await.unwrap());
    assert!(invalid.is_error && invalid.joined_text().contains("unknown field `harness`"));
    let denied = to_output(run("claude", "subagent", json!({"task":"Review this", "access":"full"})).await.unwrap());
    assert!(denied.is_error && denied.joined_text().contains("access_escalation_denied"));
    let call = running_call(&app, "parent", "mcp__loa__subagent", &args);
    let output = to_output(run("claude", "subagent", args.clone()).await.unwrap());
    let output: serde_json::Value = serde_json::from_str(&output.joined_text()).unwrap();
    assert_eq!(output["status"], "done", "{output}");
    let id = output["id"].as_str().unwrap();
    assert_ne!(output["id"], independent["id"], "idempotency must not return an explicit delegate");
    let retry = to_output(run("claude", "subagent", args).await.unwrap());
    assert_eq!(serde_json::from_str::<serde_json::Value>(&retry.joined_text()).unwrap(), output);
    let parent = app.snapshot("parent").unwrap();
    assert_eq!(task_job(&parent, id).unwrap().parent, call);
    assert_eq!(task_job(&parent, independent["id"].as_str().unwrap()).unwrap().parent, explicit_call);
    let child = app.snapshot(id).unwrap();
    let root = child.root().unwrap();
    assert_eq!(root.str_attr(attr::HARNESS), Some("claude"));
    assert_eq!(root.str_attr(attr::DELEGATED_ACCESS), Some("read-only"));
    assert_eq!(root.str_attr(attr::PARENT_SESSION), Some("parent"));
    assert_eq!(root.int_attr(attr::PARENT_CALL), i64::try_from(call.0).ok());
    let foreign = to_output(run("omp", "task_status", json!({"id":id})).await.unwrap());
    assert!(foreign.is_error && foreign.joined_text().contains("task_not_found"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn disabled_project_tools_are_hidden_and_denied_at_discovery_and_invocation() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let claude = ScriptedAdapter::new("claude").capabilities(Capabilities::builder().mcp_servers().build());
    app.register_adapter(Arc::new(claude.clone()), &[]);
    app.config().edit(|config| {
        let project = config.projects.entry("restricted".into()).or_default();
        project.disabled_tools.insert("delegate".into());
        project.disabled_mcp_tools.entry("loa".into()).or_default().insert("task_status".into());
    }).unwrap();
    app.ensure_interop_host().await.unwrap();
    app.start("claude", SessionConfig {
        session_id: "parent".into(), cwd: dir.path().into(), project: Some("restricted".into()), ..Default::default()
    }).await.unwrap();
    let config = &claude.seen().configs[0];
    let loa = config.mcp_servers.iter().find(|server| server.name == "loa").unwrap();
    assert!(!config.allowed_tools.iter().any(|name| name.contains("task_status")));
    let manager = Manager::new(Options::default()).unwrap();
    manager.add(ServerSpec::new("loa", loa.transport.clone()).unwrap()).unwrap();
    let mut status = manager.watch("loa").unwrap();
    tokio::time::timeout(Duration::from_secs(4), status.wait_for(|status| *status == Status::Running)).await.unwrap().unwrap();
    let listed = manager.tools("loa", &allow_all).unwrap();
    assert!(!listed.iter().any(|tool| matches!(tool.name.as_ref(), "delegate" | "task_status")));
    for name in ["delegate", "task_status"] {
        let error = manager.call_tool("loa", name, Some(serde_json::Map::new()), &allow_all).await.unwrap_err();
        assert!(error.message.contains(&format!("unknown tool: {name}")), "{name}: {}", error.message);
    }
    let output = to_output(manager.call_tool("loa", "session_info", Some(serde_json::Map::new()), &allow_all).await.unwrap());
    assert!(!output.is_error && output.joined_text().contains("\"session\":\"parent\""), "{}", output.joined_text());
    manager.shutdown().await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn prepared_host_tools_filter_disabled_names_and_recheck_at_invocation() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let omp = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    app.register_adapter(Arc::new(omp), &["always-ask"]);
    app.config().edit(|config| {
        let project = config.projects.entry("restricted".into()).or_default();
        project.disabled_mcp_tools.entry("loa".into()).or_default().insert("delegate".into());
    }).unwrap();
    let mut config = SessionConfig { session_id: "host".into(), cwd: dir.path().into(), project: Some("restricted".into()), ..Default::default() };
    app.prepare_interop_config("omp", &Capabilities::builder().host_tools().build(), &mut config, None);
    assert!(config.host_tools.iter().any(|tool| tool.name == "session_info"));
    assert!(!config.host_tools.iter().any(|tool| tool.name == "delegate"));
    let tool = config.host_tools.iter().find(|tool| tool.name == "session_info").unwrap();
    app.config().edit(|config| {
        config.projects.entry("restricted".into()).or_default().disabled_tools.insert("session_info".into());
    }).unwrap();
    let error = (tool.run)(CallCtx { session_id: "host".into(), ..Default::default() }, json!({})).await.unwrap_err();
    assert_eq!(error.code, Errc::PermissionDenied);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn waiting_mcp_child_holds_a_slot_can_ask_and_releases_it_when_stopped() {
    let directory = tempfile::tempdir().unwrap();
    let app = application(directory.path());
    let adapter = ScriptedAdapter::new("claude").capabilities(Capabilities::builder().mcp_servers().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    app.register_adapter(Arc::new(adapter.clone()), &[]);
    app.config().edit(|config| config.interop.max_children = 1).unwrap();
    app.ensure_interop_host().await.unwrap();
    start(&app, directory.path(), "parent").await;
    let args = json!({"harness":"claude", "task":"Review the orchard", "mode":"async"});
    running_call(&app, "parent", "delegate", &args);
    let (child, mut updates, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
    until(|| app.snapshot(&child).ok()?.iter().find(|node| node.is_waiting_decision()).map(|node| node.id)).await;

    let config = &adapter.seen().configs[0];
    let loa = config.mcp_servers.iter().find(|server| server.name == "loa").unwrap();
    let manager = Manager::new(Options::default()).unwrap();
    manager.add(ServerSpec::new("child", loa.transport.clone()).unwrap()).unwrap();
    let mut status = manager.watch("child").unwrap();
    tokio::time::timeout(Duration::from_secs(4), status.wait_for(|status| *status == Status::Running)).await.unwrap().unwrap();
    assert!(manager.tools("child", &allow_all).unwrap().iter().any(|tool| tool.name == "task_question"));
    let question = json!({"question":"Which row?"});
    let (_, answered) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(
            async {
                let decision = until(|| app.snapshot(&child).ok()?.iter().find(|node| node.text == "Which row?").map(|node| node.id)).await;
                app.answer(&child, decision, Answer { values: vec!["West".into()], by: "user".into(), ..Default::default() }).await.unwrap();
            },
            manager.call_tool("child", "task_question", question.as_object().cloned(), &allow_all),
        )
    }).await.unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&to_output(answered.unwrap()).joined_text()).unwrap(),
        json!({"answers":["West"]}));

    let follow_up = json!({"harness":"claude", "task":"Review the station", "mode":"async"});
    running_call(&app, "parent", "delegate", &follow_up);
    let result = call(&app.interop_tools(), CallCtx {session_id: "parent".into(), ..Default::default()}, "delegate", follow_up.clone()).await.unwrap();
    let error: serde_json::Value = serde_json::from_str(&result.joined_text()).unwrap();
    assert!(result.is_error);
    assert_eq!(error["code"], "too_many_children");
    assert!(error["message"].as_str().unwrap().contains("stop one of your children"));
    let job = app.snapshot("parent").unwrap();
    app.stop_session_job("parent", task_job(&job, &child).unwrap().id.0).await.unwrap();
    let stopped = tokio::time::timeout(Duration::from_secs(4), updates.wait_for(terminal)).await.unwrap().unwrap().clone();
    assert_eq!(stopped["status"], "cancelled");
    let (next, _, _) = app.delegate("parent", serde_json::from_value(follow_up).unwrap()).await.unwrap();
    assert_ne!(next, child);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn nested_antigravity_worker_keeps_omp_policy_folder_but_not_native_read_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let tools = Capabilities::builder().host_tools().build();
    let omp = ScriptedAdapter::new("omp").capabilities(tools.clone()).with_delegation_access(&AccessLevel::ALL);
    app.register_adapter(Arc::new(omp), &["always-ask"]);
    let agy = ScriptedAdapter::new("antigravity").capabilities(tools.clone()).with_delegation_access(&AccessLevel::ALL);
    app.register_adapter(Arc::new(agy), &[]);
    app.config().edit(|config| {
        config.interop.allow("antigravity", true, true);
        config.interop.allow("antigravity", false, true);
    }).unwrap();
    start(&app, dir.path(), "parent").await;
    let args = json!({"harness":"antigravity", "task":"Check the orchard", "access":"ask"});
    running_call(&app, "parent", "delegate", &args);
    let (worker, mut updates, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(4), updates.wait_for(terminal)).await.unwrap().unwrap();
    let mut config = SessionConfig { session_id: "nested".into(), delegated_access: Some(AccessLevel::Ask), ..Default::default() };
    app.prepare_interop_config("omp", &tools, &mut config, Some(worker.clone()));
    assert_eq!(config.delegation_source_cwd.as_deref(), Some(dir.path()));
    config.delegated_access = Some(AccessLevel::ReadOnly);
    app.prepare_interop_config("omp", &tools, &mut config, Some(worker));
    assert!(config.delegation_source_cwd.is_none(), "native reads need uninterrupted OMP lineage");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn antigravity_opt_ins_are_independent_and_keep_read_only_startup_protection() {
    use omgui_harness_antigravity::HARNESS;
    use omgui_harness::testing::FakeProcess;

    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let fake = FakeProcess::install(dir.path(), r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.29"},"authMethods":[{"id":"oauth-personal"}]}}
"#).unwrap();
    let registered = omgui_app::HARNESSES.find(HARNESS).unwrap();
    let adapter = (registered.build)(&Default::default(), Some(fake.executable().to_owned()));
    app.register_adapter(adapter, registered.traits.approval_modes);
    app.ensure_interop_host().await.unwrap();
    start(&app, dir.path(), "parent").await;
    let args = json!({"harness":HARNESS, "task":"Review the orchard", "access":"read-only"});
    let delegate = || app.delegate("parent", serde_json::from_value(args.clone()).unwrap());
    running_call(&app, "parent", "delegate", &args);
    assert!(matches!(delegate().await, Err("target_disabled")));
    let mut config = SessionConfig { session_id: "agy".into(), cwd: dir.path().into(), ..Default::default() };
    app.config().edit(|c| c.interop.allow(HARNESS, false, true)).unwrap();
    app.prepare_interop(HARNESS, &mut config);
    assert!(config.mcp_servers.is_empty());
    let Some(Reply::Capabilities(caps)) = app.interop("parent", Operation::Capabilities).await else { panic!("no capabilities") };
    assert_eq!(caps["targets"], json!([{"harness":HARNESS,"access":["read-only","ask"],"models":[]}]));
    std::fs::create_dir(dir.path().join(".agents")).unwrap();
    std::fs::write(dir.path().join(".agents/hooks.json"), "{}").unwrap();
    assert!(matches!(delegate().await, Err("read_only_startup_files")));
    app.config().edit(|c| {
        c.interop.allow(HARNESS, false, false);
        c.interop.allow(HARNESS, true, true);
    }).unwrap();
    app.prepare_interop(HARNESS, &mut config);
    assert!(config.mcp_servers.iter().any(|server| server.name == "loa"));
    assert!(matches!(delegate().await, Err("target_disabled")));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn opencode_opt_in_cannot_override_directory_scoped_mcp_restriction() {

    let directory = tempfile::tempdir().unwrap();
    let app = application(directory.path());
    app.ensure_interop_host().await.unwrap();
    start(&app, directory.path(), "parent").await;
    let harness = "opencode";
    let registered = omgui_app::HARNESSES.find(harness).unwrap();
    let adapter = (registered.build)(&Default::default(), Some(directory.path().join("not-installed")));
    app.register_adapter(adapter, registered.traits.approval_modes);
    app.config().edit(|config| {
        config.interop.allow(harness, true, true);
        config.interop.allow(harness, false, true);
    }).unwrap();
    let mut config = SessionConfig { session_id: harness.to_owned(), cwd: directory.path().into(), ..Default::default() };
    app.prepare_interop(harness, &mut config);
    assert!(config.mcp_servers.is_empty(), "OpenCode must never receive the app bearer");
    let args = json!({"harness":harness, "task":"Review the orchard"});
    running_call(&app, "parent", "delegate", &args);
    assert!(matches!(app.delegate("parent", serde_json::from_value(args).unwrap()).await, Err("target_interop_restricted")));
    let Some(Reply::Capabilities(capabilities)) = app.interop("parent", Operation::Capabilities).await else { panic!("no capability reply") };
    assert_eq!(capabilities["targets"], json!([]));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn subagent_host_tools_require_a_registered_non_omp_caller_and_matching_call() {
    let directory = tempfile::tempdir().unwrap();
    let app = application(directory.path());
    let adapter = ScriptedAdapter::new("claude").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    app.register_adapter(Arc::new(adapter.clone()), &[]);
    start(&app, directory.path(), "omp-parent").await;
    app.start("claude", SessionConfig { session_id: "parent".into(), cwd: directory.path().into(), ..Default::default() }).await.unwrap();
    assert!(!app.session_interop_tools("omp").iter().any(|tool| tool.name == "subagent"));
    let tools = app.session_interop_tools("claude");
    let args = json!({"task":"Review", "mode":"wait"});
    for (session_id, code) in [("missing", "parent_not_active"), ("omp-parent", "subagent_unavailable")] {
        let ctx = CallCtx { session_id: session_id.into(), harness: Some("claude".into()), ..Default::default() };
        let output = call(&tools, ctx, "subagent", args.clone()).await.unwrap();
        assert!(output.is_error && output.joined_text().contains(code));
    }
    let wrong = running_call(&app, "parent", "mcp__evil_loa_subagent", &args);
    let anchor = running_call(&app, "parent", "subagent", &args);
    let ctx = CallCtx { session_id: "parent".into(), ..Default::default() };
    let output = call(&tools, ctx, "subagent", args).await.unwrap();
    let output: serde_json::Value = serde_json::from_str(&output.joined_text()).unwrap();
    assert_eq!(output["status"], "done", "{output}");
    let id = output["id"].as_str().unwrap();
    let parent = app.snapshot("parent").unwrap();
    assert_eq!(task_job(&parent, id).unwrap().parent, anchor);
    assert!(parent.children_of_kind(wrong, ElementKind::Job).next().is_none());
    app.shutdown().await.unwrap();
}
