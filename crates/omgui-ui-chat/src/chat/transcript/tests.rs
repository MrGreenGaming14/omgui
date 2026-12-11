use super::*;

#[test]
fn following_session_snaps_to_end_on_restore() {
    let mut state = State::default();
    let task = state.restore(None);
    assert!(state.follow);
    assert_eq!(state.saved_scroll(), None);
    assert!(iced_runtime::task::into_stream(task).is_some(), "following sessions snap to end");
}

#[test]
fn a_remount_from_any_cause_puts_the_position_back() {
    let metrics = |offset, direct| Message::Scrolled { metrics: ScrollMetrics { offset, viewport: 600.0, content: 1000.0 }, direct };
    let mut state = State::default();
    let _ = state.update(metrics(400.0, false));
    let _ = state.update(metrics(120.0, true));
    let _ = state.update(Message::Mounted);
    let task = state.update(metrics(0.0, false));
    assert!(iced_runtime::task::into_stream(task).is_some(), "the rebuilt scrollable is scrolled back");
    assert_eq!(state.saved_scroll(), Some(120.0));
    let _ = state.update(metrics(120.0, false));
    let _ = state.update(metrics(0.0, true));
    assert_eq!(state.saved_scroll(), Some(0.0), "a genuine scroll to the top after the restore sticks");

    let mut following = State::default();
    let _ = following.update(metrics(400.0, false));
    let _ = following.update(Message::Mounted);
    let _ = following.update(metrics(0.0, false));
    assert_eq!(following.saved_scroll(), None, "a following transcript keeps following through a remount");
}

#[test]
fn growth_under_a_following_transcript_snaps_to_the_exact_end() {
    let at = |offset, content, direct| Message::Scrolled { metrics: ScrollMetrics { offset, viewport: 600.0, content }, direct };
    let snaps = |task: Task<Message>| iced_runtime::task::into_stream(task).is_some();
    let mut state = State::default();
    assert!(!snaps(state.update(at(400.0, 1000.0, false))), "already at the end");
    assert!(snaps(state.update(at(400.0, 1005.0, false))), "a taller composer inset still reaches the end");
    assert!(!snaps(state.update(at(405.0, 1005.0, false))), "at the end again");
    assert!(!snaps(state.update(at(401.0, 1005.0, true))), "a small upward gesture leaves follow");
    assert!(!snaps(state.update(at(401.0, 1029.0, false))), "stream growth cannot undo a small upward scroll");
    assert_eq!(state.saved_scroll(), Some(401.0));

    let _ = state.update(at(429.0, 1029.0, true));
    assert!(state.follow, "a direct return to the bottom resumes following");
    assert!(!snaps(state.update(at(465.0, 1125.0, true))), "growth before input can make an upward gesture's absolute offset increase");
    assert_eq!(state.saved_scroll(), Some(465.0));
}

fn transcript_dom(user: &str, assistant: &str, system: Option<&str>) -> Dom {
    use omgui_core::{DomWriter, MemorySink, TurnStatus, Value};
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("reading-width")),
        (attr::HARNESS, "test".into()),
        (attr::NODE, "test".into()),
        (attr::CREATED, 1i64.into()),
    ], "").unwrap();
    let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done.as_str())], "").unwrap();
    w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User.as_str())], user).unwrap();
    w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant.as_str())], assistant).unwrap();
    if let Some(system) = system {
        w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::System.as_str())], system).unwrap();
    }
    sink.dom()
}

#[test]
fn delegated_messages_are_not_user_bubbles_and_cannot_rewind() {
    use omgui_core::{DomWriter, MemorySink, TurnStatus, Value};
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("delegation")),
        (attr::HARNESS, "test".into()),
        (attr::NODE, "test".into()),
        (attr::CREATED, 1i64.into()),
    ], "").unwrap();
    let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done.as_str())], "").unwrap();
    let user = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User.as_str())], "Start the task").unwrap();
    let result = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User.as_str()), (attr::BY, "delegate")], "Delegated task result from the app").unwrap();
    let jam = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User.as_str()), (attr::BY, "jam")], "Run graph finished").unwrap();
    let dom = sink.dom();
    let mut state = State::default();
    state.load(&dom);

    for (key, has_rewind) in [(result, false), (jam, false), (user, true)] {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 600.0), state.view(&dom, 0.0, false, None, |id| id == key, &[], &[], |m| m, |_| space().into()));
        assert_eq!(ui.find("Rewind").is_ok(), has_rewind);
        assert_eq!(state.items.iter().find(|item| item.key == key).unwrap().kind == ItemKind::User, has_rewind);
    }
}

