#[cfg(unix)]
mod common;

use std::{collections::BTreeMap, fs, path::Path};

use omgui_app::{Application, delegation::record_lineage, jam::JamAction};
use omgui_bus::NodeKey;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_core::{Draft, ElementKind, NodeId, PatchSink, attr};
use omgui_jam::{USER, graph::{Roots, load_source_at}, run::{Control, NodeState, Run, RunStatus, RunStore}};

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
        let runs = RunStore::open(first.data_dir().join("jam-runs")).unwrap();
        runs.save("lead", &original).unwrap();
        boards.index_run("lead", &original.id, "checks", original.status.as_str()).unwrap();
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
    let repeated = app.jam_run("lead", &board.live_run().unwrap().id).unwrap();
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
    let run = Run::new("review", graph.clone(), 1);
    let archived = Run::new("previous", graph, 0);
    let data = app.data_dir().join("jam-runs");
    let runs = RunStore::open(&data).unwrap();
    for record in [&archived, &run] {
        runs.save("lead", record).unwrap();
        boards.index_run("lead", &record.id, "Review", record.status.as_str()).unwrap();
    }
    let previous = r#"{"prep":[6.0,7.0]}"#;
    runs.save_layout("lead", &archived.id, previous).unwrap();
    let state_path = data.join("lead/review/state.json");
    let state = fs::read(&state_path).unwrap();
    let snapshot = serde_json::to_value(app.session_jam_snapshot("lead").unwrap()).unwrap();
    let revision = snapshot["revision"].as_str();
    let place = |node: &str, position| JamAction::Place { run: "review".into(), node: node.into(), position };
    assert!(app.session_jam_action("other", place("prep", [1., 1.])).is_err());
    for (node, xy) in [("prep", [1., 1.]), ("check", [2.5, 3.]), ("prep", [-0.25, 0.])] {
        app.session_jam_action("lead", place(node, xy)).unwrap();
    }
    let layout = || serde_json::from_str::<serde_json::Value>(&runs.layout("lead", "review").unwrap().unwrap()).unwrap();
    let positions = serde_json::json!({"prep":[-0.25,0.0],"check":[2.5,3.0]});
    assert_eq!(layout(), positions);
    let moved = serde_json::to_value(app.session_jam_snapshot_since("lead", revision, None).unwrap().unwrap()).unwrap();
    let positions_of = |snapshot: &serde_json::Value| snapshot["runs"].as_array().unwrap()
        .iter().find(|run| run["id"] == "review").unwrap()["positions"].clone();
    assert_eq!(positions_of(&moved), positions);
    assert_eq!(fs::read(&state_path).unwrap(), state);
    app.session_jam_action("lead", JamAction::ResetLayout { run: "review".into() }).unwrap();
    assert_eq!(layout(), serde_json::json!({}));
    let reset = app.session_jam_snapshot_since("lead", moved["revision"].as_str(), None).unwrap().unwrap();
    assert_eq!(positions_of(&serde_json::to_value(reset).unwrap()), serde_json::json!({}));
    assert_eq!(fs::read(&state_path).unwrap(), state);
    assert_eq!(runs.layout("lead", &archived.id).unwrap().as_deref(), Some(previous));
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn run_again_keeps_saved_folder_graph_args_and_bundled_outputs() {
    use std::sync::Arc;

    use common::{application, start, until};
    use omgui_app::jam::DoneArgs;
    use omgui_contracts_harness::{Adapter, Answer, Capabilities};
    use omgui_core::TurnStatus;
    use omgui_harness::testing::ScriptedAdapter;

    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let root = "lead";
    start(&app, dir.path(), root).await;
    let harness = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    let adapter: Arc<dyn Adapter> = Arc::new(harness.clone());
    app.register_adapter(adapter.clone(), &["always-ask"]);
    app.set_delegation_target(&adapter, "omp", true, Some(dir.path().join("no-omp")));
    let boards = app.orchestration_boards().unwrap();
    boards.create(root, "lead", "full").unwrap();

    let folder = dir.path().join(".omp/jams/repeat");
    fs::create_dir_all(folder.join("agents")).unwrap();
    let source_path = folder.join("repeat.jam");
    fs::write(&source_path, r#"
args = { target = 'required' }
[[node]]
id = 'check'
run = ['check.sh', '{{args.target}}']
outcomes = ['pass']
[[node]]
id = 'step'
graph = 'sibling'
args = { target = '{{args.target}}' }
[[edge]]
from = 'check'
on = 'pass'
to = 'step'
"#).unwrap();
    fs::write(folder.join("sibling.jam"), r#"
[interface]
args = { target = 'required' }
outcomes = ['done']
[[node]]
id = 'report'
agent = 'reporter'
prompt = 'Report on {{args.target}}.'
outcomes = ['done']
"#).unwrap();
    fs::write(folder.join("agents/reporter.md"), "---\nname: reporter\n---\nBundled reporter instructions.\n").unwrap();
    fs::write(folder.join("check.sh"), "printf '{\"outcome\":\"pass\",\"summary\":\"bundled check: %s\"}\\n' \"$1\"\n").unwrap();

    let latest = || {
        let board = boards.load(root).unwrap();
        app.jam_run(root, &board.runs.last().unwrap().id).unwrap()
    };
    let waiting_worker = |run: &Run| {
        let id = run.nodes.iter().find(|node| node.path == "step/report")?.session.as_ref()?;
        let dom = app.snapshot(id).ok()?;
        let turn = dom.children_of_kind(dom.root()?.id, ElementKind::Turn).next()?;
        if turn.str_attr(attr::STATUS) != Some(TurnStatus::Waiting.as_str()) { return None; }
        let decision = dom.children_of_kind(turn.id, ElementKind::Decision).next()?.id;
        Some((id.clone(), decision))
    };
    let args = BTreeMap::from([("target".into(), "saved target".into())]);
    app.start_jam_config(root, "repeat", args.clone(), false).unwrap();
    let original = latest();
    let (worker, decision) = until(|| waiting_worker(&app.jam_run(root, &original.id).unwrap())).await;
    app.report_jam_outcome(&worker, DoneArgs { outcome: "done".into(), summary: "Reported".into(), items: None }).unwrap();
    app.answer(&worker, decision, Answer { values: vec!["Red".into()], by: USER.into(), reason: None }).await.unwrap();
    until(|| matches!(latest().status, RunStatus::Finished { .. }).then_some(())).await;

    fs::write(&source_path, "[[node]]\nid = 'different'\nrun = ['false']\noutcomes = ['pass', 'fail']\n").unwrap();
    app.session_jam_action(root, JamAction::Rerun { run: original.id.clone() }).unwrap();

    let repeated = latest();
    assert_ne!(repeated.id, original.id, "Run again must start a new run from the saved graph");
    assert_eq!(repeated.loaded.top().path, omgui_util::fs::canonicalize(source_path).unwrap());
    assert_eq!(repeated.loaded.args, args);
    let (new_worker, _) = until(|| waiting_worker(&app.jam_run(root, &repeated.id).unwrap())).await;
    let repeated = app.jam_run(root, &repeated.id).unwrap();
    let check = repeated.nodes.iter().find(|node| node.path == "check").unwrap();
    assert_eq!(check.summary.as_deref(), Some("bundled check: saved target"));
    assert_ne!(new_worker, worker);
    assert_eq!(harness.seen().prompts.iter().filter(|prompt| {
        prompt.contains("Report on saved target.") && prompt.contains("Bundled reporter instructions.")
    }).count(), 2);
    app.shutdown().await.unwrap();
}
