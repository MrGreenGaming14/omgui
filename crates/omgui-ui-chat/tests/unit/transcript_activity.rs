use super::{Message, State, rows};
use iced::Element;
use omgui_core::{Attrs, CallStatus, DecisionKind, DecisionStatus, Dom, Draft, ElementKind, IntoAttrs, JobKind, JobStatus, MessageKind, MessageStatus, NodeId, Role, TodoState, Value, answer, attr};

#[test]
fn activity_groups_stream_and_split_at_visible_boundaries() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let mut apply = |state: &mut State, draft| {
        let patch = dom.commit(draft, 0).unwrap();
        state.apply(&patch, &dom);
        patch.node
    };
    let session = apply(&mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("test")),
        (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()),
        (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let call = |parent, tool: &'static str| Draft::insert(parent, ElementKind::Call, [(attr::TOOL, tool)], "");
    let read = apply(&mut state, call(turn, "read"));
    let bash = apply(&mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, "bash"), (attr::CALL_ID, "command"), (attr::TITLE, "printf output"),
    ], ""));
    let result = apply(&mut state, Draft::insert(bash, ElementKind::Result, [(attr::IS_ERROR, true)], "command output"));
    let job = apply(&mut state, Draft::insert(turn, ElementKind::Job, [
        (attr::KIND, Value::from(JobKind::Shell)), (attr::ID, "command".into()),
        (attr::STATUS, JobStatus::Error.into()),
    ], ""));
    let _ = state.update(Message::Toggle(read));
    let _ = state.update(Message::ToggleActivityEntry(read));
    let grep = apply(&mut state, call(turn, "grep"));
    assert_eq!(state.items.len(), 1);
    assert_eq!(state.items[0].entries, [read, bash, job, grep]);
    assert_eq!(state.owner[&result], read);
    assert!(state.expanded.contains(&read));
    assert!(state.expanded_entries.contains(&read));
    let _ = state.update(Message::Toggle(read));
    assert!(!state.expanded.contains(&read));
    assert!(state.expanded_entries.contains(&read));

    let decision = apply(&mut state, Draft::Insert {
        parent: turn, index: Some(3), kind: ElementKind::Decision,
        attrs: [(attr::KIND, DecisionKind::Approval)].into_attrs(), text: String::new(),
    });
    assert_eq!(state.items.iter().map(|item| item.key).collect::<Vec<_>>(), [read, decision, grep]);
    assert_eq!(state.items[0].entries, [read, bash, job]);

    apply(&mut state, Draft::remove(decision));
    assert_eq!(state.items[0].entries, [read, bash, job, grep]);
    assert_eq!(state.owner[&grep], read);
    let message = apply(&mut state, Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "Update"));
    let after_message = apply(&mut state, call(turn, "grep"));
    let next_turn = apply(&mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let next_read = apply(&mut state, call(next_turn, "read"));
    assert_eq!(state.items.iter().map(|item| item.key).collect::<Vec<_>>(), [read, message, after_message, next_read]);

    let mut reloaded = State::default();
    reloaded.load(&dom);
    assert_eq!(reloaded.items, state.items);
    assert!(reloaded.expanded_entries.is_empty());

    let summary = "Read 1 file · Ran 1 command · Searched 1 pattern";
    let mut ui = iced_test::simulator(render(&reloaded, &dom));
    assert!(ui.find("running…").is_ok());
    assert!(ui.find("1 failed").is_ok());
    assert!(ui.find("Ran printf output").is_err());
    ui.click(summary).unwrap();
    assert_eq!(ui.into_messages().collect::<Vec<_>>(), [Message::Toggle(read)]);
    let _ = reloaded.update(Message::Toggle(read));

    let mut ui = iced_test::simulator(render(&reloaded, &dom));
    assert!(ui.find("command output").is_err());
    ui.click("Ran printf output").unwrap();
    assert_eq!(ui.into_messages().collect::<Vec<_>>(), [Message::ToggleActivityEntry(bash)]);
    let _ = reloaded.update(Message::ToggleActivityEntry(bash));
    let mut ui = iced_test::simulator(render(&reloaded, &dom));
    assert!(ui.find("command output").is_ok());
}

fn apply(dom: &mut Dom, state: &mut State, draft: Draft) -> NodeId {
    let patch = dom.commit(draft, 0).unwrap();
    state.apply(&patch, dom);
    patch.node
}
fn render<'a>(state: &'a State, dom: &'a Dom) -> Element<'a, Message> {
    let item = &state.items[0];
    rows::view(item, &state.cx(dom, item, false, false, None).unwrap(), &[], false)
}

fn assert_activity(state: &State, dom: &Dom, key: NodeId, visible: &[&str], hidden: &[&str]) {
    let item = &state.items[state.pos[&key]];
    let mut ui = iced_test::simulator(rows::view(item, &state.cx(dom, item, false, false, None).unwrap(), &[], false));
    for &text in visible { assert!(ui.find(text).is_ok(), "missing {text:?}"); }
    for &text in hidden { assert!(ui.find(text).is_err(), "unexpected {text:?}"); }
}

