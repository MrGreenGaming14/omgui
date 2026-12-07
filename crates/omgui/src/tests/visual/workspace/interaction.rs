use super::*;
use iced::advanced::input_method;
use iced::keyboard::key::Named;
use iced_test::selector::{Candidate, Target};
use omgui_contracts_harness::DraftAttachments;

#[test]
fn compact_editor_commits_ime_and_sends_the_attachment_on_the_original_session() {
    let mut test = populated();
    let waiting = test.app.sessions().active.clone().unwrap();
    let other = test.app.sessions().rows().find(|s| s.title == "Release checklist").unwrap().id.clone();
    test.send(Message::Shell(shell_state::Msg::OpenRecent(other.clone())));
    let size = Size::new(620., 740.);
    let focus = |c: Candidate<'_>| match c {
        Candidate::Focusable { bounds, .. } if bounds.y > size.height / 2. => Some(Target::from(c)),
        _ => None,
    };
    test.send(Message::from(chat::Msg::Composing(true)));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    ui.click(focus).unwrap();
    ui.simulate([Event::InputMethod(input_method::Event::Opened), Event::InputMethod(input_method::Event::Preedit("に".into(), None))]);
    ui.tap_key(Named::Enter);
    ui.simulate([Event::InputMethod(input_method::Event::Commit("日本語".into())), Event::InputMethod(input_method::Event::Closed)]);
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    test.send(Message::from(chat::Msg::Composing(false)));
    let key = test.app.sessions().active.clone();
    assert_eq!(chat::draft_text(&test.app, key.as_ref()), "日本語");
    let file = test.app.services.dirs.data.join("review notes.txt");
    fs::write(&file, "Review spacing").unwrap();
    let task = chat::file_dropped(&mut test.app, file.clone());
    test.run(task);
    let attachment = "review notes.txt";
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    assert!(ui.find(attachment).is_ok(), "the dropped file is attached to the draft");
    drop(ui);
    test.send(Message::Shell(shell_state::Msg::OpenRecent(waiting.to_string())));
    assert_eq!(chat::draft_text(&test.app, Some(&waiting)), "");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    assert!(ui.find(attachment).is_err(), "the file does not follow a session switch");
    drop(ui);
    test.send(Message::Shell(shell_state::Msg::OpenRecent(other)));
    assert_eq!(chat::draft_text(&test.app, key.as_ref()), "日本語");
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    assert!(ui.find(attachment).is_ok(), "returning to the original draft restores its attachment");
    ui.click(focus).unwrap();
    ui.tap_key(Named::Enter);
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    test.until("the committed text and selected file reach the same journal", |app| app.sessions().active().unwrap().dom.iter()
        .any(|n| n.is_user_message() && n.text == "日本語" && DraftAttachments::from_message(n).unwrap().files.iter().any(|p| Path::new(p) == file)));

    let s = test.app.sessions().active().unwrap();
    let sink = s.writer.clone().unwrap();
    let w = DomWriter::new(sink.as_ref());
    let turn = w.insert(s.dom.root().unwrap().id, K::Turn, [(attr::STATUS, "running")], "").unwrap();
    let msg = w.insert(turn, K::Message, [(attr::ROLE, "assistant"), (attr::STATUS, "streaming")], "").unwrap();
    for (chunk, visible) in [("Spacing", "Spacing"), (" checked.", "Spacing checked.")] {
        w.append(msg, chunk).unwrap();
        test.until("a streamed patch arrives", |app| app.sessions().active().unwrap().dom.get(msg).is_some_and(|n| n.text == visible));
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
        assert!(ui.find(visible).is_ok(), "the reply updates before the turn ends");
    }
    w.close(turn, "done").unwrap();
}

#[test]
fn long_session_scrolls_back_to_earlier_messages_on_a_narrow_screen() {
    let mut test = populated();
    let id = test.session("Read the work log.");
    let s = test.app.sessions().get(&id).unwrap();
    let turn = sessions::turns(&s.dom).last().unwrap().id;
    let writer = s.writer.clone().unwrap();
    const ROWS: usize = 384;
    writer.commit_batch_if_revision(writer.seq(), (0..ROWS).map(|n| Draft::insert(turn, K::Message, [(attr::ROLE, "system")], format!("Entry {n}")))).unwrap();
    test.until("all log entries arrive", |app| app.sessions().get(&id).unwrap().dom.seq() == writer.seq());
    let size = Size::new(620., 740.);
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    let last = format!("Entry {}", ROWS - 1);
    assert!(ui.find(last.as_str()).is_ok(), "follow mode builds the latest rows");
    assert!(ui.find("Entry 0").is_err(), "earlier rows are virtualized");
    ui.point_at(iced::Point::new(size.width / 2., size.height / 3.));
    let wheel = |y| Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0., y } });
    ui.simulate([wheel(-100_000.), wheel(100_000.)]);
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
    assert!(ui.find("Entry 0").is_ok(), "scrolling up exposes earlier rows");
    assert!(ui.find(last.as_str()).is_err());
    assert!(ui.find("Jump to latest ↓").is_ok());
}

/// Match the webview spike's 18 completed turns and 16 streamed updates. Measure layout,
/// not journal delivery, the test subscription pump, glyph rasterization or presentation.
#[test]
#[ignore = "renderer comparison measurement"]
fn streamed_workspace_layout_sample() {
    let mut test = workspace();
    test.session("Compare spacing in both themes.");
    let s = test.app.sessions().active().unwrap();
    let root = s.dom.root().unwrap().id;
    let sink = s.writer.clone().unwrap();
    let w = DomWriter::new(sink.as_ref());
    for n in 1..18 {
        let turn = w.insert(root, K::Turn, [(attr::STATUS, "done")], "").unwrap();
        w.insert(turn, K::Message, [(attr::ROLE, "user")], format!("Review section {n}.")).unwrap();
        w.insert(turn, K::Message, [(attr::ROLE, "assistant")], format!("Section {n} uses neutral colors and the standard type scale.")).unwrap();
    }
    let turn = w.insert(root, K::Turn, [(attr::STATUS, "running")], "").unwrap();
    w.insert(turn, K::Message, [(attr::ROLE, "user")], "Summarize the review.").unwrap();
    let msg = w.insert(turn, K::Message, [(attr::ROLE, "assistant"), (attr::STATUS, "streaming")], "").unwrap();
    test.until("history is visible", |app| app.sessions().active().unwrap().dom.seq() == sink.seq());
    let size = Size::new(1280., 800.);
    let mut renderer = tiny_skia();
    let mut cache = UserInterface::build(shell::view(&test.app), size, Cache::default(), &mut renderer).into_cache();
    let chunk = "The renderer preserves the workspace hierarchy, including the sidebar, transcript, pinned composer and separate inspector. ";
    let mut times = Vec::new();
    for _ in 0..16 {
        w.append(msg, chunk).unwrap();
        test.until("the rendered state receives the next chunk", |app| app.sessions().active().unwrap().dom.seq() == sink.seq());
        let start = std::time::Instant::now();
        let ui = UserInterface::build(shell::view(&test.app), size, cache, &mut renderer);
        times.push(start.elapsed().as_micros());
        cache = ui.into_cache();
    }
    times.sort_unstable();
    eprintln!("iced: 18 turns, 16 × {}-byte updates, 1280×800; view + layout (no paint): p50={} µs, p95={} µs", chunk.len(), times[7], times[15]);
}
