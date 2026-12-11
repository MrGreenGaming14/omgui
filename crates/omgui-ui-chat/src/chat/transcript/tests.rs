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

fn find_preview<'a>(state: &'a State, dom: &'a Dom) -> iced_test::Simulator<'a, Message> {
    let view = state.view(dom, 0.0, false, None, |_| false, &[], &[], |m| m, |_| space().into());
    iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 400.0), view)
}

#[test]
fn transcript_find_matches_literal_bodies_and_wraps_by_occurrence() {
    use omgui_core::{Draft, MessageKind};
    let mut dom = transcript_dom("Écho [x] and écho [x]", "[X]", Some("A third [x]"));
    let mut state = State::default();
    state.load(&dom);
    let (first, second, third) = (state.items[0].key, state.items[1].key, state.items[2].key);
    let turn = dom.get(first).unwrap().parent;
    apply_draft(&mut dom, &mut state, Draft::insert(turn, ElementKind::Message, [
        (attr::ROLE, Role::Assistant.as_str()),
        (attr::KIND, MessageKind::Thinking.as_str()),
    ], "Internal [x]"));

    let _ = state.update_find(FindMessage::Open, &dom);
    let _ = state.update_find(FindMessage::QueryChanged("ÉCHO".into()), &dom);
    assert_eq!(state.find.selected(), Some(first));
    let _ = state.update_find(FindMessage::QueryChanged("[x]".into()), &dom);
    assert_eq!(state.find.selected(), Some(first));
    assert!(find_preview(&state, &dom).find("1 of 4").is_ok());
    for (action, key) in [
        (FindMessage::Next, first),
        (FindMessage::Next, second),
        (FindMessage::Next, third),
        (FindMessage::Next, first),
        (FindMessage::Previous, third),
        (FindMessage::Previous, second),
    ] {
        let _ = state.update_find(action, &dom);
        assert_eq!(state.find.selected(), Some(key));
    }
    let _ = state.update_find(FindMessage::Open, &dom);
    assert!(find_preview(&state, &dom).find("3 of 4").is_ok(), "reopening does not reset selection or query");

    let scroll = state.saved_scroll();
    let _ = state.update_find(FindMessage::QueryChanged("x.*".into()), &dom);
    assert!(find_preview(&state, &dom).find("No matches").is_ok());
    assert!(iced_runtime::task::into_stream(state.update_find(FindMessage::Next, &dom)).is_none());
    assert_eq!(state.saved_scroll(), scroll, "an unmatched query does not jump");
    let _ = state.update_find(FindMessage::Close, &dom);
    assert!(find_preview(&state, &dom).find("No matches").is_err());
}

#[test]
fn transcript_find_selects_a_prefix_ending_in_greek_sigma() {
    let dom = transcript_dom("ΟΣΑ", "", None);
    let mut state = State::default();
    state.load(&dom);
    let first = state.items[0].key;
    let _ = state.update_find(FindMessage::Open, &dom);
    for query in ["ΟΣ", "οσ", "ος"] {
        let _ = state.update_find(FindMessage::QueryChanged(query.into()), &dom);
        let selected = state.find.selected_occurrence().map(|hit| (hit.key, hit.start..hit.end));
        assert_eq!(selected, Some((first, 0..4)), "query {query:?}");
    }
}

#[test]
fn transcript_find_tracks_streaming_removal_and_reload_without_jumping() {
    use omgui_core::Draft;
    let mut dom = transcript_dom("Unrelated", "NEE", Some("Another needle"));
    let mut state = State::default();
    state.load(&dom);
    let (assistant, system) = (state.items[1].key, state.items[2].key);
    let _ = state.update_find(FindMessage::Open, &dom);
    let _ = state.update_find(FindMessage::QueryChanged("needle".into()), &dom);
    assert_eq!(state.find.selected(), Some(system));

    let manual = ScrollMetrics { offset: 70.0, viewport: 400.0, content: 3000.0 };
    let _ = state.update(Message::Scrolled { metrics: manual, direct: true });
    apply_draft(&mut dom, &mut state, Draft::append(assistant, "DLE"));
    assert_eq!(state.find.selected(), Some(system), "a streamed-in match before the selection does not move it");
    assert_eq!(state.saved_scroll(), Some(manual.offset));
    let _ = state.update_find(FindMessage::Next, &dom);
    assert_eq!(state.find.selected(), Some(assistant), "navigation includes the newly completed match");

    apply_draft(&mut dom, &mut state, Draft::set_text(assistant, "Replaced"));
    assert_eq!(state.find.selected(), Some(system));
    assert!(iced_runtime::task::into_stream(state.update(Message::Scrolled { metrics: manual, direct: false })).is_none(),
        "the invalidated in-flight jump does not fight a viewport report");
    apply_draft(&mut dom, &mut state, Draft::append(assistant, ": needle"));
    apply_draft(&mut dom, &mut state, Draft::remove(system));
    assert_eq!(state.find.selected(), Some(assistant));
    assert_eq!(state.saved_scroll(), Some(manual.offset), "removing the selected message does not cause a new jump");

    dom.commit(Draft::remove(assistant), 0).unwrap();
    state.load(&dom);
    assert!(find_preview(&state, &dom).find("No matches").is_ok());
    assert_eq!(state.saved_scroll(), Some(manual.offset), "reloading preserves a manually scrolled position");
}

