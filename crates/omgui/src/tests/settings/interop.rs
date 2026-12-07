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
