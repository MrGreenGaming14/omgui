use super::*;
use crate::graph::{AgentNode, Edge, Interface, Node};
use std::path::Path;

fn agent(id: &str, prompt: &str, outcomes: &[&str]) -> Node {
    Node {
        id: id.into(), outcomes: strings(outcomes), for_each: None, after: Vec::new(), channel: None, description: None,
        kind: NodeKind::Agent(AgentNode {
            agent: None, prompt: prompt.into(), harness: None, model: None, effort: None, access: None, isolation: None, cwd: None,
            execution: Execution::Auto, independent: false,
        }),
    }
}

fn strings(values: &[&str]) -> Vec<String> { values.iter().map(|value| (*value).into()).collect() }

fn graph(name: &str, nodes: Vec<Node>, edges: Vec<Edge>) -> Graph {
    Graph {
        name: name.into(), description: String::new(), path: Default::default(), args: BTreeMap::new(),
        concurrency: None, interface: None, nodes, edges,
    }
}

fn edge(from: &str, on: &str, to: &str) -> Edge {
    Edge { from: from.into(), on: on.into(), to: to.into(), max_visits: None }
}

fn run(top: Graph, children: Vec<Graph>, limit: u32) -> Run {
    let root = top.name.as_str().into();
    let graphs = std::iter::once(top).chain(children).map(|graph| (graph.name.as_str().into(), graph)).collect();
    Run::new("run", Loaded { root, graphs, targets: BTreeMap::new(), args: BTreeMap::new() }, limit)
}

fn round_trip(run: &Run) -> Run {
    Run::from_parts(&run.to_state(), run.loaded.clone()).unwrap()
}

fn legacy_record(run: &Run) -> serde_json::Value {
    let mut record = serde_json::to_value(run).unwrap();
    record.as_object_mut().unwrap().remove("graph_revision");
    record["loaded"] = serde_json::to_value(&run.loaded).unwrap();
    record
}

#[test]
fn run_state_excludes_the_graph_and_round_trips() {
    let top = graph("top", vec![agent("a", "first prompt", &["ok"]), agent("b", "unlaunched prompt", &["ok"])], vec![]);
    let mut run = run(top, vec![], 1);
    assert_eq!(paths(&run.start()), ["a"]);
    let state = run.to_state();
    assert!(!state.contains("\"loaded\""));
    assert!(!state.contains("unlaunched prompt"));
    assert_eq!(Run::from_parts(&state, run.loaded.clone()).unwrap(), run);
}

#[test]
fn legacy_record_splits() {
    let top = graph("top", vec![agent("review", "Review this.", &["ok"])], vec![]);
    let mut run = run(top, vec![], 1);
    run.start();
    run.started("review", "old-worker", None, None);
    let record = legacy_record(&run);
    let restored = Run::from_legacy_record(&record.to_string()).unwrap();
    assert_eq!(restored, run);
    assert!(Run::from_legacy_record(&restored.to_state()).is_err());
}

#[test]
fn run_store_keeps_graph_revisions_separate_from_state_and_layout() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(dir.path()).unwrap();
    let other = RunStore::open(dir.path().join(".")).unwrap();
    let mut changes = other.changes();
    let top = graph("top", vec![agent("review", "old prompt", &["ok"])], vec![]);
    let mut run = run(top, vec![], 1);
    let run_dir = dir.path().join("lead/run");
    let old_graph_path = run_dir.join("graph-0.json");

    assert!(store.save("lead", &run).unwrap());
    assert!(changes.has_changed().unwrap());
    drop(changes.borrow_and_update());
    assert!(!other.save("lead", &run).unwrap());
    assert!(!changes.has_changed().unwrap());
    assert_eq!(store.revision("lead"), 1);
    let old_graph = other.read_graph("lead", "run", 0).unwrap();
    assert!(old_graph.contains("old prompt"));

    run.start();
    assert!(store.save("lead", &run).unwrap());
    assert!(!run_dir.join("graph-1.json").exists());
    let new_graph = revised(&run, |top| {
        let NodeKind::Agent(agent) = &mut top.nodes[0].kind else { unreachable!() };
        agent.prompt = "new prompt".into();
    });
    run.reconfigure(new_graph).unwrap();
    assert!(store.save("lead", &run).unwrap());
    assert_eq!(std::fs::read_to_string(old_graph_path).unwrap(), old_graph);
    let state = other.read_state("lead", "run").unwrap().unwrap();
    let graph = other.read_graph("lead", "run", run.graph_revision).unwrap();
    assert!(graph.contains("new prompt"));
    assert!(run_dir.join("graph-1.json").is_file());
    assert_eq!(other.load("lead", "run").unwrap(), run);
    assert_eq!(other.revision("lead"), 3);

    let layout = r#"{"review":[42,1]}"#;
    store.save_layout("lead", "run", layout).unwrap();
    assert_eq!(other.layout("lead", "run").unwrap().as_deref(), Some(layout));
    assert_eq!(other.read_state("lead", "run").unwrap().unwrap(), state);
    drop((store, other, changes));
    let reopened = RunStore::open(dir.path()).unwrap();
    assert_eq!(reopened.revision("lead"), 4);
    assert_eq!(reopened.load("lead", "run").unwrap(), run);
}

#[test]
fn run_store_invalidates_live_readers_if_only_the_revision_write_fails() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(dir.path()).unwrap();
    let mut run = run(graph("top", vec![agent("review", "Review", &["ok"])], vec![]), vec![], 1);
    store.save("lead", &run).unwrap();
    let previous = store.revision("lead");
    let revision = dir.path().join("lead/revision");
    std::fs::remove_file(&revision).unwrap();
    std::fs::create_dir(&revision).unwrap();

    let layout = r#"{"review":[1,2]}"#;
    assert!(store.save_layout("lead", "run", layout).is_err());
    assert_eq!(store.layout("lead", "run").unwrap().as_deref(), Some(layout));
    assert_ne!(store.revision("lead"), previous);

    let changes = store.changes();
    let previous = store.revision("lead");
    run.start();
    run.control(Control::Pause, "lead");
    assert!(store.save("lead", &run).is_err());
    assert!(changes.has_changed().unwrap());
    assert_ne!(store.revision("lead"), previous);
    assert_eq!(store.summary("lead", "run").unwrap(), Some((RunStatus::Paused, 0)));
}

#[cfg(unix)]
#[test]
fn run_store_invalidates_visible_writes_even_when_directory_sync_fails() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(dir.path()).unwrap();
    let mut run = run(graph("top", vec![agent("review", "Review", &["ok"])], vec![]), vec![], 1);
    store.save("lead", &run).unwrap();
    let run_dir = dir.path().join("lead/run");
    // Permit rename but deny opening the directory for sync (unless privileged).
    std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o300)).unwrap();
    let can_sync = std::fs::File::open(&run_dir).is_ok();
    let mut changes = store.changes();
    run.start();
    run.control(Control::Pause, "lead");
    let saved = store.save("lead", &run);
    assert!(changes.has_changed().unwrap());
    drop(changes.borrow_and_update());
    let layout = store.save_layout("lead", "run", "{}");
    std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(saved.is_ok(), can_sync);
    assert_eq!(layout.is_ok(), can_sync);
    assert!(changes.has_changed().unwrap());
    assert_eq!(store.revision("lead"), 3);
    assert_eq!(store.summary("lead", "run").unwrap(), Some((RunStatus::Paused, 0)));
    assert_eq!(store.layout("lead", "run").unwrap().as_deref(), Some("{}"));
}

#[test]
fn run_store_does_not_publish_a_failed_layout_rename() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(dir.path()).unwrap();
    std::fs::create_dir_all(dir.path().join("lead/run/layout.json")).unwrap();
    let changes = store.changes();
    assert!(store.save_layout("lead", "run", "{}").is_err());
    assert_eq!(store.revision("lead"), 0);
    assert!(!changes.has_changed().unwrap());
}

#[test]
fn run_store_leaves_state_unchanged_if_the_new_graph_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(dir.path()).unwrap();
    let top = graph("top", vec![agent("review", "Review this.", &["ok"])], vec![]);
    let mut run = run(top, vec![], 1);
    store.save("lead", &run).unwrap();
    let previous = store.load("lead", "run").unwrap();
    let graph = revised(&run, |top| top.description = "Edited".into());
    run.reconfigure(graph).unwrap();
    let graph_path = dir.path().join("lead/run/graph-1.json");
    std::fs::create_dir(&graph_path).unwrap();
    assert!(store.save("lead", &run).is_err());
    assert_eq!(store.revision("lead"), 1);
    assert_eq!(store.load("lead", "run").unwrap(), previous);
    std::fs::remove_dir(graph_path).unwrap();
    assert!(store.save("lead", &run).unwrap());
    assert_eq!(store.load("lead", "run").unwrap(), run);
}

