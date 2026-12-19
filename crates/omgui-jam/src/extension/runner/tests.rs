use super::*;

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
    let definition = AgentDefinition { body: "Review for correctness.".into(), model: None, effort: None };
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
