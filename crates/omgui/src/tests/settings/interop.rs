//! Full-app tests of the Interop settings page, including the Antigravity terms warning.

use std::sync::Arc;

use omgui_harness::testing::ScriptedAdapter;
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::{self, windows::{self, SettingsTab}};

use crate::app::tests::TestApp;

fn window(msg: windows::Msg) -> Message { Message::Shell(shell::Msg::Window(msg)) }

fn harness(harness: &str, enabled: bool) -> Message {
    window(windows::Msg::InteropHarness { harness: harness.to_owned(), injection: true, enabled })
}

fn render(app: &App) -> iced_test::Simulator<'_, Message> {
    let overlay = app.shell.windows.overlay.expect("the settings overlay");
    iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), crate::shell::windows::overlay_view(app, overlay))
}

#[test]
fn antigravity_session_tools_need_the_terms_confirmation() {
    let mut test = TestApp::test("omp");
    test.app.services.harnesses.add_adapter(Arc::new(ScriptedAdapter::new("antigravity")), "antigravity", true, None, None);
    let config = test.app.services.config.clone();
    let inject = |harness: &str| config.load().unwrap().interop.inject(harness);
    assert!(!inject("antigravity"), "Antigravity session tools start off");

    test.send(window(windows::Msg::OpenSettings(SettingsTab::Interop)));
    test.send(harness("antigravity", true));
    assert!(!inject("antigravity"), "unconfirmed session tools stay off");
    assert_eq!(test.app.shell.windows.interop_inject_pending.as_deref(), Some("antigravity"));
    {
        let mut ui = render(&test.app);
        ui.find("Read-only Antigravity allows safe workspace reads and refuses edits, commands, MCP calls and repositories with startup files.").expect("the read-only policy caption");
        ui.find(crate::shell::windows::INJECT_WARNING).expect("the terms warning");
    }

    test.send(window(windows::Msg::InteropInjectAnswer { harness: "antigravity".into(), confirmed: false }));
    assert!(!inject("antigravity"), "cancelling leaves session tools off");
    assert_eq!(test.app.shell.windows.interop_inject_pending, None, "cancelling drops the warning");
    assert!(render(&test.app).find(crate::shell::windows::INJECT_WARNING).is_err(), "cancelling hides the warning");

    test.send(harness("antigravity", true));
    test.send(window(windows::Msg::InteropInjectAnswer { harness: "antigravity".into(), confirmed: true }));
    assert!(inject("antigravity"), "confirming turns session tools on");
    assert_eq!(test.app.shell.windows.interop_inject_pending, None);

    test.send(harness("antigravity", false));
    assert!(!inject("antigravity"), "turning session tools off needs no confirmation");
    assert_eq!(test.app.shell.windows.interop_inject_pending, None);

    assert!(inject("claude"), "other harnesses start with session tools");
    test.send(harness("claude", false));
    assert!(!inject("claude"));
    test.send(harness("claude", true));
    assert!(inject("claude"), "another harness toggles directly");
    assert_eq!(test.app.shell.windows.interop_inject_pending, None, "no warning for other harnesses");
}

#[test]
fn antigravity_caller_access_is_a_separate_opt_in_with_a_full_access_warning() {
    let mut test = TestApp::test("antigravity");
    let config = test.app.services.config.clone();
    let follows = || config.load().unwrap().interop.follows_caller_mode("antigravity");
    test.send(window(windows::Msg::OpenSettings(SettingsTab::Interop)));
    assert!(!follows());

    test.send(window(windows::Msg::InteropCallerMode(true)));
    assert!(!follows());
    assert!(render(&test.app).find(crate::shell::windows::CALLER_WARNING).is_ok());
    test.send(window(windows::Msg::InteropCallerAnswer(false)));
    assert!(!follows());
    assert!(render(&test.app).find(crate::shell::windows::CALLER_WARNING).is_err());

    test.send(window(windows::Msg::InteropCallerMode(true)));
    test.send(window(windows::Msg::InteropCallerAnswer(true)));
    assert!(follows());
    assert!(!config.load().unwrap().interop.inject("antigravity"), "the opt-in does not also grant tool injection");
    test.send(window(windows::Msg::InteropCallerMode(false)));
    assert!(!follows());
}
