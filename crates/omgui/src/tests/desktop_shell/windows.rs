use iced::{Size, window};
use omgui_settings::app::{CHAT_LINE_LENGTH_MIN, CHAT_LINE_LENGTH_MAX, Layout, Tile};
use omgui_ui_chat::chat::{StateAccess as _, preferences::EXPAND_CHAT_ACTIVITY_LABEL};
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::{Msg as ShellMsg, tiles::Tiles, windows::{Detached, Msg, SettingsTab}};
use omgui_ui_kit::theme::{Backdrop, Variant, builtin_tokens};
use omgui_ui_shell::shell::{self, windows::{detach_transcript, sync_effects}};

fn own(msg: Msg) -> Message { Message::Shell(ShellMsg::Window(msg)) }

#[test]
fn appearance_chat_line_help_has_room_at_narrow_width() {
    let mut test = crate::app::tests::TestApp::test("omp");
    test.send(own(Msg::OpenSettings(SettingsTab::Appearance)));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(640.0, 480.0), shell::view(&test.app));
    let help = ui.find(format!("Approximate characters per line ({CHAT_LINE_LENGTH_MIN}–{CHAT_LINE_LENGTH_MAX}). Actual wrapping depends on the font and window width.").as_str()).unwrap().bounds(); // lint:allow
    assert!(help.width >= 640.0 * 0.4, "Chat line length help is squeezed: {help:?}"); // lint:allow
}

fn stack(tabs: &[&str], active: usize) -> Tile {
    Tile::Stack { tabs: tabs.iter().map(|&tab| tab.into()).collect(), active }
}

fn detached_window_id(app: &App, tab: &str) -> window::Id {
    app.shell.windows.detached.iter().find_map(|(id, what)| {
        matches!(what, Detached::Tab(t) if t == tab).then_some(*id)
    }).expect("the detached window")
}

#[test]
fn lock_blocks_detach_remove_and_reattach_for_tiles() {
    let mut test = crate::app::tests::TestApp::test("lockwin");
    test.app.shell.layout_locked = true;
    test.send(own(Msg::Detach("files".into())));
    assert!(!test.app.shell.windows.is_detached("files"), "locked detach is ignored");

    test.app.shell.layout_locked = false;
    test.send(own(Msg::Detach("files".into())));
    assert!(test.app.shell.windows.is_detached("files"));
    let id = detached_window_id(&test.app, "files");

    test.app.shell.layout_locked = true;
    test.send(own(Msg::Remove("files".into())));
    assert!(test.app.shell.windows.is_detached("files"), "locked Remove keeps the detached window");
    test.send(own(Msg::ReattachTab("files".into())));
    assert!(test.app.shell.windows.is_detached("files"), "locked ReattachTab is ignored");
    test.send(own(Msg::Dismiss("files".into())));
    assert!(test.app.shell.windows.is_detached("files"), "locked Dismiss is ignored");
    test.send(own(Msg::Reattach(id)));
    assert!(test.app.shell.windows.is_detached("files"), "locked Reattach(id) is ignored");
}

#[test]
fn close_request_minimizes_locked_detached_tiles_and_closes_otherwise() {
    let mut test = crate::app::tests::TestApp::test("closewin");
    test.app.shell.tiles = Tiles::from_layout(&Layout {
        main: stack(&["chat", "files"], 0),
        hidden: vec![],
        windows: vec![],
    });
    test.send(own(Msg::Detach("files".into())));
    let id = detached_window_id(&test.app, "files");

    test.app.shell.layout_locked = true;
    test.send(Message::Window(id, window::Event::CloseRequested));
    assert!(test.app.shell.windows.is_detached("files"), "locked close request keeps the window");
    assert!(test.app.shell.tiles.contains("files"), "the inline placeholder stays");

    test.app.shell.layout_locked = false;
    test.send(Message::Window(id, window::Event::CloseRequested));
    test.send(Message::Window(id, window::Event::Closed));
    assert!(!test.app.shell.windows.is_detached("files"), "unlocked close request closes the window");
    assert!(test.app.shell.tiles.contains("files"), "the tab remains inline after closing its window");
}