#[test]
fn linked_approval_updates_warm_activity_before_decision_status_and_on_replay() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("approval")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let call = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("bash")), (attr::TITLE, "printf output".into()),
        (attr::STATUS, CallStatus::Running.into()), (attr::STARTED, 1_000i64.into()),
    ], ""));
    let ran = "Ran printf output";
    let waiting = "Awaiting approval";
    let denied = "Denied — not run";
    assert_activity(&state, &dom, call, &[ran, "running…"], &[waiting, denied]);

    let decision = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Decision, [
        (attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::CALL, call.into()),
    ], "Allow tool: bash"));
    assert_activity(&state, &dom, call, &[waiting], &[ran, "running…", denied]);
    apply(&mut dom, &mut state, Draft::clear(decision, attr::CALL));
    assert_activity(&state, &dom, call, &[ran, "running…"], &[waiting]);
    apply(&mut dom, &mut state, Draft::set(decision, attr::CALL, call));
    assert_activity(&state, &dom, call, &[waiting], &[ran, "running…"]);

    apply(&mut dom, &mut state, Draft::set(decision, attr::ANSWER, Value::List(vec![answer::ALLOW_ONCE.into()])));
    assert_activity(&state, &dom, call, &[ran, "running…"], &[waiting, denied]);
    apply(&mut dom, &mut state, Draft::clear(decision, attr::ANSWER));
    assert_activity(&state, &dom, call, &[waiting], &[ran, "running…"]);
    apply(&mut dom, &mut state, Draft::set(decision, attr::ANSWER, Value::List(vec![answer::DENY.into()])));
    assert_activity(&state, &dom, call, &[denied], &[waiting, ran, "running…"]);
    apply(&mut dom, &mut state, Draft::set(decision, attr::STATUS, DecisionStatus::Answered));
    apply(&mut dom, &mut state, Draft::set(call, attr::ENDED, 4_000i64));
    let result = apply(&mut dom, &mut state, Draft::insert(call, ElementKind::Result, [(attr::IS_ERROR, true)], "Permission denied by user"));
    apply(&mut dom, &mut state, Draft::set(call, attr::STATUS, CallStatus::Error));
    assert_activity(&state, &dom, call, &[denied], &[ran, "1 failed", "running…", "3s", "Permission denied by user"]);

    let mut replay = State::default();
    replay.load(&dom);
    assert_activity(&replay, &dom, call, &[denied], &[ran, "1 failed", "3s"]);
    let _ = state.update(Message::Toggle(call));
    assert_activity(&state, &dom, call, &["Diagnostic", "Permission denied by user"], &[ran, "Error", "Failed", "1 failed", "3s"]);
    let _ = state.update(Message::Toggle(call));

    apply(&mut dom, &mut state, Draft::clear(decision, attr::STATUS));
    assert_activity(&state, &dom, call, &[denied], &[ran, "1 failed"]);
    apply(&mut dom, &mut state, Draft::remove(decision));
    assert_activity(&state, &dom, call, &[ran, "1 failed", "3s"], &[denied, waiting, "running…"]);
    apply(&mut dom, &mut state, Draft::set(result, attr::IS_ERROR, false));
    apply(&mut dom, &mut state, Draft::set(call, attr::STATUS, CallStatus::Done));
    assert_activity(&state, &dom, call, &[ran, "3s"], &[denied, waiting, "running…", "1 failed"]);
}

#[test]
fn mixed_activity_keeps_real_failure_and_running_work_beside_both_approval_states() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("mixed")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let completed = |tool, title| Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from(tool)), (attr::TITLE, Value::from(title)), (attr::STATUS, CallStatus::Done.into()),
        (attr::STARTED, 1_000i64.into()), (attr::ENDED, 3_000i64.into()),
    ], "");
    let failed = apply(&mut dom, &mut state, completed("bash", "earlier command"));
    apply(&mut dom, &mut state, Draft::insert(failed, ElementKind::Result, [(attr::IS_ERROR, true)], "real command error"));
    let running = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("read")), (attr::STATUS, CallStatus::Running.into()), (attr::STARTED, 1_000i64.into()),
    ], ""));
    for tool in ["edit", "write", "grep"] {
        apply(&mut dom, &mut state, completed(tool, "earlier work"));
    }
    let denied = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("bash")), (attr::TITLE, "denied command".into()),
        (attr::STATUS, CallStatus::Error.into()), (attr::STARTED, 10_000i64.into()), (attr::ENDED, 90_000i64.into()),
    ], ""));
    apply(&mut dom, &mut state, Draft::insert(denied, ElementKind::Result, [(attr::IS_ERROR, true)], "request denied"));
    let shell = |call, status| Draft::insert(turn, ElementKind::Job, [
        (attr::KIND, Value::from(JobKind::Shell)), (attr::CALL, Value::from(call)), (attr::STATUS, Value::from(status)),
    ], "");
    apply(&mut dom, &mut state, shell(denied, JobStatus::Error));
    let awaiting = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, "bash"), (attr::TITLE, "waiting command"), (attr::STATUS, "running"),
    ], ""));
    let waiting_decision = apply(&mut dom, &mut state, Draft::insert(awaiting, ElementKind::Decision, [
        (attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Waiting.into()),
    ], ""));
    // This job is in a different disclosure row from its call because the nested decision is a row.
    let waiting_job = apply(&mut dom, &mut state, shell(awaiting, JobStatus::Running));
    apply(&mut dom, &mut state, completed("read", "later work"));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Decision, [
        (attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Answered.into()),
        (attr::CALL, denied.into()), (attr::ANSWER, Value::List(vec![answer::DENY.into()])),
    ], ""));

    let summary = "Ran 1 command · Read 1 file · Edited 1 file · +2 more · Awaiting approval · Denied — not run";
    assert_activity(&state, &dom, failed, &[summary, "1 failed", "running…"], &["2 failed", "3 failed"]);
    assert_activity(&state, &dom, waiting_job, &["Read 1 file · Awaiting approval", "2s"], &["running…"]);
    apply(&mut dom, &mut state, Draft::set(running, attr::ENDED, 3_000i64));
    apply(&mut dom, &mut state, Draft::set(running, attr::STATUS, CallStatus::Done));
    let _ = state.update(Message::Toggle(failed));
    let _ = state.update(Message::ToggleActivityEntry(denied));
    assert_activity(&state, &dom, failed,
        &[summary, "1 failed", "2s", "Ran earlier command", "Awaiting approval", "waiting command", "Denied — not run", "denied command", "Diagnostic", "request denied"],
        &["running…", "failed", "2 failed", "Ran waiting command", "Ran denied command", "Error"]);

    apply(&mut dom, &mut state, Draft::set(waiting_decision, attr::ANSWER, Value::List(vec![answer::ALLOW_ONCE.into()])));
    assert_activity(&state, &dom, waiting_job, &["Ran 1 shell job · Read 1 file", "running…"], &["Read 1 file · Awaiting approval"]);
    assert_activity(&state, &dom, failed, &["Ran waiting command", "Denied — not run", "1 failed"], &["Awaiting approval", "2 failed"]);
}

