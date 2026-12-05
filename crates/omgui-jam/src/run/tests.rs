use super::*;
use crate::graph::{AgentNode, Edge, Interface, Node};

fn agent(id: &str, prompt: &str, outcomes: &[&str]) -> Node {
    Node {
        id: id.into(), outcomes: strings(outcomes), for_each: None, after: Vec::new(), channel: None,
        kind: NodeKind::Agent(AgentNode {
            agent: None, prompt: prompt.into(), harness: None, model: None, access: None, isolation: None,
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
    let root = top.name.clone();
    let graphs = std::iter::once(top).chain(children).map(|graph| (graph.name.clone(), graph)).collect();
    Run::new("run", Loaded { root, graphs, args: BTreeMap::new() }, limit)
}

fn paths(actions: &[Action]) -> Vec<&str> {
    actions.iter().map(|action| match action {
        Action::Start(start) => start.path.as_str(),
        other => panic!("unexpected action: {other:?}"),
    }).collect()
}

fn finish(run: &mut Run, path: &str, outcome: &str, summary: &str, items: &[&str]) -> Vec<Action> {
    run.done(path, outcome, summary, strings(items)).unwrap();
    run.ended(path)
}

fn finished(outcome: &str) -> Vec<Action> {
    vec![Action::Finished(RunStatus::Finished { outcome: Some(outcome.into()) })]
}

#[test]
fn outcome_selects_only_the_matching_branch() {
    let mut run = run(graph("top", vec![
        agent("plan", "", &["ready", "blocked"]), agent("build", "", &["done"]), agent("ask", "", &["answered"]),
    ], vec![edge("plan", "ready", "build"), edge("plan", "blocked", "ask")]), vec![], 3);
    assert_eq!(paths(&run.start()), ["plan"]);
    run.done("plan", "ready", "", vec![]).unwrap();
    assert!(run.done("plan", "typo", "", vec![]).is_err());
    assert_eq!(paths(&finish(&mut run, "plan", "blocked", "", &[])), ["ask"]);
    assert_eq!(finish(&mut run, "ask", "answered", "", &[]), finished("answered"));
}

#[test]
fn fan_out_joins_all_workers_and_takes_worst_outcome_in_item_order() {
    let mut imp = agent("impl", "build {{item}}", &["ok", "blocked"]);
    imp.for_each = Some("plan.items".into());
    let mut review = agent("review", "{{impl.summary}} | {{impl.items}}", &["reviewed"]);
    review.after = strings(&["impl"]);
    let mut run = run(graph("top", vec![agent("plan", "", &["ready"]), imp, review], vec![
        edge("plan", "ready", "impl"), edge("plan", "ready", "review"), edge("impl", "ok", "review"),
    ]), vec![], 4);
    assert_eq!(paths(&run.start()), ["plan"]);
    let actions = finish(&mut run, "plan", "ready", "", &["rx", "tx"]);
    assert_eq!(paths(&actions), ["impl[0]", "impl[1]"]);
    assert!(matches!(&actions[..], [Action::Start(a), Action::Start(b)] if a.prompt == "build rx" && b.prompt == "build tx"));
    assert!(finish(&mut run, "impl[1]", "blocked", "second", &["b"]).is_empty());
    let actions = finish(&mut run, "impl[0]", "ok", "first", &["a"]);
    assert_eq!(paths(&actions), ["review"]);
    assert!(matches!(&actions[..], [Action::Start(start)] if start.prompt == "first\nsecond | a\nb"));
    assert_eq!(finish(&mut run, "review", "reviewed", "", &[]), finished("reviewed"));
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
    run.started("worker", "s");
    assert_eq!(run.ended("worker"), [Action::Ask { path: "worker".into(), session: "s".into() }]);
    assert_eq!(paths(&run.ended("worker")), ["fallback"]);
    assert_eq!(run.nodes[0].state, NodeState::Failed);
    assert_eq!(run.nodes[0].outcome.as_deref(), Some("failed"));
    assert_eq!(finish(&mut run, "fallback", "recovered", "", &[]), finished("recovered"));
}

#[test]
fn launch_failure_releases_capacity_and_follows_failed_branch_without_asking() {
    let top = graph("top", vec![agent("worker", "", &["ok"]), agent("recovery", "", &["saved"])],
        vec![edge("worker", "failed", "recovery")]);
    let mut run = run(top, vec![], 1);
    assert_eq!(paths(&run.start()), ["worker"]);
    assert_eq!(run.outcomes("worker"), Some(strings(&["ok"]).as_slice()));
    assert_eq!(paths(&run.failed("worker")), ["recovery"]);
    assert_eq!(run.nodes[0].state, NodeState::Failed);
    assert_eq!(run.outcomes("worker"), None);
    assert_eq!(finish(&mut run, "recovery", "saved", "", &[]), finished("saved"));
}

#[test]
fn pause_holds_queue_resume_refills_and_cancel_stops_asked_agents() {
    let mut run = run(graph("top", vec![agent("a", "", &["ok"]), agent("b", "", &["ok"]), agent("c", "", &["ok"])], vec![]), vec![], 1);
    assert_eq!(paths(&run.start()), ["a"]);
    assert!(run.control(Control::Pause).is_empty());
    assert_eq!(run.status, RunStatus::Paused);
    assert!(finish(&mut run, "a", "ok", "", &[]).is_empty());
    assert_eq!(paths(&run.control(Control::Resume)), ["b"]);
    run.started("b", "sb");
    assert!(matches!(&run.ended("b")[..], [Action::Ask { .. }]));
    assert_eq!(run.control(Control::Cancel), [
        Action::Stop { path: "b".into(), session: "sb".into() }, Action::Finished(RunStatus::Cancelled),
    ]);
    assert!(run.ended("b").is_empty());
    assert!(run.control(Control::Resume).is_empty());
}

fn instance(id: &str) -> Node {
    Node {
        id: id.into(), outcomes: strings(&["approved"]), for_each: None, after: vec![], channel: Some(format!("#{id}-main")),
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
    let mut run = run(top, vec![child], 3);
    assert_eq!(paths(&run.start()), ["uart/plan", "dma/plan"]);
    let actions = finish(&mut run, "uart/plan", "ready", "", &["rx", "tx"]);
    assert_eq!(paths(&actions), ["uart/impl[0]"]);
    assert!(matches!(&actions[..], [Action::Start(start)] if start.prompt == "uart rx" && start.label == start.path && start.main == "#uart-main" && start.channel.as_deref() == Some("#uart/impl")));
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
fn restart_round_trip_restarts_only_unfinished_agents_and_preserves_queue() {
    let mut run = run(graph("top", ["a", "b", "c", "d"].into_iter().map(|id| agent(id, id, &["ok"])).collect(), vec![]), vec![], 2);
    assert_eq!(paths(&run.start()), ["a", "b"]);
    run.started("a", "old-a");
    run.started("b", "old-b");
    assert_eq!(paths(&finish(&mut run, "a", "ok", "kept", &[])), ["c"]);
    assert!(matches!(&run.ended("b")[..], [Action::Ask { .. }]));
    let mut recovered = Run::from_record(&run.to_record()).unwrap();
    assert_eq!(recovered, run);
    let actions = recovered.restarted();
    assert_eq!(paths(&actions), ["b", "c"]);
    assert_eq!(recovered.path_of("old-a"), Some("a"));
    assert_eq!(recovered.path_of("old-b"), None);
    assert_eq!(recovered.nodes[0].summary.as_deref(), Some("kept"));
    recovered.started("b", "new-b");
    assert_eq!(paths(&recovered.ended("b")), ["d"]);
    assert_eq!(recovered.nodes[1].state, NodeState::Failed);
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
    run.started("uart/live", "child-session");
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
    run.started("a", "old");
    run.control(Control::Pause);
    let mut recovered = Run::from_record(&run.to_record()).unwrap();
    assert!(recovered.restarted().is_empty());
    assert_eq!(recovered.path_of("old"), None);
    assert_eq!(paths(&recovered.control(Control::Resume)), ["a"]);
    assert_eq!(paths(&finish(&mut recovered, "a", "ok", "", &[])), ["b"]);
}