#[test]
fn system_rows_wrap_at_configured_line_length_and_viewport() {
    use iced::Size;
    fn text_width(text: &str, ui: &mut iced_test::Simulator<'_, Message>) -> f32 {
        ui.find(|candidate: iced_test::selector::Candidate<'_>| match candidate {
            iced_test::selector::Candidate::Text { bounds, content, .. } if content == text => Some(bounds.width),
            _ => None,
        }).unwrap()
    }
    fn render(text: &str, state: &State, dom: &Dom, size: Size) -> f32 {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, state.view(dom, 0.0, false, None, |_| false, &[], &[], |m| m, |_| space().into()));
        text_width(text, &mut ui)
    }
    let text = "the quick brown fox jumps over the lazy dog".repeat(20);
    let dom = transcript_dom("", "", Some(&text));
    let mut state = State::default();
    state.load(&dom);
    let default = render(&text, &state, &dom, Size::new(1200.0, 800.0));
    state.set_line_length(Some(40), Some(&dom));
    let forty = render(&text, &state, &dom, Size::new(1200.0, 800.0));
    state.set_line_length(Some(80), Some(&dom));
    let eighty = render(&text, &state, &dom, Size::new(1200.0, 800.0));
    state.set_line_length(Some(200), Some(&dom));
    let two_hundred = render(&text, &state, &dom, Size::new(1200.0, 800.0));
    assert!(forty < eighty && eighty < two_hundred, "wider settings wrap later: {forty} < {eighty} < {two_hundred}");
    assert!(forty < default, "a configured line length narrows the theme default: {forty} vs {default}");
    assert!(two_hundred > default, "a configured width replaces the composer cap: {two_hundred} vs {default}");
    state.set_line_length(None, Some(&dom));
    let fit_default = render(&text, &state, &dom, Size::new(360.0, 600.0));
    state.set_line_length(Some(40), Some(&dom));
    let fit_forty = render(&text, &state, &dom, Size::new(360.0, 600.0));
    state.set_line_length(Some(200), Some(&dom));
    let fit_two_hundred = render(&text, &state, &dom, Size::new(360.0, 600.0));
    assert!(fit_forty <= fit_default, "a narrow viewport still bounds the 40-char width: {fit_forty} vs {fit_default}");
    assert_eq!(fit_two_hundred, fit_default, "the viewport, not the setting, bounds very wide settings");
    assert!(fit_default <= 360.0, "nothing exceeds the viewport: {fit_default}");
}

#[test]
fn configured_width_wraps_user_and_assistant_rows_taller() {
    use iced::{Event, Size};
    use std::collections::HashMap;
    let user = "Please think carefully about the following request and provide a detailed answer covering every single point raised here ".repeat(8);
    let assistant = "Here is a very thorough response that keeps going on and on across many long words and clauses without stopping until it reaches the end of the paragraph ".repeat(8);
    let dom = transcript_dom(&user, &assistant, None);
    let mut state = State::default();
    state.load(&dom);
    let user_key = state.items.iter().find(|i| i.kind == ItemKind::User).unwrap().key;
    let assistant_key = state.items.iter().find(|i| i.kind == ItemKind::Assistant).unwrap().key;
    let measured = |state: &State, size: Size| {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, state.view(&dom, 0.0, false, None, |_| false, &[], &[], |m| m, |_| space().into()));
        let redraw = Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now()));
        for _ in 0..6 { let _ = ui.simulate([redraw.clone()]); }
        let mut heights: HashMap<NodeId, f32> = HashMap::new();
        for message in ui.into_messages() {
            if let Message::Measured { key, height } = message {
                heights.insert(key, height);
            }
        }
        assert!(heights.contains_key(&user_key) && heights.contains_key(&assistant_key), "sensors measured both rows: {heights:?}");
        heights
    };
    let base = measured(&state, Size::new(1200.0, 800.0));
    state.set_line_length(Some(40), Some(&dom));
    let capped = measured(&state, Size::new(1200.0, 800.0));
    assert!(capped[&user_key] > base[&user_key], "user wraps taller under a configured line length: {} vs {}", capped[&user_key], base[&user_key]);
    assert!(capped[&assistant_key] > base[&assistant_key], "assistant wraps taller under a configured line length: {} vs {}", capped[&assistant_key], base[&assistant_key]);
    // A viewport narrower than every cap makes the setting irrelevant: identical heights.
    state.set_line_length(None, Some(&dom));
    let tight_base = measured(&state, Size::new(250.0, 600.0));
    state.set_line_length(Some(40), Some(&dom));
    let tight_capped = measured(&state, Size::new(250.0, 600.0));
    assert_eq!(tight_base[&user_key], tight_capped[&user_key]);
    assert_eq!(tight_base[&assistant_key], tight_capped[&assistant_key]);
}

