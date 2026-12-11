use omgui_bus::SessionId;
use omgui_core::{Dom, ElementKind, Node, NodeId, Value, attr};

use super::{JobCard, State, job_view, recent};

fn job(id: u64, status: &str, command: &str, exit: Option<i64>, text: &str) -> Node {
    let mut node = Node { id: NodeId(id), kind: ElementKind::Job, parent: NodeId::DOCUMENT, children: Vec::new(), attrs: Default::default(), text: text.into(), created: 0 };
    for (k, v) in [(attr::KIND, "shell"), (attr::STATUS, status), (attr::COMMAND, command)] { node.attrs.insert(k.into(), Value::Str(v.into())); }
    node.attrs.insert(attr::STARTED.into(), Value::Int(1_000));
    if status != "running" { node.attrs.insert(attr::ENDED.into(), Value::Int(66_000)); }
    if let Some(c) = exit { node.attrs.insert(attr::EXIT_CODE.into(), Value::Int(c)); }
    node
}

fn jobs() -> Vec<Node> {
    let long = "cargo test --workspace --all-targets -- --nocapture --test-threads=1 ".repeat(6);
    let path = format!("/home/user/{}/target/debug/build/output.log", "very-long-directory-name-without-any-spaces".repeat(4));
    vec![job(1, "running", &long, None, &path), job(2, "cancelled", "sleep 600", None, "tick"), job(3, "error", "make lint", Some(2), "error: lint failed"), job(4, "done", "npm run build", Some(0), "built in 3.2s")]
}

#[test]
fn footer_names_each_job_state() {
    let (state, dom, jobs) = (State::default(), Dom::new(), jobs());
    let list = iced::widget::Column::with_children(jobs.iter().map(|j| job_view(&state, &dom, j, j.str_attr(attr::STATUS) == Some("running"), JobCard::Shell { copy_session: None }, false)));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 900.0), list);
    for word in ["Running", "Stopped", "Failed", "exit 2", "Done"] { assert!(ui.find(word).is_ok(), "{word}"); }
}

#[test]
fn shell_preview_offers_complete_spills_and_clipped_inline_output() {
    use omgui_core::schema::native_attr::OMP_OUTPUT_ARTIFACT;

    let (mut state, dom) = (State::default(), Dom::new());
    let session = SessionId::from("parent");
    let mut spilled = job(1, "done", "seq 1 21000", Some(0), "short preview");
    spilled.attrs.insert(OMP_OUTPUT_ARTIFACT.into(), "7".into());
    spilled.attrs.insert(attr::TRUNCATED.into(), true.into());
    let unknown = job(2, "done", "seq 1 201", Some(0), &"line\n".repeat(201));
    let mut inline = unknown.clone();
    inline.attrs.insert(attr::TRUNCATED.into(), false.into());
    let mut incomplete = unknown.clone();
    incomplete.attrs.insert(attr::TRUNCATED.into(), true.into());
    let mut short = job(3, "done", "echo line", Some(0), "line\n");
    short.attrs.insert(attr::TRUNCATED.into(), false.into());
    let shows_copy = |state: &State, node: &Node, card: JobCard<'_>| {
        let mut ui = iced_test::simulator(job_view(state, &dom, node, false, card, false));
        ui.find("Copy full output").is_ok()
    };
    let local = || JobCard::Shell { copy_session: Some(&session) };
    assert!(shows_copy(&state, &spilled, local()), "a spill preview need not be app-clipped");
    assert!(!shows_copy(&state, &spilled, JobCard::Shell { copy_session: None }), "artifact belongs to a local session");
    assert!(!shows_copy(&state, &incomplete, local()), "an incomplete preview does not stand in for the original");
    assert!(!shows_copy(&state, &unknown, local()), "missing completeness does not prove the text is inline output");
    assert!(!shows_copy(&state, &short, local()), "an ordinary short preview is not clipped");
    assert!(shows_copy(&state, &inline, local()), "the one-line preview omits earlier lines");
    state.expanded.insert(inline.id);
    assert!(shows_copy(&state, &inline, local()), "the expanded tail still omits the first line");
    state.full.insert(inline.id);
    assert!(!shows_copy(&state, &inline, local()), "showing every line removes the need for the action");
}

