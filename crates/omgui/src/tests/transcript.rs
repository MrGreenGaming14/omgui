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
fn transcript_find_shortcut_and_palette_search_the_focused_conversation() {
    use crate::app::tests::TestApp;
    use iced::advanced::{clipboard, renderer::Headless, widget::operation::Outcome};
    use iced::futures::StreamExt;
    use iced::{Renderer, Size, mouse};
    use iced_runtime::user_interface::{Cache, UserInterface};
    use omgui_bus::SessionId;
    use omgui_settings::app::{Layout, Tile};
    use omgui_ui_core::app::App;
    use omgui_ui_core::shell::{Msg as ShellMsg, palette, tiles::{SESSION_CHAT_PREFIX, Tiles}, windows::Detached};
    use omgui_ui_panels::panels::subagents::Msg as ChildMsg;
    use omgui_ui_session::sessions::{self, subagents::{Child, synthetic_id}};
    use omgui_ui_shell::shell;

    const SIZE: Size = Size::new(1280.0, 800.0);
    fn focused_view(app: &App) -> iced::Element<'_, AppMsg> {
        if let Some(window) = app.shell.windows.focused { shell::windows::view(app, window) } else { shell::view(app) }
    }

    fn type_into_focused_find(test: &mut TestApp, open: AppMsg, query: &str) {
        let task = test.app.update(open);
        let messages = test.runtime.block_on(async {
            let settings = iced::Settings::default();
            let mut renderer = <Renderer as Headless>::new(settings.default_font, settings.default_text_size, Some("tiny-skia"))
                .await.expect("a headless renderer");
            let mut ui = UserInterface::build(focused_view(&test.app), SIZE, Cache::new(), &mut renderer);
            let mut stream = iced_runtime::task::into_stream(task).expect("opening search focuses the input");
            while let Some(action) = stream.next().await {
                if let iced_runtime::Action::Widget(mut operation) = action {
                    loop {
                        ui.operate(&renderer, operation.as_mut());
                        match operation.finish() {
                            Outcome::Chain(next) => operation = next,
                            _ => break,
                        }
                    }
                }
            }
            let events = iced_test::simulator::typewrite(query).collect::<Vec<_>>();
            let mut messages = Vec::new();
            ui.update(&events, mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
            messages
        });
        for message in messages { test.send(message); }
    }

    let mut test = TestApp::test("fake");
    let pinned = test.session("An orchid grows here.");
    let cached_child = test.session("A violet grows here.");
    let delegated = test.session("A bluebell grows here.");
    let active = test.session("A sunflower grows here.");
    let pinned_tab = format!("{SESSION_CHAT_PREFIX}{pinned}");
    test.app.shell.tiles = Tiles::from_layout(&Layout {
        main: Tile::Stack { tabs: vec!["chat".into(), pinned_tab.clone(), "files".into()], active: 0 },
        hidden: vec![],
        windows: vec![],
    });
    fn render(app: &App) -> iced_test::Simulator<'_, AppMsg> {
        iced_test::Simulator::with_size(iced::Settings::default(), SIZE, focused_view(app))
    }
    let pane = test.app.shell.tiles.find("chat").unwrap().0;
    let find_key = AppMsg::Key(keyboard::Event::KeyPressed {
        key: Key::Character("f".into()),
        modified_key: Key::Character("f".into()),
        physical_key: Physical::Unidentified(NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: test.app.shell.keymap.platform().primary(),
        repeat: false,
        text: None,
    });
    test.app.shell.tiles.select(pane, 0);
    type_into_focused_find(&mut test, find_key.clone(), "ORCHID");
    assert!(render(&test.app).find("No matches").is_ok(), "search must not include other conversations");

    let (pane, index) = test.app.shell.tiles.find(&pinned_tab).unwrap();
    test.app.shell.tiles.select(pane, index);
    let palette = |message| AppMsg::Shell(ShellMsg::Palette(message));
    let palette_find = |test: &mut TestApp| {
        test.send(palette(palette::Message::Open));
        test.send(palette(palette::Message::QueryChanged("Search transcript".into())));
        assert!(test.app.shell.palette.commands().iter().any(|command| command.title == "Search transcript" && command.enabled));
        palette(palette::Message::Submit)
    };
    let open = palette_find(&mut test);
    type_into_focused_find(&mut test, open, "ORCHID");
    assert!(render(&test.app).find("1 of 1").is_ok(), "the pinned transcript finds its user message");
    assert!(test.app.sessions().is_active(&active), "search does not change the active session");

    let (pane, index) = test.app.shell.tiles.find("files").unwrap();
    test.app.shell.tiles.select(pane, index);
    test.send(palette(palette::Message::Open));
    assert!(!test.app.shell.palette.commands().iter().any(|command| command.title == "Search transcript"),
        "a focused non-chat surface must not route search to a hidden conversation");
    test.send(palette(palette::Message::Close));
    test.app.shell.tiles.select(pane, 0);
    assert!(render(&test.app).find("No matches").is_ok(), "the active transcript keeps its own query");
    test.send(AppMsg::from(chat::Msg::Transcript(Some(SessionId::from(active.as_str())), Message::Find(FindMessage::Close))));

    let mut child = Child::new(delegated.clone(), None);
    child.delegated = true;
    let mut unloaded = Child::new("unloaded".into(), None);
    unloaded.delegated = true;
    test.app.sessions_mut().get_mut(&active).unwrap().subagents.tabs.extend([child, unloaded]);
    let cached_dom = test.app.sessions().get(&cached_child).unwrap().dom.clone();
    let key = SessionId::from(synthetic_id(&active, &delegated));
    let cached = sessions::load_child(&mut test.app, &key, &SessionId::from(active.as_str()), cached_dom);
    test.run(cached);
    let select = |id| AppMsg::from(ChildMsg::Select(id));
    test.send(select(Some(delegated.clone())));
    let open = palette_find(&mut test);
    type_into_focused_find(&mut test, open, "BLUEBELL");
    assert!(render(&test.app).find("1 of 1").is_ok(), "the visible delegated session takes precedence over its cached transcript");

    let close = sessions::close(&mut test.app, &delegated, false);
    test.run(close);
    let detached = Detached::Tab("chat".into());
    let _ = shell::windows::detach(&mut test.app, detached.clone());
    test.app.shell.windows.focused = Some(test.app.shell.windows.find(&detached).unwrap());
    type_into_focused_find(&mut test, find_key.clone(), "VIOLET");
    assert!(render(&test.app).find("1 of 1").is_ok(), "the detached chat can find text in the selected child's cached transcript");

    test.send(select(Some("unloaded".into())));
    assert!(render(&test.app).find("No transcript loaded").is_ok(), "the selected child shows its placeholder");
    test.send(find_key);
    test.send(palette(palette::Message::Open));
    assert!(!test.app.shell.palette.commands().iter().any(|command| command.title == "Search transcript"),
        "the palette does not offer search for an unloaded child");
    test.send(palette(palette::Message::Close));
    test.send(select(None));
    test.send(AppMsg::from(chat::Msg::Transcript(Some(SessionId::from(active.as_str())), Message::Find(FindMessage::QueryChanged("ORCHID".into())))));
    assert!(render(&test.app).find("No matches").is_err(), "the unloaded child's shortcut did not open find in the hidden parent");
}