#[test]
fn locked_transcript_can_reattach_only_to_an_existing_agents_tile() {
    let mut test = crate::app::tests::TestApp::test("transwin");
    test.app.shell.tiles = Tiles::from_layout(&Layout { main: stack(&["chat"], 0), hidden: vec![], windows: vec![] });
    let session = omgui_bus::SessionId::from("s1");
    test.app.shell.set_layout_locked(true);
    let task = detach_transcript(&mut test.app, session.clone());
    test.run(task);
    let id = test.app.shell.windows.detached.iter().find_map(|(id, what)| {
        matches!(what, Detached::Transcript(key) if *key == session).then_some(*id)
    }).expect("the detached transcript window");
    test.send(own(Msg::Reattach(id)));
    assert!(test.app.shell.windows.detached.iter().any(|(window, _)| *window == id), "reattach must not close the transcript if it cannot open Agents");
    assert!(!test.app.shell.tiles.contains("agents"));

    test.app.shell.set_layout_locked(false);
    test.command("panel.agents");
    test.app.shell.set_layout_locked(true);
    test.send(own(Msg::Reattach(id)));
    assert!(test.app.shell.windows.detached.iter().all(|(window, _)| *window != id));
    assert!(test.app.shell.tiles.rendered("agents"));
}

#[test]
fn sync_notifies_once_and_tracks_windows() {
    let mut test = crate::app::tests::TestApp::test("effects");
    let tokens = {
        let mut tokens = (*builtin_tokens(Variant::Dark)).clone();
        tokens.window.backdrop = Backdrop::Acrylic;
        tokens
    };
    omgui_ui_kit::theme::set_active(tokens);

    // An async startup peer bind error occupies the notice slot when the first
    // effect sync runs: the backdrop warning joins it instead of being
    // overwritten, and the pending notice stays visible.
    test.app.shell.notice = Some("The peer endpoint didn't start: address in use".into());
    drop(sync_effects(&mut test.app));
    let notice = test.app.shell.notice.clone().expect("a notice is showing");
    assert!(notice.contains("peer endpoint") && notice.contains("backdrop"), "{notice}");
    drop(sync_effects(&mut test.app));
    assert_eq!(test.app.shell.notice.as_deref(), Some(notice.as_str()), "the warning is not repeated");

    // A newer notice evicting the warning before it is read brings it back alongside.
    test.app.shell.notice = Some("a newer startup notice".into());
    drop(sync_effects(&mut test.app));
    assert!(test.app.shell.notice.as_deref().is_some_and(|n| n.contains("newer startup notice") && n.contains("backdrop")));

    // Dismissing the slot empties it; a later notice no longer brings the warning back.
    test.app.shell.notice = None;
    drop(sync_effects(&mut test.app));
    assert!(test.app.shell.notice.is_none());
    test.app.shell.notice = Some("a later notice".into());
    drop(sync_effects(&mut test.app));
    assert_eq!(test.app.shell.notice.as_deref(), Some("a later notice"), "the warning does not return after dismissal");

    test.send(own(Msg::Detach("files".into())));
    let id = detached_window_id(&test.app, "files");
    assert!(test.app.shell.windows.effects.applied.contains_key(&id));
    test.send(Message::Window(id, window::Event::CloseRequested));
    test.send(Message::Window(id, window::Event::Closed));
    assert!(!test.app.shell.windows.effects.applied.contains_key(&id), "closed windows are forgotten");
}

#[test]
fn chat_line_length_saves_only_on_apply_and_resets_to_theme_default() {
    let mut test = crate::app::tests::TestApp::test("chatline");
    test.send(own(Msg::OpenSettings(SettingsTab::Appearance)));

    // Typing only drafts; nothing reaches the config per keystroke.
    test.send(own(Msg::ChatLineTyped("100".into())));
    assert_eq!(test.app.services.config.load().expect("config").chat_line_length, None);
    assert_eq!(test.app.shell.windows.chat_line_draft.as_deref(), Some("100"));

    for text in ["0", "19", "241", "abc", "-3", "100000"] {
        test.send(own(Msg::ChatLineTyped(text.to_owned())));
        test.send(own(Msg::ChatLineApply));
        assert_eq!(test.app.services.config.load().expect("config").chat_line_length, None, "{text} must not save");
        assert_eq!(test.app.shell.windows.chat_line_draft.as_deref(), Some(text), "invalid drafts stay visible for retry");
    }

    test.send(own(Msg::ChatLineTyped("100".into())));
    test.send(own(Msg::ChatLineApply));
    assert_eq!(test.app.services.config.load().expect("config").chat_line_length, Some(100));
    assert_eq!(test.app.chat().line_length(), Some(100));
    assert!(test.app.shell.windows.chat_line_draft.is_none());

    for length in ["20", "240"] {
        test.send(own(Msg::ChatLineTyped(length.to_owned())));
        test.send(own(Msg::ChatLineApply));
        assert_eq!(test.app.services.config.load().expect("config").chat_line_length, Some(length.parse().unwrap()));
    }

    test.send(own(Msg::ChatLineReset));
    assert_eq!(test.app.services.config.load().expect("config").chat_line_length, None);
    assert_eq!(test.app.chat().line_length(), None);
    assert!(test.app.shell.windows.chat_line_draft.is_none());
}