#[test]
fn proposed_and_unanswered_commands_do_not_inflate_sibling_execution_on_replay() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("stopped")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let sibling = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("bash")), (attr::STATUS, CallStatus::Done.into()),
    ], ""));
    let other_tool = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("read")), (attr::STATUS, CallStatus::Done.into()),
    ], ""));
    let proposed = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("bash")), (attr::TITLE, "pwd".into()), (attr::STATUS, CallStatus::Pending.into()),
    ], ""));
    let pending = "Ran 1 command · Read 1 file · Proposed tool call";
    let awaiting = "Ran 1 command · Read 1 file · Awaiting approval";
    let cancelled = "Ran 1 command · Read 1 file · Cancelled — not run";
    assert_activity(&state, &dom, sibling, &[pending], &["running…", "1 failed"]);
    let _ = state.update(Message::Toggle(sibling));
    assert_activity(&state, &dom, sibling, &[pending, "Proposed tool call", "pwd"], &["Ran pwd", "running…"]);
    let _ = state.update(Message::Toggle(sibling));

    let job = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Job, [
        (attr::KIND, Value::from(JobKind::Shell)), (attr::CALL, proposed.into()), (attr::STATUS, JobStatus::Running.into()),
    ], ""));
    apply(&mut dom, &mut state, Draft::set(proposed, attr::STATUS, CallStatus::Running));
    let decision = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Decision, [
        (attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::CALL, proposed.into()),
    ], ""));
    assert_activity(&state, &dom, sibling, &[awaiting], &[pending, "running…"]);

    // A failing turn can close the call and its job as errors, despite never getting an answer.
    apply(&mut dom, &mut state, Draft::set(proposed, attr::STATUS, CallStatus::Error));
    apply(&mut dom, &mut state, Draft::set(job, attr::STATUS, JobStatus::Error));
    apply(&mut dom, &mut state, Draft::set(decision, attr::STATUS, DecisionStatus::Cancelled));
    let hidden = [awaiting, "Ran 2 commands · Read 1 file", "Denied — not run", "running…", "1 failed"];
    assert_activity(&state, &dom, sibling, &[cancelled], &hidden);
    let mut replay = State::default();
    replay.load(&dom);
    assert_activity(&replay, &dom, sibling, &[cancelled], &hidden);

    // Actual execution failures and cancellations still report their own outcomes.
    apply(&mut dom, &mut state, Draft::set(sibling, attr::STATUS, CallStatus::Error));
    assert_activity(&state, &dom, sibling, &[cancelled, "1 failed"], &["2 failed"]);
    apply(&mut dom, &mut state, Draft::set(sibling, attr::STATUS, CallStatus::Cancelled));
    apply(&mut dom, &mut state, Draft::set(other_tool, attr::STATUS, CallStatus::Cancelled));
    assert_activity(&state, &dom, sibling, &[cancelled, "cancelled"], &["1 failed"]);
}

#[test]
fn streaming_a_different_tool_keeps_visible_call_details_open() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("test")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let call = |tool: &'static str| Draft::insert(turn, ElementKind::Call, [(attr::TOOL, tool)], "");
    let read = apply(&mut dom, &mut state, call("read"));
    apply(&mut dom, &mut state, Draft::insert(read, ElementKind::Input, Attrs::new(), "first input"));
    apply(&mut dom, &mut state, Draft::insert(read, ElementKind::Result, Attrs::new(), "first result"));

    let mut ui = iced_test::simulator(render(&state, &dom));
    ui.click("Read 1 file").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }
    let second = apply(&mut dom, &mut state, call("read"));
    apply(&mut dom, &mut state, Draft::insert(second, ElementKind::Result, Attrs::new(), "second result"));
    {
        let mut ui = iced_test::simulator(render(&state, &dom));
        assert!(ui.find("first input").is_ok());
        assert!(ui.find("first result").is_ok());
        assert!(ui.find("second result").is_ok());
    }

    let bash = apply(&mut dom, &mut state, call("bash"));
    apply(&mut dom, &mut state, Draft::insert(bash, ElementKind::Input, Attrs::new(), "unopened command"));
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("Read 2 files · Ran 1 command").is_ok());
    assert!(ui.find("first input").is_ok());
    assert!(ui.find("first result").is_ok());
    assert!(ui.find("second result").is_ok());
    assert!(ui.find("unopened command").is_err());
}