#[test]
fn run_store_rejects_invalid_path_components() {
    use omgui_util::error::Errc;

    let dir = tempfile::tempdir().unwrap();
    let store = RunStore::open(dir.path()).unwrap();
    let too_long = "a".repeat(129);
    for invalid in ["", ".", "..", "../outside", r"root\run", "é", too_long.as_str()] {
        assert_eq!(store.read_state(invalid, "run").unwrap_err().code, Errc::InvalidArgument);
        assert_eq!(store.read_graph("lead", invalid, 0).unwrap_err().code, Errc::InvalidArgument);
        assert_eq!(store.save_layout("lead", invalid, "{}").unwrap_err().code, Errc::InvalidArgument);
        assert!(!store.exists("lead", invalid));
    }
    assert_eq!(store.read_state("lead", "missing").unwrap(), None);
}

fn paths(actions: &[Action]) -> Vec<&str> {
    actions.iter().map(|action| match action {
        Action::Start(start) => start.path.as_str(),
        other => panic!("unexpected action: {other:?}"),
    }).collect()
}

#[test]
fn default_concurrency_limits_graphs_without_an_explicit_limit() {
    for (explicit, expected) in [(None, &["a"][..]), (Some(2), &["a", "b"][..])] {
        let mut top = graph("top", vec![agent("a", "", &["ok"]), agent("b", "", &["ok"]), agent("c", "", &["ok"])], Vec::new());
        top.concurrency = explicit;
        let mut run = run(top, Vec::new(), 2);
        run.defaults.concurrency = Some(1);
        let mut run = round_trip(&run);
        assert_eq!(paths(&run.start()), expected);
        assert_eq!(paths(&finish(&mut run, "a", "ok", "", &[])), if explicit.is_some() { ["c"] } else { ["b"] });
    }
}

fn finish(run: &mut Run, path: &str, outcome: &str, summary: &str, items: &[&str]) -> Vec<Action> {
    run.done(path, outcome, summary, strings(items)).unwrap();
    run.ended(path)
}

fn finished(outcome: &str) -> Vec<Action> {
    vec![Action::Finished(RunStatus::Finished { outcome: Some(outcome.into()) })]
}

#[test]
fn native_intent_and_ack_round_trip_for_reconciliation_even_while_paused() {
    let mut run = run(graph("top", vec![agent("a", "", &["ok"]), agent("b", "", &["ok"])], vec![]), vec![], 2);
    assert_eq!(paths(&run.start()), ["a", "b"]);
    assert!(run.native_intent("a", "lead", "attempt-a"));
    assert!(!run.native_intent("b", "lead", "attempt-a"));
    assert!(run.native_intent("b", "lead", "attempt-b"));
    assert!(!run.native_started("a", "attempt-b", "wrong-worker", None, None));
    assert!(run.native_started("b", "attempt-b", "worker-b", Some("model".into()), None));
    assert!(!run.session_fallback("b", "unexpected late refusal"));
    run.control(Control::Pause, "operator");

    let mut recovered = round_trip(&run);
    assert_eq!(recovered.member_id("b"), run.member_id("b"));
    assert_ne!(recovered.member_id("a"), recovered.member_id("b"));
    assert_eq!(recovered.path_of("lead"), None);
    assert_eq!(recovered.path_of("worker-b"), None);
    let recover = |path: &str, attempt: &str, worker: Option<&str>| Action::RecoverNative {
        path: path.into(), owner_session: "lead".into(), attempt_id: attempt.into(),
        worker_id: worker.map(str::to_owned), main: "#main".into(), channel: None,
    };
    assert_eq!(recovered.restarted(), [
        recover("a", "attempt-a", None), recover("b", "attempt-b", Some("worker-b")),
    ]);
    assert!(recovered.control(Control::Resume, "operator").is_empty());
    assert!(recovered.pending_agent("a").is_none());
    assert!(recovered.pending_agent("b").is_none());
    assert!(recovered.done("b", "ok", "reported", strings(&["keep"])).is_ok());
    assert!(recovered.done("b", "ok", "duplicate", strings(&["replace"])).is_err());
    assert!(recovered.ended("b").is_empty());
    assert_eq!(recovered.nodes[1].items, strings(&["keep"]));
    assert_eq!(recovered.control(Control::Cancel, "operator"), [
        Action::StopNative { path: "a".into(), owner_session: "lead".into(),
            attempt_id: "attempt-a".into(), worker_id: None },
        Action::Finished(RunStatus::Cancelled),
    ]);
}

#[test]
fn removing_and_readding_a_path_cannot_reauthorize_a_retired_attempt() {
    let mut run = run(graph("top", vec![agent("step", "", &["ok"])], vec![]), vec![], 1);
    let original = run.loaded.clone();
    assert_eq!(paths(&run.start()), ["step"]);
    assert!(run.native_intent("step", "lead", "old-attempt"));
    let old_member = run.member_id("step");
    let mut empty = original.clone();
    empty.graphs.get_mut(&empty.root).unwrap().nodes.clear();
    assert!(matches!(run.reconfigure(empty).unwrap().first(), Some(Action::StopNative { attempt_id, .. }) if attempt_id == "old-attempt"));
    assert_eq!(paths(&run.reconfigure(original).unwrap()), ["step@2"]);
    assert!(run.native_intent("step@2", "lead", "new-attempt"));
    assert!(!run.native_attempt_live("step@2", "old-attempt"));
    assert!(run.native_attempt_live("step@2", "new-attempt"));
    assert!(!run.native_started("step@2", "old-attempt", "old-worker", None, None));
    assert_ne!(run.member_id("step@2"), old_member);
    assert_eq!(run.native_member_id("old-attempt").as_deref(), Some(old_member.as_str()));
}

#[test]
fn a_deferred_visit_keeps_its_prompt_and_outcomes_across_a_graph_edit() {
    let mut run = run(graph("top", vec![agent("step", "original", &["ok"])], vec![]), vec![], 1);
    assert_eq!(paths(&run.start()), ["step"]);
    let mut edited = run.loaded.clone();
    edited.graphs.get_mut(&edited.root).unwrap().nodes[0] = agent("step", "replacement", &["other"]);
    assert!(run.reconfigure(edited).unwrap().is_empty());
    let (start, execution) = run.pending_agent("step").unwrap();
    assert_eq!(start.prompt, "original");
    assert_eq!(execution, Execution::Auto);
    assert_eq!(run.outcomes("step").unwrap(), ["ok"]);
}

#[test]
fn fallback_binding_survives_restart_without_affecting_later_visits() {
    let mut retry = edge("step", "retry", "step");
    retry.max_visits = Some(1);
    let mut run = run(graph("top", vec![agent("begin", "", &["go"]), agent("step", "", &["retry", "ok"])],
        vec![edge("begin", "go", "step"), retry]), vec![], 1);
    assert_eq!(paths(&run.start()), ["begin"]);
    assert_eq!(paths(&finish(&mut run, "begin", "go", "", &[])), ["step"]);
    let first_member = run.member_id("step");
    assert!(run.native_intent("step", "lead", "first"));
    assert!(run.session_fallback("step", "native execution unsupported"));
    let mut recovered = round_trip(&run);
    assert!(matches!(&recovered.restarted()[..], [Action::Start(start)] if start.execution == Execution::Session));
    assert_eq!(recovered.nodes[1].execution, Some(ExecutionBinding::Session {
        fallback_reason: Some("native execution unsupported".into()),
    }));
    assert_eq!(recovered.pending_agent("step").unwrap().1, Execution::Session);
    recovered.started("step", "standalone", None, None);
    assert_eq!(recovered.path_of("standalone"), Some("step"));
    assert!(recovered.pending_agent("step").is_none());

    let actions = finish(&mut recovered, "step", "retry", "", &[]);
    assert!(matches!(&actions[..], [Action::Start(start)] if start.path == "step@2" && start.execution == Execution::Auto));
    assert_ne!(recovered.member_id("step@2"), first_member);
    assert!(recovered.native_intent("step@2", "lead", "second"));
    assert!(recovered.native_started("step@2", "second", "worker", None, None));
    assert_eq!(recovered.ended("step@2"), [Action::Incident { id: 1 }]);
    let [incident] = recovered.incidents.as_slice() else { panic!("expected one incident") };
    assert_eq!(incident.path, "step@2");
    assert_eq!(incident.visit, 2);
    assert_eq!(incident.kind, FaultKind::NoOutcome);
}

#[test]
fn independent_strict_native_is_refused_without_starting_a_session() {
    let mut step = agent("step", "", &["ok"]);
    let NodeKind::Agent(options) = &mut step.kind else { unreachable!() };
    options.execution = Execution::Native;
    options.independent = true;
    let mut run = run(graph("top", vec![step], vec![]), vec![], 1);
    assert!(matches!(&run.start()[..], [Action::Start(start)] if start.execution == Execution::Native && start.independent));
    assert!(!run.native_intent("step", "lead", "attempt"));
    assert!(!run.session_fallback("step", "independent lifetime required"));
    assert_eq!(run.launch_refused("step", "independent lifetime required"), [Action::Incident { id: 1 }]);
    let recovered = round_trip(&run);
    assert_eq!(recovered.nodes[0].execution, Some(ExecutionBinding::Refused { reason: "independent lifetime required".into() }));
    let [incident] = recovered.incidents.as_slice() else { panic!("expected one incident") };
    assert_eq!(incident.kind, FaultKind::LaunchRefused);
    assert_eq!(incident.detail, "independent lifetime required");
    assert_eq!(incident.resolution, None);
}

