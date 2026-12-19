use super::*;
use crate::{USER, graph::{Roots, load_source_at}, run::{Control, NodeState, RunStatus}};
use super::super::actions::JamAction;
use std::fs;

#[test]
fn human_board_actions_follow_archived_lineage_and_check_visibility() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    let boards = app.boards();
    boards.create("lead", "lead", "ask").unwrap();
    boards.create("other", "lead", "ask").unwrap();
    boards.join("lead", "worker", "test-worker").unwrap();
    boards.channel("lead", "worker", "#hidden", &[]).unwrap();
    let hidden = boards.post("lead", "worker", Some("#hidden"), "Hidden", "Private content").unwrap();
    let visible = boards.post("lead", "worker", None, "Visible", "First content").unwrap();
    let later = boards.reply("lead", "worker", &visible, "Later reply").unwrap();

    let act = |action| app.update("worker", action);
    let read = |ids: &[&str]| act(JamAction::Read { ids: ids.iter().map(|id| (*id).into()).collect() });
    assert!(app.update("other", JamAction::Read { ids: vec![hidden.clone()] }).is_err());
    assert!(read(&[&visible, "p-not-present"]).is_err());
    assert!(boards.load("lead").unwrap().is_unread(USER, &visible, "worker"));
    read(&[&visible, &hidden]).unwrap();
    let board = boards.load("lead").unwrap();
    assert!(!board.is_unread(USER, &visible, "worker"));
    assert!(!board.is_unread(USER, &hidden, "worker"));
    assert!(board.is_unread(USER, &later, "worker"));
    assert!(board.is_unread("lead", &visible, "worker"));
    read(&[&later]).unwrap();
    assert!(!boards.load("lead").unwrap().is_unread(USER, &later, "worker"));

    let channel = |members| act(JamAction::Channel { name: "#planning".into(), members });
    assert!(channel(vec!["not-a-member".into()]).is_err());
    channel(vec!["worker".into()]).unwrap();
    assert!(channel(vec!["lead".into()]).is_err());
    let post = |channel: &str| JamAction::Post { channel: channel.into(), title: "Plan".into(), body: "Human post".into() };
    assert!(app.update("other", post("#hidden")).is_err());
    assert!(app.update("unknown", post("#main")).is_err());
    act(post("#hidden")).unwrap();
    act(post("#planning")).unwrap();
    let board = boards.load("lead").unwrap();
    let private = board.posts.iter().find(|post| post.title == "Plan" && post.channel == "#hidden").unwrap();
    assert_eq!(private.author, USER);
    assert!(board.read("lead", std::slice::from_ref(&private.id)).is_empty());
    let written = board.posts.iter().find(|post| post.title == "Plan" && post.channel == "#planning").unwrap();
    assert_eq!((&*written.author, &*written.channel), (USER, "#planning"));
    assert!(board.can_see("worker", "#planning"));
    assert!(!board.can_see("lead", "#planning"));

    let reply = |post: &str| JamAction::Reply { post: post.into(), body: "Human reply".into() };
    assert!(app.update("other", reply(&hidden)).is_err());
    act(reply(&hidden)).unwrap();
    act(reply(&written.id)).unwrap();
    let id = written.id.clone();
    let board = boards.load("lead").unwrap();
    assert_eq!(board.post(&hidden).unwrap().replies[0].author, USER);
    let written = board.post(&id).unwrap();
    assert_eq!((&*written.replies[0].author, &*written.replies[0].content), (USER, "Human reply"));
    boards.delete("lead", USER, &id).unwrap();
    assert!(act(reply(&id)).is_err());
    assert!(read(&[&id]).is_err());
    assert!(boards.load("other").unwrap().posts.is_empty());
    
}

#[test]
fn human_run_actions_restore_and_scope_controls_and_rerun_through_current_safety() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("checks");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("checks.jam");
    let source = r#"
