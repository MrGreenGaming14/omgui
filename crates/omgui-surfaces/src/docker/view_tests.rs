use super::*;

#[test]
fn log_chunks_preserve_utf8_and_wrap_without_dropping_unfinished_lines() {
    let prefix = "x".repeat(usize::from(COLS) - 1);
    let input = format!("{prefix}🍕€é\r\nnext\nunfinished");
    let first = format!("{prefix}🍕");
    for chunk in 1..=7 {
        let mut log = LogText::default();
        for bytes in input.as_bytes().chunks(chunk) {
            log.push(bytes);
        }
        assert_eq!(log.visible().collect::<Vec<_>>(), [first.as_str(), "€é", "next", "unfinished"]);
    }
}

#[test]
fn log_scrollback_stays_put_during_appends_even_at_capacity() {
    let mut log = LogText::default();
    for i in 0..HISTORY {
        log.push(format!("line {i}\n").as_bytes());
    }
    log.scroll(-5);
    let scrolled: Vec<_> = log.visible().map(str::to_owned).collect();
    log.push(b"new line\n");
    assert!(log.visible().eq(scrolled.iter().map(String::as_str)));
    log.scroll(HISTORY as isize);
    assert_eq!(log.visible().nth(usize::from(ROWS) - 2), Some("new line"));
    log.scroll(-(HISTORY as isize));
    assert_eq!(log.visible().next(), Some("line 1"));
}

#[test]
fn a_click_cannot_switch_targets_between_press_and_release() {
    let id_a: ContainerId = "a".repeat(64).parse().unwrap();
    let id_b: ContainerId = "b".repeat(64).parse().unwrap();
    let row = |id: ContainerId, name: &str| ContainerSummary {
        id, names: vec![name.into()], image: "test".into(), state: "running".into(),
        status: "Up".into(), ports: Vec::new(),
    };
    let rows = Arc::new(vec![row(id_a, "/alpha"), row(id_b.clone(), "/beta")]);
    let mut state = State {
        pane: Pane::Inventory(Inventory::default()), rev: 0, input_seq: 0, feed: None, rendered: None,
        hits: Hits::Inventory(InventoryPage { rows: rows.clone(), offset: 0 }), press: [None, None],
    };
    let (x, y) = (943.0, ROW_Y + 20.0);
    assert!(state.click(x, y, true, false).is_none());
    state.hits = Hits::Inventory(InventoryPage { rows, offset: 1 });
    assert!(state.click(x, y, false, false).is_none());

    assert!(state.click(x, y, true, false).is_none());
    assert!(state.click(x, y, false, true).is_none());
    assert!(matches!(state.click(x, y, false, false),
        Some(Hit::Row { id, name, action: RowAction::Restart }) if id == id_b && name == "beta"));
}

#[test]
fn shell_input_obeys_the_attached_terminals_modes() {
    let mut terminal = terminal();
    let arrow = Input::Key { key: "ArrowUp".into(), code: "ArrowUp".into(), pressed: true, modifiers: Modifiers::default() };
    let paste = Input::Text { text: "first\r\nsecond\n".into() };
    assert_eq!(terminal_input(&arrow, terminal.screen()).unwrap().unwrap().as_ref(), b"\x1b[A");
    terminal.process(b"\x1b[?1h\x1b[?2004h");
    assert_eq!(terminal_input(&arrow, terminal.screen()).unwrap().unwrap().as_ref(), b"\x1bOA");
    assert_eq!(terminal_input(&paste, terminal.screen()).unwrap().unwrap().as_ref(), b"\x1b[200~first\rsecond\r\x1b[201~");
    let control = Input::Text { text: "private text\x1b[201~".into() };
    let error = terminal_input(&control, terminal.screen()).unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(!error.msg.contains("private text"));
}