#[test]
fn details_without_output_wrap_and_follow_the_parent_session() {
    use iced_test::selector::Candidate;
    use omgui_contracts_base::agent_run::RunDetails;

    let mut state = State::default();
    let dom = Dom::new();
    let first = SessionId::from("first-parent");
    let second = SessionId::from("second-parent");
    let mut agent = job(10, "running", "Inspect files", None, "");
    agent.attrs.insert(attr::KIND.into(), Value::from("subagent"));
    let description = "Describe reproducible observations without requiring a child transcript. ".repeat(4);
    let snapshot = RunDetails { description: Some(description.trim_end().into()), requests: Some(0), ..Default::default() };
    agent.attrs.insert(attr::RUN_DETAILS.into(), Value::from(snapshot.encode()));
    fn render<'a>(state: &'a State, dom: &'a Dom, agent: &'a Node, parent: &SessionId) -> iced_test::Simulator<'a, omgui_ui_core::app::Message> {
        iced_test::Simulator::with_size(
            iced::Settings::default(), iced::Size::new(230.0, 650.0), job_view(state, dom, agent, true, JobCard::Subagent { parent, open_local: false }, false),
        )
    }

    let mut ui = render(&state, &dom, &agent, &first);
    assert!(ui.find("Expand").is_err(), "no output control for an empty job");
    assert!(ui.find("Requests: 0").is_err(), "details begin collapsed");
    ui.click("Details").unwrap();
    let message = ui.into_messages().next().unwrap();
    let super::Msg::ToggleDetails(parent, node) = message.into_feature().unwrap() else { panic!("expected a Details action") };
    state.toggle_details(parent, node);

    let mut view = render(&state, &dom, &agent, &second);
    assert!(view.find("Requests: 0").is_err(), "same node number in another session is still collapsed");
    drop(view);
    let mut view = render(&state, &dom, &agent, &first);
    assert!(view.find("Requests: 0").is_ok(), "opened card retains its own expansion and the reported zero");
    let bounds = view.find(|candidate: Candidate<'_>| match candidate {
        Candidate::Text { bounds, content, .. } if content.starts_with("Description: ") => Some(bounds),
        _ => None,
    }).unwrap();
    assert!(bounds.x + bounds.width <= 230.0 && bounds.height > 50.0, "{bounds:?}");
    assert!(view.find("Tool calls: 0").is_err(), "missing counts stay missing");
}

#[test]
fn finished_details_show_final_metrics_but_not_live_activity_or_transcript_path() {
    use omgui_contracts_base::agent_run::{Activity, RunDetails, RunResult, RunRetry, RunTool};
    use omgui_core::Draft;

    let path = "/private/native/child.jsonl";
    let snapshot = RunDetails {
        pending: Some(true),
        activity: Some(Activity::RunningTool),
        current_tool: Some(RunTool { name: "lookup".into(), ..Default::default() }),
        retry: Some(RunRetry { attempt: Some(1), ..Default::default() }),
        result: Some(RunResult { abort_reason: Some("Interrupted by user".into()), ..Default::default() }),
        ..Default::default()
    };
    let mut dom = Dom::new();
    let root = dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session,
        [(attr::ID, Value::from("parent")), (attr::HARNESS, "omp".into()), (attr::NODE, "node".into()), (attr::CREATED, 0_i64.into())], ""), 0).unwrap().node;
    let turn = dom.commit(Draft::insert(root, ElementKind::Turn, [] as [(&str, Value); 0], ""), 0).unwrap().node;
    let call = dom.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "task")], ""), 0).unwrap().node;
    dom.commit(Draft::insert(call, ElementKind::Job, [(attr::KIND, "subagent"), (attr::ID, "Oak"), (attr::TITLE, "Review")], ""), 0).unwrap();
    let id = dom.commit(Draft::insert(call, ElementKind::Job, [
        (attr::KIND, Value::from("subagent")), (attr::ID, "Oak.Elm".into()), (attr::STATUS, "cancelled".into()), (attr::CALL, call.into()),
        (attr::SESSION, path.into()), (attr::RUN_DETAILS, snapshot.encode().into()),
    ], ""), 0).unwrap().node;
    dom.commit(Draft::insert(id, ElementKind::Usage,
        [(attr::INPUT_TOKENS, Value::Int(0)), (attr::TOTAL_TOKENS, 0_i64.into()), (attr::COST, 0.0.into()),
            (attr::DURATION_MS, 8_000_i64.into())], ""), 0).unwrap();
    let parent = SessionId::from("parent");
    let mut state = State::default();
    state.toggle_details(parent.clone(), id);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(250.0, 750.0),
        job_view(&state, &dom, dom.get(id).unwrap(), false, JobCard::Subagent { parent: &parent, open_local: false }, false));
    for text in ["Oak.Elm", "Stopped", "8s", "Parent tool call: task", "Parent agent: Review", "Input tokens: 0", "Cost: $0",
        "Abort reason: Interrupted by user", "Transcript available: Yes", "Transcript"] {
        assert!(ui.find(text).is_ok(), "{text}");
    }
    for text in ["Pending", "Running lookup", "Current tool: lookup", "Retry: attempt 1", "Output tokens: 0"] {
        assert!(ui.find(text).is_err(), "{text}");
    }
    assert!(ui.find(|candidate: iced_test::selector::Candidate<'_>| match candidate {
        iced_test::selector::Candidate::Text { content, .. } if content.contains(path) => Some(()),
        _ => None,
    }).is_err());
}

#[test]
fn recent_lists_newest_first() {
    let mut dom = Dom::new();
    let root: Vec<(&str, Value)> = vec![(attr::ID, "s".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "n".into()), (attr::CREATED, Value::Int(0))];
    let session = dom.commit(omgui_core::Draft::insert(NodeId::DOCUMENT, ElementKind::Session, root, ""), 0).unwrap().node;
    for (title, started) in [("a", Some(1)), ("b", Some(3)), ("none", None), ("c", Some(2)), ("d", Some(3))] {
        let mut attrs: Vec<(&str, Value)> = vec![(attr::KIND, "shell".into()), (attr::TITLE, title.into())];
        attrs.extend(started.map(|s| (attr::STARTED, Value::Int(s))));
        dom.commit(omgui_core::Draft::insert(session, ElementKind::Job, attrs, ""), 0).unwrap();
    }
    let order: Vec<_> = recent(&dom, omgui_core::JobKind::Shell).iter().map(|n| n.str_attr(attr::TITLE).unwrap()).collect();
    assert_eq!(order, ["none", "d", "b", "c", "a"]);
}