#[test]
fn activity_counts_linked_and_independent_jobs() {
    for (harness, tool) in [("opencode", "task"), ("claude", "Agent"), ("codex", "spawn_agent"), ("omp", "bash")] {
        let mut dom = Dom::new();
        let mut insert = |parent, kind, attrs: Attrs| dom.commit(Draft::insert(parent, kind, attrs, ""), 0).unwrap().node;
        let session = insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from("s")), (attr::HARNESS, harness.into()),
            (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
        ].into_attrs());
        let turn = insert(session, ElementKind::Turn, Attrs::new());
        let call = insert(turn, ElementKind::Call, [
            (attr::TOOL, tool), (attr::STATUS, "error"), (attr::CALL_ID, "invocation"),
        ].into_attrs());
        insert(turn, ElementKind::Call, [(attr::TOOL, "read"), (attr::STATUS, "done")].into_attrs());
        if harness == "omp" {
            insert(turn, ElementKind::Job, [
                (attr::KIND, "shell"), (attr::STATUS, "error"), (attr::ID, "invocation"),
            ].into_attrs());
        } else if harness == "codex" {
            for receiver in ["child-a", "child-b"] {
                insert(turn, ElementKind::Job, [
                    (attr::KIND, Value::from(JobKind::Subagent)), (attr::STATUS, JobStatus::Error.into()),
                    (attr::ID, receiver.into()), (attr::AGENT, receiver.into()), (attr::CALL, call.into()),
                ].into_attrs());
            }
        } else {
            insert(call, ElementKind::Job, [
                (attr::KIND, Value::from(JobKind::Subagent)), (attr::STATUS, JobStatus::Error.into()), (attr::CALL, call.into()),
            ].into_attrs());
        }
        // Native job IDs can collide with a call ID without linking the two.
        insert(turn, ElementKind::Job, [
            (attr::KIND, "subagent"), (attr::STATUS, "error"), (attr::ID, "invocation"),
        ].into_attrs());
        let mut state = State::default();
        state.load(&dom);
        assert_eq!(state.items.len(), 1);
        let item = &state.items[0];
        let cx = state.cx(&dom, item, false, false, None).unwrap();
        let mut ui = iced_test::simulator(rows::view(item, &cx, &[], false));
        let label = match harness {
            "omp" => "Ran 1 command · Read 1 file · Ran 1 agent",
            "codex" => "Ran 3 agents · Read 1 file",
            _ => "Ran 2 agents · Read 1 file",
        };
        assert!(ui.find(label).is_ok(), "{harness}");
        assert!(ui.find("2 failed").is_ok(), "{harness}");
        assert!(ui.find("running…").is_err(), "{harness}");
    }
}

#[test]
fn updating_a_tool_name_preserves_open_details() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("s")), (attr::HARNESS, "acp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let call = || Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "other")], "");
    let first = apply(&mut dom, &mut state, call());
    let second = apply(&mut dom, &mut state, call());
    apply(&mut dom, &mut state, Draft::insert(first, ElementKind::Input, Attrs::new(), "first input"));
    apply(&mut dom, &mut state, Draft::insert(second, ElementKind::Result, Attrs::new(), "second result"));
    let mut ui = iced_test::simulator(render(&state, &dom));
    ui.click("other 2 calls").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }

    apply(&mut dom, &mut state, Draft::set(first, attr::TOOL, "read"));
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("first input").is_ok());
    assert!(ui.find("second result").is_ok());
    ui.click("Read 1 file").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }

    // A late rename can make the group homogeneous and then mixed again.
    for tool in ["read", "grep"] {
        apply(&mut dom, &mut state, Draft::set(second, attr::TOOL, tool));
        let mut ui = iced_test::simulator(render(&state, &dom));
        assert!(ui.find("first input").is_err(), "{tool}");
        assert!(ui.find("second result").is_ok(), "{tool}");
    }
}

#[test]
fn thousand_action_run_pages_chronologically_and_refreshes_its_cached_summary() {
    fn apply(state: &mut State, dom: &mut Dom, draft: Draft) -> NodeId {
        let patch = dom.commit(draft, 0).unwrap();
        state.apply(&patch, dom);
        patch.node
    }
    fn render<'a>(state: &'a State, dom: &'a Dom) -> Element<'a, Message> {
        let item = &state.items[0];
        rows::view(item, &state.cx(dom, item, false, false, None).unwrap(), &[], false)
    }
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut state, &mut dom, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("long")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut state, &mut dom, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    for i in 0..1000 {
        let tool = if i % 2 == 0 { "read" } else { "edit" };
        apply(&mut state, &mut dom, Draft::insert(turn, ElementKind::Call, [
            (attr::TOOL, Value::from(tool)), (attr::TITLE, format!("file-{i}").into()),
            (attr::STATUS, "done".into()),
        ], ""));
    }
    assert_eq!(state.items.len(), 1);
    let key = state.items[0].key;
    let last = state.items[0].entries[999];
    assert!(state.activities[&key].summary.get().is_none());
    drop(render(&state, &dom));
    assert!(state.activities[&key].summary.get().is_some());
    let _ = state.update(Message::Toggle(key));
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("1–32 of 1000").is_ok());
    assert!(ui.find("Edited file-31").is_ok());
    assert!(ui.find("Read file-32").is_err());
    ui.click("Next").unwrap();
    let message = ui.into_messages().next().unwrap();
    assert_eq!(message, Message::ActivityPage(key, 1));
    let _ = state.update(message);
    for page in 1..1000usize.div_ceil(super::ACTIVITY_PAGE_SIZE) {
        let _ = state.update(Message::ActivityPage(key, page));
        let range = state.activities[&key].range(1000);
        assert_eq!(range.start, page * super::ACTIVITY_PAGE_SIZE);
        assert!(range.len() <= super::ACTIVITY_PAGE_SIZE);
    }
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("993–1000 of 1000").is_ok());
    assert!(ui.find("Read file-0").is_err());
    ui.click("Edited file-999").unwrap();
    assert_eq!(ui.into_messages().next(), Some(Message::ToggleActivityEntry(last)));

    let _ = state.update(Message::Toggle(key));
    let result = apply(&mut state, &mut dom, Draft::insert(last, ElementKind::Result, [(attr::IS_ERROR, false)], ""));
    drop(render(&state, &dom));
    apply(&mut state, &mut dom, Draft::append(result, "output"));
    assert!(state.activities[&key].summary.get().is_some());
    apply(&mut state, &mut dom, Draft::set(result, attr::IS_ERROR, true));
    assert!(state.activities[&key].summary.get().is_none());
    assert!(iced_test::simulator(render(&state, &dom)).find("1 failed").is_ok());
    apply(&mut state, &mut dom, Draft::set(key, attr::STATUS, "running"));
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("running…").is_ok());
    assert!(ui.find("1 failed").is_ok());
}