#[test]
fn chat_line_length_drafts_clear_when_reopened_or_overridden_externally() {
    let mut test = crate::app::tests::TestApp::test("chatline2");
    test.send(own(Msg::OpenSettings(SettingsTab::Appearance)));

    test.send(own(Msg::ChatLineTyped("150".into())));
    test.send(own(Msg::OpenSettings(SettingsTab::Appearance)));
    assert!(test.app.shell.windows.chat_line_draft.is_none(), "reopening drops the stale draft");

    test.send(own(Msg::ChatLineTyped("150".into())));
    assert_eq!(test.app.shell.windows.chat_line_draft.as_deref(), Some("150"));
    test.app.services.config.edit(|config| config.chat_line_length = Some(90)).unwrap();
    crate::app::sync_config(&mut test.app);
    test.send(own(Msg::ChatLineApply));
    assert!(test.app.shell.windows.chat_line_draft.is_none(), "outside edits drop the stale draft");
    assert_eq!(test.app.services.config.load().expect("config").chat_line_length, Some(90), "the stale draft is not applied");
    assert_eq!(test.app.shell.windows.chat_line_synced, Some(90));
    assert_eq!(test.app.chat().line_length(), Some(90));
}
#[test]
fn appearance_chat_line_controls_share_a_row_and_stack_on_narrow_windows() {
    let mut test = crate::app::tests::TestApp::test("chatline-layout");
    test.send(own(Msg::OpenSettings(SettingsTab::Appearance)));

    let mut wide = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(920.0, 700.0), shell::view(&test.app));
    let title = wide.find("Chat line length").unwrap().bounds();
    let help = wide.find(format!("Approximate characters per line ({CHAT_LINE_LENGTH_MIN}–{CHAT_LINE_LENGTH_MAX}). Actual wrapping depends on the font and window width.").as_str()).unwrap().bounds();
    let apply = wide.find("Apply").unwrap().bounds();
    assert!(apply.x >= help.x + help.width && apply.y >= title.y && apply.y < help.y + help.height,
        "wide windows put Apply beside the description: {title:?}, {help:?}, {apply:?}");
    assert!(wide.find(EXPAND_CHAT_ACTIVITY_LABEL).is_ok(), "the expand checkbox shows in the settings overlay");

    let mut narrow = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(480.0, 700.0), shell::view(&test.app));
    let help = narrow.find(format!("Approximate characters per line ({CHAT_LINE_LENGTH_MIN}–{CHAT_LINE_LENGTH_MAX}). Actual wrapping depends on the font and window width.").as_str()).unwrap().bounds();
    let apply = narrow.find("Apply").unwrap().bounds();
    assert!(help.y + help.height <= apply.y, "narrow windows stack the controls under the help: {help:?} vs {apply:?}");
    assert!(apply.x >= 0.0 && apply.x + apply.width <= 480.0, "the narrow Apply fits the window: {apply:?}");
}

#[test]
fn appearance_expand_checkbox_applies_transactionally_to_config_and_chat() {
    let mut test = crate::app::tests::TestApp::test("expand-appearance");
    let click = |test: &mut crate::app::tests::TestApp| {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(920.0, 700.0), shell::tiles::view_kind(&test.app, "appearance"));
        ui.click(EXPAND_CHAT_ACTIVITY_LABEL).unwrap();
        for message in ui.into_messages() { test.send(message); }
    };
    click(&mut test);
    assert!(test.app.services.config.load().expect("config").expand_chat_activity);
    assert!(test.app.chat().expand_activity());
    click(&mut test);
    assert!(!test.app.services.config.load().expect("config").expand_chat_activity);
    assert!(!test.app.chat().expand_activity());
}