args = { target = 'required' }
[[node]]
id = 'saved'
run = ['unreviewed-jam-command', '{{args.target}}']
outcomes = ['pass']
"#;
    fs::write(&path, source).unwrap();
    let args = BTreeMap::from([("target".into(), "saved argument".into())]);
    let loaded = load_source_at(source, &path, &Roots::default(), args.clone()).unwrap();
    let mut original = Run::new("original", loaded, 1);
    original.control(Control::Pause, USER);
    original.start();
    {
        let first = Fixture::new(dir.path());
        let boards = first.boards();
        boards.create("lead", "lead", "ask").unwrap();
        boards.create("other", "lead", "ask").unwrap();
        let runs = first.runs();
        runs.save("lead", &original).unwrap();
        boards.index_run("lead", &original.id, "checks", original.status.as_str()).unwrap();
    }
    fs::write(&path, "not a graph anymore").unwrap();
    let app = Fixture::new(dir.path());
    let act = |action| app.update("lead", action);
    let id = || original.id.clone();
    let status = || app.runs().load("lead", &original.id).unwrap().status;
    assert!(app.update("other", JamAction::Resume { run: id() }).is_err());
    assert!(act(JamAction::Pause { run: id() }).is_err());
    assert!(act(JamAction::Rerun { run: id() }).is_err());
    assert_eq!(status(), RunStatus::Paused);
    act(JamAction::Resume { run: id() }).unwrap();
    assert_eq!(status(), RunStatus::Running);
    assert!(act(JamAction::Resume { run: id() }).is_err());
    act(JamAction::Pause { run: id() }).unwrap();
    assert_eq!(status(), RunStatus::Paused);
    act(JamAction::Cancel { run: id() }).unwrap();
    assert_eq!(status(), RunStatus::Cancelled);
    assert_eq!(app.runs().load("lead", &original.id).unwrap().cancelled_by.as_deref(), Some(USER));
    assert!(act(JamAction::Cancel { run: id() }).is_err());
    assert!(app.update("other", JamAction::Rerun { run: id() }).is_err());

    act(JamAction::Rerun { run: id() }).unwrap();
    let boards = app.boards();
    let board = boards.load("lead").unwrap();
    let repeated = app.runs().load("lead", &board.live_run().unwrap().id).unwrap();
    assert_ne!(repeated.id, original.id);
    assert_eq!(repeated.loaded.args, args);
    assert_eq!(repeated.loaded.top().path, original.loaded.top().path);
    assert_eq!(repeated.nodes[0].path, "saved");
    assert_eq!(repeated.nodes[0].state, NodeState::Held);
    assert_eq!(status(), RunStatus::Cancelled);
    assert!(act(JamAction::Rerun { run: id() }).is_err());
    assert_eq!(boards.load("lead").unwrap().live_run().unwrap().id, repeated.id);
    
}

#[test]
fn dragging_nodes_persists_only_the_target_runs_layout() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    let boards = app.boards();
    boards.create("lead", "lead", "ask").unwrap();
    let graph = crate::graph::load_source(
        "[[node]]\nid='prep'\nprompt='Prepare'\noutcomes=['ok']\n[[node]]\nid='check'\nafter=['prep']\nprompt='Verify'\noutcomes=['ok']",
        &Roots::default(), BTreeMap::new(),
    ).unwrap();
    let run = Run::new("review", graph, 1);
    let data = dir.path().join("extensions/jam/runs");
    let runs = RunStore::open(&data).unwrap();
    runs.save("lead", &run).unwrap();
    boards.index_run("lead", &run.id, "Review", run.status.as_str()).unwrap();
    let state_path = data.join("lead/review/state.json");
    let state = fs::read(&state_path).unwrap();
    let snapshot = serde_json::to_value(app.snapshot("lead", None, None).unwrap()).unwrap();
    let revision = snapshot["revision"].as_str();
    let place = |node: &str, position| JamAction::Place { run: "review".into(), node: node.into(), position };
    assert!(app.update("other", place("prep", [1., 1.])).is_err());
    for (node, xy) in [("prep", [1., 1.]), ("check", [2.5, 3.]), ("prep", [-0.25, 0.])] {
        app.update("lead", place(node, xy)).unwrap();
    }
    let layout = || serde_json::from_str::<serde_json::Value>(&runs.layout("lead", "review").unwrap().unwrap()).unwrap();
    let positions = serde_json::json!({"prep":[-0.25,0.0],"check":[2.5,3.0]});
    assert_eq!(layout(), positions);
    let moved = serde_json::to_value(app.snapshot("lead", revision, None).unwrap()).unwrap();
    assert_eq!(moved["runs"][0]["positions"], positions);
    assert_eq!(fs::read(&state_path).unwrap(), state);
    app.update("lead", JamAction::ResetLayout { run: "review".into() }).unwrap();
    assert_eq!(layout(), serde_json::json!({}));
    let reset = app.snapshot("lead", moved["revision"].as_str(), None).unwrap();
    assert_eq!(serde_json::to_value(reset).unwrap()["runs"][0]["positions"], serde_json::json!({}));
    assert_eq!(fs::read(&state_path).unwrap(), state);
    
}


#[test]
fn rerun_uses_the_saved_graph_and_rejects_a_second_live_instance() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.graph("[[node]]\nid='saved'\nprompt='record me'\noutcomes=['ok']");
    let run = app.latest().id;
    let rerun = || app.update("lead", JamAction::Rerun { run:run.clone() });
    assert!(rerun().is_err());
    app.admit(true);
    app.done("worker-1", "ok");
    rerun().unwrap();
    assert_ne!(app.latest().id,run);
    assert!(rerun().is_err());
    app.admit(true);
    assert!(app.host.borrow().launches[1]["task"].as_str().unwrap().contains("record me"));
}

