use crate::app::Lifecycle as _;
use omgui_ui_core::app::Message as AppMsg;
use omgui_ui_chat::chat::{self, transcript::*};
use omgui_ui_session::sessions::{Change, StateAccess as _};
use omgui_ui_settings::settings::models::{Msg as ModelsMsg, Page};
use iced::keyboard::{self, Key, Modifiers, key::{Named, NativeCode, Physical}};

fn viewport(offset: f32, direct: bool) -> Message {
    Message::Scrolled { metrics: ScrollMetrics { offset, viewport: 600.0, content: 1000.0 }, direct }
}

#[test]
fn scroll_position_survives_screen_close_and_session_switch() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let first = test.session("first");
    let first_key = Some(first.clone().into());
    let _ = test.app.update(AppMsg::from(chat::Msg::Transcript(first_key.clone(), viewport(400.0, false))));
    let _ = test.app.update(AppMsg::from(chat::Msg::Transcript(first_key, viewport(120.0, true))));
    assert_eq!(chat::active_saved_scroll(&test.app), Some(120.0));
    assert_eq!(test.app.sessions().get(first.as_str()).and_then(|s| s.scroll), Some(120.0));

    test.send(AppMsg::from(ModelsMsg::Show(Page::Model)));
    let esc = keyboard::Event::KeyPressed {
        key: Key::Named(Named::Escape),
        modified_key: Key::Named(Named::Escape),
        physical_key: Physical::Unidentified(NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::empty(),
        repeat: false,
        text: None,
    };
    let task = test.app.update(AppMsg::Key(esc));
    assert!(test.app.shell.screen.is_none());
    assert_eq!(chat::active_saved_scroll(&test.app), Some(120.0));
    assert!(iced_runtime::task::into_stream(task).is_some(), "closing a screen via Escape issues a scroll restore task");

    test.send(AppMsg::from(ModelsMsg::Show(Page::Model)));
    let task = test.app.update(AppMsg::from(ModelsMsg::Close));
    assert!(test.app.shell.screen.is_none());
    assert_eq!(chat::active_saved_scroll(&test.app), Some(120.0));
    assert!(iced_runtime::task::into_stream(task).is_some(), "closing a screen via screen message issues a scroll restore task");

    let second = test.session("second");
    assert_ne!(first, second);
    assert_eq!(chat::active_saved_scroll(&test.app), None);
    assert_eq!(test.app.sessions().get(first.as_str()).and_then(|s| s.scroll), Some(120.0));

    test.app.sessions_mut().active = Some(first.clone().into());
    let task = chat::changed(&mut test.app, &Change::Activated(Some(first.into())));
    assert_eq!(chat::active_saved_scroll(&test.app), Some(120.0));
    assert!(iced_runtime::task::into_stream(task).is_some(), "switching back issues a scroll restore task");
}

#[test]
fn a_rebuilt_transcript_reporting_the_top_is_scrolled_back_not_saved() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let id = test.session("first");
    let key: omgui_ui_chat::chat::Key = Some(id.clone().into());
    let scrolled = |test: &mut crate::app::tests::TestApp, offset, direct| test.app.update(AppMsg::from(chat::Msg::Transcript(key.clone(), viewport(offset, direct))));
    let _ = scrolled(&mut test, 400.0, false);
    let _ = scrolled(&mut test, 120.0, true);
    test.send(AppMsg::from(ModelsMsg::Show(Page::Model)));
    let _ = test.app.update(AppMsg::from(ModelsMsg::Close));
    let task = scrolled(&mut test, 0.0, false);
    assert!(iced_runtime::task::into_stream(task).is_some(), "the rebuilt scrollable is moved back to the saved offset");
    assert_eq!(test.app.sessions().get(id.as_str()).and_then(|s| s.scroll), Some(120.0));
    let _ = scrolled(&mut test, 120.0, false);
    let _ = scrolled(&mut test, 60.0, true);
    assert_eq!(test.app.sessions().get(id.as_str()).and_then(|s| s.scroll), Some(60.0), "scrolling after the restore is the user's again");
}

#[test]
fn markdown_footnotes_render_with_their_own_assistant_replies() {
    use crate::app::tests::TestApp;
    use iced::Size;
    use omgui_core::{Draft, ElementKind, PatchSink, attr};
    use omgui_ui_shell::shell;

    let mut test = TestApp::test("omp");
    test.session("Show two replies with footnotes.");
    let session = test.app.sessions().active().unwrap();
    let writer = session.writer.clone().unwrap();
    let turn = omgui_ui_session::sessions::turns(&session.dom).last().unwrap().id;
    let replies = [
        ("The onsite backup", "Stored in the locked cabinet."),
        ("The offsite backup", "Stored in the branch office."),
    ];
    let nodes = replies.map(|(body, note)| writer.commit(Draft::insert(turn, ElementKind::Message, [
        (attr::ROLE, "assistant"), (attr::KIND, "text"), (attr::STATUS, "done"),
    ], format!("{body}[^1].\n\n[^1]: {note}"))).unwrap().node);
    test.until("both assistant replies arrive", |app| {
        let dom = &app.sessions().active().unwrap().dom;
        nodes.iter().all(|&node| dom.contains(node))
    });

    for variant in ["light", "dark"] {
        test.command(&format!("theme.{variant}"));
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1000.0, 780.0), shell::view(&test.app));
        let visible_y = |ui: &mut iced_test::Simulator<'_, AppMsg>, text: &str| ui.find(text).unwrap().visible_bounds().unwrap().y;
        let [first, second] = replies.map(|(body, note)| (visible_y(&mut ui, body), visible_y(&mut ui, note)));
        assert!(first.0 < first.1 && first.1 < second.0 && second.0 < second.1);
        if let Some(dir) = std::env::var_os("OMGUI_FOOTNOTE_PROOF") {
            let path = std::path::PathBuf::from(dir).join(format!("734-{variant}.png"));
            assert!(ui.snapshot(&test.app.shell.theme).unwrap().matches_image(path).unwrap());
        }
    }
}