#[test]
fn estimates_track_configured_chars_per_line_and_invalidate_reestimates() {
    let user = "A somewhat long user message that will wrap onto several lines under a tighter line length setting ".repeat(4);
    let assistant = "An even longer assistant reply whose wrapping determines the estimate for the row ".repeat(6);
    let dom = transcript_dom(&user, &assistant, None);
    let mut state = State::default();
    state.load(&dom);
    let before: Vec<f32> = (0..state.heights.get_mut().len()).map(|i| state.heights.get_mut().get(i).unwrap()).collect();
    let user_index = state.items.iter().position(|i| i.kind == ItemKind::User).unwrap();
    let assistant_index = state.items.iter().position(|i| i.kind == ItemKind::Assistant).unwrap();
    let _ = state.measure(state.items[user_index].key, 100.0);
    state.set_line_length(Some(40), Some(&dom));
    assert!(state.measured.is_empty(), "width changes drop stale measurements");
    assert!(state.heights.get_mut().get(user_index).unwrap() > before[user_index], "user estimate grows under a narrower line length");
    assert!(state.heights.get_mut().get(assistant_index).unwrap() > before[assistant_index], "assistant estimate grows under a narrower line length");
    state.set_line_length(None, Some(&dom));
    assert_eq!((0..state.heights.get_mut().len()).map(|i| state.heights.get_mut().get(i).unwrap()).collect::<Vec<_>>(), before, "theme default restores original estimates");
}

fn apply_draft(dom: &mut Dom, state: &mut State, draft: omgui_core::Draft) {
    let patch = dom.commit(draft, 0).unwrap();
    state.apply(&patch, dom);
}

#[test]
fn assistant_estimate_tracks_appends_and_replacements_without_rendering() {
    use omgui_core::Draft;
    let mut dom = transcript_dom("", "", None);
    let mut state = State::default();
    state.load(&dom);
    let key = state.items.iter().find(|item| item.kind == ItemKind::Assistant).unwrap().key;
    let height = |state: &State| state.heights.borrow().get(state.pos[&key]).unwrap();
    assert_eq!(height(&state), LINE + PADDING);

    let unicode = "🦀".repeat(24); // 96 bytes, enough for an extra estimated line.
    for (chunk, lines) in [("first\r", 1), ("\n", 2), (unicode.as_str(), 3), ("\n\né\u{2028}", 5), ("", 5)] {
        apply_draft(&mut dom, &mut state, Draft::append(key, chunk));
        assert_eq!(height(&state), LINE * lines as f32 + PADDING, "after appending {chunk:?}");
    }

    let same_length = "x".repeat(dom.get(key).unwrap().text.len());
    apply_draft(&mut dom, &mut state, Draft::set_text(key, same_length));
    assert_eq!(height(&state), 2.0 * LINE + PADDING, "same-byte-length replacement removes newlines");
    apply_draft(&mut dom, &mut state, Draft::append(key, "\n"));
    assert_eq!(height(&state), 3.0 * LINE + PADDING);
    apply_draft(&mut dom, &mut state, Draft::clear(key, TEXT));
    assert_eq!(height(&state), LINE + PADDING);
    apply_draft(&mut dom, &mut state, Draft::append(key, "\n"));
    assert_eq!(height(&state), 2.0 * LINE + PADDING);
}

