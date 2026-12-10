use std::{path::Path, sync::Arc, time::Duration};

use omgui_app::{Application, delegation::{Delegate, Operation, Reply, task_job, terminal}};
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_base::tools::{CallCtx, call};
use omgui_contracts_harness::{Answer, Capabilities, LaunchReviewFile, SessionConfig};
use omgui_core::{CallStatus, DecisionKind, Dom, Draft, ElementKind, PatchSink, TurnStatus, Value, answer, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_mcp::{Manager, Options, ServerSpec, Status, allow_all, to_output};
use omgui_session::library::Library;
use omgui_util::error::{Errc, Result, fail};
use serde_json::json;

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

fn application(directory: &Path) -> Application {
    let store = Store::new(directory.join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
    let app = Application::new(library, directory.to_owned(), "test-node".into());
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    app.register_adapter(Arc::new(parent), &["always-ask"]);
    app
}

async fn start(app: &Application, cwd: &Path, id: &str) {
    app.start("omp", SessionConfig { session_id: id.into(), cwd: cwd.into(), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
}

async fn until<T>(mut condition: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Some(value) = condition() { return value; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("the orchestrated action settles")
}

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
    let question = child_dom.iter().find(|node| node.str_attr(attr::KIND) == Some(DecisionKind::Question.as_str())).unwrap();
    assert_eq!(question.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), ["Blue"]);
    assert_eq!(child_dom.root().unwrap().str_attr(attr::PARENT_SESSION), Some("parent"));
    app.shutdown().await.unwrap();
}

fn running_call(app: &Application, session: &str, tool: &str, args: &serde_json::Value) -> omgui_core::NodeId {
    let writer = app.library().live(session).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, tool), (attr::STATUS, CallStatus::Running.as_str())], "")).unwrap().node;
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
    call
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
    assert!(tools("omp").iter().any(|tool| tool.name == "delegate"));
    assert!(tools("claude").iter().any(|tool| tool.name == "subagent"));
    let args = json!({"task":"Review this", "mode":"wait", "request_id":"review"});
    let run = |server, tool, args: serde_json::Value| manager.call_tool(server, tool, args.as_object().cloned(), &allow_all);
    let error = run("omp", "subagent", args.clone()).await.unwrap_err();
    assert!(error.msg.contains("unknown tool: subagent"), "{error}");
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
    use omgui_harness::{omp::{OmpAdapter, OmpAdapterConfig}, registry::OMP_APPROVAL_MODES, testing::FakeProcess};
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
    tokio::time::timeout(Duration::from_secs(4), app.shutdown()).await.expect("stop the fake OMP lead").unwrap();
}