#[test]
fn transcript_find_materializes_a_far_match_and_accounts_for_row_measurement() {
    use omgui_core::Draft;
    let mut dom = transcript_dom("At the beginning", "First response", None);
    let turn = dom.children(dom.root().unwrap().id).next().unwrap().id;
    let far = "The distant match";
    for i in 0..420 {
        let body = if i == 360 { far.to_owned() } else { format!("Filler {i}") };
        dom.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::System.as_str())], body), 0).unwrap();
    }
    let mut state = State::default();
    state.load(&dom);
    let metrics = ScrollMetrics { offset: 0.0, viewport: 400.0, content: state.heights.get_mut().total() as f32 };
    let _ = state.update(Message::Scrolled { metrics, direct: true });
    assert!(find_preview(&state, &dom).find(far).is_err(), "a distant message starts outside the virtual window");
    let _ = state.update_find(FindMessage::Open, &dom);
    let _ = state.update_find(FindMessage::QueryChanged(far.into()), &dom);
    assert!(find_preview(&state, &dom).find(far).is_ok(), "jumping to the hit materializes it");
    assert!(find_preview(&state, &dom).find("Filler 0").is_err(), "the jump still virtualizes earlier rows");

    let hit = state.find.selected().unwrap();
    let prior_index = state.pos[&hit] - 1;
    let prior = state.items[prior_index].key;
    let estimated = state.heights.get_mut().get(prior_index).unwrap();
    let old_offset = state.saved_scroll().unwrap();
    let _ = state.update(Message::Measured { key: prior, height: estimated + 21.0 });
    let mount = state.update(Message::Mounted);
    assert!(iced_runtime::task::into_stream(mount).is_some());
    let report = Message::Scrolled { metrics: ScrollMetrics { offset: old_offset, ..metrics }, direct: false };
    assert!(iced_runtime::task::into_stream(state.update(report)).is_some(), "the stale offset is corrected");
    assert_eq!(state.saved_scroll(), Some(old_offset + 21.0), "the hit stays at the measured row position");
}

#[test]
fn transcript_find_reveals_each_occurrence_inside_a_tall_message() {
    use futures::{StreamExt, executor::block_on};
    use iced::advanced::{clipboard, renderer::Headless, widget::operation::{Operation, Outcome, Scrollable}};
    use iced::{Event, Rectangle, Renderer, Size, Vector, mouse, window};
    use iced_runtime::{Action, task, user_interface::{Cache, UserInterface}};

    struct ViewportProbe<'a> {
        scroll_id: &'a widget::Id,
        marker: &'a widget::Id,
        viewport: Option<Rectangle>,
        hit: Option<Rectangle>,
    }
    impl Operation for ViewportProbe<'_> {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) { operate(self); }
        fn scrollable(&mut self, id: Option<&widget::Id>, bounds: Rectangle, _: Rectangle, translation: Vector, _: &mut dyn Scrollable) {
            if id == Some(self.scroll_id) { self.viewport = Some(bounds + translation); }
        }
        fn text(&mut self, id: Option<&widget::Id>, bounds: Rectangle, _: &str) {
            if id == Some(self.marker) { self.hit = Some(bounds); }
        }
    }

    let settings = iced::Settings::default();
    let mut renderer = block_on(<Renderer as Headless>::new(settings.default_font, settings.default_text_size, Some("tiny-skia"))).unwrap();
    let size = Size::new(480.0, 300.0);
    let filler = "Words that wrap within the transcript viewport. ".repeat(120);
    let tall = format!("{filler}\n\n**NEEDLE** first\n\n{filler}\n\n`needle` second\n\n{filler}");
    for dom in [transcript_dom(&tall, "", None), transcript_dom("Question", &tall, None), transcript_dom("Question", "", Some(&tall))] {
        let mut state = State::default();
        state.load(&dom);
        let _ = state.update_find(FindMessage::Open, &dom);
        let mut cache = Cache::new();
        let mut offsets = Vec::new();
        for action in [FindMessage::QueryChanged("needle".into()), FindMessage::Next, FindMessage::Previous] {
            let mut tasks = vec![state.update_find(action, &dom)];
            let mut settled = false;
            for _ in 0..16 {
                let element = state.view(&dom, 0.0, false, None, |_| false, &[], &[], |m| m, |_| space().into());
                let mut ui = UserInterface::build(element, size, cache, &mut renderer);
                let mut messages = Vec::new();
                for task in std::mem::take(&mut tasks) {
                    let Some(mut stream) = task::into_stream(task) else { continue };
                    while let Some(action) = block_on(stream.next()) {
                        match action {
                            Action::Widget(mut operation) => loop {
                                ui.operate(&renderer, operation.as_mut());
                                match operation.finish() {
                                    Outcome::Chain(next) => operation = next,
                                    _ => break,
                                }
                            },
                            Action::Output(message) => messages.push(message),
                            _ => unreachable!(),
                        }
                    }
                }
                ui.update(&[Event::Window(window::Event::RedrawRequested(std::time::Instant::now()))], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
                if messages.is_empty() {
                    let mut probe = ViewportProbe { scroll_id: &state.scroll_id, marker: &state.find_marker, viewport: None, hit: None };
                    ui.operate(&renderer, &mut probe);
                    let (viewport, hit) = (probe.viewport.unwrap(), probe.hit.expect("rendered occurrence"));
                    assert!(hit.x >= viewport.x && hit.y >= viewport.y
                        && hit.x + hit.width <= viewport.x + viewport.width && hit.y + hit.height <= viewport.y + viewport.height,
                        "{hit:?} must be inside {viewport:?}");
                    offsets.push(viewport.y);
                    settled = true;
                }
                cache = ui.into_cache();
                if settled { break }
                tasks.extend(messages.into_iter().map(|message| state.update(message)));
            }
            assert!(settled, "find scroll must settle");
        }
        assert!(offsets[1] > offsets[0] + size.height, "Next must reach the second occurrence");
        assert!((offsets[2] - offsets[0]).abs() < HEIGHT_EPSILON, "Previous must return to the first occurrence");
    }
}
