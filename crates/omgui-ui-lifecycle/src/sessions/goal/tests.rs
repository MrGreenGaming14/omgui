use super::*;
use omgui_core::{DomWriter, MemorySink, NodeId, attr};

#[test]
fn the_goal_view_reads_the_objective_status_and_budget() {
    let sink = MemorySink::new();
    let writer = DomWriter::new(&sink);
    let root = writer.insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("s1")), (attr::HARNESS, Value::from("omp")),
        (attr::NODE, Value::from("n1")), (attr::CREATED, Value::from(1i64)),
        (attr::SCHEMA, Value::from(omgui_core::SCHEMA_VERSION as i64)),
    ], "").unwrap();
    writer.set(root, native_attr::OMP_GOAL_OBJECTIVE, "ship the thing").unwrap();
    writer.set(root, native_attr::OMP_GOAL_STATUS, "paused").unwrap();
    writer.set(root, native_attr::OMP_GOAL_TOKENS, 1200i64).unwrap();
    writer.set(root, native_attr::OMP_GOAL_BUDGET, 5000i64).unwrap();
    let goal = read(&sink.dom()).expect("an active goal");
    assert_eq!((goal.objective.as_str(), goal.status.as_str(), goal.budget), ("ship the thing", "paused", Some(5000)));
    assert_eq!(progress(&goal), "1.2k / 5k");
    writer.set(root, native_attr::OMP_GOAL_OBJECTIVE, "").unwrap();
    assert!(read(&sink.dom()).is_none());
}