#[test]
fn paging_from_the_tail_scrolls_to_the_activity_header() {
    let mut dom = Dom::new();
    let mut insert = |draft| dom.commit(draft, 0).unwrap().node;
    let session = insert(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("paged")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = insert(Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let before = insert(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::User)], "Read files"));
    let key = insert(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "read")], ""));
    for _ in 0..super::ACTIVITY_PAGE_SIZE {
        insert(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "read")], ""));
    }

    let mut state = State::default();
    state.load(&dom);
    let _ = state.update(Message::Toggle(key));
    let _ = state.update(Message::Measured { key: before, height: 160.0 });
    let _ = state.update(Message::ActivityPage(key, 1));
    let _ = state.update(Message::Measured { key, height: 600.0 });
    let metrics = |offset, content| super::ScrollMetrics { offset, viewport: 400.0, content };
    let _ = state.update(Message::Scrolled { metrics: metrics(160.0, 760.0), direct: false });
    let _ = state.update(Message::Scrolled { metrics: metrics(360.0, 760.0), direct: true });
    assert!(state.follow);

    let task = state.update(Message::ActivityPage(key, 0));
    assert!(iced_runtime::task::into_stream(task).is_some());
    assert_eq!(state.saved_scroll(), Some(160.0));
    let _ = state.update(Message::Measured { key, height: 5000.0 });
    // A viewport notification for the previous page can precede the scroll operation.
    let retry = state.update(Message::Scrolled { metrics: metrics(360.0, 5160.0), direct: false });
    assert!(iced_runtime::task::into_stream(retry).is_some());
    let _ = state.update(Message::Scrolled { metrics: metrics(160.0, 5160.0), direct: false });
    assert_eq!(state.saved_scroll(), Some(160.0));
    assert!(state.restoring.is_none());
}

#[test]
fn regrouping_keeps_inspected_details_on_the_visible_page() {
    for tool in ["read", "bash"] {
        let mut dom = Dom::new();
        let mut state = State::default();
        let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()),
            (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
        ], ""));
        let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
        let call = |tool: &'static str| Draft::insert(turn, ElementKind::Call, [(attr::TOOL, tool)], "");
        for _ in 0..=super::ACTIVITY_PAGE_SIZE {
            let read = apply(&mut dom, &mut state, call("read"));
            apply(&mut dom, &mut state, Draft::insert(read, ElementKind::Result, Attrs::new(), "closed result"));
        }
        let boundary = || Draft::Insert {
            parent: turn, index: Some((super::ACTIVITY_PAGE_SIZE + 1) as u32), kind: ElementKind::Decision,
            attrs: [(attr::KIND, DecisionKind::Approval)].into_attrs(), text: String::new(),
        };
        let decision = apply(&mut dom, &mut state, boundary());
        let inspected = apply(&mut dom, &mut state, call(tool));
        apply(&mut dom, &mut state, Draft::insert(inspected, ElementKind::Input, Attrs::new(), "inspected input"));
        let _ = state.update(Message::Toggle(inspected));

        apply(&mut dom, &mut state, Draft::remove(decision));
        let mut ui = iced_test::simulator(render(&state, &dom));
        assert!(ui.find("inspected input").is_ok());
        assert!(ui.find("closed result").is_err());
        drop(ui);

        apply(&mut dom, &mut state, boundary());
        assert!(!state.expanded.contains(&state.items[0].key));
        let item = &state.items[2];
        let mut ui = iced_test::simulator(rows::view(item, &state.cx(&dom, item, false, false, None).unwrap(), &[], false));
        assert!(ui.find("inspected input").is_ok());
    }
}

