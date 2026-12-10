use std::{collections::BTreeMap, fs, path::Path};

use omgui_app::{Application, delegation::record_lineage, jam::JamAction};
use omgui_bus::NodeKey;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_core::{Draft, ElementKind, NodeId, PatchSink, attr};
use omgui_jam::{USER, graph::{Roots, load_source_at}, run::{Control, NodeState, Run, RunStatus}};

fn app(dir: &Path) -> Application {
    Application::open_local(dir.into(), NodeKey([1; 32]), "local-node".into()).unwrap()
}

fn archive(app: &Application, id: &str, parent: Option<(&str, NodeId)>) -> NodeId {
    let writer = app.library().create(id).unwrap().writer;
    let root = writer.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, omgui_core::Value::from(id)), (attr::HARNESS, "omp".into()), (attr::NODE, app.node().into()),
        (attr::CWD, app.data_dir().to_str().unwrap().into()), (attr::CREATED, 1_i64.into()),
    ], "")).unwrap().node;
    if let Some((parent, call)) = parent {
        record_lineage(&writer, parent, call, "Worker", AccessLevel::ReadOnly).unwrap();
    }
    app.library().close(id).unwrap();
    root
}

#[tokio::test]
async fn human_board_actions_follow_archived_lineage_and_check_visibility() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let lead = archive(&app, "lead", None);
    archive(&app, "worker", Some(("lead", lead)));
    archive(&app, "other", None);
    let boards = app.orchestration_boards().unwrap();
    boards.create("lead", "lead", "ask").unwrap();
    boards.create("other", "lead", "ask").unwrap();
    boards.join("lead", "worker", "test-worker").unwrap();
    boards.channel("lead", "worker", "#hidden", &[]).unwrap();
    let hidden = boards.post("lead", "worker", Some("#hidden"), "Hidden", "Private content").unwrap();
    let visible = boards.post("lead", "worker", None, "Visible", "First content").unwrap();
    let later = boards.reply("lead", "worker", &visible, "Later reply").unwrap();

    let act = |action| app.session_jam_action("worker", action);
    let read = |ids: &[&str]| act(JamAction::Read { ids: ids.iter().map(|id| (*id).into()).collect() });
    assert!(app.session_jam_action("other", JamAction::Read { ids: vec![hidden.clone()] }).is_err());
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
    assert!(app.session_jam_action("other", post("#hidden")).is_err());
    assert!(app.session_jam_action("unknown", post("#main")).is_err());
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
    assert!(app.session_jam_action("other", reply(&hidden)).is_err());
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
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn human_run_actions_restore_and_scope_controls_and_rerun_through_current_safety() {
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
        let first = app(dir.path());
        archive(&first, "lead", None);
        archive(&first, "other", None);
        let boards = first.orchestration_boards().unwrap();
        boards.create("lead", "lead", "ask").unwrap();
        boards.create("other", "lead", "ask").unwrap();
        boards.save_run("lead", &original.id, "checks", &original.to_record()).unwrap();
    }
    // The existing run's graph, not the source now on disk, owns a rerun.
    fs::write(&path, "not a graph anymore").unwrap();
    let app = app(dir.path());
    let act = |action| app.session_jam_action("lead", action);
    let id = || original.id.clone();
    let status = || app.jam_run("lead", &original.id).unwrap().status;
    assert!(app.session_jam_action("other", JamAction::Resume { run: id() }).is_err());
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
    assert_eq!(app.jam_run("lead", &original.id).unwrap().cancelled_by.as_deref(), Some(USER));
    assert!(act(JamAction::Cancel { run: id() }).is_err());
    assert!(app.session_jam_action("other", JamAction::Rerun { run: id() }).is_err());

    act(JamAction::Rerun { run: id() }).unwrap();
    let boards = app.orchestration_boards().unwrap();
    let board = boards.load("lead").unwrap();
    let repeated = Run::from_record(&board.live_run().unwrap().record).unwrap();
    assert_ne!(repeated.id, original.id);
    assert_eq!(repeated.loaded.args, args);
    assert_eq!(repeated.loaded.top().path, original.loaded.top().path);
    assert_eq!(repeated.nodes[0].path, "saved");
    assert_eq!(repeated.nodes[0].state, NodeState::Held);
    assert_eq!(status(), RunStatus::Cancelled);
    assert!(act(JamAction::Rerun { run: id() }).is_err());
    assert_eq!(boards.load("lead").unwrap().live_run().unwrap().id, repeated.id);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn dragging_nodes_persists_only_the_target_runs_layout() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    archive(&app, "lead", None);
    archive(&app, "other", None);
    let boards = app.orchestration_boards().unwrap();
    boards.create("lead", "lead", "ask").unwrap();
    let graph = omgui_jam::graph::load_source(
        "[[node]]\nid='prep'\nprompt='Prepare'\noutcomes=['ok']\n[[node]]\nid='check'\nafter=['prep']\nprompt='Verify'\noutcomes=['ok']",
        &Roots::default(), BTreeMap::new(),
    ).unwrap();
    let record = Run::new("review", graph, 1).to_record();
    boards.save_run("lead", "review", "Review", &record).unwrap();
    let place = |node: &str, position| JamAction::Place { run: "review".into(), node: node.into(), position };
    assert!(app.session_jam_action("other", place("prep", [1., 1.])).is_err());
    for (node, xy) in [("prep", [1., 1.]), ("check", [2.5, 3.]), ("prep", [-0.25, 0.])] {
        app.session_jam_action("lead", place(node, xy)).unwrap();
    }
    let snapshot = || serde_json::to_value(app.session_jam_snapshot("lead").unwrap()).unwrap();
    assert_eq!(snapshot()["runs"][0]["positions"], serde_json::json!({"prep":[-0.25,0.0],"check":[2.5,3.0]}));
    assert_eq!(boards.load("lead").unwrap().runs[0].record, record);
    app.session_jam_action("lead", JamAction::ResetLayout { run: "review".into() }).unwrap();
    assert_eq!(snapshot()["runs"][0]["positions"], serde_json::json!({}));
    app.shutdown().await.unwrap();
}