#[test]
fn legacy_agent_run_restarts_and_launches_queued_visits_as_sessions() {
    let mut run = run(graph("top", vec![agent("a", "", &["ok"]), agent("b", "", &["ok"])], vec![]), vec![], 1);
    assert_eq!(paths(&run.start()), ["a"]);
    run.started("a", "old-session", None, None);
    let mut json = legacy_record(&run);
    for node in json["loaded"]["graphs"]["top"]["nodes"].as_array_mut().unwrap() {
        let agent = node["kind"]["Agent"].as_object_mut().unwrap();
        agent.remove("execution");
        agent.remove("independent");
    }
    let start = json["agents"]["0"]["start"].as_object_mut().unwrap();
    start.remove("execution");
    start.remove("independent");
    json["nodes"][0].as_object_mut().unwrap().remove("execution");

    let mut recovered = Run::from_legacy_record(&json.to_string()).unwrap();
    assert_eq!(recovered.path_of("old-session"), Some("a"));
    assert!(matches!(&recovered.restarted()[..], [Action::Start(start)] if start.path == "a" && start.execution == Execution::Session));
    recovered.started("a", "new-session", None, None);
    let actions = finish(&mut recovered, "a", "ok", "", &[]);
    assert!(matches!(&actions[..], [Action::Start(start)] if start.path == "b" && start.execution == Execution::Session));
}

#[test]
fn a_refused_session_fallback_faults_the_visit() {
    let mut run = run(graph("top", vec![agent("step", "", &["ok"])], vec![]), vec![], 1);
    assert_eq!(paths(&run.start()), ["step"]);
    assert!(run.session_fallback("step", "native worker unavailable"));
    assert_eq!(run.launch_refused("step", "session launch denied"), [Action::Incident { id: 1 }]);
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert_eq!(run.incidents[0].kind, FaultKind::LaunchRefused);
    assert_eq!(run.incidents[0].detail, "session launch denied");
    let mut run = round_trip(&run);
    assert!(run.pending_agent("step").is_none());
    let retried = run.resolve(1, Resolve::Retry, "operator").unwrap();
    assert!(matches!(&retried[..], [Action::Start(start)] if start.execution == Execution::Auto));
    assert!(run.native_intent("step", "lead", "second"));
}

#[test]
fn outcome_selects_only_the_matching_branch() {
    let mut run = run(graph("top", vec![
        agent("plan", "", &["ready", "blocked"]), agent("build", "", &["done"]), agent("ask", "", &["answered"]),
    ], vec![edge("plan", "ready", "build"), edge("plan", "blocked", "ask")]), vec![], 3);
    assert_eq!(paths(&run.start()), ["plan"]);
    run.done("plan", "ready", "", vec![]).unwrap();
    assert!(run.done("plan", "typo", "", vec![]).is_err());
    assert_eq!(run.nodes[0].outcome.as_deref(), Some("ready"));
    assert_eq!(paths(&finish(&mut run, "plan", "blocked", "", &[])), ["ask"]);
    assert_eq!(finish(&mut run, "ask", "answered", "", &[]), finished("answered"));
}

#[test]
fn fan_out_joins_all_workers_and_takes_worst_outcome_in_item_order() {
    let mut imp = agent("impl", "build {{item}}", &["ok", "blocked"]);
    imp.for_each = Some("plan.items".into());
    let review = agent("review", "{{impl.summary}} | {{impl.items}}", &["reviewed"]);
    let ship = agent("ship", "", &["shipped"]);
    let mut run = run(graph("top", vec![agent("plan", "", &["ready"]), imp, review, ship], vec![
        edge("plan", "ready", "impl"), edge("impl", "blocked", "review"), edge("impl", "ok", "ship"),
    ]), vec![], 4);
    assert_eq!(paths(&run.start()), ["plan"]);
    let actions = finish(&mut run, "plan", "ready", "", &["rx", "tx", "io"]);
    assert_eq!(paths(&actions), ["impl[0]", "impl[1]", "impl[2]"]);
    assert!(matches!(&actions[..], [Action::Start(a), Action::Start(b), _] if a.prompt == "build rx" && b.prompt == "build tx"));
    assert!(finish(&mut run, "impl[2]", "ok", "third", &["c"]).is_empty());
    assert!(finish(&mut run, "impl[1]", "blocked", "second", &["b"]).is_empty());
    let actions = finish(&mut run, "impl[0]", "ok", "first", &["a"]);
    assert_eq!(paths(&actions), ["review"]);
    assert!(matches!(&actions[..], [Action::Start(start)] if start.prompt == "first\nsecond\nthird | a\nb\nc"));
    assert_eq!(finish(&mut run, "review", "reviewed", "", &[]), finished("reviewed"));
}

#[test]
fn fan_out_workers_start_in_their_items_checkout() {
    let mut imp = agent("impl", "fix {{item}}", &["ok"]);
    imp.for_each = Some("plan.items".into());
    let NodeKind::Agent(agent_node) = &mut imp.kind else { unreachable!() };
    agent_node.cwd = Some(".claude/worktrees/issue-{{item}}".into());
    let mut run = run(graph("top", vec![agent("plan", "", &["ready"]), imp], vec![edge("plan", "ready", "impl")]), vec![], 4);
    assert!(matches!(&run.start()[..], [Action::Start(start)] if start.cwd.is_none()));
    let actions = finish(&mut run, "plan", "ready", "", &["12", "34"]);
    let cwds: Vec<_> = actions.iter().map(|action| match action {
        Action::Start(start) => start.cwd.as_deref(),
        other => panic!("unexpected action: {other:?}"),
    }).collect();
    assert_eq!(cwds, [Some(".claude/worktrees/issue-12"), Some(".claude/worktrees/issue-34")]);
}

#[test]
fn bounded_loop_revisits_fanout_and_automatic_join() {
    let mut imp = agent("impl", "{{item}}", &["ok"]);
    imp.for_each = Some("plan.items".into());
    let mut review = agent("review", "", &["again"]);
    review.after = strings(&["impl"]);
    let mut retry = edge("review", "again", "impl");
    retry.max_visits = Some(1);
    let mut run = run(graph("top", vec![agent("plan", "", &["ready"]), imp, review], vec![edge("plan", "ready", "impl"), retry]), vec![], 3);
    assert_eq!(paths(&run.start()), ["plan"]);
    assert_eq!(paths(&finish(&mut run, "plan", "ready", "", &["solo"])), ["impl[0]"]);
    assert_eq!(paths(&finish(&mut run, "impl[0]", "ok", "", &[])), ["review"]);
    assert_eq!(paths(&finish(&mut run, "review", "again", "", &[])), ["impl[0]@2"]);
    assert_eq!(paths(&finish(&mut run, "impl[0]@2", "ok", "", &[])), ["review@2"]);
    assert_eq!(finish(&mut run, "review@2", "again", "", &[]), finished("again"));
}

#[test]
fn capacity_uses_the_lower_limit_and_refills_in_fifo_order() {
    for (concurrency, max_live) in [(2, 3), (3, 2)] {
        let nodes = ["a", "b", "c", "d"].into_iter().map(|id| agent(id, "", &["ok"])).collect();
        let mut top = graph("top", nodes, vec![]);
        top.concurrency = Some(concurrency);
        let mut run = run(top, vec![], max_live);
        assert_eq!(paths(&run.start()), ["a", "b"]);
        assert_eq!(paths(&finish(&mut run, "b", "ok", "", &[])), ["c"]);
        assert_eq!(paths(&finish(&mut run, "a", "ok", "", &[])), ["d"]);
        assert!(finish(&mut run, "c", "ok", "", &[]).is_empty());
        assert_eq!(finish(&mut run, "d", "ok", "", &[]), finished("ok"));
    }
}

#[test]
fn asks_once_then_follows_the_failed_edge() {
    let mut fallback = agent("fallback", "", &["recovered"]);
    fallback.after = strings(&["worker"]);
    let mut run = run(graph("top", vec![agent("worker", "", &["ok"]), fallback], vec![edge("worker", "failed", "fallback")]), vec![], 1);
    assert_eq!(paths(&run.start()), ["worker"]);
    run.started("worker", "s", None, None);
    assert_eq!(run.ended("worker"), [Action::Ask { path: "worker".into(), session: "s".into() }]);
    assert_eq!(paths(&run.ended("worker")), ["fallback"]);
    assert_eq!(run.nodes[0].state, NodeState::Failed);
    assert_eq!(run.nodes[0].outcome.as_deref(), Some("failed"));
    let [incident] = run.incidents.as_slice() else { panic!("expected one incident") };
    assert_eq!(incident.kind, FaultKind::NoOutcome);
    assert_eq!(incident.resolution, Some(Resolution::Graph));
    assert_eq!(finish(&mut run, "fallback", "recovered", "", &[]), finished("recovered"));
}

