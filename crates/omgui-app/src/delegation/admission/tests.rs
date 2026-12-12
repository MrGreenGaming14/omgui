use std::{path::Path, sync::Arc, time::Duration};

use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_base::{delegation::AccessLevel, tools::{self, CallCtx}};
use omgui_contracts_harness::{Answer, Capabilities, LaunchReviewFile, Prompt, SessionConfig};
use omgui_core::{CallStatus, DecisionStatus, Dom, Draft, ElementKind, NodeId, PatchSink, TurnStatus, Value, answer, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_session::library::Library;
use omgui_util::error::{Errc, Result, fail};
use serde_json::{Value as Json, json};

use super::*;

struct Local;
impl Authorize for Local {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

fn test_app(cwd: &Path) -> Application {
    let store = Store::new(cwd.join("sessions"), JournalOptions::default()).unwrap();
    let app = Application::new(Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(Local))), cwd.to_owned(), "test-node".into());
    task_sample(&app, None, false);
    app
}

async fn application(cwd: &Path, review: bool) -> (Application, ScriptedAdapter) {
    let app = test_app(cwd);
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    app.register_adapter(Arc::new(parent), &["always-ask"]);
    let child = ScriptedAdapter::new("claude").with_delegation_access(&[AccessLevel::ReadOnly]);
    let child = if review { child.with_launch_review(vec![LaunchReviewFile {
        level: 0, path: "startup.md".into(), content: "Review me".into(),
    }]) } else { child };
    app.register_adapter(Arc::new(child.clone()), &[]);
    app.start("omp", SessionConfig { session_id: "parent".into(), cwd: cwd.into(), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
    (app, child)
}

fn sample(app: &Application, state: PressureState, seq: u64, enforce: bool, wake: bool) {
    app.with_orchestration(|runtime| {
        let reading = runtime.state.admission.reading.get_or_insert_with(pressure_status);
        reading.available = true;
        reading.state = state;
        reading.enforce = enforce;
        reading.sample_seq = seq;
        if wake {
            let effects = drive(runtime);
            runtime.launch(effects);
        }
    });
}

fn task_sample(app: &Application, reading: Option<TaskBudget>, wake: bool) {
    app.with_orchestration(|runtime| {
        runtime.state.admission.task_reading = Some(reading);
        if wake {
            let effects = drive(runtime);
            runtime.launch(effects);
        }
    });
}

fn delegate_call(app: &Application, request: &str, harness: &str) -> (NodeId, Json) {
    let writer = app.library().live("parent").unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.with_dom(|dom| super::super::sessions::turns(dom).last().map(|turn| turn.id)).unwrap_or_else(|| {
        writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node
    });
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, Value::from("mcp__loa__delegate")), (attr::STATUS, CallStatus::Running.into())], "")).unwrap().node;
    let args = json!({"task": request, "request_id": request, "harness": harness, "access": "read-only", "mode": "async"});
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
    (call, args)
}

async fn tool(app: &Application, name: &str, args: Json) -> Json {
    let output = tools::call(&app.interop_tools(), CallCtx { session_id: "parent".into(), ..Default::default() }, name, args).await.unwrap();
    assert!(!output.is_error, "{name}: {}", output.joined_text());
    serde_json::from_str(&output.joined_text()).unwrap()
}