#[test]
fn assistant_estimate_stays_current_across_width_changes_and_rebuilds() {
    use omgui_core::Draft;
    let mut dom = transcript_dom("", &"é\n".repeat(20), None);
    let mut state = State::default();
    state.load(&dom);
    let key = state.items.iter().find(|item| item.kind == ItemKind::Assistant).unwrap().key;
    let height = |state: &State| state.heights.borrow().get(state.pos[&key]).unwrap();
    assert_eq!(height(&state), 21.0 * LINE + PADDING);

    let _ = state.measure(key, 100.0);
    apply_draft(&mut dom, &mut state, Draft::set_text(key, "🦀\n".repeat(11)));
    apply_draft(&mut dom, &mut state, Draft::append(key, "\n"));
    assert_eq!(height(&state), 100.0);
    state.set_line_length(Some(40), Some(&dom));
    assert_eq!(height(&state), 14.0 * LINE + PADDING, "width change estimates the current text");

    apply_draft(&mut dom, &mut state, Draft::set(key, attr::ROLE, Role::System.as_str()));
    apply_draft(&mut dom, &mut state, Draft::append(key, "\n\n"));
    apply_draft(&mut dom, &mut state, Draft::set(key, attr::ROLE, Role::Assistant.as_str()));
    assert_eq!(height(&state), 16.0 * LINE + PADDING, "returning assistant row reads current text");

    dom.commit(Draft::set_text(key, "reloaded\n"), 0).unwrap();
    state.load(&dom);
    assert_eq!(height(&state), 2.0 * LINE + PADDING);
    apply_draft(&mut dom, &mut state, Draft::append(key, "\n"));
    assert_eq!(height(&state), 3.0 * LINE + PADDING);
}

