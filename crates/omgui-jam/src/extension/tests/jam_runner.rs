use super::*;
use crate::run::{FaultKind, NodeState, RunStatus};

const CHAIN: &str = r#"
[[node]]
id = 'first'
prompt = 'First step.'
outcomes = ['ok']
[[node]]
id = 'next'
prompt = 'Next step.'
outcomes = ['ok']
[[edge]]
from = 'first'
on = 'ok'
to = 'next'
"#;


#[test]
fn pause_prevents_starts_resume_continues_and_cancel_interrupts_live_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.graph(CHAIN);
    app.admit(true);
    let id = app.latest().id;
    app.update("lead",actions::JamAction::Pause { run:id.clone() }).unwrap();
    assert!(app.host.borrow().closed.is_empty());
    app.done("worker-1","ok");
    assert_eq!(app.latest().status,RunStatus::Paused);
    assert!(app.host.borrow().queue.is_empty());
    app.update("lead",actions::JamAction::Resume { run:id.clone() }).unwrap();
    app.admit(true);
    app.update("lead",actions::JamAction::Cancel { run:id }).unwrap();
    assert_eq!(app.host.borrow().closed,["worker-1","worker-2"]);
    assert_eq!(app.latest().status,RunStatus::Cancelled);
}

#[test]
fn pressure_revision_cannot_launch_a_removed_node() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    let graph = |name| format!("[[node]]\nid='{name}'\nprompt='{name}'\noutcomes=['ok']");
    app.graph(&graph("obsolete"));
    assert_eq!(app.host.borrow().queue.len(), 1);
    let id = app.latest().id;
    app.update("lead", actions::JamAction::Pause { run: id.clone() }).unwrap();
    app.tool("lead","jam_graph_write",json!({"run":app.latest().id,"toml":graph("current")})).unwrap();
    if !app.host.borrow().queue.is_empty() { app.admit(true); }
    assert!(app.latest().nodes.iter().all(|node| node.session.is_none()));
    app.update("lead", actions::JamAction::Resume { run: id }).unwrap();
    while !app.host.borrow().queue.is_empty() { app.admit(true); }
    let host = app.host.borrow();
    assert_eq!(host.launches.len(),1);
    assert!(host.launches[0]["task"].as_str().unwrap().contains("current"));
}

#[test]
fn missing_done_is_prompted_once_then_raises_a_reviewable_incident() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.graph(CHAIN);
    app.admit(true);
    for turn in [1,2] { app.event("worker-1",EventKind::TurnEnded { turn, status:"done".into() }); }
    let record = app.latest();
    assert_eq!(record.nodes[0].state,NodeState::Faulted);
    assert_eq!(record.incidents[0].kind,FaultKind::NoOutcome);
    assert_eq!(record.status, RunStatus::Running);
    assert!(record.incidents[0].resolution.is_none());
    assert_eq!(app.host.borrow().notices.iter().filter(|n| n.text.contains("ended its turn without reporting")).count(),1);
    let answer = |values: Value| app.hook("answer",json!({"request":format!("jam-incident:{}:1",record.id),"decision":record.incidents[0].card,"values":values,"by":"user"}));
    for values in [json!([]),json!(["other"]),json!(["Retry","Skip as ok"]),json!(["Skip as failed"])] {
        assert!(answer(values).is_err());
        assert!(app.latest().incidents[0].resolution.is_none());
    }
    answer(json!(["Retry"])).unwrap();
    assert!(answer(json!(["Retry"])).is_err());
    app.admit(true);
    assert_eq!(app.latest().nodes[0].session.as_deref(),Some("worker-2"));
    app.event("worker-2", EventKind::Closed);
    assert_eq!(app.latest().incidents[1].kind,FaultKind::Exited);
}

#[test]
fn restart_relaunches_only_the_unfinished_node() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.graph(CHAIN);
    app.admit(true);
    app.done("worker-1","ok");
    app.admit(true);
    let first = app.latest().nodes[0].clone();
    app.request(ExtensionCall::Deactivate {}).unwrap();
    app.request(ExtensionCall::Activate {}).unwrap();
    app.admit(true);
    let run = app.latest();
    assert_eq!(run.nodes[0],first);
    assert_eq!(run.nodes[1].session.as_deref(),Some("worker-3"));
    app.done("worker-3","ok");
    assert_eq!(app.latest().status, RunStatus::Finished { outcome: Some("ok".into()) });
}