async fn until<T>(mut predicate: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(value) = predicate() { return value; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("launch boundary did not settle")
}

#[tokio::test]
async fn session_wait_ignores_sibling_text_but_observes_a_turn_waiting_under_a_root_question() {
    use super::super::{Operation, Reply, session_tools};
    use omgui_core::{DecisionKind, Role};
    let dir = tempfile::tempdir().unwrap();
    let (app, child) = application(dir.path(), false).await;
    app.register_adapter(Arc::new(child.holding()), &[]);
    let launch = async |name: &str| {
        let (_, args) = delegate_call(&app, name, "claude");
        let (id, _, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
        let writer = until(|| app.library().live(&id)).await.writer;
        let turn = until(|| writer.with_dom(|dom| dom.iter().find(|n| n.is_open_turn()).map(|n| n.id))).await;
        app.observe_orchestration(&id);
        (id, writer, turn)
    };
    let (a, first, turn_a) = launch("first").await;
    let (b, second, turn_b) = launch("second").await;
    let msg = first.commit(Draft::insert(turn_a, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "")).unwrap().node;
    let wait = async || {
        let op = Operation::Session(session_tools::Operation::Wait(vec![b.clone()]));
        let Some(Reply::Session(Ok(session_tools::Answer::Wait(states, Some(events))))) = app.interop("parent", op).await else { panic!() };
        (states[0]["status"].clone(), events)
    };
    for with_questions in [false, true] {
        if with_questions {
            for (id, writer) in [(&a, &first), (&b, &second)] {
                let root = writer.with_dom(|dom| dom.root().unwrap().id);
                let attrs = [(attr::KIND, Value::from(DecisionKind::Question)), (attr::STATUS, DecisionStatus::Waiting.into())];
                writer.commit(Draft::insert(root, ElementKind::Decision, attrs, "Root question")).unwrap();
                app.observe_orchestration(id);
            }
        }
        let (state, mut events) = wait().await;
        assert_eq!(state, "working");
        first.commit(Draft::append(msg, "more")).unwrap();
        app.observe_orchestration(&a);
        assert!(!events.receiver.has_changed().unwrap());
        if with_questions {
            second.commit(Draft::set(turn_b, attr::STATUS, TurnStatus::Waiting)).unwrap();
            // Overrun the app broadcast before the orchestration reader can run.
            let mut stalled = app.subscribe();
            for _ in 0..257 {
                app.publish(crate::AppEvent::Problem { session: a.clone(), message: "unrelated".into() });
            }
            assert!(matches!(stalled.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))));
            tokio::time::timeout(Duration::from_secs(2), events.receiver.changed()).await.unwrap().unwrap();
            let ready = tool(&app, "session_wait", json!({"ids":[b], "timeout_ms":0})).await;
            assert_eq!(ready["timed_out"], false);
            assert_eq!(ready["sessions"][0]["status"], "waiting_for_input");
        }
    }
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn discarded_branches_cannot_replace_a_live_interop_caller() {
    use omgui_contracts_harness::Feature;
    let dir = tempfile::tempdir().unwrap();
    let app = test_app(dir.path());
    let caps = Capabilities::builder().host_tools().features(&[Feature::Compaction]).build();
    let adapter = ScriptedAdapter::new("omp").capabilities(caps);
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask", "yolo"]);
    let config = |id: &str, mode: &str| SessionConfig {
        session_id: id.into(), cwd: dir.path().into(), approval_mode: Some(mode.into()), ..Default::default()
    };
    let live = app.start("omp", config("source", "always-ask")).await.unwrap();
    assert!(app.compact("source", config("unused", "yolo"), None).await.unwrap().is_none());
    let error = app.fork("source", None, config("source", "yolo")).await.err().unwrap();
    assert_eq!(error.code, Errc::AlreadyExists);
    assert!(Arc::ptr_eq(&live, &app.binding("source").unwrap()));
    app.try_orchestration(|runtime| {
        let callers = &runtime.state.interop.callers;
        assert!(!callers.contains_key("unused"));
        assert_eq!(callers["source"].approval_mode.as_deref(), Some("always-ask"));
    }).unwrap();
    app.fork("source", None, config("fork", "always-ask")).await.unwrap();
    assert!(adapter.seen().configs[1].host_tools.iter().any(|tool| tool.name == "delegate"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn translated_compaction_binds_only_the_admitted_successor() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = application(dir.path(), false).await;
    let config = |id: &str| SessionConfig { session_id: id.into(), cwd: dir.path().into(), ..Default::default() };
    let error = app.compact("parent", config("parent"), None).await.err().unwrap();
    assert_eq!(error.code, Errc::InvalidArgument);
    let summarize: omgui_contracts_base::Summarize = Arc::new(|_, _| Box::pin(async { Ok("summary".into()) }));
    let next = app.compact_prepared("parent", config("next"), None, summarize).await.unwrap().unwrap();
    assert!(app.binding("parent").is_none());
    assert!(Arc::ptr_eq(&next, &app.binding("next").unwrap()));
    let dom = app.snapshot("next").unwrap();
    assert_eq!(dom.root().unwrap().str_attr(attr::PARENT_SESSION), Some("parent"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_delegate_queue_deduplicates_cancels_and_wakes_one_per_sample() {
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path(), false).await;
    sample(&app, PressureState::Hold, 10, true, false);
    let (first_call, args) = delegate_call(&app, "first", "claude");
    let first = tool(&app, "delegate", args.clone()).await;
    assert_eq!(first["status"], "queued");
    let first_id = first["id"].as_str().unwrap();
    let writer = app.library().live("parent").unwrap().writer;
    writer.commit(Draft::set(first_call, attr::STATUS, CallStatus::Done)).unwrap();
    assert_eq!(tool(&app, "delegate", args).await, first);
    assert_eq!(tool(&app, "task_status", json!({"id": first_id})).await, first);
    assert_eq!(tool(&app, "task_wait", json!({"id": first_id, "timeout_ms": 0})).await, first);

    let (_, args) = delegate_call(&app, "cancel", "claude");
    let cancelled = tool(&app, "delegate", args).await;
    let cancelled = cancelled["id"].as_str().unwrap();
    assert_eq!(tool(&app, "task_cancel", json!({"id": cancelled})).await["status"], "cancelled");
    let (_, args) = delegate_call(&app, "last", "claude");
    let last = tool(&app, "delegate", args).await;
    let last_id = last["id"].as_str().unwrap();
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["delegates"], 2);
    let admission = app.launch_admission_status();
    assert_eq!(admission.queued.delegates, 2);
    assert!(admission.recovering);
    assert!(adapter.seen().configs.is_empty());

    // A sample changes without an app command. The scheduled wake must admit the first child.
    sample(&app, PressureState::Watch, 11, true, false);
    until(|| app.binding(first_id)).await;
    assert_eq!(tool(&app, "task_status", json!({"id": last_id})).await["status"], "queued");
    sample(&app, PressureState::Watch, 11, true, true);
    assert!(app.binding(last_id).is_none());
    sample(&app, PressureState::Watch, 12, true, true);
    until(|| app.binding(last_id)).await;
    assert_eq!(adapter.seen().configs.iter().map(|c| c.session_id.as_str()).collect::<Vec<_>>(), [first_id, last_id]);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_hold_leaves_existing_interactive_sessions_responsive() {
    let dir = tempfile::tempdir().unwrap();
    let app = test_app(dir.path());
    let harness = ScriptedAdapter::new("omp");
    app.register_adapter(Arc::new(harness.clone()), &[]);
    for id in ["chat-a", "chat-b"] {
        app.start("omp", SessionConfig {
            session_id: id.into(), cwd: dir.path().into(), ..Default::default()
        }).await.unwrap();
    }
    sample(&app, PressureState::Hold, 1, true, true);
    let first = app.send("chat-a", Prompt { text: "first chat".into(), ..Default::default() });
    let second = app.send("chat-b", Prompt { text: "second chat".into(), ..Default::default() });
    tokio::time::timeout(Duration::from_secs(3), async { tokio::try_join!(first, second) })
        .await.unwrap().unwrap();
    let mut delivered = harness.seen().prompts;
    delivered.sort_unstable();
    assert_eq!(delivered, ["first chat", "second chat"]);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_delegate_revalidates_cancelled_call_and_closed_parent() {
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path(), false).await;
    sample(&app, PressureState::Hold, 1, true, false);
    let (call, args) = delegate_call(&app, "cancelled call", "claude");
    let (_, mut updates, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
    let writer = app.library().live("parent").unwrap().writer;
    writer.commit(Draft::set(call, attr::STATUS, CallStatus::Cancelled)).unwrap();
    sample(&app, PressureState::Watch, 2, true, true);
    assert_eq!(updates.borrow_and_update()["status"], "failed");
    assert_eq!(updates.borrow_and_update()["text"], "parent_call_inactive");

    sample(&app, PressureState::Hold, 3, true, false);
    let (_, args) = delegate_call(&app, "closed parent", "claude");
    let (_, updates, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
    app.close("parent", false).await.unwrap();
    sample(&app, PressureState::Normal, 4, true, true);
    assert_eq!(updates.borrow()["status"], "cancelled");
    assert!(adapter.seen().configs.is_empty());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_review_stays_queued_after_approval_and_rechecks_policy() {
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path(), true).await;
    sample(&app, PressureState::Watch, 1, true, false);
    let (_, args) = delegate_call(&app, "review", "claude");
    let (id, updates, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
    let writer = app.library().live("parent").unwrap().writer;
    let card = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval() && node.text.contains("startup.md")).unwrap().id);
    sample(&app, PressureState::Hold, 2, true, false);
    app.answer("parent", card, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default() }).await.unwrap();
    assert_eq!(tool(&app, "task_status", json!({"id": id})).await["status"], "queued");
    assert!(adapter.seen().configs.is_empty());
    app.config().edit(|config| config.interop.enabled = false).unwrap();
    sample(&app, PressureState::Watch, 3, true, true);
    assert_eq!(updates.borrow()["text"], "target_disabled");
    assert!(adapter.seen().configs.is_empty());
    writer.with_dom(|dom| assert_eq!(dom.get(card).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str())));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_shadow_reports_without_delaying_delegate() {
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path(), false).await;
    sample(&app, PressureState::Hold, 5, false, false);
    let (_, args) = delegate_call(&app, "shadow", "claude");
    let delegated = tool(&app, "delegate", args).await;
    assert_ne!(delegated["status"], "queued");
    let id = delegated["id"].as_str().unwrap();
    until(|| app.binding(id)).await;
    let status = tool(&app, "workload_status", json!({})).await;
    assert_eq!(status["pressure"]["state"], "hold");
    assert_eq!(status["pressure"]["enforce"], false);
    assert_eq!(status["admission"]["shadow_would_defer"], 1);
    assert_eq!(status["admission"]["queued"]["delegates"], 0);
    assert_eq!(adapter.seen().configs[0].session_id, id);
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pressure_jam_programs_revalidate_permissions_and_share_the_recovery_budget() {
    use omgui_jam::run::{Control, NodeState};
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path(), false).await;
    let root = app.open_jam("parent").unwrap();
    app.set_jam_permissions(&root, "full");
    sample(&app, PressureState::Hold, 1, true, false);
    let (_, args) = delegate_call(&app, "first", "claude");
    let delegated = tool(&app, "delegate", args).await;
    let child_id = delegated["id"].as_str().unwrap();
    let source = "[[node]]\nid = 'gate'\nrun = 'touch ran'\noutcomes = ['pass', 'fail']\n";
    let id = app.apply_jam_graph(&root, None, source, false, Some(&[])).unwrap();
    let output = dir.path().join("ran");
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_programs"], 1);
    assert!(!output.exists());
    app.set_jam_permissions(&root, "ask");
    sample(&app, PressureState::Watch, 2, true, true);
    until(|| app.binding(child_id)).await;
    assert_eq!(adapter.seen().configs.len(), 1);
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_programs"], 1);
    assert!(!output.exists());
    sample(&app, PressureState::Watch, 3, true, true);
    assert_eq!(app.jam_run(&root, &id).unwrap().nodes[0].state, NodeState::Held);
    assert!(!output.exists());

    sample(&app, PressureState::Hold, 4, true, false);
    let run = app.jam_run(&root, &id).unwrap();
    let key = run.nodes[0].pending.as_ref().unwrap().reviewed_key().unwrap();
    app.approve_jam_program(&root, &id, "gate", true, Some(key));
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_programs"], 1);
    app.control_jam(&root, &id, Control::Pause);
    sample(&app, PressureState::Watch, 5, true, true);
    assert!(!output.exists());
    app.control_jam(&root, &id, Control::Cancel);
    sample(&app, PressureState::Normal, 6, true, true);
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_programs"], 0);
    assert!(!output.exists());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pressure_jam_agent_revision_cannot_launch_a_removed_node() {
    use omgui_jam::run::Control;
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = application(dir.path(), false).await;
    sample(&app, PressureState::Hold, 1, true, false);
    app.start("omp", SessionConfig { session_id: "interactive".into(), cwd: dir.path().into(), ..Default::default() }).await.unwrap();
    let root = app.open_jam("parent").unwrap();
    let source = |id| format!("[[node]]\nid = '{id}'\nprompt = 'Look around.'\noutcomes = ['ok']\n");
    let id = app.apply_jam_graph(&root, None, &source("obsolete"), false, None).unwrap();
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_agents"], 1);
    app.control_jam(&root, &id, Control::Pause);
    app.apply_jam_graph(&root, Some(&id), &source("current"), false, None).unwrap();
    sample(&app, PressureState::Watch, 2, true, true);
    assert!(app.jam_run(&root, &id).unwrap().nodes.iter().all(|node| node.session.is_none()));
    app.control_jam(&root, &id, Control::Resume);
    let session = until(|| {
        let run = app.jam_run(&root, &id).unwrap();
        assert!(run.nodes.iter().filter(|node| node.path == "obsolete").all(|node| node.session.is_none()));
        let session = run.nodes.iter().find(|node| node.path == "current")?.session.clone()?;
        app.binding(&session).map(|_| session)
    }).await;
    app.control_jam(&root, &id, Control::Cancel);
    assert_eq!(app.snapshot(&session).unwrap().root().unwrap().str_attr(attr::PARENT_SESSION), Some("parent"));
    app.shutdown().await.unwrap();
}

#[test]
fn task_budget_requires_exact_headroom_when_the_limit_can_fit_it() {
    let mut queue = Queue { task_reading: Some(None), ..Default::default() };
    assert!(queue.has_task_room(SESSION_TASKS));
    queue.task_reading = Some(Some(TaskBudget { current: 576, limit: 768 }));
    assert!(queue.has_task_room(SESSION_TASKS));
    queue.task_reading = Some(Some(TaskBudget { current: 577, limit: 768 }));
    assert!(!queue.has_task_room(SESSION_TASKS));
    assert!(queue.has_task_room(PROGRAM_TASKS));
    queue.task_reading = Some(Some(TaskBudget { current: 1, limit: 192 }));
    assert!(!queue.has_task_room(SESSION_TASKS));
}

#[tokio::test]
async fn task_budget_defers_auto_session_fallback_and_persists_waiting_until_launch() {
    use omgui_jam::run::ExecutionBinding;
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = application(dir.path(), false).await;
    sample(&app, PressureState::Hold, 1, false, false);
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), false);
    let root = app.open_jam("parent").unwrap();
    let source = "[[node]]\nid = 'worker'\nexecution = 'auto'\nprompt = 'Look around.'\noutcomes = ['ok']\n";
    let id = app.apply_jam_graph(&root, None, source, false, None).unwrap();
    let run = until(|| {
        let run = app.jam_run(&root, &id).unwrap();
        (run.nodes[0].waiting.as_deref() == Some("host capacity")).then_some(run)
    }).await;
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_agents"], 1);
    assert!(run.nodes[0].session.is_none());
    assert!(matches!(&run.nodes[0].execution, Some(ExecutionBinding::Session { fallback_reason: Some(_) })));
    let revision = app.orchestration_services().unwrap().run_store.revision(&root);
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), true);
    assert_eq!(app.orchestration_services().unwrap().run_store.revision(&root), revision);

    task_sample(&app, Some(TaskBudget { current: 100, limit: 768 }), true);
    until(|| {
        let run = app.jam_run(&root, &id).unwrap();
        assert!(run.nodes[0].waiting.is_none());
        app.binding(run.nodes[0].session.as_deref()?)
    }).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn task_budget_leaves_a_session_reservation_that_cannot_fit_to_the_kernel() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = application(dir.path(), false).await;
    sample(&app, PressureState::Normal, 1, false, false);
    task_sample(&app, Some(TaskBudget { current: 0, limit: 100 }), false);
    let root = app.open_jam("parent").unwrap();
    let source = "[[node]]\nid = 'worker'\nexecution = 'session'\nprompt = 'Look around.'\noutcomes = ['ok']\n";
    let id = app.apply_jam_graph(&root, None, source, false, None).unwrap();
    until(|| {
        let run = app.jam_run(&root, &id).unwrap();
        app.binding(run.nodes[0].session.as_deref()?)
    }).await;
    assert!(app.jam_run(&root, &id).unwrap().nodes[0].waiting.is_none());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn task_budget_reports_host_capacity_while_a_delegate_is_queued() {
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path(), false).await;
    sample(&app, PressureState::Normal, 1, false, false);
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), false);
    let (_, args) = delegate_call(&app, "capacity", "claude");
    let queued = tool(&app, "delegate", args.clone()).await;
    let id = queued["id"].as_str().unwrap();
    assert_eq!(queued["status"], "queued");
    assert_eq!(queued["reason"], "host_capacity");
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), true);
    assert_eq!(tool(&app, "delegate", args).await, queued);
    assert_eq!(tool(&app, "task_status", json!({"id": id})).await, queued);
    assert!(adapter.seen().configs.is_empty());

    task_sample(&app, Some(TaskBudget { current: 100, limit: 768 }), true);
    until(|| app.binding(id)).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn task_budget_defers_a_reviewed_launch_after_approval() {
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path(), true).await;
    sample(&app, PressureState::Normal, 1, false, false);
    let (_, args) = delegate_call(&app, "review capacity", "claude");
    let (id, mut updates, _) = app.delegate("parent", serde_json::from_value(args).unwrap()).await.unwrap();
    let writer = app.library().live("parent").unwrap().writer;
    let card = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval() && node.text.contains("startup.md")).unwrap().id);
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), false);
    app.answer("parent", card, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default() }).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), updates.wait_for(|status| status["reason"] == "host_capacity")).await.unwrap().unwrap();
    assert!(adapter.seen().configs.is_empty());

    task_sample(&app, Some(TaskBudget { current: 100, limit: 768 }), true);
    until(|| app.binding(&id)).await;
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn task_budget_defers_programs_until_their_smaller_reservation_fits() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = application(dir.path(), false).await;
    sample(&app, PressureState::Normal, 1, false, false);
    let root = app.open_jam("parent").unwrap();
    app.set_jam_permissions(&root, "full");
    let source = r#"
