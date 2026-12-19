use omgui_contracts_harness::session_activity::*;
use omgui_core::DomEdit;
use omgui_core_api::{Dom, JobKind};
use omgui_contracts_harness::agent_run::{Activity, RunDetails, RunResult, RunRetry, RunTool};
use omgui_core_api::{Draft, ElementKind, Value, attr, schema::native_attr};
use omgui_core_api::NodeId;

fn session_dom() -> (Dom, NodeId, NodeId) {
    let mut dom = Dom::new();
    let root = dom
        .commit(
            Draft::insert(
                omgui_core_api::DOCUMENT,
                ElementKind::Session,
                [
                    (attr::ID, Value::from("parent")),
                    (attr::HARNESS, "omp".into()),
                    (attr::NODE, "node".into()),
                    (attr::CREATED, 0_i64.into()),
                ],
                "",
            ),
            0,
        )
        .unwrap()
        .node;
    let turn = dom
        .commit(Draft::insert(root, ElementKind::Turn, [] as [(&str, Value); 0], ""), 0)
        .unwrap()
        .node;
    (dom, root, turn)
}

#[test]
fn recent_jobs_orders_newest_started_first_with_unstarted_first_and_reverse_doc_ties() {
    let (mut dom, root, _) = session_dom();
    for (title, started) in [
        ("a", Some(1)),
        ("b", Some(3)),
        ("none", None),
        ("c", Some(2)),
        ("d", Some(3)),
    ] {
        let mut attrs: Vec<(&str, Value)> = vec![(attr::KIND, "shell".into()), (attr::TITLE, title.into())];
        attrs.extend(started.map(|s| (attr::STARTED, Value::Int(s))));
        dom.commit(Draft::insert(root, ElementKind::Job, attrs, ""), 0).unwrap();
    }
    let order: Vec<_> = recent_jobs(&dom, JobKind::Shell)
        .into_iter()
        .map(|n| n.str_attr(attr::TITLE).unwrap())
        .collect();
    assert_eq!(order, ["none", "d", "b", "c", "a"]);
}

#[test]
fn latest_subagent_jobs_deduplicates_resumed_runs_and_preserves_newest_first() {
    let (mut dom, _, turn) = session_dom();
    let call = dom
        .commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "task")], ""), 0)
        .unwrap()
        .node;
    dom.commit(
        Draft::insert(
            call,
            ElementKind::Job,
            [
                (attr::KIND, Value::from("subagent")),
                (attr::ID, "oak".into()),
                (attr::TITLE, "Oak first".into()),
                (attr::STARTED, 100_i64.into()),
            ],
            "",
        ),
        0,
    )
    .unwrap();
    dom.commit(
        Draft::insert(
            call,
            ElementKind::Job,
            [
                (attr::KIND, Value::from("subagent")),
                (attr::ID, "elm".into()),
                (attr::TITLE, "Elm".into()),
                (attr::STARTED, 200_i64.into()),
            ],
            "",
        ),
        0,
    )
    .unwrap();
    dom.commit(
        Draft::insert(
            call,
            ElementKind::Job,
            [
                (attr::KIND, Value::from("subagent")),
                (attr::ID, "oak".into()),
                (attr::TITLE, "Oak resumed".into()),
                (attr::STARTED, 300_i64.into()),
            ],
            "",
        ),
        0,
    )
    .unwrap();

    let titles: Vec<_> = latest_subagent_jobs(&dom)
        .into_iter()
        .map(|n| n.str_attr(attr::TITLE).unwrap())
        .collect();
    assert_eq!(titles, ["Oak resumed", "Elm"]);
}

