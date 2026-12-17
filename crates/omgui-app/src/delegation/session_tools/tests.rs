use super::*;

#[tokio::test]
async fn wait_rechecks_state_when_notified_and_times_out_with_the_current_states() {
    for completes in [false, true] {
        let (send, mut requests) = mpsc::channel(1);
        let timeout_ms = if completes { 1_000 } else { 0 };
        let waiting = tokio::spawn(wait(send, "parent".into(), WaitArgs { ids: vec!["child".into()], timeout_ms }));
        let mut state = State::default();
        let request = requests.recv().await.unwrap();
        assert!(matches!(&request.operation, super::super::Operation::Session(Operation::Wait(ids)) if ids == &["child"]));
        let events = state.subscribe(&["child".into()]);
        request.reply(Reply::Session(Ok(Answer::Wait(vec![working("child")], Some(events)))));
        if completes {
            state.notify();
            let request = requests.recv().await.unwrap();
            request.reply(Reply::Session(Ok(Answer::Wait(vec![json!({"id":"child","status":"done"})], None))));
        }
        let output = waiting.await.unwrap();
        let value: Json = serde_json::from_str(&output.joined_text()).unwrap();
        assert_eq!(value["timed_out"], !completes);
        assert_eq!(value["sessions"][0]["status"], if completes { "done" } else { "working" });
        assert!(state.waiters.unwrap().locked().is_empty());
    }
}

#[test]
fn cancelling_a_wait_does_not_unregister_other_listeners_or_replay_an_old_wake() {
    let mut state = State::default();
    let pair = ["a".into(), "b".into()];
    let first = state.subscribe(&pair);
    let other = state.subscribe(&pair[..1]);
    state.wake(Some("b"));
    let later = state.subscribe(&pair);
    assert!(first.receiver.has_changed().unwrap());
    drop(first);
    assert!(!later.receiver.has_changed().unwrap());
    assert!(!other.receiver.has_changed().unwrap());
    state.wake(Some("a"));
    assert!(later.receiver.has_changed().unwrap());
    assert!(other.receiver.has_changed().unwrap());
    drop(state);
    assert!(later.receiver.has_changed().is_err());
}

#[tokio::test]
async fn ready_and_mixed_waits_do_not_register_and_a_change_before_first_poll_is_observed() {
    use omgui_bus_api::NodeKey;
    use omgui_contracts_harness::SessionConfig;
    use omgui_harness::testing::ScriptedAdapter;

    let dir = tempfile::tempdir().unwrap();
    let app = crate::Application::open_local(dir.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &[]);
    for id in ["parent", "done", "busy"] {
        app.start("scripted", SessionConfig { session_id: id.into(), cwd: dir.path().into(), ..Default::default() }).await.unwrap();
    }
    let parent = app.library().live("parent").unwrap().writer;
    let root = parent.with_dom(|dom| dom.root().unwrap().id);
    let args = serde_json::from_value(json!({"task":"wait", "harness":"scripted"})).unwrap();
    for id in ["done", "busy"] {
        let job = app.try_orchestration(|runtime| {
            let _ = record_job(runtime, ParentJournal::Open(parent.clone()), JobRecord {
                id, parent: "parent", graph: true, args: &args, access: AccessLevel::ReadOnly,
                title: id, role: "", call: None, container: root, wait: None,
            }).unwrap();
            runtime.state.interop.live[id].job
        }).unwrap();
        record_lineage(&app.library().live(id).unwrap().writer, "parent", job, id, AccessLevel::ReadOnly).unwrap();
    }
    app.finish_delegation("done", JobStatus::Done, "finished".into());
    let writer = app.library().live("busy").unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    app.observe_orchestration("busy");
    let read = |ids: &[&str]| app.try_orchestration(|runtime| {
        let op = Operation::Wait(ids.iter().map(|id| id.to_string()).collect());
        handle(runtime, "parent", &op, AccessLevel::ReadOnly).unwrap().0
    }).unwrap();
    let held: Vec<_> = (0..32).map(|_| {
        let Answer::Wait(states, Some(events)) = read(&["busy"]) else { panic!("expected a pending wait") };
        assert_eq!(states[0]["status"], "working");
        events
    }).collect();
    let groups = app.try_orchestration(|r| r.state.interop.session_tools.waiters.clone().unwrap()).unwrap();
    let ready = |ids: &[&str]| {
        let reply = read(ids);
        assert!(matches!(reply, Answer::Wait(_, None)));
        let output = output(Some(Reply::Session(Ok(reply))));
        serde_json::from_str::<Json>(&output.joined_text()).unwrap()
    };
    for ids in [&["done"][..], &["done", "busy"]] {
        let value = ready(ids);
        assert_eq!(value["timed_out"], false);
        assert_eq!(value["sessions"][0]["status"], "done");
        assert_eq!(value["sessions"].as_array().unwrap().len(), ids.len());
        if ids.len() == 2 { assert_eq!(value["sessions"][1]["status"], "working"); }
        assert_eq!(groups.locked().len(), 1);
    }
    writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Waiting)).unwrap();
    app.observe_orchestration("busy");
    for events in &held { assert!(events.receiver.has_changed().unwrap()); }
    let value = ready(&["busy"]);
    assert_eq!(value["sessions"][0]["status"], "waiting_for_input");
    assert_eq!(groups.locked().len(), 1);
    drop(held);
    assert!(groups.locked().is_empty());
    app.shutdown().await.unwrap();
}