#[test]
fn omp_bookkeeping_ext_is_hidden_and_custom_messages_read_as_summaries() {
    use omgui_core::{Draft, Value};
    let mut dom = Dom::new();
    let mut insert = |parent, kind, attrs: Vec<(&'static str, Value)>, text: &str| dom.commit(Draft::insert(parent, kind, attrs, text), 0).unwrap().node;
    let session = insert(NodeId::DOCUMENT, ElementKind::Session, vec![(attr::ID, "s".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "local".into()), (attr::CREATED, 0i64.into())], "");
    let turn = insert(session, ElementKind::Turn, Vec::new(), "");
    let ext = |kind: &str| vec![(attr::HARNESS, Value::from("omp")), (attr::TYPE, Value::from(kind))];
    let hidden: Vec<NodeId> = ["custom:tool_execution_start", "custom:system-prompt-digest", "custom:session_exit", "custom:todo_hud_state", "session_init", "model_usage", "credential_pin", "title", "service_tier_change", "reset_boundary", "some_future_entry"]
        .into_iter().map(|kind| insert(turn, ElementKind::Ext, ext(kind), r#"{"type":"custom","data":{"x":1}}"#)).collect();
    let message = insert(turn, ElementKind::Ext, ext("custom_message"), r#"{"type":"custom_message","customType":"note","content":[{"type":"text","text":"\nRemember the tests"}]}"#);
    let empty_rules = insert(turn, ElementKind::Ext, ext("ttsr_injection"), r#"{"type":"ttsr_injection","injectedRules":[]}"#);
    let notice = insert(turn, ElementKind::Ext, ext("notice"), r#"{"message":"hi"}"#);
    let mut state = State::default();
    state.load(&dom);
    assert_eq!(state.items.iter().map(|item| item.key).collect::<Vec<_>>(), [message, notice]);
    assert!(hidden.iter().chain([&empty_rules]).all(|id| dom.get(*id).is_some()), "suppressed ext nodes stay in the DOM");
    assert_eq!(ext_summary(dom.get(message).unwrap()).as_deref(), Some("Remember the tests"));
}

#[test]
fn running_turn_activity_streams_open_and_folds_when_the_turn_finishes() {
    use omgui_core::{Draft, MessageKind, TurnStatus, Value};
    let mut dom = Dom::new();
    let session = dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, vec![(attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()), (attr::NODE, "local".into()), (attr::CREATED, 0i64.into())], ""), 0).unwrap().node;
    let mut state = State::default();
    state.load(&dom);
    let insert = |dom: &mut Dom, state: &mut State, parent, kind, attrs: Vec<(&'static str, Value)>| {
        let patch = dom.commit(Draft::insert(parent, kind, attrs, ""), 0).unwrap();
        state.apply(&patch, dom);
        patch.node
    };
    let thinking = || vec![(attr::ROLE, Value::from(Role::Assistant.as_str())), (attr::KIND, MessageKind::Thinking.as_str().into())];
    let call = || vec![(attr::TOOL, Value::from("read"))];
    let turn = insert(&mut dom, &mut state, session, ElementKind::Turn, vec![(attr::STATUS, TurnStatus::Running.as_str().into())]);
    let first = insert(&mut dom, &mut state, turn, ElementKind::Message, thinking());
    assert!(state.expanded.contains(&first), "a thought in a running turn opens");
    apply_draft(&mut dom, &mut state, Draft::append(first, "streaming"));
    insert(&mut dom, &mut state, turn, ElementKind::Call, call());
    let second = insert(&mut dom, &mut state, turn, ElementKind::Message, thinking());
    assert!(state.expanded.contains(&first) && state.expanded_entries.contains(&second), "later thoughts in the run open too");

    insert(&mut dom, &mut state, turn, ElementKind::Message, vec![(attr::ROLE, Value::from(Role::Assistant.as_str()))]);
    let folded = insert(&mut dom, &mut state, turn, ElementKind::Call, call());
    let _ = state.update(Message::Toggle(folded));
    insert(&mut dom, &mut state, turn, ElementKind::Message, thinking());
    assert!(!state.expanded.contains(&folded), "a row the user folded stays folded while the turn runs");

    state.load(&dom);
    assert!(state.expanded.contains(&first), "reopening a running session shows its live activity");
    apply_draft(&mut dom, &mut state, Draft::set(turn, attr::STATUS, TurnStatus::Done.as_str()));
    assert!(state.expanded.is_empty() && state.expanded_entries.is_empty(), "a finished turn folds its activity");
    state.load(&dom);
    assert!(state.expanded.is_empty(), "finished turns load folded");
}

const FAILED_BASH_INPUT: &str = r#"{"command":"cat missing.txt"}"#;
const FAILED_BASH_RESULT: &str = "cat: missing.txt: No such file or directory";
const SHELL_JOB_LOG: &str = "Shell process exited with status 1";

fn completed_activity_turn(w: &omgui_core::DomWriter<'_>) -> NodeId {
    use omgui_core::{TurnStatus, Value};
    let session = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("shell-activity")),
        (attr::HARNESS, "omp".into()),
        (attr::NODE, "local".into()),
        (attr::CREATED, 1_000i64.into()),
    ], "").unwrap();
    w.insert(session, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "").unwrap()
}

fn failed_bash(w: &omgui_core::DomWriter<'_>, turn: NodeId, title: Option<&str>) -> NodeId {
    use omgui_core::{Attrs, CallStatus, Value};
    let mut call_attrs = vec![
        (attr::TOOL, Value::from("bash")), (attr::CALL_ID, "bash-call".into()),
        (attr::STATUS, CallStatus::Error.into()),
        (attr::STARTED, 1_000i64.into()), (attr::ENDED, 2_000i64.into()),
    ];
    call_attrs.extend(title.map(|title| (attr::TITLE, title.into())));
    let call = w.insert(turn, ElementKind::Call, call_attrs, "").unwrap();
    w.insert(call, ElementKind::Input, Attrs::new(), FAILED_BASH_INPUT).unwrap();
    w.insert(call, ElementKind::Result, [(attr::IS_ERROR, true)], FAILED_BASH_RESULT).unwrap();
    call
}

fn shell_job(w: &omgui_core::DomWriter<'_>, turn: NodeId, call: Option<NodeId>) {
    use omgui_core::{JobKind, JobStatus, Value};

    // Give the explicit job a different native ID so it cannot use the legacy match.
    let job_id = if call.is_some() { "shell-job" } else { "bash-call" };
    let mut job_attrs = vec![
        (attr::KIND, Value::from(JobKind::Shell)), (attr::ID, job_id.into()),
        (attr::STATUS, JobStatus::Error.into()), (attr::COMMAND, "cat missing.txt".into()),
        (attr::STARTED, 1_000i64.into()), (attr::ENDED, 2_000i64.into()), (attr::EXIT_CODE, 1i64.into()),
    ];
    if let Some(call) = call {
        job_attrs.push((attr::CALL, call.into()));
    }
    w.insert(turn, ElementKind::Job, job_attrs, SHELL_JOB_LOG).unwrap();
}

fn failed_bash_with_shell_job(w: &omgui_core::DomWriter<'_>, turn: NodeId, title: Option<&str>, explicit_link: bool) {
    let call = failed_bash(w, turn, title);
    shell_job(w, turn, explicit_link.then_some(call));
}

fn render_shell_activity<'a>(state: &'a State, dom: &'a Dom) -> iced_test::Simulator<'a, Message> {
    iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 600.0),
        state.view(dom, 0.0, false, None, |_| false, &[], &[], |m| m, |_| space().into()))
}