#[test]
fn thoughts_and_calls_between_messages_fold_into_one_timed_run() {
    use chrono::{Local, TimeZone};
    use omgui_core::{CallStatus, MessageKind, MessageStatus};
    let start = Local.from_local_datetime(&Local::now().date_naive().and_hms_opt(14, 2, 31).unwrap()).single().unwrap().timestamp_millis();
    let mut dom = Dom::new();
    let mut state = State::default();
    fn at(dom: &mut Dom, state: &mut State, draft: Draft, ts: i64) -> NodeId {
        let patch = dom.commit(draft, ts).unwrap();
        state.apply(&patch, dom);
        patch.node
    }
    let session = at(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()), (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""), start);
    let turn = at(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""), start);
    let user = at(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::User)], "numbers?"), start);
    let thought = |status: MessageStatus| Draft::insert(turn, ElementKind::Message, [
        (attr::ROLE, Value::from(Role::Assistant)), (attr::KIND, MessageKind::Thinking.into()), (attr::STATUS, status.into()),
    ], "pondering the numbers");
    let first = at(&mut dom, &mut state, thought(MessageStatus::Streaming), start + 1_000);
    {
        let mut ui = iced_test::simulator(rows::view(&state.items[1], &state.cx(&dom, &state.items[1], false, false, None).unwrap(), &[], false));
        assert!(ui.find("Thinking…").is_ok(), "a lone thought still reads as a thought");
    }
    at(&mut dom, &mut state, Draft::set(first, attr::STATUS, MessageStatus::Done), start + 2_000);
    let call = || Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("bash")), (attr::STATUS, CallStatus::Done.into()), (attr::STARTED, (start + 3_000).into()), (attr::ENDED, (start + 4_000).into()),
    ], "");
    at(&mut dom, &mut state, call(), start + 3_000);
    let second = at(&mut dom, &mut state, thought(MessageStatus::Done), start + 5_000);
    at(&mut dom, &mut state, call(), start + 6_000);
    let reply = at(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "Here they are."), start + 7_000);

    assert_eq!(state.items.iter().map(|item| item.key).collect::<Vec<_>>(), [user, first, reply], "one run between the two messages");
    assert_eq!(state.items[1].entries.len(), 4);
    let mut reloaded = State::default();
    reloaded.load(&dom);
    assert_eq!(reloaded.items, state.items);

    let run = &state.items[1];
    let mut ui = iced_test::simulator(rows::view(run, &state.cx(&dom, run, false, false, None).unwrap(), &[], false));
    assert!(ui.find("14:02:32").is_ok(), "the run shows when it began");
    assert!(ui.find("pondering the numbers").is_err());
    ui.click("Ran 2 commands · 2 thoughts").unwrap();
    assert_eq!(ui.into_messages().collect::<Vec<_>>(), [Message::Toggle(first)]);
    let _ = state.update(Message::Toggle(first));

    let run = &state.items[1];
    let mut ui = iced_test::simulator(rows::view(run, &state.cx(&dom, run, false, false, None).unwrap(), &[], false));
    assert!(ui.find("14:02:36").is_ok(), "each thought inside the run shows its own time");
    assert!(ui.find("pondering the numbers").is_err(), "thoughts stay folded individually");
    ui.click("Thought").unwrap();
    assert_eq!(ui.into_messages().collect::<Vec<_>>(), [Message::ToggleActivityEntry(first)]);
    let _ = state.update(Message::ToggleActivityEntry(second));
    let run = &state.items[1];
    let mut ui = iced_test::simulator(rows::view(run, &state.cx(&dom, run, false, false, None).unwrap(), &[], false));
    assert!(ui.find("pondering the numbers").is_ok());
}

#[test]
fn quiet_transcript_discloses_routine_details_without_hiding_work_or_decisions() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("quiet")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let todo = |id, status, text| Draft::insert(session, ElementKind::Todo, [(attr::ID, id), (attr::STATE, status), (attr::ORIGIN, "harness")], text);
    let finished = apply(&mut dom, &mut state, todo("one", "done", "Prepare the old notes"));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "Prose remains readable"));
    let work = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("bash")), (attr::TITLE, "check the notes".into()), (attr::STATUS, "done".into()),
        (attr::STARTED, 10i64.into()), (attr::ENDED, 123_010i64.into()),
    ], ""));
    apply(&mut dom, &mut state, Draft::insert(work, ElementKind::Result, Attrs::new(), "Completed command output"));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Decision, [(attr::KIND, DecisionKind::Approval)], ""));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, "read"), (attr::TITLE, "current work"), (attr::STATUS, "running"),
    ], ""));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [
        (attr::ROLE, Value::from(Role::System)), (attr::BY, "retry".into()), (attr::STATUS, MessageStatus::Done.into()),
    ], "Retry succeeded on attempt 2"));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [
        (attr::ROLE, Value::from(Role::System)), (attr::BY, "fallback".into()),
        (attr::STATUS, MessageStatus::Done.into()), (attr::KIND, MessageKind::Warning.into()),
    ], "Fallback requires attention"));
    apply(&mut dom, &mut state, todo("two", "done", "Archive a draft"));
    let active = apply(&mut dom, &mut state, todo("three", "in_progress", "Review the new notes"));

    fn render<'a>(state: &'a State, dom: &'a Dom) -> iced_test::Simulator<'a, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(720.0, 800.0),
            state.view(dom, 0.0, true, None, |_| false, &[], &[], |m| m, |_| omgui_ui_kit::widgets::plain("Approve current work", omgui_ui_kit::theme::TextRole::Body).into()))
    }
    let mut ui = render(&state, &dom);
    for visible in ["Prose remains readable", "Approve current work", "Read current work", "running…", "Fallback requires attention", "Review the new notes"] {
        assert!(ui.find(visible).is_ok(), "{visible}");
    }
    for hidden in ["2m 3s", "Completed command output", "Retry succeeded on attempt 2", "Prepare the old notes", "Archive a draft"] {
        assert!(ui.find(hidden).is_err(), "{hidden}");
    }
    for summary in ["2 completed tasks", "Ran check the notes", "Retry completed"] { ui.click(summary).unwrap(); }
    let toggles: Vec<_> = ui.into_messages().filter(|msg| matches!(msg, Message::Toggle(_))).collect();
    assert_eq!(toggles.len(), 3);
    for toggle in toggles { let _ = state.update(toggle); }
    let mut ui = render(&state, &dom);
    for visible in ["2m 3s", "Completed command output", "Retry succeeded on attempt 2", "Prepare the old notes", "Archive a draft"] {
        assert!(ui.find(visible).is_ok(), "{visible}");
    }
    drop(ui);

    let _ = state.update(Message::Toggle(finished));
    apply(&mut dom, &mut state, Draft::set(active, attr::STATE, TodoState::Done));
    let mut ui = render(&state, &dom);
    assert!(ui.find("Review the new notes").is_err());
    ui.click("3 completed tasks").unwrap();
    assert!(ui.into_messages().any(|msg| msg == Message::Toggle(finished)));
}

