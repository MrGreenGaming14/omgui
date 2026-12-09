//! Full-app tests of `omgui_ui_profiles::screens::buttons`.

use omgui_ui_profiles::profiles::StateAccess as _;
use iced::widget::text_editor;
use omgui_ui_core::app::Message;
use omgui_ui_profiles::script;
use omgui_ui_profiles::screens::buttons::*;
use crate::app::tests::TestApp;
use omgui_ui_core::shell::palette::CommandId;
use omgui_settings::app::Origin;

fn send(test: &mut TestApp, msg: Msg) { test.send(own(msg)); }

fn tap(test: &mut TestApp, caption: &str) {
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 900.0), view(&test.app));
    ui.click(caption).unwrap();
    for message in ui.into_messages() { test.send(message); }
}

#[test]
fn composer_pin_preserves_membership_in_other_bars() {
    use omgui_settings::app::{Bar, PINNED_COMPOSER_BAR, Place, TilePresentation};

    let mut test = TestApp::test("fake");
    test.app.profiles_mut().profile.composer_style = TilePresentation::Compact;
    send(&mut test, Msg::BarId("tools".into()));
    send(&mut test, Msg::BarPlace(Placement::Composer));
    send(&mut test, Msg::AddBar);
    tap(&mut test, "Add pinned composer bar");
    send(&mut test, Msg::New);
    send(&mut test, Msg::Label("Review".into()));
    send(&mut test, Msg::Step("notify: Reviewed".into()));
    send(&mut test, Msg::AddStep);
    send(&mut test, Msg::Member("tools".into(), true));
    tap(&mut test, "Pinned composer");
    assert_eq!(test.app.profiles().profile.bars[1], Bar {
        id: PINNED_COMPOSER_BAR.into(), place: Place::Composer, buttons: vec!["review".into()],
    });
    tap(&mut test, "Pinned composer");
    assert!(test.app.profiles().profile.bars[1].buttons.is_empty());
    assert_eq!(test.app.profiles().profile.bars[0].buttons, ["review"]);
}

#[test]
fn button_editor_updates_bindings_palette_and_bar_membership_live() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::BarId("review-tools".into()));
    send(&mut test, Msg::AddBar);
    tap(&mut test, "New button");
    send(&mut test, Msg::Label("Review Changes".into()));
    send(&mut test, Msg::Step("notify: Reviewed".into()));
    send(&mut test, Msg::AddStep);
    send(&mut test, Msg::Member("review-tools".into(), true));
    send(&mut test, Msg::Keys("ctrl+shift+r".into()));
    let command = CommandId::new("button.review-changes".to_owned());
    let chord = test.app.shell.keymap.chord_for(&command).expect("live shortcut");
    assert_eq!(test.app.profiles().profile.bars[0].buttons, ["review-changes"]);
    assert!(omgui_ui_core::commands::palette(&test.app).iter().any(|row| row.id == command && row.title == "Button: Review Changes"));

    send(&mut test, Msg::Keys("ctrl+shift+".into()));
    assert_eq!(test.app.shell.keymap.chord_for(&command), Some(chord));
    assert!(test.app.buttons().draft.as_ref().unwrap().error.as_deref().unwrap().contains("Invalid shortcut"));
    send(&mut test, Msg::Keys("ctrl+shift+r".into()));
    send(&mut test, Msg::Id("review".into()));
    assert_eq!(test.app.profiles().profile.bars[0].buttons, ["review"]);
    assert!(test.app.shell.keymap.chord_for(&command).is_none());
    assert_eq!(test.app.shell.keymap.chord_for(&CommandId::new("button.review")), Some(chord));
    tap(&mut test, "Test run");
    assert_eq!(test.app.shell.notice.as_deref(), Some("Reviewed"));
    send(&mut test, Msg::Delete);
    assert!(test.app.profiles().profile.bars[0].buttons.is_empty());
    assert!(test.app.shell.keymap.chord_for(&CommandId::new("button.review")).is_none());
}

#[test]
fn script_cursor_motion_does_not_dirty_profile() {
    use text_editor::{Action, Edit, Motion};

    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::New);
    send(&mut test, Msg::Label("Review".into()));
    send(&mut test, Msg::Source(Source::Script));
    send(&mut test, Msg::Script(Action::Edit(Edit::Paste(std::sync::Arc::new("notify(\"Reviewed\");".into())))));
    test.app.profiles_mut().dirty.take().expect("text edit dirtied the profile");
    send(&mut test, Msg::Script(Action::Move(Motion::DocumentEnd)));
    assert!(test.app.profiles().dirty.is_none());
}

#[test]
fn imported_editor_test_and_shortcut_require_confirmation() {
    use omgui_ui_core::shell::windows::Overlay;
    use iced::keyboard::{Event, Key, Location, Modifiers, key::{Named, NativeCode, Physical}};
    use text_editor::{Action, Edit};

    let mut test = crate::app::tests::TestApp::test("fake");
    test.app.profiles_mut().profile.origin = Origin::Imported;
    send(&mut test, Msg::New);
    send(&mut test, Msg::Label("Review".into()));
    send(&mut test, Msg::Keys("ctrl+shift+r".into()));
    send(&mut test, Msg::Source(Source::Script));
    let source = r#"insert("Not approved"); shell("  echo hi  "); prompt(" first\n  second ");"#;
    send(&mut test, Msg::Script(Action::Edit(Edit::Paste(std::sync::Arc::new(source.into())))));

    tap(&mut test, "Test run");
    let Some(Overlay::ConfirmScript { run }) = test.app.shell.windows.overlay else { panic!("editor bypassed approval") };
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 900.0), omgui_ui_shell::shell::view(&test.app));
    for caption in ["  echo hi  ", " first\n  second ", "Run once", "Trust this code"] {
        assert!(ui.find(caption).is_ok(), "missing {caption:?}");
    }
    ui.click("Cancel").unwrap();
    for message in ui.into_messages() { test.send(message); }
    assert!(test.app.shell.windows.overlay.is_none() && script::pending(&test.app, run).is_none());

    let press = |key: Key, modifiers| Message::Key(Event::KeyPressed {
        modified_key: key.clone(), key, modifiers, physical_key: Physical::Unidentified(NativeCode::Unidentified),
        location: Location::Standard, repeat: false, text: None,
    });
    test.send(press(Key::Character("r".into()), Modifiers::CTRL | Modifiers::SHIFT));
    let Some(Overlay::ConfirmScript { run }) = test.app.shell.windows.overlay else { panic!("shortcut bypassed approval") };
    let primary = test.app.shell.keymap.platform().primary();
    test.send(press(Key::Character("k".into()), primary));
    assert!(!test.app.shell.palette.is_open());
    test.send(press(Key::Named(Named::Escape), Modifiers::empty()));
    assert!(test.app.shell.windows.overlay.is_none() && script::pending(&test.app, run).is_none());
    assert!(omgui_ui_chat::chat::draft_text(&test.app, None).is_empty());
    assert!(test.harness.seen().prompts.is_empty());
}
