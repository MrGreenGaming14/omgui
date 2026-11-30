//! Routing tables (keymap chord → command, command id → owner, `/` name → area, sidebar → window)
//! and the app's session lifecycle on a scripted harness.

use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};

use super::keys::{APP_COMMANDS, keymap};
use super::lifecycle::turn_status;
use super::windows::ConfigsTab;
use super::*;
use crate::area::{find_command, find_slash};
use crate::areas::sessions;
use crate::shell::palette::Platform;
use crate::testing::{TestApp, key_event};

#[test]
fn keymap_chords_run_app_commands() {
    let keymap = keymap(Platform::Other);
    let char = |c: &str, m| key_event(Key::Character(c.into()), m);
    let named = |n, m| key_event(Key::Named(n), m);
    let table = [
        (char("k", Modifiers::CTRL), "palette.toggle"),
        (char("b", Modifiers::CTRL), "panel.toggle"),
        (char("a", Modifiers::ALT), "panel.agents"),
        (char("n", Modifiers::CTRL), "session.new"),
        (char("l", Modifiers::CTRL), "composer.focus"),
        (char("/", Modifiers::CTRL), "keymap.show"),
        (char("f", Modifiers::CTRL | Modifiers::SHIFT), "sidebar.search"),
        (char("3", Modifiers::CTRL), "session.goto.3"),
        (char("2", Modifiers::CTRL | Modifiers::ALT), "panel.tab.2"),
        (named(Named::Tab, Modifiers::CTRL), "session.next"),
        (named(Named::PageDown, Modifiers::CTRL), "project.tab.next"),
        (named(Named::Escape, Modifiers::empty()), "session.interrupt"),
    ];
    for (event, id) in table {
        assert_eq!(keymap.resolve(&event).map(palette::CommandId::as_str), Some(id));
        assert!(find_command(APP_COMMANDS, id).is_some(), "{id} has no command");
    }
}

#[test]
fn commands_and_slash_names_route_to_their_owner() {
    let mut test = TestApp::new();
    for id in ["panel.toggle", "tab.files", "harness.recheck", "sandbox.settings", "surfaces.browser", "models.settings"] {
        test.app.ctx.clear_notice();
        test.command(id);
        assert!(!test.notice().starts_with("Unknown command"), "{id}: {}", test.notice());
    }
    test.command("nobody.here");
    assert_eq!(test.notice(), "Unknown command nobody.here");
    let slash = [("/new", Some("session.new")), ("/model a/b", None), ("/nope", None)];
    for (text, app) in slash {
        assert_eq!(find_slash(APP_COMMANDS, text).map(|(spec, _)| spec.id), app, "{text}");
    }
    let names: Vec<&str> = test.app.ctx.slash.iter().map(|command| command.name.as_str()).collect();
    assert_eq!(names, ["new", "model", "role", "compact", "fork", "plan", "normal", "export", "export-xml", "import"]);
}

#[test]
fn shell_events_open_windows_and_usage_spends_a_reset() {
    let mut test = TestApp::new();
    let cases = [
        (Message::Window(WindowMessage::OpenSettings(SettingsTab::General)), Some(Overlay::Settings(SettingsTab::General))),
        (Message::Window(WindowMessage::OpenConfigs(ConfigsTab::Models)), Some(Overlay::Configs(ConfigsTab::Models))),
        (Message::Shell(shell::Message::Sidebar(sidebar::Message::OpenPeers)), Some(Overlay::Settings(SettingsTab::Peers))),
        (Message::Window(WindowMessage::OpenUsage), Some(Overlay::Usage)),
    ];
    for (message, overlay) in cases {
        test.send(message);
        assert_eq!(test.app.windows.overlay, overlay);
    }
    test.send(Message::Shell(shell::Message::Sidebar(sidebar::Message::Delete("peer:node/session".into()))));
    assert!(test.notice().starts_with("A peer's session is deleted on its own node"));
    if cfg!(unix) {
        test.send(Message::Usage(usage::Message::Toggle("anthropic".into())));
        test.click("Use a reset");
        assert_eq!(std::fs::read_to_string(test.dir.path().join("omp-usage.spent")).unwrap_or_default(), "anthropic/c1\n");
    }
    test.key(Key::Named(Named::Escape), Modifiers::empty());
    assert_eq!(test.app.windows.overlay, None, "Esc closes the window");
}

#[test]
fn sessions_keep_their_drafts_interrupt_and_survive_a_restart() {
    let mut test = TestApp::new();
    let first = test.session("hello");
    assert_eq!(test.harness.seen().prompts, ["hello"]);
    let config = test.harness.seen().configs.remove(0);
    assert!(config.host_tools.iter().any(|tool| tool.name == loa_projects::PROJECT_SEARCH), "areas contribute host tools");
    test.prompt("ask");
    test.until("the approval waits", |app| turn_status(app.ctx.runtime.sessions().active().unwrap().dom()) == Some("Waiting"));
    test.prompt("queued");
    test.type_text("typed");

    test.command("session.new");
    test.until("the new session is active", |app| app.ctx.runtime.sessions().active_id().is_some_and(|id| id.as_str() != first));
    let second = test.active().unwrap().to_owned();
    assert_eq!(test.app.ctx.composer.text(), String::new(), "a new session starts empty");
    test.type_text("second");
    test.send(Message::OpenRecent(first.clone()));
    assert_eq!(test.app.ctx.composer.text(), "queued\n\ntyped", "the queue went back into the first session's own draft");
    // Esc dismisses the focused card first, then interrupts the turn.
    test.key(Key::Named(Named::Escape), Modifiers::empty());
    test.key(Key::Named(Named::Escape), Modifiers::empty());
    assert_eq!(test.harness.seen().interrupts, 1, "Esc interrupts the harness");
    test.send(Message::OpenRecent(second.clone()));
    assert_eq!(test.app.ctx.composer.text(), "second");
    test.send(Message::area(sessions::Message::Delete(second.clone())));
    assert!(!test.app.sessions.drafts.contains_key(&Some(SessionId::from(second.as_str()))), "a deleted session's draft is dropped");

    let test = test.reopen();
    let recents: Vec<_> = test.app.ctx.shell.sidebar().recents().iter().map(|summary| summary.id.clone()).collect();
    assert!(recents.contains(&first), "Recents reload the session: {recents:?} {}", test.notice());
    assert!(!test.app.ctx.shell.sidebar().is_running(&first), "disk recents are never marked running");
}

