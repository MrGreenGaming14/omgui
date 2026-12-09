use super::*;

#[test]
fn canvas_fanout_boxes_keep_aggregate_progress() {
    let loaded = omgui_jam::graph::load_source(r#"
[[node]]
id = "plan"
prompt = "List work"
outcomes = ["ready"]
[[node]]
id = "worker"
run = ["check", "{{item}}"]
for_each = "plan.items"
outcomes = ["pass", "fail"]
[[node]]
id = "agent"
prompt = "Check {{item}}"
for_each = "plan.items"
outcomes = ["pass"]
[[node]]
id = "ordinary"
run = ["check"]
outcomes = ["pass", "fail"]
"#, &Default::default(), Default::default()).unwrap();
    let mut run = Run::new("canvas-progress", loaded, 8);
    run.start();
    run.done("plan", "ready", "", ["a", "b", "c"].map(String::from).to_vec()).unwrap();
    run.ended("plan");
    run.exited("worker[0]", Some(0), "");
    run.done("agent[0]", "pass", "", Vec::new()).unwrap();
    run.ended("agent[0]");
    let entry = omgui_jam::board::RunEntry {
        id: run.id.clone(), graph: "test".into(), record: run.to_record(), layout: None, created: 0,
    };
    let mut ui = RunUi::default();
    ui.refresh(&entry, None, &run, None);
    let mut scene = Scene {
        live: HashMap::from([
            ("worker[2]".into(), Live { text: "Checking worker".into(), progress: Some((3, 5)) }),
            ("agent[2]".into(), Live { text: "Checking agent item".into(), progress: None }),
            ("ordinary".into(), Live { text: "Checking ordinary program".into(), progress: Some((3, 5)) }),
        ]),
        ..Scene::default()
    };
    scene.scope(&run, &ui, run.loaded.top(), "", Point::ORIGIN, &Metrics::new(&for_theme(&Theme::Dark)), None);
    let node = |id| scene.nodes.iter().find(|node| node.id == id).unwrap();
    let worker = node("worker");
    assert_eq!((worker.caption.as_ref(), worker.progress, worker.state), ("1/3 done", None, NodeState::Running));
    let agent = node("agent");
    assert_eq!((agent.caption.as_ref(), agent.progress, agent.state), ("1/3 done", None, NodeState::Running));
    let ordinary = node("ordinary");
    assert_eq!((ordinary.caption.as_ref(), ordinary.progress), ("3/5  Checking ordinary program", Some((3, 5))));
}

#[test]
fn wheel_zoom_keeps_the_point_under_the_cursor_and_stops_at_the_limits() {
    let t = Transform { origin: Point::new(40.0, 30.0), scale: 1.0 };
    let at = Point::new(300.0, 200.0);
    let graph = |t: Transform| (at - t.origin) * (1.0 / t.scale);
    for steps in [1.0, -1.0, 2.5] {
        let zoomed = t.zoomed(at, steps).unwrap();
        assert!((zoomed.scale > t.scale) == (steps > 0.0));
        let (before, after) = (graph(t), graph(zoomed));
        assert!((before.x - after.x).abs() < 1e-3 && (before.y - after.y).abs() < 1e-3, "{before:?} vs {after:?}");
    }
    assert_eq!(Transform { scale: runs::MAX_SCALE, ..t }.zoomed(at, 1.0), None);
    assert_eq!(Transform { scale: runs::MIN_SCALE, ..t }.zoomed(at, -1.0), None);
}
