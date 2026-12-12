use super::*;

#[tokio::test]
async fn wait_rechecks_state_when_notified_and_times_out_with_the_current_states() {
    for completes in [false, true] {
        let (send, mut requests) = mpsc::channel(1);
        let timeout_ms = if completes { 1_000 } else { 0 };
        let waiting = tokio::spawn(wait(send, "parent".into(), WaitArgs { ids: vec!["child".into()], timeout_ms }));
        let events = watch::Sender::default();
        let request = requests.recv().await.unwrap();
        assert!(matches!(&request.operation, super::super::Operation::Session(Operation::Wait(ids)) if ids == &["child"]));
        request.reply(Reply::Session(Ok(Answer::Wait(vec![working("child")], events.subscribe()))));
        if completes {
            events.send(()).unwrap();
            let request = requests.recv().await.unwrap();
            request.reply(Reply::Session(Ok(Answer::Output(response(json!({
                "sessions":[{"id":"child","status":"done"}], "timed_out":false
            }))))));
        }
        let output = waiting.await.unwrap();
        let value: Json = serde_json::from_str(&output.joined_text()).unwrap();
        assert_eq!(value["timed_out"], !completes);
        assert_eq!(value["sessions"][0]["status"], if completes { "done" } else { "working" });
    }
}

#[tokio::test]
async fn ready_and_mixed_waits_do_not_register_and_a_change_before_first_poll_is_observed() {
    use omgui_bus::NodeKey;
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
            let _ = record_job(runtime, id, "parent", ParentJournal::Open(parent.clone()), true, &args,
                AccessLevel::ReadOnly, id, "", None, root, None).unwrap();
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
        let Answer::Wait(states, events) = read(&["busy"]) else { panic!("expected a pending wait") };
        assert_eq!(states[0]["status"], "working");
        events
    }).collect();
    for ids in [&["done"][..], &["done", "busy"]] {
        let Answer::Output(output) = read(ids) else { panic!("ready result registered a waiter") };
        let value: Json = serde_json::from_str(&output.joined_text()).unwrap();
        assert_eq!(value["timed_out"], false);
        assert_eq!(value["sessions"][0]["status"], "done");
        assert_eq!(value["sessions"].as_array().unwrap().len(), ids.len());
        if ids.len() == 2 { assert_eq!(value["sessions"][1]["status"], "working"); }
        assert_eq!(app.try_orchestration(|r| r.state.interop.session_tools.waiters.len()).unwrap(), 32);
    }
    writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Waiting)).unwrap();
    app.observe_orchestration("busy");
    for events in &held { assert!(events.has_changed().unwrap()); }
    let Answer::Output(output) = read(&["busy"]) else { panic!("waiting child registered again") };
    let value: Json = serde_json::from_str(&output.joined_text()).unwrap();
    assert_eq!(value["sessions"][0]["status"], "waiting_for_input");
    assert_eq!(app.try_orchestration(|r| r.state.interop.session_tools.waiters.len()).unwrap(), 32);
    app.shutdown().await.unwrap();
}