#[test]
fn launch_fault_releases_capacity_and_follows_failed_branch_without_asking() {
    let top = graph("top", vec![agent("worker", "", &["ok"]), agent("recovery", "", &["saved"])],
        vec![edge("worker", "failed", "recovery")]);
    let mut run = run(top, vec![], 1);
    assert_eq!(paths(&run.start()), ["worker"]);
    assert_eq!(run.outcomes("worker"), Some(strings(&["ok"]).as_slice()));
    assert_eq!(paths(&run.fault("worker", FaultKind::LaunchFailed, "launch failed")), ["recovery"]);
    assert_eq!(run.nodes[0].state, NodeState::Failed);
    assert_eq!(run.outcomes("worker"), None);
    let [incident] = run.incidents.as_slice() else { panic!("expected one incident") };
    assert_eq!(incident.kind, FaultKind::LaunchFailed);
    assert_eq!(incident.resolution, Some(Resolution::Graph));
    assert_eq!(finish(&mut run, "recovery", "saved", "", &[]), finished("saved"));
}

#[test]
fn unhandled_fault_frees_a_slot_without_finishing_its_run_or_child_scope() {
    let mut child = graph("slice", vec![
        agent("worker", "", &["pass"]), agent("sibling", "", &["done"]), agent("downstream", "", &["approved"]),
    ], vec![edge("worker", "pass", "downstream")]);
    child.interface = Some(Interface { args: BTreeMap::new(), outcomes: strings(&["approved"]), items: None });
    let mut run = run(graph("top", vec![instance("uart")], vec![]), vec![child], 1);
    assert_eq!(paths(&run.start()), ["uart/worker"]);
    run.started("uart/worker", "old-session", None, None);
    run.set_clock(10);

    assert!(matches!(&run.fault("uart/worker", FaultKind::Exited, "worker closed")[..],
        [Action::Start(start), Action::Incident { id: 1 }] if start.path == "uart/sibling"));
    assert!(finish(&mut run, "uart/sibling", "done", "", &[]).is_empty());
    assert_eq!(run.status, RunStatus::Running);
    assert_eq!(run.nodes[0].state, NodeState::Running);
    assert_eq!(run.nodes[1].state, NodeState::Faulted);
    assert_eq!(run.incidents, [Incident {
        id: 1, path: "uart/worker".into(), visit: 1, kind: FaultKind::Exited,
        detail: "worker closed".into(), session: Some("old-session".into()), at: 10, resolution: None, card: None,
    }]);
}

