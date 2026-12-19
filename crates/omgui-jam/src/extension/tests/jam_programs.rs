use super::*;
use crate::run::{FaultKind, NodeState, RunStatus};

fn single(command: &str) -> String { format!("[[node]]\nid='gate'\nrun={command}\noutcomes=['pass','fail']") }
fn reviews(app: &Fixture) -> Value {
    let read = app.action("lead", "reviews", json!({}), false).unwrap();
    let text = read.as_str().unwrap();
    assert!(!text.contains("jam-exec-v2"));
    serde_json::from_str(text).unwrap()
}
fn review(app: &Fixture, read: &Value, allow: bool, gesture: bool) -> RpcResult {
    let action = json!({"kind":"review", "run":read["run"], "path":"gate", "allow":allow, "token":read["programs"][0]["token"]});
    app.action("lead", "jamReview", json!({"action":action}), gesture)
}

#[test]
fn deny_does_not_run_and_approval_is_bound_to_one_invocation() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.graph(&single("['missing-test-executable']"));
    assert_eq!(app.latest().nodes[0].state, NodeState::Held);
    let read = reviews(&app);
    assert!(review(&app, &read, true, false).is_err());
    review(&app, &read, false, true).unwrap();
    assert_eq!(app.latest().nodes[0].outcome.as_deref(),Some("denied"));
    app.graph(&single("['changed-test-executable']"));
    assert!(review(&app, &read, true, true).is_err());
    assert!(app.host.borrow().invocations.is_empty());
}

#[cfg(unix)]
#[test]
fn approval_rechecks_cwd_and_exact_argument_boundaries_before_host_execution() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    let cwd = dir.path().join("current");
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    for path in [&first, &second] { std::fs::create_dir(path).unwrap(); }
    std::os::unix::fs::symlink(&first,&cwd).unwrap();
    app.host.borrow_mut().cwd = cwd.clone();
    app.open();
    app.graph(&single("['/bin/sh','-c','true','; touch escaped']"));
    let old = reviews(&app);
    std::fs::remove_file(&cwd).unwrap();
    std::os::unix::fs::symlink(&second,&cwd).unwrap();
    assert!(review(&app,&old,true,true).is_err());
    let current = reviews(&app);
    assert_ne!(old["programs"][0]["token"],current["programs"][0]["token"]);
    assert!(review(&app,&old,false,true).is_err());
    review(&app,&current,true,true).unwrap();
    assert!(review(&app,&current,true,true).is_err());
    assert_eq!(app.admit(false),"retry");
    assert!(app.host.borrow().invocations.is_empty());
    assert_eq!(app.admit(true),"launched");
    assert_eq!(app.host.borrow().invocations.len(),1);
    app.hook("process",json!({"request":"approval-1","result":{"code":0,"fault":false,"stdout":"proof","stderr":""}})).unwrap();
    assert_eq!(reviews(&app)["programs"][0]["outcome"],"pass");
    app.graph(&single("['/bin/sh','-c','true ; touch escaped']"));
    assert_eq!(app.latest().nodes[0].state,NodeState::Held);
    assert!(review(&app,&current,true,true).is_err());
}

#[test]
fn pressure_revalidates_permissions_and_deferred_faults_raise_incidents() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.boards().set_permissions("lead","full").unwrap();
    app.graph(&single("['./missing-jam-program']"));
    app.boards().set_permissions("lead","ask").unwrap();
    assert_eq!(app.admit(false),"retry");
    assert_eq!(app.latest().nodes[0].waiting.as_deref(), Some("host capacity"));
    app.admit(true);
    assert_eq!(app.latest().nodes[0].state,NodeState::Held);
    review(&app,&reviews(&app),true,true).unwrap();
    app.admit(true);
    let run = app.latest();
    assert_eq!(run.incidents[0].kind,FaultKind::ProgramDidNotStart);
    assert!(run.incidents[0].detail.contains("missing-jam-program"));
    assert!(app.host.borrow().invocations.is_empty());
}

#[test]
fn deferred_program_that_cannot_start_holds_its_run() {
    for missing_directory in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let app = Fixture::new(dir.path());
        app.open();
        app.boards().set_permissions("lead", "full").unwrap();
        app.graph(&single("['./missing-jam-program']"));
        assert_eq!(app.admit(false), "retry");
        let queued = app.latest();
        assert_eq!(queued.nodes[0].waiting.as_deref(), Some("host capacity"));
        assert!(queued.incidents.is_empty());
        if missing_directory { app.host.borrow_mut().cwd.clear(); }
        app.admit(true);
        let run = app.latest();
        assert_eq!(run.status, RunStatus::Running);
        assert_eq!(run.nodes[0].state, NodeState::Faulted);
        assert!(run.nodes[0].waiting.is_none());
        assert_eq!(run.incidents[0].kind, FaultKind::ProgramDidNotStart);
        let detail = if missing_directory { "no working directory" } else { "missing-jam-program" };
        assert!(run.incidents[0].detail.contains(detail), "{}", run.incidents[0].detail);
        assert!(run.incidents[0].resolution.is_none());
    }
}

#[cfg(unix)]
#[test]
fn cancel_revokes_a_live_program_and_ignores_late_completion() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.boards().set_permissions("lead","full").unwrap();
    app.graph(&single("['/bin/sh','-c','sleep 100']"));
    app.admit(true);
    let run = app.latest().id;
    app.update("lead",actions::JamAction::Cancel { run }).unwrap();
    assert_eq!(app.host.borrow().closed,["approval-1"]);
    app.hook("process",json!({"request":"approval-1","result":{"code":0,"stdout":"ok","stderr":"","fault":false}})).unwrap();
    assert_eq!(app.latest().status, RunStatus::Cancelled);
}
