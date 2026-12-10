use std::{path::Path, sync::Arc, time::Duration};

use omgui_app::{Application, delegation::{Delegate, Operation, Reply, task_job, terminal}};
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Answer, Capabilities, LaunchReviewFile, SessionConfig};
use omgui_core::{CallStatus, DecisionKind, Dom, Draft, ElementKind, PatchSink, TurnStatus, Value, answer, attr};
use omgui_harness::testing::ScriptedAdapter;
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