#[test]
fn cancelling_faulted_rows_resolves_incidents_without_stopping_old_workers() {
    let mut run = program_run(r#"
[[node]]
id = "worker"
prompt = ""
[[node]]
id = "check"
run = ["check"]
"#, &[], 2);
    run.start();
    run.started("worker", "old-session", None, None);
    assert_eq!(run.fault("worker", FaultKind::Exited, "worker closed"), [Action::Incident { id: 1 }]);
    assert_eq!(run.fault("check", FaultKind::ProgramDidNotStart, "missing executable"), [Action::Incident { id: 2 }]);
    run.set_clock(15);

    assert_eq!(run.control(Control::Cancel, "operator"), [Action::Finished(RunStatus::Cancelled)]);
    assert!(run.nodes.iter().all(|node| node.state == NodeState::Cancelled));
    let resolution = Some(Resolution::Cancelled { by: "operator".into(), at: 15 });
    assert_eq!(run.incidents[0].resolution, resolution);
    assert_eq!(run.incidents[1].resolution, resolution);
}

#[test]
fn retry_relaunches_the_same_row_with_a_new_visit_even_when_the_slot_is_taken() {
    let mut top = graph("top", vec![agent("worker", "", &["ok"]), agent("sibling", "", &["ok"]),
        agent("queued", "", &["ok"])], vec![]);
    top.concurrency = Some(1);
    let mut run = run(top, vec![], 1);
    run.set_clock(5);
    assert_eq!(paths(&run.start()), ["worker"]);
    run.started("worker", "old-session", None, None);
    run.fault("worker", FaultKind::Exited, "worker closed");
    run.set_clock(20);

    assert_eq!(paths(&run.resolve(1, Resolve::Retry, "operator").unwrap()), ["worker"]);
    let node = &run.nodes[0];
    assert_eq!(node.state, NodeState::Running);
    assert_eq!(node.session, None);
    assert_eq!(node.execution, None);
    assert!(matches!(node.visits.as_slice(), [Visit { n: 1, started: 5, .. }, Visit { n: 2, started: 20, .. }]));
    assert_eq!(run.incidents[0].resolution, Some(Resolution::Retried { by: "operator".into(), at: 20 }));
    assert!(run.resolve(1, Resolve::Retry, "operator").is_err());
    assert!(finish(&mut run, "sibling", "ok", "", &[]).is_empty());
    assert_eq!(paths(&finish(&mut run, "worker", "ok", "", &[])), ["queued"]);
}

#[test]
fn explicitly_failing_an_incident_finishes_the_run_as_failed() {
    let mut run = run(graph("top", vec![agent("worker", "", &["ok"])], vec![]), vec![], 1);
    run.start();
    run.fault("worker", FaultKind::LaunchFailed, "launcher unavailable");
    run.set_clock(18);

    assert_eq!(run.resolve(1, Resolve::Fail, "operator").unwrap(), [Action::Finished(RunStatus::Failed)]);
    assert_eq!(run.failure.as_deref(), Some("worker: launcher unavailable"));
    assert_eq!(run.ended, Some(18));
    assert_eq!(run.incidents[0].resolution, Some(Resolution::Failed { by: "operator".into(), at: 18 }));
}

#[test]
fn a_faulted_worker_cannot_complete_through_a_late_report() {
    let mut run = run(graph("top", vec![agent("worker", "", &["ok"])], vec![]), vec![], 1);
    run.start();
    run.started("worker", "old-session", None, None);
    assert_eq!(run.fault("worker", FaultKind::Exited, "worker closed"), [Action::Incident { id: 1 }]);

    assert_eq!(run.outcomes("worker"), None);
    assert!(run.done("worker", "ok", "late report", vec![]).is_err());
    assert!(run.ended("worker").is_empty());
    assert!(run.fault("worker", FaultKind::Exited, "late close event").is_empty());
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert_eq!(run.nodes[0].outcome, None);
    assert_eq!(run.incidents.len(), 1);
}

#[test]
fn a_reported_failed_outcome_does_not_raise_an_incident() {
    let mut run = run(graph("top", vec![agent("worker", "", &["failed"]), agent("recovery", "", &["saved"])],
        vec![edge("worker", "failed", "recovery")]), vec![], 1);
    assert_eq!(paths(&run.start()), ["worker"]);
    assert_eq!(paths(&finish(&mut run, "worker", "failed", "", &[])), ["recovery"]);
    assert!(run.incidents.is_empty());
}

#[test]
fn pause_holds_queue_resume_refills_and_cancel_stops_asked_agents() {
    let mut run = run(graph("top", vec![agent("a", "", &["ok"]), agent("b", "", &["ok"]), agent("c", "", &["ok"])], vec![]), vec![], 1);
    assert_eq!(paths(&run.start()), ["a"]);
    assert!(run.control(Control::Pause, "lead").is_empty());
    assert_eq!(run.status, RunStatus::Paused);
    assert!(finish(&mut run, "a", "ok", "", &[]).is_empty());
    assert_eq!(paths(&run.control(Control::Resume, "user")), ["b"]);
    run.started("b", "sb", None, None);
    assert!(matches!(&run.ended("b")[..], [Action::Ask { .. }]));
    assert_eq!(run.control(Control::Cancel, "user"), [
        Action::Stop { path: "b".into(), session: "sb".into() }, Action::Finished(RunStatus::Cancelled),
    ]);
    assert!(run.ended("b").is_empty());
    assert!(run.control(Control::Resume, "user").is_empty());
}

fn instance(id: &str) -> Node {
    Node {
        id: id.into(), outcomes: strings(&["approved"]), for_each: None, after: vec![], channel: Some(format!("#{id}-main")), description: None,
        kind: NodeKind::Graph { graph: "slice".into(), args: BTreeMap::from([("area".into(), id.into())]) },
    }
}

#[test]
fn instances_share_no_state_scope_channels_and_transport_interface_outputs() {
    let mut imp = agent("impl", "{{args.area}} {{item}}", &["approved"]);
    imp.channel = Some("#impl".into());
    imp.for_each = Some("plan.items".into());
    let mut child = graph("slice", vec![agent("plan", "plan {{args.area}}", &["ready"]), imp], vec![edge("plan", "ready", "impl")]);
    child.interface = Some(Interface { args: BTreeMap::new(), outcomes: strings(&["approved"]), items: None });
    child.concurrency = Some(1);
    let mut collect = agent("collect", "{{uart.summary}} / {{dma.items}} / {{item}}", &["done"]);
    collect.after = strings(&["dma"]);
    collect.for_each = Some("uart.items".into());
    let top = graph("top", vec![instance("uart"), instance("dma"), collect], vec![edge("uart", "approved", "collect")]);
    let run = run(top, vec![child], 3);
    let mut run = round_trip(&run);
    assert_eq!(paths(&run.start()), ["uart/plan", "dma/plan"]);
    assert_eq!(run.channel_origin("uart/plan", "#uart-main"), Some("uart"));
    let actions = finish(&mut run, "uart/plan", "ready", "", &["rx", "tx"]);
    assert_eq!(paths(&actions), ["uart/impl[0]"]);
    assert!(matches!(&actions[..], [Action::Start(start)] if start.prompt == "uart rx" && start.label == start.path && start.main == "#uart-main" && start.channel.as_deref() == Some("#uart/impl")));
    assert_eq!(run.channel_origin("uart/impl[0]", "#uart/impl"), Some("uart/impl[0]"));
    let actions = finish(&mut run, "dma/plan", "ready", "", &["bus"]);
    assert_eq!(paths(&actions), ["dma/impl[0]"]);
    assert!(matches!(&actions[..], [Action::Start(start)] if start.prompt == "dma bus" && start.channel.as_deref() == Some("#dma/impl")));
    assert_eq!(paths(&finish(&mut run, "uart/impl[0]", "approved", "first", &["rtl"])), ["uart/impl[1]"]);
    assert!(finish(&mut run, "uart/impl[1]", "approved", "second", &["test"]).is_empty());
    let actions = finish(&mut run, "dma/impl[0]", "approved", "", &["dma.rtl"]);
    assert_eq!(paths(&actions), ["collect[0]", "collect[1]"]);
    assert!(matches!(&actions[..], [Action::Start(a), Action::Start(b)] if a.prompt == "first\nsecond / dma.rtl / rtl" && b.prompt == "first\nsecond / dma.rtl / test"));
}

#[test]
fn sibling_instances_keep_each_bundle_target_after_record_round_trip_and_edit() {
    let dir = tempfile::tempdir().unwrap();
    let roots = crate::graph::Roots { global: dir.path().to_owned(), ..Default::default() };
    for bundle in ["a", "b"] {
        let folder = dir.path().join(bundle);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(format!("{bundle}.jam")), r#"
[interface]
outcomes = ["ok"]

[[node]]
id = "step"
graph = "step"
"#).unwrap();
        std::fs::write(folder.join("step.jam"), format!(r#"
[interface]
outcomes = ["ok"]

[[node]]
id = "first"
prompt = "{bundle}: first"
outcomes = ["next"]

[[node]]
id = "last"
prompt = "{bundle}: last"
outcomes = ["ok"]

[[edge]]
from = "first"
on = "next"
to = "last"
"#)).unwrap();
    }
    let load = |order: [&str; 2]| {
        let source = order.map(|bundle| format!("[[node]]\nid = '{bundle}'\ngraph = '{bundle}'\n")).concat();
        crate::graph::load_source(&source, &roots, BTreeMap::new()).unwrap()
    };
    for order in [["a", "b"], ["b", "a"]] {
        let mut run = round_trip(&Run::new("run", load(order), 2));
        let actions = run.start();
        for (action, bundle) in actions.iter().zip(order) {
            assert!(matches!(action, Action::Start(start)
                if start.path == format!("{bundle}/step/first") && start.prompt == format!("{bundle}: first")));
        }
        assert_eq!(actions.len(), order.len());

        let mut recovered = round_trip(&run);
        assert_eq!(recovered.restarted(), actions);
        assert!(recovered.reconfigure(load([order[1], order[0]])).unwrap().is_empty());
        for bundle in order {
            let actions = finish(&mut recovered, &format!("{bundle}/step/first"), "next", "", &[]);
            assert!(matches!(actions.as_slice(), [Action::Start(start)]
                if start.path == format!("{bundle}/step/last") && start.prompt == format!("{bundle}: last")));
            let completion = finish(&mut recovered, &format!("{bundle}/step/last"), "ok", bundle, &[]);
            if bundle == order[0] { assert!(completion.is_empty()); }
            else { assert_eq!(completion, finished("ok")); }
            let result = recovered.nodes.iter().find(|row| row.path == bundle).unwrap();
            assert_eq!(result.summary.as_deref(), Some(bundle));
        }
    }
}

#[test]
fn restart_round_trip_restarts_only_unfinished_agents_and_preserves_queue() {
    let mut run = run(graph("top", ["a", "b", "c", "d"].into_iter().map(|id| agent(id, id, &["ok"])).collect(), vec![]), vec![], 2);
    assert_eq!(paths(&run.start()), ["a", "b"]);
    run.started("a", "old-a", None, None);
    run.started("b", "old-b", None, None);
    assert_eq!(paths(&finish(&mut run, "a", "ok", "kept", &[])), ["c"]);
    assert!(matches!(&run.ended("b")[..], [Action::Ask { .. }]));
    let mut recovered = round_trip(&run);
    assert_eq!(recovered, run);
    let actions = recovered.restarted();
    assert_eq!(paths(&actions), ["b", "c"]);
    assert_eq!(recovered.path_of("old-a"), Some("a"));
    assert_eq!(recovered.path_of("old-b"), None);
    assert_eq!(recovered.nodes[0].summary.as_deref(), Some("kept"));
    recovered.started("b", "new-b", None, None);
    assert_eq!(recovered.ended("b"), [Action::Ask { path: "b".into(), session: "new-b".into() }]);
    assert!(matches!(&recovered.ended("b")[..],
        [Action::Start(start), Action::Incident { id: 1 }] if start.path == "d"));
    assert_eq!(recovered.nodes[1].state, NodeState::Faulted);
    assert_eq!(recovered.incidents[0].kind, FaultKind::NoOutcome);
}

#[test]
fn standalone_role_stays_unbundled_but_legacy_records_use_the_current_scope() {
    let mut worker = agent("review", "Review this.", &["ok"]);
    let NodeKind::Agent(role) = &mut worker.kind else { panic!("expected an agent node") };
    role.agent = Some("reviewer".into());
    let mut top = graph("top", vec![worker], vec![]);
    top.path = "top.toml".into();
    let mut run = run(top, vec![], 1);
    run.start();

    let folder = PathBuf::from("bundle");
    let loaded = revised(&run, |graph| graph.path = folder.join("bundle.jam"));
    assert!(run.reconfigure(loaded).unwrap().is_empty());
    run.agent_models.insert("reviewer".into(), "test/project".into());
    run.folder_agent_settings.insert(folder.clone(), BTreeMap::from([
        ("reviewer".into(), AgentSettings { model: Some("test/bundle".into()), effort: Some("high".into()) }),
    ]));
    let mut legacy = legacy_record(&run);
    legacy["agents"]["0"].as_object_mut().unwrap().remove("role_origin");

    for (mut restored, expected_folder, model, effort) in [
        (round_trip(&run), None, "test/project", None),
        (Run::from_legacy_record(&legacy.to_string()).unwrap(), Some(folder.as_path()), "test/bundle", Some("high")),
    ] {
        let actions = restored.restarted();
        let [Action::Start(start)] = actions.as_slice() else { panic!("expected a restarted agent") };
        let folder = restored.agent_role_folder(&start.path);
        assert_eq!(folder, expected_folder);
        let settings = restored.start_settings(folder, start);
        assert_eq!(settings, (Some(model.into()), effort.map(str::to_owned)));
    }
}

#[test]
fn empty_fanout_releases_join_without_creating_a_worker() {
    let mut imp = agent("impl", "", &["ok"]);
    imp.for_each = Some("plan.items".into());
    let mut review = agent("review", "{{impl.summary}}", &["done"]);
    review.after = strings(&["impl"]);
    let mut run = run(graph("top", vec![agent("plan", "", &["ready"]), imp, review], vec![edge("plan", "ready", "impl")]), vec![], 1);
    assert_eq!(paths(&run.start()), ["plan"]);
    assert_eq!(paths(&finish(&mut run, "plan", "ready", "", &[])), ["review"]);
    assert_eq!(finish(&mut run, "review", "done", "", &[]), finished("done"));
}

#[test]
fn interface_exit_stops_live_siblings_and_discards_queued_child_work() {
    let mut child = graph("slice", vec![
        agent("exit", "", &["approved"]), agent("live", "", &["done"]), agent("queued", "", &["done"]),
    ], vec![]);
    child.interface = Some(Interface { args: BTreeMap::new(), outcomes: strings(&["approved"]), items: None });
    let top = graph("top", vec![instance("uart"), agent("outside", "", &["done"])], vec![]);
    let mut run = run(top, vec![child], 3);
    assert_eq!(paths(&run.start()), ["outside", "uart/exit", "uart/live"]);
    run.started("uart/live", "child-session", None, None);
    assert_eq!(finish(&mut run, "uart/exit", "approved", "", &[]), [
        Action::Stop { path: "uart/live".into(), session: "child-session".into() },
    ]);
    assert!(run.ended("uart/live").is_empty());
    assert_eq!(finish(&mut run, "outside", "done", "", &[]), finished("done"));
}

#[test]
fn restart_of_paused_run_waits_for_resume() {
    let mut run = run(graph("top", vec![agent("a", "", &["ok"]), agent("b", "", &["ok"])], vec![]), vec![], 1);
    assert_eq!(paths(&run.start()), ["a"]);
    run.started("a", "old", None, None);
    run.control(Control::Pause, "lead");
    let mut recovered = round_trip(&run);
    assert!(recovered.restarted().is_empty());
    assert_eq!(recovered.path_of("old"), None);
    assert_eq!(paths(&recovered.control(Control::Resume, "user")), ["a"]);
    assert_eq!(paths(&finish(&mut recovered, "a", "ok", "", &[])), ["b"]);
}

fn revised(run: &Run, edit: impl FnOnce(&mut Graph)) -> Loaded {
    let mut loaded = run.loaded.clone();
    edit(loaded.graphs.get_mut(&loaded.root).unwrap());
    loaded
}

#[test]
fn edits_reopen_finished_run_and_use_completed_edge_and_join() {
    let mut run = run(graph("top", vec![agent("plan", "", &["ready"])], vec![]), vec![], 3);
    run.start();
    assert_eq!(finish(&mut run, "plan", "ready", "design", &["one"]), finished("ready"));
    let loaded = revised(&run, |g| {
        let mut join = agent("join", "Use {{plan.summary}}", &["ok"]);
        join.after = strings(&["plan"]);
        let mut both = agent("both", "{{item}}", &["ok"]);
        both.after = strings(&["plan"]);
        both.for_each = Some("plan.items".into());
        g.nodes.extend([join, both, agent("root", "", &["ok"])]);
        g.edges.push(edge("plan", "ready", "both"));
    });
    let actions = run.reconfigure(loaded).unwrap();
    assert_eq!(paths(&actions), ["both[0]", "join", "root"]);
    assert!(matches!(&actions[1], Action::Start(start) if start.prompt == "Use design"));
    assert_eq!(run.status, RunStatus::Running);
    assert_eq!(run.nodes[0].state, NodeState::Done);
}

#[test]
fn edits_remap_live_rows_and_preserve_bounded_edge_visits() {
    let mut retry = edge("review", "retry", "impl");
    retry.max_visits = Some(1);
    let mut review = agent("review", "", &["retry"]);
    review.after = strings(&["impl"]);
    let mut run = run(graph("top", vec![
        agent("plan", "", &["ready"]), agent("impl", "original", &["ok"]), review, agent("extra", "", &["ok"]),
    ], vec![edge("plan", "ready", "impl"), retry]), vec![], 3);
    run.start();
    run.started("extra", "stop-me", None, None);
    assert_eq!(paths(&finish(&mut run, "plan", "ready", "", &[])), ["impl"]);
    run.started("impl", "keep-me", None, None);
    let loaded = revised(&run, |g| {
        g.nodes.reverse();
        g.nodes.retain(|node| node.id != "extra");
        let NodeKind::Agent(imp) = &mut g.nodes[1].kind else { panic!() };
        imp.prompt = "revised".into();
        g.edges.reverse();
    });
    assert_eq!(run.reconfigure(loaded.clone()).unwrap(), [Action::Stop { path: "extra".into(), session: "stop-me".into() }]);
    assert_eq!(run.path_of("keep-me"), Some("impl"));
    assert_eq!(run.nodes[1].state, NodeState::Cancelled);
    assert_eq!(paths(&finish(&mut run, "impl", "ok", "", &[])), ["review"]);
    let actions = finish(&mut run, "review", "retry", "", &[]);
    assert!(matches!(&actions[..], [Action::Start(start)] if start.path == "impl@2" && start.prompt == "revised"));
    assert_eq!(paths(&finish(&mut run, "impl@2", "ok", "", &[])), ["review@2"]);
    assert!(run.reconfigure(loaded).unwrap().is_empty());
    assert_eq!(finish(&mut run, "review@2", "retry", "", &[]), finished("retry"));
}

#[test]
fn paused_edits_queue_and_cancelled_edits_are_refused() {
    let mut run = run(graph("top", vec![], vec![]), vec![], 1);
    run.control(Control::Pause, "user");
    assert!(run.start().is_empty());
    run.set_clock(20);
    let loaded = revised(&run, |g| g.nodes.push(agent("a", "work", &["ok"])));
    assert!(run.reconfigure_by(loaded.clone(), "lead").unwrap().is_empty());
    assert_eq!(run.status, RunStatus::Paused);
    run.set_clock(40);
    assert_eq!(paths(&run.control(Control::Resume, "user")), ["a"]);
    assert_eq!(run.nodes[0].added_by.as_deref(), Some("lead"));
    assert_eq!(run.nodes[0].added_at, Some(20));
    assert_eq!(run.nodes[0].visits[0].started, 40);
    run.control(Control::Cancel, "user");
    assert!(run.reconfigure(loaded).is_err());
    assert_eq!(run.status, RunStatus::Cancelled);
}

fn program_run(source: &str, args: &[(&str, &str)], limit: u32) -> Run {
    let loaded = crate::graph::load_source(source, &crate::graph::Roots::default(),
        args.iter().map(|&(key, value)| (key.into(), value.into())).collect()).unwrap();
    Run::new("test-run", loaded, limit)
}

fn only_exec(actions: &[Action]) -> &Exec {
    let [Action::Exec(exec)] = actions else { panic!("expected one Exec, got {actions:?}") };
    exec
}

const CHECK: &str = r#"
[[node]]
id = "check"
run = ["check-tool"]
outcomes = ["pass", "fail", "failed"]
exit = { "7" = "pass", "*" = "fail" }
[[node]]
id = "ok"
prompt = "Continue"
outcomes = ["done"]
[[node]]
id = "fix"
prompt = "Repair"
[[edge]]
from = "check"
on = "pass"
to = "ok"
[[edge]]
from = "check"
on = "fail"
to = "fix"
"#;

#[test]
fn skipping_a_faulted_program_routes_the_chosen_outcome() {
    let mut run = program_run(CHECK, &[], 1);
    assert_eq!(only_exec(&run.start()).path, "check");
    assert_eq!(run.fault("check", FaultKind::ProgramDidNotStart, "missing executable"), [Action::Incident { id: 1 }]);
    for invalid in ["unknown", "failed"] {
        assert!(run.resolve(1, Resolve::Skip { outcome: invalid.into() }, "operator").is_err());
        assert_eq!(run.incidents[0].resolution, None);
    }
    run.set_clock(12);

    assert_eq!(paths(&run.resolve(1, Resolve::Skip { outcome: "pass".into() }, "operator").unwrap()), ["ok"]);
    assert_eq!(run.nodes[0].summary.as_deref(), Some("Skipped by @operator"));
    assert_eq!(run.incidents[0].resolution,
        Some(Resolution::Skipped { by: "operator".into(), at: 12, outcome: "pass".into() }));
    assert_eq!(finish(&mut run, "ok", "done", "", &[]), finished("done"));
}

#[test]
fn skipping_a_faulted_program_keeps_the_siblings_slot_occupied() {
    let source = format!("{CHECK}\n[[node]]\nid = 'sibling'\nprompt = ''\noutcomes = ['done']\n");
    let mut run = program_run(&source, &[], 1);
    assert_eq!(only_exec(&run.start()).path, "check");
    assert!(matches!(&run.fault("check", FaultKind::ProgramDidNotStart, "missing")[..],
        [Action::Start(start), Action::Incident { id: 1 }] if start.path == "sibling"));

    let mut run = round_trip(&run);
    assert!(run.resolve(1, Resolve::Skip { outcome: "pass".into() }, "operator").unwrap().is_empty());
    assert_eq!(paths(&finish(&mut run, "sibling", "done", "", &[])), ["ok"]);
    assert_eq!(finish(&mut run, "ok", "done", "", &[]), finished("done"));
}

#[test]
fn restart_does_not_relaunch_or_recover_faulted_rows() {
    let mut run = program_run(r#"
[[node]]
id = "worker"
prompt = ""
execution = "session"
[[node]]
id = "native"
prompt = ""
execution = "native"
[[node]]
id = "check"
run = ["check"]
[[node]]
id = "healthy"
prompt = ""
outcomes = ["done"]
execution = "session"
"#, &[], 4);
    run.start();
    run.started("worker", "old-session", None, None);
    assert!(run.native_intent("native", "lead", "attempt"));
    assert!(run.native_started("native", "attempt", "native-worker", None, None));
    run.started("healthy", "healthy-session", None, None);
    assert_eq!(run.fault("worker", FaultKind::Exited, "worker closed"), [Action::Incident { id: 1 }]);
    assert_eq!(run.native_failed("native", "native_worker_owner_lost"), [Action::Incident { id: 2 }]);
    assert_eq!(run.fault("check", FaultKind::ProgramDidNotStart, "missing executable"), [Action::Incident { id: 3 }]);
    assert_eq!(run.incidents[1].kind, FaultKind::Disconnected);

    let mut recovered = round_trip(&run);
    assert_eq!(paths(&recovered.restarted()), ["healthy"]);
    assert_eq!(recovered.incidents, run.incidents);
    assert_eq!(recovered.nodes[..3], run.nodes[..3]);
    assert!(finish(&mut recovered, "healthy", "done", "", &[]).is_empty());
    assert_eq!(recovered.status, RunStatus::Running);
}

#[test]
fn program_deadline_uses_the_run_default_unless_the_node_overrides_it() {
    for (setting, expected) in [("", 3_000), ("timeout_ms = 100", 100)] {
        let source = format!("[[node]]\nid = 'check'\nrun = ['check-tool']\n{setting}");
        let mut run = program_run(&source, &[], 1);
        run.defaults.program_timeout_ms = 3_000;
        assert_eq!(only_exec(&run.start()).timeout_ms, expected);
    }
}

#[test]
fn program_output_branches_on_exact_exit_wildcard_or_stdout_json() {
    for (code, stdout, stderr, follow, outcome, summary) in [
        (7, "exact", "", "ok", "pass", "exact"),
        (0, "wildcard", "", "fix", "fail", "wildcard"),
        (1, "log\n{\"outcome\":\"pass\",\"summary\":\"checked\",\"items\":[\"artifact\"]}\n\n",
            "stderr", "ok", "pass", "checked"),
        (1, "ordinary", "{\"outcome\":\"pass\"}", "fix", "fail", "ordinary\n{\"outcome\":\"pass\"}"),
    ] {
        let mut run = program_run(CHECK, &[], 1);
        run.start();
        assert_eq!(paths(&run.exited_with_stderr("check", Some(code), stdout, stderr)), [follow]);
        assert_eq!(run.nodes[0].outcome.as_deref(), Some(outcome));
        assert_eq!(run.nodes[0].summary.as_deref(), Some(summary));
        if summary == "checked" { assert_eq!(run.nodes[0].items, ["artifact"]); }
    }
}

const CHECK_WITH_RECOVERY: &str = r#"
[[node]]
id = "check"
run = "check"
outcomes = ["pass"]
[[node]]
id = "recover"
prompt = ""
[[edge]]
from = "check"
on = "failed"
to = "recover"
"#;

#[test]
fn a_program_fault_routes_a_failed_edge_and_keeps_the_diagnostic() {
    let mut run = program_run(CHECK_WITH_RECOVERY, &[], 1);
    assert_eq!(only_exec(&run.start()).path, "check");
    assert_eq!(paths(&run.fault("check", FaultKind::ProgramDidNotStart, "missing executable")), ["recover"]);
    let node = &run.nodes[0];
    assert_eq!(node.state, NodeState::Failed);
    assert_eq!(node.outcome.as_deref(), Some("failed"));
    assert_eq!(node.visits[0].output.as_deref(), Some("missing executable"));
    assert_eq!(run.incidents[0].resolution, Some(Resolution::Graph));
}

#[test]
fn program_timeout_uses_failed_even_if_stdout_looks_successful() {
    let mut run = program_run(CHECK_WITH_RECOVERY, &[], 1);
    run.start();
    let stderr = format!("{}\n{}", "x\n".repeat(30), "é".repeat(2500));
    assert_eq!(paths(&run.exited_with_stderr("check", None, r#"{"outcome":"pass"}"#, &stderr)), ["recover"]);
    assert_eq!(run.nodes[0].state, NodeState::Failed);
    assert_eq!(run.nodes[0].outcome.as_deref(), Some("failed"));
    assert_eq!(run.nodes[0].summary.as_deref(), Some("é".repeat(2048).as_str()));
    assert!(run.incidents.is_empty());
}

#[test]
fn held_program_survives_restart_and_keeps_exact_command_on_release() {
    let mut run = program_run(CHECK, &[], 1);
    let initial = only_exec(&run.start()).clone();
    run.hold("check", &initial.resolve(Path::new("/project")));
    assert_eq!(run.nodes[0].state, NodeState::Held);
    let mut recovered = round_trip(&run);
    assert!(recovered.restarted().is_empty());
    assert_eq!(recovered.held_exec("check"), Some(&initial));
    assert!(recovered.running_exec("check").is_none());
    assert_eq!(only_exec(&recovered.release("check")), &initial);
    assert_eq!(recovered.running_exec("check"), Some(&initial));
    assert_eq!(only_exec(&recovered.restarted()), &initial);
    assert_eq!(recovered.control(Control::Cancel, "user"), [
        Action::Kill { path: "check".into() }, Action::Finished(RunStatus::Cancelled),
    ]);
}

#[test]
fn program_fanout_templates_argv_and_env_without_splitting_args() {
    let mut run = program_run(r#"
args = { "suite-id" = "required" }
[[node]]
id = "make-items"
prompt = ""
outcomes = ["ready"]
[[node]]
id = "check"
run = ["test-tool", "{{args.suite-id}}", "{{item}}", "{{make-items.summary}}"]
outcomes = ["pass", "fail"]
timeout_ms = 42
for_each = "make-items.items"
[[node]]
id = "follow"
prompt = ""
after = ["check"]
"#, &[("suite-id", "one suite")], 1);
    assert_eq!(paths(&run.start()), ["make-items"]);
    let actions = finish(&mut run, "make-items", "ready", "check each", &["first row", "second row"]);
    let first = only_exec(&actions);
    assert_eq!(first.argv, Some(strings(&["test-tool", "one suite", "first row", "check each"])));
    assert_eq!(first.timeout_ms, 42);
    let env: BTreeMap<_, _> = first.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(env, BTreeMap::from([
        ("JAM_RUN", "test-run"), ("JAM_NODE", "check[0]"), ("JAM_ITEM", "first row"),
        ("JAM_ARG_SUITE_ID", "one suite"), ("JAM_OUT_MAKE_ITEMS_SUMMARY", "check each"),
        ("JAM_OUT_MAKE_ITEMS_ITEMS", "first row\nsecond row"),
    ]));
    let actions = run.exited("check[0]", Some(0), "");
    let second = only_exec(&actions);
    assert_eq!(second.argv.as_ref().unwrap()[2], "second row");
    assert_eq!(run.nodes[1].outcome.as_deref(), Some("pass"));
    assert_eq!(paths(&run.exited("check[1]", Some(2), "")), ["follow"]);
    assert_eq!(run.nodes[2].outcome.as_deref(), Some("fail"));
}

#[test]
fn reconfigure_stops_removed_instance_and_refills_under_new_limit() {
    let mut child = graph("slice", vec![agent("worker", "", &["approved"])], vec![]);
    child.interface = Some(Interface { args: BTreeMap::new(), outcomes: strings(&["approved"]), items: None });
    let top = graph("top", vec![instance("first"), instance("second")], vec![]);
    let mut run = run(top, vec![child], 3);
    assert_eq!(paths(&run.start()), ["first/worker", "second/worker"]);
    run.started("first/worker", "first-session", None, None);
    run.started("second/worker", "second-session", None, None);
    let loaded = revised(&run, |g| {
        g.nodes.remove(0);
        g.nodes.push(agent("fresh", "", &["ok"]));
        g.concurrency = Some(1);
    });
    assert_eq!(run.reconfigure(loaded).unwrap(), [Action::Stop { path: "first/worker".into(), session: "first-session".into() }]);
    assert_eq!(run.path_of("second-session"), Some("second/worker"));
    assert_eq!(run.nodes[0].state, NodeState::Cancelled);
    assert_eq!(paths(&finish(&mut run, "second/worker", "approved", "", &[])), ["fresh"]);
}

#[test]
fn removing_a_held_program_cancels_approval_without_reexecuting_it() {
    let mut run = program_run(CHECK, &[], 1);
    let actions = run.start();
    run.hold("check", &only_exec(&actions).resolve(Path::new("/project")));
    let loaded = revised(&run, |g| {
        g.nodes.remove(0);
        g.edges.clear();
    });
    let actions = run.reconfigure(loaded).unwrap();
    assert!(matches!(&actions[..], [Action::Kill { path }, Action::Start(start)] if path == "check" && start.path == "ok"));
    assert!(run.held_exec("check").is_none());
    assert!(run.release("check").is_empty());
    assert_eq!(run.nodes[0].state, NodeState::Cancelled);
}

#[test]
fn program_visits_keep_exit_and_output_across_a_loop() {
    let mut run = program_run(r#"
[[node]]
id = "seed"
prompt = ""
outcomes = ["ok"]
[[node]]
id = "check"
run = ["check"]
outcomes = ["pass", "retry"]
[[edge]]
from = "seed"
on = "ok"
to = "check"
[[edge]]
from = "check"
on = "retry"
to = "check"
max_visits = 1
"#, &[], 1);
    run.set_clock(100);
    assert_eq!(paths(&run.start()), ["seed"]);
    assert_eq!(only_exec(&finish(&mut run, "seed", "ok", "", &[])).path, "check");
    run.set_clock(120);
    let stdout = "first line\n{\"outcome\":\"retry\",\"summary\":\"Try again\"}";
    assert_eq!(only_exec(&run.exited("check", Some(42), stdout)).path, "check@2");
    run.set_clock(150);
    assert_eq!(run.exited("check@2", Some(0), "é".repeat(2500).as_str()), finished("pass"));
    let [first, second] = &run.nodes[1..] else { panic!("expected two visits") };
    assert_eq!(first.summary.as_deref(), Some("Try again"));
    assert_eq!(first.visits, [Visit { n: 1, started: 100, ended: Some(120), outcome: Some("retry".into()),
        exit: Some(42), output: Some(stdout.into()) }]);
    assert_eq!(second.visits, [Visit { n: 2, started: 120, ended: Some(150), outcome: Some("pass".into()),
        exit: Some(0), output: Some("é".repeat(2048)) }]);
    assert_eq!((run.started, run.ended), (100, Some(150)));
}

#[test]
fn activity_tracks_holds_edits_and_controls_with_the_injected_clock() {
    let mut run = program_run(CHECK, &[], 1);
    run.set_clock(10);
    let loaded = run.loaded.clone();
    let actions = run.reconfigure_by(loaded, "lead").unwrap();
    let exec = only_exec(&actions);
    assert_eq!(exec.path, "check");
    assert_eq!(run.nodes[0].added_by.as_deref(), Some("lead"));
    run.set_clock(11);
    let cwd = std::env::current_dir().unwrap().join("working directory");
    let invocation = exec.resolve(&cwd);
    run.hold("check", &invocation);
    assert_eq!(run.nodes[0].pending.as_ref().unwrap().cwd, cwd.to_string_lossy());
    run.set_clock(20);
    run.control(Control::Pause, "reviewer");
    assert_eq!(run.paused, Some((20, "reviewer".into())));
    run.set_clock(21);
    run.program_approved("check", "user");
    assert!(run.release("check").is_empty());
    run.set_clock(22);
    assert_eq!(only_exec(&run.control(Control::Resume, "user")).path, "check");
    run.program_dispatched("check", &invocation);
    assert!(run.nodes[0].pending.is_none());
    assert_eq!(run.nodes[0].approval_at, Some(21));
    assert_eq!(run.nodes[0].visits[0].started, 22);
    run.set_clock(30);
    run.control(Control::Cancel, "user");
    assert_eq!(run.paused, None);
    assert_eq!(run.cancelled_by.as_deref(), Some("user"));
    assert_eq!(run.nodes[0].invocation.as_ref().unwrap().cwd, cwd.to_string_lossy());
    assert_eq!(run.ended, Some(30));
    let history: Vec<_> = run.activity.iter().map(|event| (event.at, event.path.as_deref(), event.text.as_str())).collect();
    assert_eq!(history, [
        (10, None, "Graph edited by lead"), (10, None, "Run started"), (10, Some("check"), "check started, visit 1"),
        (11, Some("check"), "check held for approval"), (20, None, "Run paused by reviewer"),
        (21, Some("check"), "check approved by user"), (22, None, "Run resumed by user"),
        (30, Some("check"), "check → cancelled, visit 1"), (30, None, "Run cancelled by user"),
    ]);
}

#[test]
fn activity_keeps_only_the_newest_two_hundred_entries() {
    let mut run = program_run(CHECK, &[], 1);
    run.start();
    for at in 1..=120 {
        run.set_clock(at);
        run.control(Control::Pause, "user");
        run.control(Control::Resume, "user");
    }
    assert_eq!(run.activity.len(), 200);
    assert_eq!(run.activity.front().unwrap().at, 21);
    assert_eq!(run.activity.back().unwrap().at, 120);
}

#[test]
fn denied_program_starts_its_branch_and_releases_a_join() {
    let mut run = program_run(r#"
[[node]]
id = "check"
run = ["check"]
outcomes = ["pass"]
[[node]]
id = "recover"
prompt = ""
[[node]]
id = "join"
prompt = ""
after = ["check"]
[[edge]]
from = "check"
on = "denied"
to = "recover"
"#, &[], 2);
    let actions = run.start();
    run.set_clock(10);
    run.hold("check", &only_exec(&actions).resolve(Path::new("/work")));
    run.set_clock(11);
    assert_eq!(paths(&run.denied("check")), ["recover", "join"]);
    let check = &run.nodes[0];
    assert_eq!(check.state, NodeState::Failed);
    assert_eq!(check.outcome.as_deref(), Some("denied"));
    assert_eq!(check.visits[0].ended, Some(11));
    assert_eq!(check.visits[0].outcome.as_deref(), Some("denied"));
    assert_eq!(check.visits[0].exit, None);
    assert!(check.pending.is_none());
    assert!(run.release("check").is_empty());
}

#[test]
fn approval_key_tracks_argument_boundaries_and_distinguishes_environment_from_jam_outputs() {
    let mut run = program_run(CHECK, &[], 1);
    let mut exec = only_exec(&run.start()).clone();
    exec.argv = Some(strings(&["check", "two words"]));
    let approval_key = |exec: &Exec, cwd: &str| exec.resolve(Path::new(cwd)).approval_key().to_owned();
    let key = approval_key(&exec, "/project");
    assert_ne!(key, approval_key(&exec, "/other"));
    let mut with_env = exec.clone();
    with_env.env = [("MODE".into(), "strict".into())].into();
    assert_ne!(key, approval_key(&with_env, "/project"));
    with_env.env = [("JAM_OUT_SEED_SUMMARY".into(), "first summary".into())].into();
    assert_eq!(key, approval_key(&with_env, "/project"));
    std::sync::Arc::make_mut(&mut with_env.env)[0].1 = "different summary".into();
    assert_eq!(key, approval_key(&with_env, "/project"));
    exec.argv = Some(strings(&["check", "two", "words"]));
    assert_ne!(key, approval_key(&exec, "/project"));
    exec.argv = None;
    exec.shell = Some("check two words".into());
    assert_ne!(key, approval_key(&exec, "/project"));
}

#[test]
fn legacy_record_without_metadata_can_finish_a_live_visit() {
    let mut run = program_run(CHECK, &[], 1);
    run.start();
    let mut json = legacy_record(&run);
    let object = json.as_object_mut().unwrap();
    for field in ["config", "started", "ended", "paused", "cancelled_by", "failure", "activity",
        "clock", "initial_author", "terminal_failure"] {
        object.remove(field);
    }
    for progress in object["scopes"][0]["progress"].as_array_mut().unwrap() {
        let entry = progress.as_object_mut().unwrap();
        entry.remove("added_by");
        entry.remove("added_at");
    }
    for field in ["visits", "pending", "invocation", "added_by", "added_at", "approval", "approval_at"] {
        object["nodes"][0].as_object_mut().unwrap().remove(field);
    }
    let mut recovered = Run::from_legacy_record(&json.to_string()).unwrap();
    recovered.set_clock(110);
    assert_eq!(paths(&recovered.exited("check", Some(7), "ok")), ["ok"]);
    assert_eq!(recovered.nodes[0].visits[0].ended, Some(110));
}

#[test]
fn unhandled_program_failure_records_reason_and_end_time() {
    let mut run = program_run("[[node]]\nid = 'check'\nrun = ['check']\noutcomes = ['pass']\n", &[], 1);
    run.set_clock(7);
    run.start();
    run.set_clock(11);
    assert_eq!(run.exited("check", None, "timed out"), [Action::Finished(RunStatus::Failed)]);
    assert_eq!(run.failure.as_deref(), Some("check: timed out"));
    assert_eq!(run.ended, Some(11));
}

#[test]
fn status_lines_parse_without_capturing_the_final_report() {
    let status = |text: &str, progress| Some(Status { text: text.into(), progress });
    for (line, expected) in [
        (r#"{"status":"tests","step":2,"steps":5}"#, status("tests", Some((2, 5)))),
        (r#"  {"status":" build\tlinux ","step":9,"steps":5}  "#, status("build linux", Some((5, 5)))),
        (r#"{"status":"","step":1,"steps":3}"#, status("", Some((1, 3)))),
        (r#"{"status":"waiting","step":1,"steps":0}"#, status("waiting", None)),
        (r#"{"status":"waiting","step":-1,"steps":3}"#, status("waiting", None)),
        (r#"{"status":"done","outcome":"pass"}"#, None),
        (r#"{"step":1,"steps":3}"#, None),
        (r#"{"status":7}"#, None),
        ("status: tests", None),
        (r#"{"status":"cut"#, None),
    ] {
        assert_eq!(Status::parse(line), expected, "{line}");
    }
    assert_eq!(Status::parse(&format!(r#"{{"status":"{}"}}"#, "x".repeat(500))).unwrap().text.len(), 200);
}
