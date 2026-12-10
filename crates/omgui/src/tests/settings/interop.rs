//! Full-app tests of the Interop settings page, including the Antigravity terms warning.

use std::sync::Arc;

use omgui_harness::testing::ScriptedAdapter;
use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::{self, windows::{self, SettingsTab}};
use omgui_ui_session::sessions::StateAccess as _;

use crate::app::tests::TestApp;

fn window(msg: windows::Msg) -> Message { Message::Shell(shell::Msg::Window(msg)) }

fn harness(harness: &str, enabled: bool) -> Message {
    window(windows::Msg::InteropHarness { harness: harness.to_owned(), injection: true, enabled })
}

fn render(app: &App) -> iced_test::Simulator<'_, Message> {
    let overlay = app.shell.windows.overlay.expect("the settings overlay");
    iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), omgui_ui_shell::shell::windows::overlay_view(app, overlay))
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
        ui.find(omgui_ui_settings::settings::desktop::INJECT_WARNING).expect("the terms warning");
    }

    test.send(window(windows::Msg::InteropInjectAnswer { harness: "antigravity".into(), confirmed: false }));
    assert!(!inject("antigravity"), "cancelling leaves session tools off");
    assert_eq!(test.app.shell.windows.interop_inject_pending, None, "cancelling drops the warning");
    assert!(render(&test.app).find(omgui_ui_settings::settings::desktop::INJECT_WARNING).is_err(), "cancelling hides the warning");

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
    assert!(render(&test.app).find(omgui_ui_settings::settings::desktop::CALLER_WARNING).is_ok());
    test.send(window(windows::Msg::InteropCallerAnswer(false)));
    assert!(!follows());
    assert!(render(&test.app).find(omgui_ui_settings::settings::desktop::CALLER_WARNING).is_err());

    test.send(window(windows::Msg::InteropCallerMode(true)));
    test.send(window(windows::Msg::InteropCallerAnswer(true)));
    assert!(follows());
    assert!(!config.load().unwrap().interop.inject("antigravity"), "the opt-in does not also grant tool injection");
    test.send(window(windows::Msg::InteropCallerMode(false)));
    assert!(!follows());
}

#[test]
fn antigravity_session_hooks_require_independent_confirmation() {
    use omgui_settings::app::SessionHook::{Advisor, Rules};
    let mut test = TestApp::test("antigravity");
    let config = test.app.services.config.clone();
    config.edit(|config| config.interop.enabled = false).unwrap();
    let enabled = |hook| config.load().unwrap().interop.hook("antigravity", hook);
    let toggle = |hook, enabled| window(windows::Msg::InteropHook { harness: "antigravity".into(), hook, enabled });
    let answer = |hook, confirmed| window(windows::Msg::InteropHookAnswer { hook, confirmed });
    test.send(window(windows::Msg::OpenSettings(SettingsTab::Interop)));
    for (hook, other, title) in [(Rules, Advisor, "App rules"), (Advisor, Rules, "Advisor")] {
        test.send(toggle(hook, true));
        assert!(!enabled(hook));
        let question = format!("Turn on {title} for Antigravity?");
        assert!(render(&test.app).find(question.as_str()).is_ok());
        test.send(answer(other, true));
        assert!(!enabled(other) && !enabled(hook));
        test.send(answer(hook, false));
        test.send(answer(hook, true));
        assert!(!enabled(hook), "cancelled confirmation cannot be reused");
        test.send(toggle(hook, true));
        test.send(answer(hook, true));
        assert!(enabled(hook) && !enabled(other));
        test.send(toggle(hook, false));
        assert!(!enabled(hook));
    }
}

