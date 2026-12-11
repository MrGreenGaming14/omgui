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
fn mermaid_preview_draws_flowcharts_and_keeps_the_source() {
    use crate::app::tests::TestApp;
    use iced::{Size, widget::Id};
    use omgui_core::{Draft, ElementKind, PatchSink, attr};
    use omgui_ui_shell::shell;

    fn view(app: &omgui_ui_core::app::App) -> iced_test::Simulator<'_, AppMsg> {
        iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1000.0, 780.0), shell::view(app))
    }

    for (name, diagram, error) in [
        ("small", "flowchart LR\nA --> B\n", None),
        ("branching", "flowchart LR\n  A[Start] --> B{Ready?}\n  B -->|Yes| C[Continue]\n  B -->|No| D[Retry]\n  D --> B\n  C --> E[Done]\n", None),
        ("invalid", "not a Mermaid diagram\n", Some("Invalid or unsupported Mermaid diagram.")),
        ("unsupported labels", "flowchart LR\nA[α] --> B[開]\n", Some("Diagram labels contain characters this preview cannot display.")),
    ] {
        let mut test = TestApp::test("omp");
        test.command("theme.light");
        test.session("Show a diagram");
        let session = test.app.sessions().active().unwrap();
        let writer = session.writer.clone().unwrap();
        let turn = omgui_ui_session::sessions::turns(&session.dom).last().unwrap().id;
        let source = format!("```mermaid\n{diagram}```");
        let node = writer.commit(Draft::insert(turn, ElementKind::Message, [
            (attr::ROLE, "assistant"), (attr::KIND, "text"), (attr::STATUS, "done"),
        ], source)).unwrap().node;
        test.until("the Mermaid message is displayed", |app| app.sessions().active().unwrap().dom.contains(node));

        let preview_id = || Id::new("transcript.mermaid.preview");
        let messages = {
            let mut ui = view(&test.app);
            assert!(ui.find(preview_id()).is_err(), "{name}: previews open only on request");
            ui.click("Preview diagram").unwrap();
            ui.into_messages().collect::<Vec<_>>()
        };
        for message in messages { test.send(message); }

        let mut ui = view(&test.app);
        if let Some(error) = error {
            assert!(ui.find(preview_id()).is_err(), "{name}: no misleading diagram is shown");
            ui.find("Diagram preview unavailable").unwrap();
            ui.find(error).unwrap();
        } else {
            let area = ui.find(preview_id()).unwrap().visible_bounds().expect("diagram is visible");
            assert!(area.width > 100.0 && area.height > 30.0, "{name}: diagram has usable space");
            if let Some(dir) = std::env::var_os("OMGUI_MERMAID_PROOF") {
                let path = std::path::PathBuf::from(dir).join(format!("735-{name}.png"));
                assert!(ui.snapshot(&test.app.shell.theme).unwrap().matches_image(path).unwrap());
            }
        }
        ui.click("Copy code block").unwrap();
        let messages = ui.into_messages().collect::<Vec<_>>();
        assert!(messages.iter().any(|message| matches!(message.feature::<chat::Msg>(),
            Some(chat::Msg::Transcript(_, Message::Copy(value))) if value == diagram)), "{name}: original source remains copyable with the preview open");

        let messages = {
            let mut ui = view(&test.app);
            ui.click("Hide diagram").unwrap();
            ui.into_messages().collect::<Vec<_>>()
        };
        for message in messages { test.send(message); }
        let mut ui = view(&test.app);
        assert!(ui.find(preview_id()).is_err(), "{name}: hiding the preview removes the diagram");
        assert!(ui.find("Preview diagram").is_ok(), "{name}: the action is available again");
    }
}
