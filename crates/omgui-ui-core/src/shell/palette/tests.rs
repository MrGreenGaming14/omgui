use super::*;

fn palette(commands: Vec<Command>) -> State {
    let mut state = State::new();
    state.set_commands(commands);
    state.open = true;
    state
}

fn listed(state: &mut State, messages: Vec<Message>) -> Vec<String> {
    messages.into_iter().for_each(|m| drop(state.update(m)));
    state.rows.iter().map(|r| format!("{}{}", if r.starts_section { "# " } else { "" }, state.commands[r.command].title)).collect()
}

#[test]
fn filtering_ranks_groups_sections_and_prefers_recent() {
    let commands = [("find", "Find in files", "File"), ("tree", "File tree", "View"), ("open", "Open file", "File"), ("format", "Format imports", "File"), ("panel", "Toggle panel", "View"), ("term", "Toggle terminal", "View")];
    let mut state = palette(commands.iter().map(|(i, t, s)| Command::new(CommandId::from_static(i), *t, *s)).collect());
    let q = |s: &str| Message::QueryChanged(s.into());
    let cases: Vec<(Vec<Message>, Vec<&str>)> = vec![
        (vec![q("fi")], vec!["# Find in files", "Open file", "Format imports", "# File tree"]),
        (vec![q("tog")], vec!["# Toggle panel", "Toggle terminal"]),
        (vec![q("terminal"), Message::Submit, Message::Open, q("tog")], vec!["# Toggle terminal", "Toggle panel"]),
        (vec![q("pan")], vec!["# Toggle panel"]),
        (vec![q("zzz")], vec![]),
        (vec![Message::Close, Message::OpenShortcuts], vec![]),
    ];
    for (messages, want) in cases { assert_eq!(listed(&mut state, messages), want) }
    listed(&mut state, vec![Message::Open, q("tp")]);
    let matched: Vec<usize> = state.rows[0].runs.iter().filter(|(_, hit)| *hit).map(|(range, _)| range.start).collect();
    assert_eq!(matched, [0, 7]);
}

#[test]
fn navigation_skips_disabled_wraps_scrolls_and_closes() {
    let mut state = palette((0..20).map(|i| Command::new(CommandId::new(format!("c{i}")), format!("Command {i:02}"), "S").enabled(i != 1)).collect());
    for (steps, message, want, offset) in [(10, Message::SelectNext, 11, 12.0), (11, Message::SelectPrevious, 19, 20.0)] {
        listed(&mut state, vec![message; steps]);
        assert_eq!((state.rows[state.selected.unwrap()].command, state.scroll_offset), (want, HEADER_HEIGHT + offset * ROW_HEIGHT - MAX_LIST_HEIGHT));
    }
    assert_eq!(state.update(Message::Activate(1)).1, None, "disabled rows do not run");
    assert_eq!(state.update(Message::Toggle).1, Some(Event::Closed));
    assert_eq!((state.update(Message::Close).1, state.update(Message::Submit).1), (None, None));
}

#[test]
fn shortcuts_mode_lists_keyed_commands_and_clicks_run_rows() {
    let toggle = CommandId::from_static("panel.toggle");
    let panel = Command::new(toggle.clone(), "Toggle panel", "View").keys("Ctrl+B");
    let keys = Command::new(CommandId::from_static("keys"), "Sessions", "Keys").keys("1–9").enabled(false);
    let mut state = palette(vec![Command::new(CommandId::from_static("a"), "Alpha", "S"), panel, keys]);
    listed(&mut state, vec![Message::OpenShortcuts]);
    assert_eq!(state.entries().map(|c| c.keys.clone()).collect::<Vec<_>>(), [Some("Ctrl+B".into()), Some("1–9".into())]);
    let mut ui = iced_test::simulator(state.view());
    ui.click("Ctrl+B").unwrap();
    ui.click("1–9").unwrap();
    assert_eq!(ui.into_messages().filter_map(|m| state.update(m).1).collect::<Vec<_>>(), [Event::Run(toggle)]);
    listed(&mut state, vec![Message::Open]);
    assert!(!state.shortcuts_only() && state.entries().count() == 3);
}