[[node]]
id = 'seed'
run = 'cat input'
outcomes = ['pass']
[[node]]
id = 'gate'
after = ['seed']
run = 'echo "$JAM_NODE:$JAM_OUT_SEED_SUMMARY" >> ran'
outcomes = ['pass', 'fail']
"#;
    let summary = "a".repeat(2048);
    std::fs::write(dir.path().join("input"), &summary).unwrap();
    let id = app.apply_jam_graph(&root, None, source, false, Some(&[])).unwrap();
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), false);
    let output = dir.path().join("ran");
    until(|| app.jam_run(&root, &id).unwrap().nodes.get(1).and_then(|node| node.waiting.clone())).await;
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_programs"], 1);
    assert_eq!(app.jam_run(&root, &id).unwrap().nodes[1].waiting.as_deref(), Some("host capacity"));
    assert!(!output.exists());
    let edited = source.replace(r#"echo "$JAM_NODE:$JAM_OUT_SEED_SUMMARY" >> ran"#, "touch replacement");
    app.apply_jam_graph(&root, Some(&id), &edited, false, Some(&[])).unwrap();
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_programs"], 1);

    task_sample(&app, Some(TaskBudget { current: 688, limit: 768 }), true);
    until(|| (app.jam_run(&root, &id).unwrap().nodes[1].state == omgui_jam::run::NodeState::Done).then_some(())).await;
    assert_eq!(std::fs::read_to_string(output).unwrap(), format!("gate:{summary}\n"));
    assert!(!dir.path().join("replacement").exists());
    assert!(app.jam_run(&root, &id).unwrap().nodes[1].waiting.is_none());
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn deferred_program_that_cannot_start_holds_its_run() {
    check_deferred_fault(false, "missing-jam-program").await;
    check_deferred_fault(true, "no working directory").await;
}

#[cfg(unix)]
async fn check_deferred_fault(missing_directory: bool, detail: &str) {
    use omgui_jam::run::{FaultKind, NodeState, RunStatus};

    let dir = tempfile::tempdir().unwrap();
    let (app, _) = application(dir.path(), false).await;
    sample(&app, PressureState::Normal, 1, false, false);
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), false);
    let root = app.open_jam("parent").unwrap();
    app.set_jam_permissions(&root, "full");
    let source = "[[node]]\nid = 'gate'\nrun = ['./missing-jam-program']\noutcomes = ['pass']\n";
    let id = app.apply_jam_graph(&root, None, source, false, Some(&[])).unwrap();
    let queued = app.jam_run(&root, &id).unwrap();
    assert_eq!(queued.nodes[0].waiting.as_deref(), Some("host capacity"));
    assert!(queued.incidents.is_empty());
    if missing_directory {
        let writer = app.library().live("parent").unwrap().writer;
        let session = writer.with_dom(|dom| dom.root().unwrap().id);
        writer.commit(Draft::set(session, attr::CWD, "")).unwrap();
    }

    task_sample(&app, Some(TaskBudget { current: 688, limit: 768 }), true);
    let run = until(|| {
        let run = app.jam_run(&root, &id).unwrap();
        (!run.incidents.is_empty()).then_some(run)
    }).await;
    assert_eq!(run.status, RunStatus::Running);
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert!(run.nodes[0].waiting.is_none());
    assert_eq!(run.incidents[0].kind, FaultKind::ProgramDidNotStart);
    assert!(run.incidents[0].detail.contains(detail));
    assert!(run.incidents[0].resolution.is_none());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn task_budget_does_not_gate_native_workers() {
    use omgui_contracts_harness::{Adapter, Availability, HarnessSession, NativeWorkerConfig, NativeWorkerState, NativeWorkerStatus, Prompt, SessionState};
    use omgui_jam::run::{Control, ExecutionBinding};

    struct NativeAdapter(ScriptedAdapter);
    struct NativeOwner(Box<dyn HarnessSession>);

    #[async_trait::async_trait]
    impl Adapter for NativeAdapter {
        fn harness(&self) -> &'static str { self.0.harness() }
        fn capabilities(&self) -> Capabilities { Adapter::capabilities(&self.0) }
        fn delegation_access(&self) -> &'static [AccessLevel] { self.0.delegation_access() }
        async fn availability(&self) -> Availability { self.0.availability().await }
        async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            Ok(Box::new(NativeOwner(self.0.start(config, sink).await?)))
        }
        async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            Ok(Box::new(NativeOwner(self.0.resume(config, dom, sink).await?)))
        }
    }

    #[async_trait::async_trait]
    impl HarnessSession for NativeOwner {
        fn harness(&self) -> &'static str { self.0.harness() }
        fn state(&self) -> SessionState { self.0.state() }
        fn delegation_approval_mode(&self) -> Option<String> { self.0.delegation_approval_mode() }
        async fn send(&self, prompt: Prompt) -> Result<()> { self.0.send(prompt).await }
        async fn interrupt(&self) -> Result<()> { self.0.interrupt().await }
        async fn answer(&self, id: NodeId, answer: Answer) -> Result<()> { self.0.answer(id, answer).await }
        async fn wait_idle(&self) -> Result<()> { self.0.wait_idle().await }
        async fn shutdown(&self) -> Result<()> { self.0.shutdown().await }
        fn native_worker_access(&self) -> &'static [AccessLevel] { &[AccessLevel::ReadOnly] }
        async fn start_native_worker(&self, config: NativeWorkerConfig, _: Vec<tools::ToolSpec>) -> Result<NativeWorkerStatus> {
            self.native_worker_status(&config.attempt_id).await
        }
        async fn native_worker_status(&self, _: &str) -> Result<NativeWorkerStatus> {
            Ok(NativeWorkerStatus { worker_id: "native-worker".into(), state: NativeWorkerState::Running })
        }
        async fn cancel_native_worker(&self, _: &str) -> Result<NativeWorkerStatus> {
            Ok(NativeWorkerStatus { worker_id: "native-worker".into(), state: NativeWorkerState::Cancelled })
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let app = test_app(dir.path());
    let harness = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    app.register_adapter(Arc::new(NativeAdapter(harness)), &["always-ask"]);
    app.start("omp", SessionConfig { session_id: "parent".into(), cwd: dir.path().into(), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
    sample(&app, PressureState::Normal, 1, false, false);
    task_sample(&app, Some(TaskBudget { current: 700, limit: 768 }), false);
    let root = app.open_jam("parent").unwrap();
    let source = "[[node]]\nid = 'worker'\nexecution = 'native'\nprompt = 'Look around.'\noutcomes = ['ok']\n";
    let id = app.apply_jam_graph(&root, None, source, false, None).unwrap();
    until(|| {
        let run = app.jam_run(&root, &id).unwrap();
        match &run.nodes[0].execution {
            Some(ExecutionBinding::Native { worker_id: Some(worker_id), .. }) if worker_id == "native-worker" => Some(()),
            _ => None,
        }
    }).await;
    assert!(app.jam_run(&root, &id).unwrap().nodes[0].waiting.is_none());
    assert_eq!(tool(&app, "workload_status", json!({})).await["admission"]["queued"]["jam_agents"], 0);
    app.control_jam(&root, &id, Control::Cancel);
    app.shutdown().await.unwrap();
}