#[test]
fn folding_todo_details_above_a_long_transcript_keeps_the_same_scroll_anchor() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("scroll")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let todo = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Todo, [(attr::ID, "task"), (attr::STATE, "done")], "A task above the viewport"));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let mut anchor = turn;
    for i in 0..350 {
        let key = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], format!("Reply number {i}")));
        if i == 120 { anchor = key; }
    }

    let _ = state.update(Message::Toggle(todo));
    let _ = state.update(Message::Measured { key: todo, height: 140.0 });
    let at = state.pos[&anchor];
    let offset = state.heights.borrow().prefix(at) as f32;
    let _ = state.restore(Some(offset));
    let _ = state.update(Message::Toggle(todo));
    let scroll = state.update(Message::Measured { key: todo, height: 40.0 });
    assert!(iced_runtime::task::into_stream(scroll).is_some());
    assert_eq!(state.saved_scroll(), Some(offset - 100.0));
    let heights = state.heights.borrow();
    assert_eq!(heights.prefix(at) as f32, offset - 100.0);
    assert!(state.window(&heights, state.hidden_todo.get()).contains(&at));
    assert_eq!(state.items[at].key, anchor);
}

#[test]
fn removing_the_first_live_todo_keeps_the_list_fold_and_leaves_plan_steps_inline() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("tasks")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let todo = |id, text| Draft::insert(session, ElementKind::Todo, [(attr::ID, id), (attr::STATE, "done"), (attr::ORIGIN, "harness")], text);
    let first = apply(&mut dom, &mut state, todo("one", "Old task"));
    apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Todo, [(attr::STATE, "in_progress")], "Plan step"));
    apply(&mut dom, &mut state, todo("two", "Retained task"));
    let _ = state.update(Message::Toggle(first));
    apply(&mut dom, &mut state, Draft::remove(first));

    let render = |with_composer| {
        let tasks = if with_composer { omgui_core::current_todos(&dom) } else { Vec::new() };
        iced_test::simulator(state.view(&dom, 0.0, true, None, |_| false, &[], &tasks, |m| m, |_| iced::widget::space().into()))
    };
    let mut transcript = render(false);
    assert!(transcript.find("Retained task").is_ok());
    assert!(transcript.find("Plan step").is_ok());
    assert!(transcript.find("Old task").is_err());
    let mut with_composer = render(true);
    assert!(with_composer.find("Retained task").is_err());
    assert!(with_composer.find("Plan step").is_ok());
}
#[test]
fn configured_expansion_opens_mixed_completed_groups_and_their_entries() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [
        (attr::ROLE, Value::from(Role::Assistant)), (attr::KIND, MessageKind::Thinking.into()),
        (attr::STATUS, MessageStatus::Done.into()),
    ], "pondering the numbers"));
    let read = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "read")], ""));
    apply(&mut dom, &mut state, Draft::insert(read, ElementKind::Input, Attrs::new(), "read input"));
    let bash = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "bash")], ""));
    apply(&mut dom, &mut state, Draft::insert(bash, ElementKind::Result, Attrs::new(), "bash output"));

    let key = state.items[0].key;
    assert!(state.items[0].mixed);
    let mut ui = iced_test::simulator(render(&state, &dom));
    for hidden in ["pondering the numbers", "read input", "bash output"] {
        assert!(ui.find(hidden).is_err(), "{hidden} stays folded without the setting");
    }
    drop(ui);

    state.set_expand_activity(true, Some(&dom));
    let mut ui = iced_test::simulator(render(&state, &dom));
    for visible in ["pondering the numbers", "read input", "bash output"] {
        assert!(ui.find(visible).is_ok(), "{visible} shows under configured expansion");
    }
    ui.click("Read 1 file · Ran 1 command · 1 thought").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }
    assert!(state.collapsed.contains(&key), "folding under configured expansion stays folded");
    let mut ui = iced_test::simulator(render(&state, &dom));
    for hidden in ["pondering the numbers", "read input", "bash output"] {
        assert!(ui.find(hidden).is_err(), "{hidden} hides after folding the group");
    }
}

#[test]
fn configured_expansion_preserves_manual_disclosure_from_before_the_setting() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let thought = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [
        (attr::ROLE, Value::from(Role::Assistant)), (attr::KIND, MessageKind::Thinking.into()),
        (attr::STATUS, MessageStatus::Done.into()),
    ], "pondering the numbers"));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "read")], ""));
    apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "bash")], ""));
    let key = state.items[0].key;

    let mut ui = iced_test::simulator(render(&state, &dom));
    ui.click("Read 1 file · Ran 1 command · 1 thought").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }
    assert!(state.expanded.contains(&key));
    let mut ui = iced_test::simulator(render(&state, &dom));
    ui.click("Thought").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }
    assert!(state.expanded_entries.contains(&thought));

    state.set_expand_activity(true, Some(&dom));
    assert!(iced_test::simulator(render(&state, &dom)).find("pondering the numbers").is_ok(), "explicit opens survive the toggle on");
    state.set_expand_activity(false, Some(&dom));
    assert!(iced_test::simulator(render(&state, &dom)).find("pondering the numbers").is_ok(), "disclosure made while off is not disturbed by toggling");

    // While on, closing the entry sticks in the folded set instead of touching the manual record.
    state.set_expand_activity(true, Some(&dom));
    let mut ui = iced_test::simulator(render(&state, &dom));
    ui.click("Thought").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }
    assert!(iced_test::simulator(render(&state, &dom)).find("pondering the numbers").is_err());
    state.set_expand_activity(false, Some(&dom));
    assert!(iced_test::simulator(render(&state, &dom)).find("pondering the numbers").is_ok(), "a fold in the expanded view does not change the usual view");
}

