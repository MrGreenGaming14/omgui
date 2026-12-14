use super::*;
use std::{fs, time::{Duration, UNIX_EPOCH}};

use omgui_bus::{JournalOptions, NodeKey, Store};
use omgui_core::ElementKind;

#[test]
fn reports_graph_membership_changes_and_stopped_worker_paths() {
    let graph = |ids: &[&str]| {
        let source = ids.iter().map(|id| format!("[[node]]\nid = {id:?}\nprompt = \"work\"\noutcomes = [\"done\"]\n")).collect::<String>();
        graph::parse(Path::new("graph.toml"), &source).unwrap()
    };
    let mut changes = node_changes(Some(&graph(&["retained", "old"])), &graph(&["z", "retained", "a"]));
    let actions = [Action::Stop { path: "old[1]@2".into(), session: "worker".into() }];
    append_action_changes(&mut changes, &actions);
    assert_eq!(changes, "+a +z −old; stopped old[1]@2");
}

#[test]
fn opening_keeps_agent_body_and_outcomes() {
    let definition = agents::parse("---\nname: reviewer\n---\nReview for correctness.\n").unwrap();
    let start = Start {
        path: "chip/review".into(), label: "chip/review".into(), agent: Some("reviewer".into()),
        prompt: "Inspect this change.".into(), harness: "omp".into(), model: None, effort: None, access: "read-only".into(),
        isolation: "shared".into(), cwd: None, main: "#chip".into(), channel: None,
        execution: Execution::Auto, independent: false,
    };
    let outcomes = ["approve".into(), "changes".into()];
    let prompt = opening(&start, Some(&definition), &outcomes);
    assert_eq!(prompt, "Review for correctness.\n\nInspect this change.\n\nFor this node, #main is #chip.\n\nFinish by calling jam_done with outcome one of [approve, changes] and a summary.");
}

#[test]
fn visit_history_stays_out_of_the_board_journal_and_reuses_the_graph() {
    const ROOT: &str = "lead";
    const VISITS: usize = 83;
    let dir = tempfile::tempdir().unwrap();
    let app = crate::Application::open_local(dir.path().join("data"), NodeKey([1; 32]), "local".into()).unwrap();
    let boards_dir = app.data_dir().join("boards");
    let journal = boards_dir.join(ROOT).join("journal.loaj");
    let journal_size = || fs::metadata(&journal).unwrap().len();
    let loaded = graph::load_source_at(r#"
[[node]]
id = 'seed'
prompt = 'Enter the loop.'
outcomes = ['ok']
[[node]]
id = 'first'
prompt = 'First step.'
outcomes = ['ok']
[[node]]
id = 'next'
prompt = 'Next step.'
outcomes = ['ok']
[[edge]]
from = 'seed'
on = 'ok'
to = 'first'
[[edge]]
from = 'first'
on = 'ok'
to = 'next'
[[edge]]
from = 'next'
on = 'ok'
to = 'first'
max_visits = 40
"#, Path::new("loop.toml"), &graph::Roots::default(), Default::default()).unwrap();
    let mut run = Run::new(sessions::new_session_id(), loaded, 1);
    let key = (ROOT.to_owned(), run.id.clone());
    let run_dir = app.data_dir().join("jam-runs").join(ROOT).join(&run.id);
    let graph_path = run_dir.join("graph-0.json");

    let graph_time = app.try_orchestration(|runtime| {
        runtime.services.boards.create(ROOT, ROOT, "ask").unwrap();
        let before = journal_size();
        let mut actions = run.start();
        save(runtime, ROOT, &run).unwrap();

        // Backdate the graph so a rewrite of the same revision (even with identical bytes) is observable.
        let graph = fs::OpenOptions::new().write(true).open(&graph_path).unwrap();
        graph.set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000)).unwrap();
        let graph_time = graph.metadata().unwrap().modified().unwrap();
        drop(graph);

        runtime.state.jam.runs.active.insert(key.clone(), Active { run, agents: Agents::default() });
        // Exercise real board enrollment and scheduler history without launching worker sessions.
        for visit in 1..=VISITS {
            let [Action::Start(start)] = actions.as_slice() else { panic!("expected worker at visit {visit}: {actions:?}"); };
            let args = start_args(runtime, &key, start).unwrap();
            let worker = sessions::new_session_id();
            enroll(runtime, &key, &start.path, &worker, &args).unwrap();

            let summary = format!("Completed visit {visit}");
            let run = &mut runtime.state.jam.runs.active.get_mut(&key).unwrap().run;
            run.started(&start.path, &worker, args.model, args.effort);
            run.done(&start.path, "ok", &summary, Vec::new()).unwrap();
            if visit == 1 || visit == VISITS {
                let board_before_save = journal_size();
                save(runtime, ROOT, &runtime.state.jam.runs.active[&key].run).unwrap();
                assert_eq!(journal_size(), board_before_save, "saving {visit} visits must not append to the unchanged board index");
                let stored = runtime.services.run_store.load(ROOT, &key.1).unwrap();
                assert_eq!(stored.nodes.len(), visit);
                assert_eq!(stored.nodes.last().unwrap().summary.as_deref(), Some(summary.as_str()));
                assert_eq!(stored.status, RunStatus::Running);
            }
            actions = runtime.state.jam.runs.active.get_mut(&key).unwrap().run.ended(&start.path);
        }

        let run = &runtime.state.jam.runs.active[&key].run;
        assert_eq!(run.status, RunStatus::Finished { outcome: Some("ok".into()) });
        save(runtime, ROOT, run).unwrap();
        drop(apply(runtime, &key, actions));
        let board = runtime.services.boards.load(ROOT).unwrap();
        assert!(board.posts.iter().any(|post| post.content.starts_with("Run loop finished: ok")));
        let growth = journal_size() - before;
        assert!(growth < 64 * 1024, "board journal grew by {growth} bytes");
        graph_time
    }).unwrap();

    let dom = Store::new(boards_dir, JournalOptions::default()).unwrap().read(ROOT).unwrap();
    let mut entries = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Run);
    let entry = entries.next().unwrap();
    assert!(entries.next().is_none());
    assert_eq!(entry.str_attr(attr::ID), Some(key.1.as_str()));
    assert_eq!(entry.str_attr(attr::STATUS), Some("finished"));
    assert!(entry.attr(attr::RECORD).is_none() && entry.attr(attr::LAYOUT).is_none() && entry.text.is_empty());

    let graph_files: Vec<_> = fs::read_dir(run_dir).unwrap().map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_str().is_some_and(|name| name.starts_with("graph-") && name.ends_with(".json")))
        .collect();
    assert_eq!(graph_files, ["graph-0.json"]);
    assert_eq!(fs::metadata(graph_path).unwrap().modified().unwrap(), graph_time);
}
