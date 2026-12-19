use super::*;
use crate::run::{ExecutionBinding, NodeState};

#[test]
fn access_cwd_and_isolation_reach_host_before_enrollment() {
    let dir = tempfile::tempdir().unwrap();
    for denied in [true, false] {
        let path = dir.path().join(denied.to_string());
        let app = Fixture::new(&path);
        app.open();
        app.host.borrow_mut().denied = denied;
        app.graph("[[node]]\nid='work'\nprompt='Review'\naccess='ask'\nisolation='worktree'\noutcomes=['done']");
        app.admit(true);
        let run = app.latest();
        if denied {
            assert!(run.nodes[0].session.is_none());
            assert!(app.boards().load("lead").unwrap().member("worker-1").is_none());
            assert!(run.incidents[0].detail.contains("access_escalation_denied"));
        } else {
            let host = app.host.borrow();
            assert_eq!(host.launches[0]["access"],"ask");
            assert_eq!(host.launches[0]["isolation"],"worktree");
            assert!(host.launches[0]["task"].as_str().unwrap().contains("board_titles"));
            assert_eq!(run.nodes[0].session.as_deref(), Some("worker-1"));
        }
    }
}

#[test]
fn task_budget_defers_auto_fallback_but_not_a_native_worker_and_cancel_revokes_it() {
    let dir = tempfile::tempdir().unwrap();
    for native in [false,true] {
        let app = Fixture::new(&dir.path().join(native.to_string()));
        app.open();
        app.host.borrow_mut().native = native;
        app.graph("[[node]]\nid='worker'\nprompt='Review'\nexecution='auto'\noutcomes=['ok']");
        if !native {
            assert_eq!(app.admit(false),"retry");
            assert_eq!(app.latest().nodes[0].waiting.as_deref(), Some("host capacity"));
            assert!(app.host.borrow().launches.is_empty());
            assert!(app.latest().nodes[0].session.is_none());
            let revision = app.runs().revision("lead");
            assert_eq!(app.admit(false), "retry");
            assert_eq!(app.runs().revision("lead"), revision);
            assert_eq!(app.admit(true),"launched");
            let run = app.latest();
            assert!(matches!(run.nodes[0].execution,Some(ExecutionBinding::Session { fallback_reason: Some(_) })));
            assert!(run.nodes[0].waiting.is_none());
            continue;
        }
        assert_eq!(app.admit(false),"launched");
        let launch = app.host.borrow().launches[0].clone();
        let member = launch["member"].as_str().unwrap();
        assert_eq!(app.hook("worker", json!({"attempt":launch["attempt"], "worker":"native-worker"})).unwrap(), true);
        let node = &app.latest().nodes[0];
        assert!(matches!(&node.execution, Some(ExecutionBinding::Native { worker_id: Some(id), .. }) if id == "native-worker"));
        assert!(node.waiting.is_none());
        assert!(app.host.borrow().queue.is_empty());
        let post = |title| app.tool(member,"board_post",json!({"title":title,"content":"body"}));
        post("active").unwrap();
        let run = app.latest();
        assert_eq!(run.nodes[0].state,NodeState::Running);
        app.update("lead",actions::JamAction::Cancel { run: run.id }).unwrap();
        assert!(post("stale").is_err());
        assert_eq!(app.host.borrow().closed[0], launch["attempt"].as_str().unwrap());
        assert!(!app.boards().load("lead").unwrap().posts.iter().any(|p| p.title == "stale"));
    }
}
