use super::*;
use omgui_core::{Draft, Value};
use omgui_core_api::NodeId;

fn insert(dom: &mut Dom, parent: NodeId, kind: ElementKind, attrs: Vec<(&str, Value)>, text: &str) -> NodeId {
    dom.commit(Draft::insert(parent, kind, attrs, text), 1).expect("insert").node
}

fn base_attrs() -> Vec<(&'static str, Value)> {
    vec![(attr::ID, Value::from("s1")), (attr::HARNESS, Value::from("omp")), (attr::NODE, Value::from("key-laptop")), (attr::CREATED, Value::Int(100))]
}

#[test]
fn untitled_session_takes_first_prompt_line_and_waiting_decision() {
    let mut dom = Dom::new();
    let root = insert(&mut dom, omgui_core_api::DOCUMENT, ElementKind::Session, base_attrs(), "");
    let turn = insert(&mut dom, root, ElementKind::Turn, vec![(attr::STATUS, Value::from("waiting")), (attr::STARTED, Value::Int(500))], "");
    let user = vec![(attr::ROLE, Value::from("user")), (attr::STATUS, Value::from("done"))];
    dom.commit(Draft::insert(turn, ElementKind::Message, user, "\n  Fix the flaky deploy test  \nmore detail"), 510).unwrap();
    let call_attrs = vec![(attr::TOOL, Value::from("bash")), (attr::CALL_ID, Value::from("c1")), (attr::STATUS, Value::from("running")), (attr::STARTED, Value::Int(900))];
    let call = insert(&mut dom, turn, ElementKind::Call, call_attrs, "");
    insert(&mut dom, call, ElementKind::Decision, vec![(attr::KIND, Value::from("approval")), (attr::STATUS, Value::from("waiting"))], "");

    let summary = SessionSummary::from_dom(&dom).expect("summary");
    assert_eq!(summary.title, "Fix the flaky deploy test");
    assert!(summary.waiting);
    assert_eq!(summary.updated, 510);
    assert_eq!(summary.node, "key-laptop");
}

#[test]
fn derived_title_cuts_on_a_char_boundary_and_skips_the_role_note() {
    let title = prompt_line(&"é".repeat(80)).expect("title");
    assert_eq!((title.chars().count(), title.ends_with('…')), (DERIVED_TITLE_CHARS + 1, true));
    assert_eq!(prompt_line(&format!("{}\n\nFix the deploy", role_note("CODE"))).as_deref(), Some("Fix the deploy"));
    assert_eq!(prompt_line(&role_note("CODE")), None);
}

#[test]
fn progress_sets_do_not_change_the_session_summary() {
    let mut dom = Dom::new();
    let root = insert(&mut dom, omgui_core_api::DOCUMENT, ElementKind::Session, base_attrs(), "");
    let job = insert(&mut dom, root, ElementKind::Job, vec![(attr::KIND, "subagent".into())], "");
    let usage = insert(&mut dom, job, ElementKind::Usage, vec![], "");
    let summary = SessionSummary::from_dom(&dom).unwrap();
    for edit in [
        Draft::set(job, attr::MODEL, "provider/model"),
        Draft::set(job, attr::CONTEXT_TOKENS, 20_i64),
        Draft::set(job, attr::CONTEXT_WINDOW, 200_i64),
        Draft::set(job, attr::CURRENT_TOOL, "read"),
        Draft::set(job, attr::RUN_DETAILS, "{}"),
        Draft::set(usage, attr::TOTAL_TOKENS, 23_i64),
        Draft::set(usage, attr::DURATION_MS, 10_i64),
        Draft::clear(job, attr::CURRENT_TOOL),
    ] {
        let patch = dom.commit(edit, 500).unwrap();
        assert!(is_summary_neutral_progress(&patch), "{patch:?}");
        assert_eq!(SessionSummary::from_dom(&dom).unwrap(), summary);
    }
}

#[test]
fn summary_inputs_are_not_neutral_progress() {
    let mut dom = Dom::new();
    let root = insert(&mut dom, omgui_core_api::DOCUMENT, ElementKind::Session, base_attrs(), "");
    let turn = insert(&mut dom, root, ElementKind::Turn, vec![], "");
    let prompt = insert(&mut dom, turn, ElementKind::Message, vec![(attr::ROLE, "user".into())], "");
    let decision = insert(&mut dom, turn, ElementKind::Decision,
        vec![(attr::KIND, "approval".into()), (attr::STATUS, "waiting".into())], "");
    for edit in [
        Draft::append(prompt, "First prompt"),
        Draft::set_text(prompt, "Edited prompt"),
        Draft::set(decision, attr::STATUS, "answered"),
        Draft::set(turn, attr::ENDED, 200_i64),
        Draft::set(root, attr::PROJECT, "project"),
        Draft::set(root, attr::TITLE, "  Renamed  "),
        Draft::clear(root, attr::TITLE),
    ] {
        let before = SessionSummary::from_dom(&dom).unwrap();
        let patch = dom.commit(edit, 500).unwrap();
        assert!(!is_summary_neutral_progress(&patch), "{patch:?}");
        assert_ne!(SessionSummary::from_dom(&dom).unwrap(), before, "{patch:?}");
    }
    let summary = SessionSummary::from_dom(&dom).unwrap();
    assert_eq!((summary.title.as_str(), summary.updated, summary.waiting), ("Edited prompt", 200, false));
}