#[test]
fn configured_expansion_streams_live_and_later_inserts_but_respects_manual_folds() {
    use omgui_core::TurnStatus;
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("live")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running.as_str())], ""));
    state.set_expand_activity(true, Some(&dom));

    let read = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "read")], ""));
    apply(&mut dom, &mut state, Draft::insert(read, ElementKind::Result, Attrs::new(), "read output"));
    let key = state.items[0].key;
    assert!(state.live.contains(&key));
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("read output").is_ok());
    ui.click("Read 1 file").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }
    assert!(state.collapsed.contains(&key));

    let grep = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "grep")], ""));
    apply(&mut dom, &mut state, Draft::insert(grep, ElementKind::Result, Attrs::new(), "grep output"));
    assert!(state.items[0].mixed, "the new tool joins the same run and makes it mixed");
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("grep output").is_err(), "a later insert stays inside the manually folded group");
    drop(ui);

    let mut ui = iced_test::simulator(render(&state, &dom));
    ui.click("Read 1 file · Searched 1 pattern").unwrap();
    for message in ui.into_messages().collect::<Vec<_>>() { let _ = state.update(message); }
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("read output").is_ok());
    assert!(ui.find("grep output").is_ok());
    drop(ui);

    apply(&mut dom, &mut state, Draft::set(turn, attr::STATUS, TurnStatus::Done.as_str()));
    assert!(!state.live.contains(&key));
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("read output").is_ok(), "a completed turn stays expanded under configured expansion");
    assert!(ui.find("grep output").is_ok());
}

#[test]
fn configured_expansion_reestimates_only_activity_heights() {
    let mut dom = Dom::new();
    let session = dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("heights")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""), 0).unwrap().node;
    dom.commit(Draft::insert(session, ElementKind::Todo, [(attr::STATE, "done")], "prepare notes"), 0).unwrap();
    let turn = dom.commit(Draft::insert(session, ElementKind::Turn, Attrs::new(), ""), 0).unwrap().node;
    dom.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "A reply"), 0).unwrap();
    let call = dom.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "read")], ""), 0).unwrap().node;
    dom.commit(Draft::insert(call, ElementKind::Result, Attrs::new(), "output"), 0).unwrap();
    let mut state = State::default();
    state.load(&dom);

    let todo = state.items.iter().position(|i| i.kind == super::ItemKind::Todo).unwrap();
    let activity = state.items.iter().position(|i| i.kind == super::ItemKind::Activity).unwrap();
    let assistant = state.items.iter().position(|i| i.kind == super::ItemKind::Assistant).unwrap();
    let height = |state: &State, i: usize| state.heights.borrow().get(i).unwrap();
    let before = [height(&state, todo), height(&state, activity), height(&state, assistant)];
    let key = state.items[activity].key;
    let _ = state.measure(key, 400.0);

    state.set_expand_activity(true, Some(&dom));
    assert!(!state.measured.contains_key(&key), "activity measurements drop with the setting");
    assert!(height(&state, activity) > before[1], "expanded activity estimates grow: {} > {}", height(&state, activity), before[1]);
    assert!(height(&state, activity) < 400.0, "the stale measured height is not reused");
    assert_eq!(height(&state, todo), before[0]);
    assert_eq!(height(&state, assistant), before[2]);

    state.set_expand_activity(false, Some(&dom));
    assert_eq!(height(&state, activity), before[1], "turning the setting off restores the collapsed estimate");
    assert_eq!(height(&state, todo), before[0]);
    assert_eq!(height(&state, assistant), before[2]);
}

#[test]
fn configured_expansion_keeps_paging_and_long_content_truncation() {
    let mut dom = Dom::new();
    let mut state = State::default();
    let session = apply(&mut dom, &mut state, Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("paged")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()), (attr::CREATED, 0i64.into()),
    ], ""));
    let turn = apply(&mut dom, &mut state, Draft::insert(session, ElementKind::Turn, Attrs::new(), ""));
    let first = apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
        (attr::TOOL, "read"), (attr::TITLE, "file-0"),
    ], ""));
    apply(&mut dom, &mut state, Draft::insert(first, ElementKind::Result, Attrs::new(), &format!("{}\ntail marker", "line\n".repeat(50))));
    for i in 1..34 {
        let tool = if i % 2 == 0 { "read" } else { "edit" };
        apply(&mut dom, &mut state, Draft::insert(turn, ElementKind::Call, [
            (attr::TOOL, Value::from(tool)), (attr::TITLE, Value::from(format!("file-{i}"))),
        ], ""));
    }
    state.set_expand_activity(true, Some(&dom));
    assert_eq!(state.items[0].entries.len(), 34);
    let mut ui = iced_test::simulator(render(&state, &dom));
    assert!(ui.find("1–32 of 34").is_ok(), "pagination still bounds an expanded run");
    assert!(ui.find("Edited file-31").is_ok());
    assert!(ui.find("Read file-32").is_err(), "entries beyond the page stay out");
    assert!(ui.find("tail marker").is_err(), "long results stay truncated inside an expanded entry");
}