fn click_activity_fold(mut ui: iced_test::Simulator<'_, Message>, label: &str) -> Vec<Message> {
    ui.click(label).unwrap();
    ui.into_messages().collect()
}

#[test]
fn shell_activity_single_failed_command_opens_without_a_duplicate_fold() {
    use iced_test::selector::Candidate;
    use omgui_core::{DomWriter, MemorySink};

    for explicit_link in [true, false] {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink).at(2_000);
        failed_bash_with_shell_job(&w, completed_activity_turn(&w), None, explicit_link);
        let dom = sink.dom();
        let mut state = State::default();
        state.load(&dom);

        let summary = "Ran 1 command";
        let mut ui = render_shell_activity(&state, &dom);
        assert!(ui.find("1 failed").is_ok(), "the command and its job count as one failure (explicit link: {explicit_link})");
        assert!(ui.find(FAILED_BASH_RESULT).is_err());
        for message in click_activity_fold(ui, summary) { let _ = state.update(message); }

        let mut ui = render_shell_activity(&state, &dom);
        assert!(ui.find(FAILED_BASH_INPUT).is_ok(), "one click shows the original command (explicit link: {explicit_link})");
        assert!(ui.find(FAILED_BASH_RESULT).is_ok(), "one click shows the original error (explicit link: {explicit_link})");
        let summary_y = |candidate: Candidate<'_>| match candidate {
            Candidate::Text { bounds, content, .. } if content == summary => Some(bounds.y),
            _ => None,
        };
        let outer_y = ui.find(summary_y).unwrap();
        assert!(ui.find(|candidate: Candidate<'_>| summary_y(candidate).filter(|y| *y != outer_y)).is_err(),
            "expanding the command leaves just one summary (explicit link: {explicit_link})");
        assert!(ui.find(SHELL_JOB_LOG).is_err(), "the Shell row starts folded");
        for message in click_activity_fold(ui, "Shell") { let _ = state.update(message); }

        let mut ui = render_shell_activity(&state, &dom);
        assert!(ui.find(SHELL_JOB_LOG).is_ok(), "the Shell row opens independently");
        for message in click_activity_fold(ui, "Shell") { let _ = state.update(message); }
        let mut ui = render_shell_activity(&state, &dom);
        assert!(ui.find(SHELL_JOB_LOG).is_err(), "the Shell row can be closed again");
        assert!(ui.find(FAILED_BASH_RESULT).is_ok(), "closing the Shell row keeps the original error visible");
    }
}

#[test]
fn shell_activity_preserves_the_latest_shell_disclosure_after_regrouping() {
    use omgui_core::{DomWriter, Draft, MemorySink, Value};

    for expand_activity in [false, true] {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink).at(2_000);
        let turn = completed_activity_turn(&w);
        shell_job(&w, turn, None);
        let mut dom = sink.dom();
        let mut applied = sink.patches().len();
        let mut apply_new = |dom: &mut Dom, state: &mut State| {
            let patches = sink.patches();
            for patch in &patches[applied..] {
                dom.apply(patch).unwrap();
                state.apply(patch, dom);
            }
            applied = patches.len();
        };
        let mut state = State::default();
        state.set_expand_activity(expand_activity, None);
        state.load(&dom);

        for message in click_activity_fold(render_shell_activity(&state, &dom), "Shell") { let _ = state.update(message); }
        w.commit(Draft::Insert {
            parent: turn, index: Some(0), kind: ElementKind::Message,
            attrs: [(attr::ROLE.to_owned(), Value::from(Role::Assistant))].into(),
            text: "Inspect the missing file".into(),
        }).unwrap();
        apply_new(&mut dom, &mut state);

        let mut ui = render_shell_activity(&state, &dom);
        assert_eq!(ui.find(SHELL_JOB_LOG).is_ok(), !expand_activity, "the standalone row keeps its fold through a rebuild");
        for message in click_activity_fold(ui, "Shell") { let _ = state.update(message); }
        assert_eq!(render_shell_activity(&state, &dom).find(SHELL_JOB_LOG).is_ok(), expand_activity, "the user reverses the standalone fold");

        failed_bash(&w, turn, None);
        apply_new(&mut dom, &mut state);
        if !expand_activity {
            for message in click_activity_fold(render_shell_activity(&state, &dom), "Ran 1 command") { let _ = state.update(message); }
        }
        let mut ui = render_shell_activity(&state, &dom);
        assert!(ui.find(FAILED_BASH_RESULT).is_ok(), "the outer summary shows the result");
        assert_eq!(ui.find(SHELL_JOB_LOG).is_ok(), expand_activity, "regrouping preserves the latest Shell disclosure");
        for message in click_activity_fold(ui, "Shell") { let _ = state.update(message); }

        let mut ui = render_shell_activity(&state, &dom);
        assert_eq!(ui.find(SHELL_JOB_LOG).is_ok(), !expand_activity, "the nested Shell row still toggles independently");
        assert!(ui.find(FAILED_BASH_RESULT).is_ok());
    }
}

