use super::*;

#[test]
fn unchanged_diff_keeps_the_selected_file_and_scroll() {
    let files: Vec<_> = ["first.rs", "second.rs"].into_iter().map(|path| FileDiff { new_path: Some(path.into()), ..Default::default() }).collect();
    let mut state = State::default();
    let _ = apply_read(&mut state, Some(files.clone()));
    let _ = select(&mut state, 1);
    state.offset = 42.0;

    let _ = apply_read(&mut state, Some(files));

    assert_eq!((state.selected, state.offset), (1, 42.0));
}

#[test]
fn revealing_the_diff_requests_one_refresh() {
    let state = State::default();
    let mut ui = iced_test::Simulator::new(view(&state));
    let redraw = iced::Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now()));
    let _ = ui.simulate([redraw.clone(), redraw]);
    let refreshes = ui.into_messages().into_iter().filter(|m| matches!(m.feature::<Msg>(), Some(Msg::Mounted))).count();
    assert_eq!(refreshes, 1);
}