#[test]
fn antigravity_hooks_gate_outgoing_rules_and_advisor_notes_independently() {
    use omgui_settings::app::SessionHook::{Advisor, Rules};
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let mut test = TestApp::test("antigravity");
    test.send(window(windows::Msg::SetPredictions(false, false)));
    let rules = test.dir.path().join(".omp/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("style.md"), "Use four spaces.").unwrap();
    let config = test.app.services.config.clone();
    let set = |hook, enabled| config.edit(|config| config.set_session_hook("antigravity", hook, enabled)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let reviewed = Arc::clone(&calls);
    let model: omgui_contracts_base::Summarize = Arc::new(move |_, prompt| {
        assert!(!prompt.contains("Use four spaces."), "rules are off in the Advisor-only session");
        let review = reviewed.fetch_add(1, Relaxed);
        Box::pin(async move { Ok(String::from(if review == 0 { "Review the assertions." } else { "Check the follow-up." })) })
    });
    test.app.services.application.configure_session_services(test.app.services.home.clone(), Arc::new(move |_| (Arc::clone(&model), None)));

    test.session("Defaults");
    assert_eq!(test.harness.seen().prompts.last().unwrap(), "Defaults");
    assert_eq!(calls.load(Relaxed), 0);
    set(Rules, true);
    test.session("Rules only");
    assert!(test.harness.seen().prompts.last().unwrap().contains("Use four spaces."));
    assert_eq!(calls.load(Relaxed), 0);
    set(Rules, false);
    set(Advisor, true);
    test.session("First review");
    test.until("the advisor note is in the session", |app| app.sessions().active().is_some_and(|session| session.dom.iter().any(|node| node.text == "Review the assertions.")));
    test.prompt("Follow up");
    assert_eq!(test.harness.seen().prompts.last().unwrap(), "[Advisor note on your last turn]\nReview the assertions.\n\nFollow up");
    test.until("the second review is in the idle session", |app| app.sessions().active().is_some_and(|session| {
        !session.busy() && session.dom.iter().any(|node| node.text == "Check the follow-up.")
    }));
    test.send(window(windows::Msg::InteropHook { harness: "antigravity".into(), hook: Advisor, enabled: false }));
    test.prompt("No more review");
    assert_eq!(test.harness.seen().prompts.last().unwrap(), "No more review");
    test.pump_feeds();
    assert_eq!(calls.load(Relaxed), 2);
}

#[test]
fn failing_advisor_shows_one_notice_per_session_without_disabling_reviews() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let mut test = TestApp::test("antigravity");
    test.send(window(windows::Msg::SetPredictions(false, false)));
    test.app.services.config.edit(|config| config.set_session_hook("antigravity", omgui_settings::app::SessionHook::Advisor, true)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let model: omgui_contracts_base::Summarize = Arc::new(move |_, _| {
        count.fetch_add(1, Relaxed);
        Box::pin(async { omgui_util::error::fail(omgui_util::error::Errc::Io, "usage_limit_reached") })
    });
    test.app.services.application.configure_session_services(test.app.services.home.clone(), Arc::new(move |_| (Arc::clone(&model), None)));
    let mut events = test.app.services.application.subscribe();
    test.prompt("First");
    // Let the application produce the notice before the desktop polls its subscription.
    test.runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let omgui_app::AppEvent::Problem { .. } = events.recv().await.unwrap() { break; }
            }
        }).await.expect("the first advisor failure was published");
    });
    let expected = Some("The advisor failed: usage_limit_reached");
    test.until("the advisor reports its error", |app| app.shell.notice.as_deref() == expected);
    assert_eq!(test.app.shell.notice.as_deref(), expected);
    test.app.shell.notice = None;
    test.prompt("Again");
    test.until("the second failed review completed", |_| calls.load(Relaxed) == 2);
    // The ready model error is handled on the test runtime before the desktop polls its feed.
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, omgui_app::AppEvent::Problem { .. }), "another notice was published: {event:?}");
    }
    assert!(test.app.shell.notice.is_none());
    test.session("Separate session");
    test.until("the new session reports its own advisor error", |app| app.shell.notice.as_deref() == expected);
    assert_eq!(test.app.shell.notice.as_deref(), expected);
}