#[test]
fn presence_and_waiting_order_keep_running_before_waiting_for_input() {
    let (mut dom, _, turn) = session_dom();
    let call = dom
        .commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "wait"), (attr::STATUS, "running")], ""), 0)
        .unwrap()
        .node;
    dom.commit(
        Draft::insert(
            call,
            ElementKind::Job,
            [
                (attr::KIND, Value::from("subagent")),
                (attr::ID, "blocked".into()),
                (attr::TITLE, "Blocked".into()),
                (attr::DELEGATED_ACCESS, "ask".into()),
                (attr::SESSION, "child-blocked".into()),
                (attr::STATUS, "running".into()),
                (attr::WAITING_FOR_INPUT, true.into()),
                (attr::STARTED, 300_i64.into()),
            ],
            "",
        ),
        0,
    )
    .unwrap();
    dom.commit(
        Draft::insert(
            call,
            ElementKind::Job,
            [
                (attr::KIND, Value::from("subagent")),
                (attr::ID, "running".into()),
                (attr::TITLE, "Running".into()),
                (attr::DELEGATED_ACCESS, "read-only".into()),
                (attr::SESSION, "child-running".into()),
                (attr::STATUS, "running".into()),
                (attr::STARTED, 100_i64.into()),
            ],
            "",
        ),
        0,
    )
    .unwrap();
    dom.commit(
        Draft::insert(
            call,
            ElementKind::Job,
            [
                (attr::KIND, Value::from("subagent")),
                (attr::ID, "idle".into()),
                (attr::TITLE, "Idle".into()),
                (attr::DELEGATED_ACCESS, "read-only".into()),
                (attr::SESSION, "child-idle".into()),
                (attr::STATUS, "done".into()),
                (attr::STARTED, 50_i64.into()),
            ],
            "",
        ),
        0,
    )
    .unwrap();

    let snapshot = project_session_activity("parent", &dom, true, 1_000, |child| match child {
        "child-blocked" | "child-running" => (ChildSessionState::Busy, true),
        "child-idle" => (ChildSessionState::Idle, true),
        _ => (ChildSessionState::Asleep, false),
    });

    assert!(snapshot.wait_blocked);
    let live: Vec<_> = snapshot
        .agents
        .iter()
        .filter(|a| a.presence == AgentPresence::Live)
        .map(|a| a.title.as_str())
        .collect();
    assert_eq!(live, ["Running", "Blocked"]);
    assert!(snapshot.agents.iter().all(|a| a.presence != AgentPresence::Live || a.waiting_on));
    let idle: Vec<_> = snapshot
        .agents
        .iter()
        .filter(|a| a.presence == AgentPresence::Idle)
        .map(|a| a.title.as_str())
        .collect();
    assert_eq!(idle, ["Idle"]);
}

#[test]
fn finished_agent_details_keep_reported_zeros_omit_live_activity_and_hide_native_transcript_path() {
    let (mut dom, _, turn) = session_dom();
    let path = "/private/native/child.jsonl";
    let snapshot = RunDetails {
        pending: Some(true),
        requests: Some(0),
        activity: Some(Activity::RunningTool),
        current_tool: Some(RunTool { name: "lookup".into(), ..Default::default() }),
        retry: Some(RunRetry { attempt: Some(1), ..Default::default() }),
        result: Some(RunResult { abort_reason: Some("Interrupted by user".into()), ..Default::default() }),
        ..Default::default()
    };
    let call = dom
        .commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "task")], ""), 0)
        .unwrap()
        .node;
    dom.commit(
        Draft::insert(
            call,
            ElementKind::Job,
            [(attr::KIND, "subagent"), (attr::ID, "Oak"), (attr::TITLE, "Review"), (attr::STATUS, "done")],
            "",
        ),
        0,
    )
    .unwrap();
    let child_node = dom
        .commit(
            Draft::insert(
                call,
                ElementKind::Job,
                [
                    (attr::KIND, Value::from("subagent")),
                    (attr::ID, "Oak.Elm".into()),
                    (attr::STATUS, "cancelled".into()),
                    (attr::CALL, call.into()),
                    (native_attr::OMP_SESSION_FILE, path.into()),
                    (attr::RUN_DETAILS, snapshot.encode().into()),
                ],
                "",
            ),
            0,
        )
        .unwrap()
        .node;
    dom.commit(
        Draft::insert(
            child_node,
            ElementKind::Usage,
            [
                (attr::INPUT_TOKENS, Value::Int(0)),
                (attr::TOTAL_TOKENS, 0_i64.into()),
                (attr::COST, 0.0.into()),
                (attr::DURATION_MS, 8_000_i64.into()),
            ],
            "",
        ),
        0,
    )
    .unwrap();

    let projected = project_session_activity("parent", &dom, false, 10_000, |_| (ChildSessionState::Asleep, false));
    let item = projected.agents.iter().find(|a| a.id.as_deref() == Some("Oak.Elm")).unwrap();
    assert_eq!(item.status_label, "Stopped");
    assert_eq!(item.elapsed_ms, Some(8_000));
    assert!(item.has_transcript);
    assert!(item.child_session_id.is_none());

    let serialized = serde_json::to_string(item).unwrap();
    assert!(!serialized.contains(path));
    assert!(!serialized.contains("Pending"));
    assert!(!serialized.contains("Running lookup"));
    assert!(!serialized.contains("Current tool"));
    assert!(!serialized.contains("attempt 1"));
    assert!(!serialized.contains("Output tokens"));
    assert!(serialized.contains("Requests"));
    assert!(serialized.contains("Input tokens"));
    assert!(serialized.contains("$0"));
    assert!(serialized.contains("Oak.Elm"));
    assert!(serialized.contains("Parent agent"));
    assert!(serialized.contains("Review"));
}
