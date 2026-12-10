#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

use iced::Size;
use iced_test::Simulator;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Answer, Capabilities};
use omgui_core::{ElementKind, NodeId, TurnStatus, attr};
use omgui_jam::run::{Run, RunStatus};
use omgui_ui_core::app::App;
use omgui_ui_session::{hooks, sessions::{self, StateAccess as _}};
use omgui_app::jam::DoneArgs;

use crate::app::tests::TestApp;

fn latest(app: &App, root: &str) -> Run {
    let board = app.services.boards.load(root).unwrap();
    Run::from_record(&board.runs.last().unwrap().record).unwrap()
}

fn waiting_worker(app: &App, run: &Run) -> Option<(String, NodeId)> {
    let id = run.nodes.iter().find(|node| node.path == "step/report")?.session.as_ref()?;
    let dom = &app.sessions().get(id)?.dom;
    let turn = sessions::turns(dom).next()?;
    if turn.str_attr(attr::STATUS) != Some(TurnStatus::Waiting.as_str()) { return None; }
    let decision = dom.children_of_kind(turn.id, ElementKind::Decision).next()?.id;
    Some((id.clone(), decision))
}

#[test]
fn run_again_keeps_saved_folder_graph_args_and_bundled_outputs() {
    let mut test = TestApp::test("omp");
    let root = test.session("Run the bundled checks");
    test.harness = test.harness.clone().capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    let executable = test.dir.path().join("no-omp");
    test.app.services.harnesses.add_adapter(Arc::new(test.harness.clone()), "omp", true, None, Some(executable));
    test.app.services.boards.create(&root, "lead", "full").unwrap();

    let folder = test.app.sessions().get(&root).unwrap().cwd().unwrap().join(".omp/jams/repeat");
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

    let args = BTreeMap::from([("target".into(), "saved target".into())]);
    let task = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).start_config)(&mut test.app, &root, "repeat", args.clone(), false).unwrap()
    };
    test.run(task);
    test.until("the original worker opens its turn", |app| waiting_worker(app, &latest(app, &root)).is_some());
    let original = latest(&test.app, &root);
    let (worker, decision) = waiting_worker(&test.app, &original).unwrap();
    test.app.services.application.report_jam_outcome(&worker, DoneArgs { outcome: "done".into(), summary: "Reported".into(), items: None }).unwrap();
    let harness = test.app.sessions().get(&worker).unwrap().harness.clone().unwrap();
    test.runtime.block_on(harness.answer(decision, Answer { values: vec!["Red".into()], by: "user".into(), reason: None })).unwrap();
    test.until("the original run finishes", |app| matches!(latest(app, &root).status, RunStatus::Finished { .. }));

    fs::write(&source_path, "[[node]]\nid = 'different'\nrun = ['false']\noutcomes = ['pass', 'fail']\n").unwrap();
    test.command("jam.runs");
    let messages = {
        let tile = omgui_ui_shell::shell::tiles::view_kind(&test.app, "jam");
        let mut ui = Simulator::with_size(iced::Settings::default(), Size::new(1180.0, 760.0), tile);
        ui.click("Run again").unwrap();
        ui.into_messages()
    };
    for message in messages { test.send(message); }

    let repeated = latest(&test.app, &root);
    assert_ne!(repeated.id, original.id, "Run again must start a new run from the saved graph");
    assert_eq!(repeated.loaded.top().path, omgui_util::fs::canonicalize(source_path).unwrap());
    assert_eq!(repeated.loaded.args, args);
    test.until("the new sibling worker opens its turn", |app| waiting_worker(app, &latest(app, &root)).is_some());
    let repeated = latest(&test.app, &root);
    let check = repeated.nodes.iter().find(|node| node.path == "check").unwrap();
    assert_eq!(check.summary.as_deref(), Some("bundled check: saved target"));
    let (new_worker, _) = waiting_worker(&test.app, &repeated).unwrap();
    assert_ne!(new_worker, worker);
    assert_eq!(test.harness.seen().prompts.iter().filter(|prompt| {
        prompt.contains("Report on saved target.") && prompt.contains("Bundled reporter instructions.")
    }).count(), 2);
}