#[test]
fn shell_activity_multi_command_run_retains_each_command_fold() {
    use omgui_core::{Attrs, CallStatus, DomWriter, MemorySink, Value};
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink).at(2_000);
    let turn = completed_activity_turn(&w);
    failed_bash_with_shell_job(&w, turn, Some("inspect missing report"), false);
    let next = w.insert(turn, ElementKind::Call, [
        (attr::TOOL, Value::from("bash")), (attr::TITLE, "list available reports".into()),
        (attr::STATUS, CallStatus::Done.into()),
    ], "").unwrap();
    w.insert(next, ElementKind::Result, Attrs::new(), "monthly.txt").unwrap();
    let dom = sink.dom();
    let mut state = State::default();
    state.load(&dom);

    let ui = render_shell_activity(&state, &dom);
    for message in click_activity_fold(ui, "Ran 2 commands") { let _ = state.update(message); }
    let mut ui = render_shell_activity(&state, &dom);
    assert!(ui.find(FAILED_BASH_RESULT).is_err());
    assert!(ui.find("monthly.txt").is_err());
    for message in click_activity_fold(ui, "Ran inspect missing report") { let _ = state.update(message); }

    let mut ui = render_shell_activity(&state, &dom);
    assert!(ui.find(FAILED_BASH_RESULT).is_ok());
    assert!(ui.find("monthly.txt").is_err(), "opening one call does not open the other");
    for message in click_activity_fold(ui, "Ran list available reports") { let _ = state.update(message); }
    let mut ui = render_shell_activity(&state, &dom);
    assert!(ui.find(FAILED_BASH_RESULT).is_ok());
    assert!(ui.find("monthly.txt").is_ok());
}

#[test]
fn shell_activity_mixed_run_retains_command_and_thought_folds() {
    use omgui_core::{DomWriter, MemorySink, MessageKind, MessageStatus, Value};
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink).at(2_000);
    let turn = completed_activity_turn(&w);
    failed_bash_with_shell_job(&w, turn, Some("inspect missing report"), true);
    w.insert(turn, ElementKind::Message, [
        (attr::ROLE, Value::from(Role::Assistant)), (attr::KIND, MessageKind::Thinking.into()),
        (attr::STATUS, MessageStatus::Done.into()),
    ], "Look for another report").unwrap();
    let dom = sink.dom();
    let mut state = State::default();
    state.load(&dom);

    let ui = render_shell_activity(&state, &dom);
    for message in click_activity_fold(ui, "Ran 1 command · 1 thought") { let _ = state.update(message); }
    let mut ui = render_shell_activity(&state, &dom);
    assert!(ui.find(FAILED_BASH_RESULT).is_err());
    assert!(ui.find("Look for another report").is_err());
    for message in click_activity_fold(ui, "Thought") { let _ = state.update(message); }

    let mut ui = render_shell_activity(&state, &dom);
    assert!(ui.find("Look for another report").is_ok());
    assert!(ui.find(FAILED_BASH_RESULT).is_err(), "opening the thought does not open the command");
    for message in click_activity_fold(ui, "Ran inspect missing report") { let _ = state.update(message); }
    let mut ui = render_shell_activity(&state, &dom);
    assert!(ui.find("Look for another report").is_ok());
    assert!(ui.find(FAILED_BASH_RESULT).is_ok());
}
