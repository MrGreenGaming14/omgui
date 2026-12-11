use std::{path::Path, sync::Arc, time::Duration};

use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_base::{delegation::AccessLevel, tools::{self, CallCtx}};
use omgui_contracts_harness::{Answer, Capabilities, LaunchReviewFile, SessionConfig};
use omgui_core::{CallStatus, DecisionStatus, Dom, Draft, ElementKind, NodeId, PatchSink, TurnStatus, Value, answer, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_session::library::Library;
use omgui_util::error::{Errc, Result, fail};

use super::*;

struct Local;
impl Authorize for Local {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

async fn application(cwd: &Path, review: bool) -> (Application, ScriptedAdapter) {
    let store = Store::new(cwd.join("sessions"), JournalOptions::default()).unwrap();
    let app = Application::new(Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(Local))), cwd.to_owned(), "test-node".into());
    let parent = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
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
