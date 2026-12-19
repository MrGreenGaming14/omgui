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

#[tokio::test]
async fn jam_snapshot_projects_the_local_human_board_and_archived_graphs() {
    use omgui_app::delegation::record_lineage;
    use omgui_jam::{USER, board::AutoState, graph::{Roots, load_source}, run::{Action, Run, RunStore}};

    let directory = tempfile::tempdir().unwrap();
    let app = application(directory.path());
    for id in ["lead", "member", "unrelated"] {
        start(&app, directory.path(), id).await;
    }
    let lead = app.library().live("lead").unwrap().writer;
    let root = lead.with_dom(|dom| dom.root().unwrap().id);
    let member = app.library().live("member").unwrap().writer;
    record_lineage(&member, "lead", root, "Worker", AccessLevel::ReadOnly).unwrap();

    let root = app.open_jam("lead").unwrap();
    let boards = app.orchestration_boards().unwrap();
    let runs = RunStore::open(app.data_dir().join("jam-runs")).unwrap();
    boards.join(&root, "member", "worker").unwrap();
    boards.status(&root, "member", "Reviewing the draft").unwrap();
    boards.set_presence(&root, "member", AutoState::Working);
    boards.channel(&root, "lead", "#private", &["member".into()]).unwrap();
    let private = boards.post(&root, "member", Some("#private"), "Private post", "Private body @user").unwrap();
    let private_reply = boards.reply(&root, "lead", &private, "Private reply").unwrap();
    boards.mark_read(&root, USER, &[private.clone(), private_reply.clone()]).unwrap();
    let public = boards.post(&root, "lead", None, "Public post", "Public body").unwrap();
    let own_reply = boards.reply(&root, USER, &public, "My reply").unwrap();
    let public_reply = boards.reply(&root, "member", &public, "Public reply @user").unwrap();
    let followup = boards.reply(&root, "lead", &public, "Follow-up").unwrap();
    boards.mark_read(&root, USER, std::slice::from_ref(&public)).unwrap();

    let global = directory.path().join("jams");
    std::fs::create_dir(&global).unwrap();
    std::fs::write(global.join("checks.toml"), r#"
[interface]
outcomes = ["clear"]

[[node]]
id = "inspect"
prompt = "Inspect the draft"
outcomes = ["ready"]

[[node]]
id = "report"
description = "Record the inspection result"
prompt = "Report your findings"
outcomes = ["clear"]

[[edge]]
from = "inspect"
on = "ready"
to = "report"
"#).unwrap();
    let loaded = load_source(r#"
args = { release = "required" }

[[node]]
id = "review"
agent = "reviewer"
description = "Check the draft before publishing"
prompt = "Review the draft"
outcomes = ["done", "check"]

[[node]]
id = "publish"
harness = "omp"
prompt = "Publish the draft"
after = ["review"]
outcomes = ["done"]

[[node]]
id = "checks"
graph = "checks"
description = "Run an inspection on request"

[[node]]
id = "collect"
prompt = "Collect the result"
for_each = "review.items"
outcomes = ["done"]

[[node]]
id = "baseline"
graph = "checks"

[[node]]
id = "scan"
description = "Scan the release"
run = ["printf", "%s", "{{args.release}}"]
outcomes = ["done"]

[[node]]
id = "announce"
after = ["scan"]
run = "printf '%s' \"$JAM_RUN\""
outcomes = ["done"]

[[edge]]
from = "review"
on = "check"
to = "checks"
max_visits = 2
"#, &Roots { global, agents: vec!["reviewer".into()], ..Roots::default() }, [("release".into(), "nightly preview".into())].into()).unwrap();
    let mut run = Run::new("release-run", loaded, 3);
    run.set_clock(1234);
    let exec = |action| match action { Action::Exec(exec) => Some(exec), _ => None };
    let scan = run.start().into_iter().find_map(exec).unwrap();
    let pending_scan = scan.resolve(directory.path());
    run.hold(&scan.path, &pending_scan);
    run.started("review", "member", None, None);
    runs.save(&root, &run).unwrap();
    boards.index_run(&root, &run.id, "Release review", run.status.as_str()).unwrap();
    runs.save_layout(&root, &run.id, r#"{"review":[17.5,-25],"checks/report":[100,200]}"#).unwrap();

    let loaded = load_source(r#"
[[node]]
id = "ship"
prompt = "Ship the draft"
outcomes = ["released"]

[[node]]
id = "notify"
description = "Notify release recipients"
for_each = "ship.items"
run = ["printf", "%s", "{{item}}"]
outcomes = ["sent"]

[[node]]
id = "verify"
after = ["notify"]
run = ["printf", "%s", "Verified"]
outcomes = ["released"]
"#, &Roots::default(), Default::default()).unwrap();
    let mut finished = Run::new("finished-run", loaded, 1);
    finished.set_clock(2000);
    finished.start();
    finished.set_clock(3000);
    finished.done("ship", "released", "Draft shipped", vec!["first recipient".into(), "second recipient".into()]).unwrap();
    let mut actions = finished.ended("ship");
    let mut dispatched = Vec::new();
    for (outcome, summary) in [("sent", "Delivered"), ("sent", "Delivered"), ("released", "Verified")] {
        let command = actions.into_iter().find_map(exec).unwrap();
        let invocation = command.resolve(directory.path());
        dispatched.push(invocation.display_command());
        finished.program_dispatched(&command.path, &invocation);
        let report = json!({ "outcome": outcome, "summary": summary }).to_string();
        actions = finished.exited(&command.path, Some(0), &report);
    }
    let mut revised = finished.loaded.clone();
    revised.graphs.get_mut(&revised.root).unwrap().nodes.retain(|node| node.id != "verify");
    finished.reconfigure(revised).unwrap();
    runs.save(&root, &finished).unwrap();
    boards.index_run(&root, &finished.id, "Shipping", finished.status.as_str()).unwrap();
    runs.save_layout(&root, &finished.id, r#"{"ship":"not a position"}"#).unwrap();

    let snapshot = |app: &Application, id: &str| serde_json::to_value(app.session_jam_snapshot(id).unwrap()).unwrap();
    let expected = snapshot(&app, "lead");
    let revision = expected["revision"].as_str().unwrap();
    assert!(revision.starts_with("lead:"));
    assert_eq!(revision.split(':').count(), 3);
    assert!(app.session_jam_snapshot_since("member", Some(revision), None).unwrap().is_none());
    assert!(app.session_jam_snapshot_since("member", Some(""), None).unwrap().is_some());
    assert_eq!(expected["root"], "lead");
    assert_eq!(expected["channels"], json!([
        { "name": "#main", "private": false },
        { "name": "#private", "private": true, "memberIds": ["lead", "member"] },
    ]));
    let worker = expected["members"].as_array().unwrap().iter().find(|m| m["id"] == "member").unwrap();
    assert_eq!(worker["label"], "worker");
    assert_eq!(worker["status"], "Reviewing the draft");
    assert_eq!(worker["state"], "working");
    assert!(worker["updated"].as_i64().unwrap() > 0);

    let posts = expected["posts"].as_array().unwrap();
    let [latest, first] = posts.as_slice() else { panic!("expected both board channels' posts") };
    assert_eq!(first["id"], private);
    assert_eq!(first["channel"], "#private");
    assert_eq!(first["author"], "worker");
    assert_eq!(first["body"], "Private body @user");
    assert_eq!(first["unread"], false);
    assert_eq!(first["mentioned"], true);
    assert_eq!(first["mentionCount"], 0);
    assert_eq!(first["replies"][0]["id"], private_reply);
    assert_eq!(first["replies"][0]["body"], "Private reply");
    assert_eq!(latest["id"], public);
    assert_eq!(latest["title"], "Public post");
    assert!(latest["created"].as_i64().unwrap() > 0);
    assert_eq!(latest["unread"], true);
    assert_eq!(latest["unreadCount"], 2);
    assert_eq!(latest["mentionCount"], 1);
    assert_eq!(latest["replies"][0]["id"], own_reply);
    assert_eq!(latest["replies"][0]["author"], USER);
    assert_eq!(latest["replies"][1]["id"], public_reply);
    assert_eq!(latest["replies"][1]["author"], "worker");
    assert!(latest["replies"][1]["created"].as_i64().unwrap() > 0);
    assert_eq!(latest["replies"][2]["id"], followup);

    let [finished_summary, run] = expected["runs"].as_array().unwrap().as_slice() else { panic!("expected both saved runs") };
    assert_eq!(finished_summary, &json!({
        "id": "finished-run", "title": "Shipping", "state": "finished", "outcome": "released",
        "openIncidents": 0, "detailed": false,
    }));
    let requested = serde_json::to_value(app.session_jam_snapshot_since("lead", None, Some("finished-run")).unwrap().unwrap()).unwrap();
    let finished = &requested["runs"][0];
    assert_eq!(finished["id"], "finished-run");
    assert_eq!(finished["detailed"], true);
    assert_eq!(&requested["runs"][1], run);
    assert_eq!(finished["positions"], json!({}));
    let finished_nodes = finished["nodes"].as_array().unwrap();
    let finished_node = |id: &str| finished_nodes.iter().find(|node| node["id"] == id).unwrap();
    assert_eq!(finished_node("ship"), &json!({
        "id": "ship", "label": "ship", "state": "done", "detail": "released — Draft shipped",
        "definition": { "kind": "agent", "agent": null, "harness": null, "prompt": "Ship the draft", "description": null },
        "runtime": null,
    }));
    let notify_definition = json!({
        "kind": "program", "argv": ["printf", "%s", "{{item}}"], "shell": null, "description": "Notify release recipients",
    });
    assert_eq!(finished_node("notify")["definition"], notify_definition);
    assert_eq!(finished_node("notify")["detail"], "2/2 done");
    assert!(finished_node("notify")["runtime"].is_null());
    for (id, command) in ["notify[0]", "notify[1]"].into_iter().zip(&dispatched) {
        let row = finished_node(id);
        assert_eq!(row["state"], "done");
        assert_eq!(row["detail"], "sent (exit 0) — Delivered");
        assert_eq!(row["definition"], notify_definition);
        assert_eq!(row["runtime"], json!({
            "kind": "program", "argv": null, "shell": null, "command": command, "commandState": "dispatched",
        }));
    }
    assert_eq!(finished_node("verify"), &json!({
        "id": "verify", "label": "verify", "state": "done", "detail": "released (exit 0) — Verified",
        "definition": null,
        "runtime": { "kind": "program", "argv": null, "shell": null, "command": dispatched[2], "commandState": "dispatched" },
    }));
    assert!(finished["activity"].as_array().unwrap().contains(&json!({"at": 3000, "text": "Run finished"})));
    assert_eq!(run["id"], "release-run");
    assert_eq!(run["title"], "Release review");
    assert_eq!(run["state"], "running");
    assert_eq!(run["detailed"], true);
    assert!(run["outcome"].is_null());
    assert_eq!(run["activity"][0], json!({"at": 1234, "text": "Run started"}));
    assert_eq!(run["positions"], json!({"review": [17.5, -25.0], "checks/report": [100.0, 200.0]}));
    let nodes = run["nodes"].as_array().unwrap();
    let node = |id: &str| nodes.iter().find(|node| node["id"] == id).unwrap();
    assert_eq!(node("review")["state"], "running");
    assert_eq!(node("review")["detail"], "Reviewing the draft");
    assert_eq!(node("review")["definition"], json!({
        "kind": "agent", "agent": "reviewer", "harness": null, "prompt": "Review the draft",
        "description": "Check the draft before publishing",
    }));
    assert_eq!(node("review")["runtime"], json!({
        "kind": "agent", "agent": "reviewer", "harness": "omp", "prompt": "Review the draft",
    }));
    assert_eq!(node("publish")["state"], "waiting");
    assert_eq!(node("publish")["detail"], "");
    assert_eq!(node("publish")["definition"], json!({
        "kind": "agent", "agent": null, "harness": "omp", "prompt": "Publish the draft", "description": null,
    }));
    assert!(node("publish")["runtime"].is_null());
    assert_eq!(node("checks")["definition"], json!({
        "kind": "graph", "graph": "checks", "description": "Run an inspection on request",
    }));
    assert_eq!(node("checks/report")["state"], "waiting");
    assert_eq!(node("checks/report")["detail"], "");
    assert_eq!(node("checks/report")["definition"], json!({
        "kind": "agent", "agent": null, "harness": null, "prompt": "Report your findings",
        "description": "Record the inspection result",
    }));
    assert_eq!(node("baseline/inspect")["runtime"], json!({
        "kind": "agent", "agent": null, "harness": "omp", "prompt": "Inspect the draft",
    }));
    assert_eq!(node("scan")["state"], "held");
    assert_eq!(node("scan")["detail"], "approval needed");
    assert_eq!(node("scan")["definition"], json!({
        "kind": "program", "argv": ["printf", "%s", "{{args.release}}"], "shell": null, "description": "Scan the release",
    }));
    assert_eq!(node("scan")["runtime"], json!({
        "kind": "program", "argv": ["printf", "%s", "nightly preview"], "shell": null,
        "command": pending_scan.display_command(), "commandState": "pending",
    }));
    assert_eq!(node("announce")["definition"], json!({
        "kind": "program", "argv": null, "shell": "printf '%s' \"$JAM_RUN\"", "description": null,
    }));
    let edges = run["edges"].as_array().unwrap();
    assert!(edges.contains(&json!({"from": "review", "to": "publish", "label": "after"})));
    assert!(edges.contains(&json!({"from": "review", "to": "collect", "label": "for each"})));
    assert!(edges.contains(&json!({"from": "review", "to": "checks", "label": "check", "maxVisits": 2})));
    assert!(edges.contains(&json!({"from": "checks/inspect", "to": "checks/report", "label": "ready"})));
    boards.mark_read(&root, USER, std::slice::from_ref(&followup)).unwrap();
    let updated = serde_json::to_value(app.session_jam_snapshot_since("lead", Some(revision), None).unwrap().unwrap()).unwrap();
    assert_ne!(updated["revision"], revision);
    assert_eq!(updated["posts"][0]["unreadCount"], 1);

    let read_revision = updated["revision"].as_str().unwrap();
    assert!(boards.set_presence(&root, "member", AutoState::Waiting));
    let mut updated = serde_json::to_value(app.session_jam_snapshot_since("lead", Some(read_revision), None).unwrap().unwrap()).unwrap();
    assert_ne!(updated["revision"], read_revision);
    assert_eq!(updated["revision"].as_str().unwrap().rsplit_once(':').unwrap().1, read_revision.rsplit_once(':').unwrap().1);
    assert_eq!(updated["runs"], expected["runs"]);
    let worker = updated["members"].as_array().unwrap().iter().find(|m| m["id"] == "member").unwrap();
    assert_eq!(worker["state"], AutoState::Waiting.as_str());
    assert!(app.session_jam_snapshot_since("lead", updated["revision"].as_str(), None).unwrap().is_none());

    boards.status(&root, "member", "Rechecking the draft").unwrap();
    updated = serde_json::to_value(app.session_jam_snapshot_since("lead", updated["revision"].as_str(), None).unwrap().unwrap()).unwrap();
    let review = updated["runs"][1]["nodes"].as_array().unwrap().iter().find(|node| node["id"] == "review").unwrap();
    assert_eq!(review["detail"], "Rechecking the draft");
    runs.save_layout(&root, "release-run", r#"{"review":[4,5]}"#).unwrap();
    updated = serde_json::to_value(app.session_jam_snapshot_since("lead", updated["revision"].as_str(), None).unwrap().unwrap()).unwrap();
    assert_eq!(updated["runs"][1]["positions"], json!({"review": [4.0, 5.0]}));
    app.shutdown().await.unwrap();
    drop(boards);
    drop(app);

    let history = Application::open_local(directory.path().into(), NodeKey([1; 32]), "test-node".into()).unwrap();
    let worker = updated["members"].as_array_mut().unwrap().iter_mut().find(|m| m["id"] == "member").unwrap();
    worker["state"] = json!("idle");
    let reopened = snapshot(&history, "member");
    assert_ne!(reopened["revision"], updated["revision"]);
    updated["revision"] = reopened["revision"].clone();
    assert_eq!(reopened, updated);
    assert_eq!(snapshot(&history, "lead"), updated);
    assert!(history.session_jam_snapshot_since("lead", updated["revision"].as_str(), None).unwrap().is_none());
    let empty = json!({ "root": null, "revision": "", "channels": [], "members": [], "posts": [], "runs": [] });
    assert_eq!(snapshot(&history, "unrelated"), empty);
    assert!(history.session_jam_snapshot_since("unrelated", Some(""), None).unwrap().is_none());
    assert_eq!(snapshot(&history, "unknown"), empty);
}

#[tokio::test]
async fn jam_snapshot_updates_after_run_only_save_and_defaults_to_the_newest_without_a_live_run() {
    use omgui_jam::{USER, graph::{Roots, load_source}, run::{Control, Run, RunStore}};

    let directory = tempfile::tempdir().unwrap();
    let app = application(directory.path());
    start(&app, directory.path(), "lead").await;
    let root = app.open_jam("lead").unwrap();
    let boards = app.orchestration_boards().unwrap();
    let runs = RunStore::open(app.data_dir().join("jam-runs")).unwrap();
    let loaded = load_source("[[node]]\nid='work'\nprompt='Do the work'\noutcomes=['ok']", &Roots::default(), Default::default()).unwrap();
    let mut older = Run::new("older", loaded.clone(), 1);
    older.start();
    let mut newest = Run::new("newest", loaded, 1);
    newest.control(Control::Cancel, USER);
    for run in [&older, &newest] {
        runs.save(&root, run).unwrap();
        boards.index_run(&root, &run.id, "Work", run.status.as_str()).unwrap();
    }

    let snapshot = |known: Option<&str>, detail: Option<&str>| {
        app.session_jam_snapshot_since("lead", known, detail).unwrap().map(|value| serde_json::to_value(value).unwrap())
    };
    let initial = snapshot(None, None).unwrap();
    assert_eq!(initial["runs"][0]["id"], "newest");
    assert_eq!(initial["runs"][0]["detailed"], false);
    assert_eq!(initial["runs"][1]["id"], "older");
    assert_eq!(initial["runs"][1]["detailed"], true);
    let revision = initial["revision"].as_str().unwrap();
    assert!(snapshot(Some(revision), None).is_none());

    assert!(older.set_waiting("work", Some("host capacity")));
    assert!(runs.save(&root, &older).unwrap());
    let updated = snapshot(Some(revision), None).unwrap();
    let board_prefix = revision.rsplit_once(':').unwrap().0;
    assert_eq!(updated["revision"], format!("{board_prefix}:{}", runs.revision(&root)));
    assert_eq!(updated["runs"][1]["nodes"][0]["detail"], "Waiting for host capacity");
    assert!(snapshot(updated["revision"].as_str(), None).is_none());

    older.started("work", "worker", None, None);
    older.done("work", "ok", "Work completed", Vec::new()).unwrap();
    older.ended("work");
    runs.save(&root, &older).unwrap();
    boards.index_run(&root, &older.id, "Work", older.status.as_str()).unwrap();
    let default = snapshot(updated["revision"].as_str(), None).unwrap();
    assert_eq!(default["runs"][0]["id"], "newest");
    assert_eq!(default["runs"][0]["detailed"], true);
    assert_eq!(default["runs"][1], json!({
        "id": "older", "title": "Work", "state": "finished", "outcome": "ok",
        "openIncidents": 0, "detailed": false,
    }));

    let requested = snapshot(None, Some("older")).unwrap();
    assert_eq!(requested["runs"][0], default["runs"][0]);
    assert_eq!(requested["runs"][1]["id"], "older");
    assert_eq!(requested["runs"][1]["detailed"], true);
    assert_eq!(requested["runs"][1]["nodes"][0]["detail"], "ok — Work completed");
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn jam_persists_reviewed_program_output_and_cancels_a_live_program() {
    use omgui_jam::run::{Control, NodeState, RunStatus};

    let directory = tempfile::tempdir().unwrap();
    let app = application(directory.path());
    start(&app, directory.path(), "lead").await;
    let root = app.open_jam("lead").unwrap();
    let source = r#"
[[node]]
id = 'check'
run = '''printf '%s\n' '{"outcome":"pass","summary":"checked"}' '''
outcomes = ['pass', 'fail']

[[node]]
id = 'next'
run = '''echo "$$" > running.pid; exec sleep 30'''
outcomes = ['pass']

[[edge]]
from = 'check'
on = 'pass'
to = 'next'
"#;
    let id = app.apply_jam_graph(&root, None, source, false, Some(&[])).unwrap();
    let review = |path: &str| app.jam_run(&root, &id).unwrap().nodes.into_iter()
        .find(|node| node.path == path && node.state == NodeState::Held)
        .and_then(|node| node.pending?.reviewed_key().map(str::to_owned));
    let check = until(|| review("check")).await;
    app.approve_jam_program(&root, &id, "check", true, Some("outdated review"));
    assert_eq!(review("check").as_deref(), Some(check.as_str()));
    app.approve_jam_program(&root, &id, "check", true, Some(&check));
    let next = until(|| review("next")).await;
    let result = app.jam_run(&root, &id).unwrap();
    assert_eq!(result.nodes[0].outcome.as_deref(), Some("pass"));
    assert_eq!(result.nodes[0].summary.as_deref(), Some("checked"));
    app.approve_jam_program(&root, &id, "next", true, Some(&next));
    let pid = until(|| std::fs::read_to_string(directory.path().join("running.pid")).ok().filter(|text| text.ends_with('\n'))).await;
    app.control_jam(&root, &id, Control::Cancel);
    assert_eq!(app.jam_run(&root, &id).unwrap().status, RunStatus::Cancelled);
    until(|| {
        let output = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().unwrap();
        (!output.status.success() || String::from_utf8_lossy(&output.stdout).trim_start().starts_with('Z')).then_some(())
    }).await;
    app.shutdown().await.unwrap();
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
#[tokio::test]
async fn native_jam_cancellation_revokes_board_mutations_before_the_worker_acknowledges_start() {
    use omgui_harness_omp::{OmpAdapter, OmpAdapterConfig, OMP_APPROVAL_MODES};
    use omgui_harness::testing::FakeProcess;
    use omgui_jam::run::{Control, NodeState, RunStatus};

    let directory = tempfile::tempdir().unwrap();
    let d = directory.path();
    let omp = FakeProcess::install(d, r#"> {"type":"ready"}
jam > {"type":"ready","protocolVersion":1,"supportsJamWorkers":true,"jamWorkerAccess":["read-only"]}
< set_event_filter filter
> {"type":"response","id":"{{filter}}","command":"set_event_filter","success":true,"data":{}}
< set_subagent_subscription sub
> {"type":"response","id":"{{sub}}","command":"set_subagent_subscription","success":true,"data":{}}
< set_ask_dialog ask
> {"type":"response","id":"{{ask}}","command":"set_ask_dialog","success":true,"data":{}}
< set_host_tools tools
> {"type":"response","id":"{{tools}}","command":"set_host_tools","success":true,"data":{}}
< get_state state
> {"type":"response","id":"{{state}}","command":"get_state","success":true,"data":{"sessionId":"owner"}}
< live_stop voice
> {"type":"response","id":"{{voice}}","command":"live_stop","success":false,"error":"Unknown command"}
jam < start_jam_worker start
jam > {"type":"host_tool_call","id":"allowed","jamAttemptId":"{{start_attempt}}","toolName":"board_post","arguments":{"title":"Before cancelling","content":"Active worker"}}
jam < allowed
await-file cancelled
jam > {"type":"host_tool_call","id":"denied","jamAttemptId":"{{start_attempt}}","toolName":"board_post","arguments":{"title":"After cancelling","content":"Stale worker"}}
jam < denied
jam > {"type":"response","id":"{{start}}","command":"start_jam_worker","success":true,"data":{"workerId":"test-worker","state":"running"}}
jam < cancel_jam_worker cancel
jam > {"type":"response","id":"{{cancel}}","command":"cancel_jam_worker","success":true,"data":{"workerId":"test-worker","state":"cancelled"}}
await-file exit-owner
exit 1
"#).unwrap();
    std::fs::write(d.join("version"), "omp/19.4.4\n").unwrap();
    let app = application(d);
    let config = OmpAdapterConfig { executable: omp.executable().to_owned(), ..OmpAdapterConfig::new("test-node", d.join("omp")) };
    app.register_adapter(Arc::new(OmpAdapter::new(config)), OMP_APPROVAL_MODES);
    tokio::time::timeout(Duration::from_secs(6), app.start("omp", SessionConfig {
        session_id: "lead".into(), cwd: d.to_owned(), approval_mode: Some("yolo".into()), ..Default::default()
    })).await.unwrap_or_else(|_| {
        let frames = omp.received();
        panic!("fake OMP lead did not start after {:?}", frames.iter().map(|frame| frame["type"].as_str()).collect::<Vec<_>>());
    }).unwrap();
    let root = app.open_jam("lead").unwrap();
    let graph = r#"
[[node]]
id = 'report'
execution = 'native'
prompt = 'Report to the board'
outcomes = ['ok']
"#;
    let run = app.apply_jam_graph(&root, None, graph, false, Some(&[])).unwrap();
    let response = |id: &str| omp.received_on_jam_lane().into_iter()
        .find(|frame| frame["type"] == "host_tool_result" && frame["id"] == id);
    let allowed = until(|| response("allowed")).await;
    assert_ne!(allowed["isError"], true, "{allowed}");

    app.control_jam(&root, &run, Control::Cancel);
    let record = app.jam_run(&root, &run).unwrap();
    assert_eq!(record.status, RunStatus::Cancelled);
    assert_eq!(record.nodes[0].state, NodeState::Cancelled);
    std::fs::write(d.join("cancelled"), b"").unwrap();
    let denied = until(|| response("denied")).await;
    assert_eq!(denied["isError"], true, "{denied}");
    let cancel = until(|| omp.received_on_jam_lane().into_iter().find(|frame| frame["type"] == "cancel_jam_worker")).await;
    assert_eq!(cancel["attemptId"], omp.received_on_jam_lane()[0]["attemptId"]);

    let board = app.orchestration_boards().unwrap().load(&root).unwrap();
    let post = board.posts.iter().find(|post| post.title == "Before cancelling").unwrap();
    assert_ne!(post.author, root);
    assert!(!board.posts.iter().any(|post| post.title == "After cancelling"));
    let mut events = app.subscribe();
    std::fs::write(d.join("exit-owner"), b"").unwrap();
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if matches!(events.recv().await.unwrap(), omgui_harness_api::workspace::AppEvent::Closed { session } if session == root) { break; }
        }
    }).await.expect("process exit was observed");
    assert!(app.binding(&root).is_none());
    assert!(app.snapshot(&root).is_ok());
    tokio::time::timeout(Duration::from_secs(4), app.shutdown()).await.expect("stop the fake OMP lead").unwrap();
}
