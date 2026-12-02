use std::sync::Arc;

use iced::widget::text_editor::{Action, Edit, Motion};
use omgui_bus::SessionId;
use omgui_core::ElementKind;
use omgui_settings::app::{Button, Origin, Profile};

use crate::app::{App, Message};
use crate::app::tests::TestApp;
use crate::chat::{self, composer};
use crate::{script, sessions, shell};

fn button(id: &str, steps: &[&str]) -> Button {
    Button {
        id: id.into(), label: id.into(), steps: steps.iter().map(|step| (*step).to_owned()).collect(),
        icon: None, tooltip: None, keys: None, icon_only: false, script: None, file: None,
    }
}

fn save_profile(app: &App, slug: &str, origin: Origin, buttons: Vec<Button>) {
    let profile = Profile { name: slug.into(), origin, buttons, ..Profile::default() };
    app.profiles.store.save(slug, &profile).expect("save test profile");
}

fn setup(origin: Origin, buttons: Vec<Button>) -> TestApp {
    let mut test = App::test("fake");
    save_profile(&test.app, "default", origin, buttons);
    test.send(Message::Shell(shell::Msg::CheckProfile));
    test
}

fn notice(app: &App) -> &str { app.shell.notice.as_deref().unwrap_or_default() }

fn draft(app: &App) -> String { chat::draft_text(app, app.sessions.active.as_ref()) }

fn edit(app: &App, action: Action) -> Message {
    Message::Chat(chat::Msg::Composer(app.sessions.active.clone(), composer::Message::Edit(action)))
}

fn paste(app: &App, text: &str) -> Message { edit(app, Action::Edit(Edit::Paste(Arc::new(text.into())))) }

fn has_message(app: &App, id: &SessionId, text: &str) -> bool {
    let Some(session) = app.sessions.get(id.as_str()) else { return false };
    sessions::turns(&session.dom).any(|turn| {
        session.dom.children_of_kind(turn.id, ElementKind::Message).any(|node| node.text.as_str() == text)
    })
}

#[test]
fn prompt_without_a_session_waits_for_the_new_context() {
    let mut test = setup(Origin::Local, vec![button("send", &["prompt: hi", "insert: next draft"])]);
    assert!(test.app.sessions.active.is_none());

    test.command("button.send");

    let active = test.app.sessions.active.clone().expect("prompt starts a session");
    test.until("the new session receives the prompt", |app| has_message(app, &active, "hi"));
    assert_eq!(test.harness.seen().prompts, ["hi"]);
    assert_eq!(draft(&test.app), "next draft");
}

#[test]
fn session_new_sends_only_to_the_new_session() {
    let mut test = App::test("fake");
    let first = SessionId::from(test.session("first"));
    save_profile(&test.app, "default", Origin::Local, vec![button("send", &["session.new", "prompt: hi"])]);
    test.send(Message::Shell(shell::Msg::CheckProfile));

    test.command("button.send");

    let second = test.app.sessions.active.clone().expect("the second session is active");
    assert_ne!(first, second);
    test.until("only the new session receives the prompt", |app| has_message(app, &second, "hi"));
    assert!(!has_message(&test.app, &first, "hi"));
    assert_eq!(test.harness.seen().prompts, ["first", "hi"]);
}

#[test]
fn insert_appends_and_prompt_queues_without_replacing_the_draft() {
    let mut test = App::test("fake");
    let first = test.session("first");
    save_profile(&test.app, "default", Origin::Local, vec![
        button("append", &["insert: World"]),
        button("send", &["prompt: queued by script"]),
    ]);
    test.send(Message::Shell(shell::Msg::CheckProfile));
    test.prompt("ask");
    test.until("an approval is waiting", |app| app.sessions.active().and_then(|session| sessions::turn_status(&session.dom)) == Some("Waiting"));
    test.send(paste(&test.app, "Hello "));
    test.send(edit(&test.app, Action::Select(Motion::DocumentStart)));
    test.command("button.append");
    assert_eq!(draft(&test.app), "Hello World");
    test.send(Message::Chat(chat::Msg::Composer(test.app.sessions.active.clone(), composer::Message::Undo)));
    assert_eq!(draft(&test.app), "Hello ");

    test.command("button.send");
    assert_eq!(draft(&test.app), "Hello ");
    assert_eq!(test.harness.seen().prompts, ["first", "ask"]);
    test.command("session.new");
    test.send(Message::Shell(shell::Msg::OpenRecent(first)));
    assert_eq!(draft(&test.app), "queued by script\n\nHello ");
}

#[test]
fn failed_transitions_stop_before_the_next_action() {
    let mut test = setup(Origin::Local, vec![
        button("workspace", &["projects.open:missing-workspace", "insert: tail"]),
        button("profile", &["profile: missing-profile", "insert: tail"]),
        button("session", &["session.new", "insert: tail"]),
    ]);
    test.app.harness.default = None;
    let cwd = test.app.shell.workspace.cwd.clone();

    for id in ["workspace", "profile", "session"] {
        test.app.shell.notice = None;
        test.command(&format!("button.{id}"));
        assert!(draft(&test.app).is_empty(), "{id} applied its tail after a failed transition");
        let message = notice(&test.app);
        assert!(message.contains(&format!("Button `{id}`")), "{id} failure notice: {message}");
        assert_eq!(test.app.shell.workspace.cwd, cwd);
        assert_eq!(test.app.profiles.slug, "default");
        assert!(test.app.sessions.active.is_none());
    }
}

#[test]
fn failed_shell_reports_exit_and_stderr_without_applying_the_tail() {
    let exit = if cfg!(windows) { "exit /b 7" } else { "exit 7" };
    let step = format!("shell: echo script-error>&2 {} {exit}", if cfg!(windows) { "&" } else { ";" });
    let mut test = setup(Origin::Local, vec![button("failure", &[&step, "notify: tail ran"])]);

    test.command("button.failure");

    let message = notice(&test.app);
    assert!(message.contains("Button `failure`"), "{message}");
    assert!(message.contains("exited with 7"), "{message}");
    assert!(message.trim_end().ends_with("script-error"), "{message}");
}

#[test]
fn distinct_buttons_run_concurrently_but_a_duplicate_does_not_queue() {
    let mut test = setup(Origin::Local, vec![
        button("first", &["shell: echo first output", "insert: first"]),
        button("second", &["shell: echo second output", "insert: second"]),
    ]);

    let first = test.app.update(Message::Run("button.first".into()));
    let second = test.app.update(Message::Run("button.second".into()));
    test.command("button.first");
    assert!(notice(&test.app).contains("already running"));
    assert!(draft(&test.app).is_empty());
    test.run(second);
    assert_eq!(draft(&test.app), "second", "second completes while first is suspended");
    assert!(notice(&test.app).contains("second output"));
    test.run(first);
    assert_eq!(draft(&test.app), "secondfirst", "first completes once, with no duplicate queued");
}

// Holding the real shell task makes the transition happen before the shell's completion lands.
const SHELL_WITH_SIDE_EFFECT: &str = "shell: echo completed>button-side-effect.txt && echo stale-stdout";

fn assert_invalidated(app: &App, side_effect: &std::path::Path) {
    let contents = std::fs::read_to_string(side_effect).expect("the invalidated shell still ran");
    assert_eq!(contents.trim(), "completed");
    let message = notice(app);
    assert!(message.contains("Button `wait`") && message.contains("active context changed"), "expected a dropped-run notice, got {message:?}");
    assert!(!message.contains("stale-stdout"), "invalidated shell output was shown: {message}");
}

#[test]
fn a_session_round_trip_invalidates_the_shell_continuation() {
    let mut test = setup(Origin::Local, vec![button("wait", &[SHELL_WITH_SIDE_EFFECT, "insert: stale tail"])]);
    let first = test.session("first");
    let second = test.session("second");
    test.send(Message::Shell(shell::Msg::OpenRecent(first.clone())));
    let side_effect = test.app.shell.workspace.cwd.join("button-side-effect.txt");
    let shell = script::run(&mut test.app, "wait");

    test.send(Message::Shell(shell::Msg::OpenRecent(second)));
    assert_ne!(test.app.sessions.active.as_ref().unwrap().as_str(), first);
    test.send(Message::Shell(shell::Msg::OpenRecent(first.clone())));
    assert_eq!(test.app.sessions.active.as_ref().unwrap().as_str(), first);
    test.run(shell);

    assert!(draft(&test.app).is_empty());
    assert_invalidated(&test.app, &side_effect);
}

#[test]
fn a_button_profile_commit_invalidates_another_button_but_ids_are_profile_scoped() {
    let mut test = setup(Origin::Local, vec![
        button("wait", &[SHELL_WITH_SIDE_EFFECT, "insert: stale tail"]),
        button("switch", &["profile: next", "insert: switched"]),
    ]);
    save_profile(&test.app, "next", Origin::Local, vec![button("wait", &["insert: same id"])]);
    let side_effect = test.app.shell.workspace.cwd.join("button-side-effect.txt");
    let shell = test.app.update(Message::Run("button.wait".into()));

    test.command("button.switch");
    assert_eq!(test.app.profiles.slug, "next");
    assert_eq!(draft(&test.app), "switched", "the initiating button is not invalidated by its commit");
    test.command("button.wait");
    assert_eq!(draft(&test.app), "switchedsame id", "same id in the new profile can run");
    test.run(shell);

    assert_eq!(draft(&test.app), "switchedsame id");
    assert_invalidated(&test.app, &side_effect);
}

#[test]
fn imported_buttons_apply_no_actions_before_the_trust_gate_lands() {
    let mut test = setup(Origin::Imported, vec![button("untrusted", &["insert: untrusted draft", "prompt: untrusted prompt"])]);

    test.command("button.untrusted");

    assert!(notice(&test.app).contains("Imported button not yet trusted"));
    assert!(draft(&test.app).is_empty());
    assert!(test.app.sessions.active.is_none());
    assert!(test.harness.seen().prompts.is_empty());
}

#[test]
fn a_shell_is_reported_running_only_while_in_flight() {
    let mut test = setup(Origin::Local, vec![button("wait", &["shell: echo done", "insert: tail"])]);

    let shell = test.app.update(Message::Run("button.wait".into()));
    assert!(script::is_shell_running(&test.app, "wait"));

    test.run(shell);
    assert!(!script::is_shell_running(&test.app, "wait"));
    assert_eq!(draft(&test.app), "tail");
}

#[test]
fn a_run_waiting_for_a_session_is_not_reported_running() {
    let mut test = setup(Origin::Local, vec![button("send", &["prompt: hi", "shell: echo done"])]);

    test.command("button.send");

    let active = test.app.sessions.active.clone().expect("prompt starts a session");
    assert!(!script::is_shell_running(&test.app, "send"));
    test.until("the new session receives the prompt", |app| has_message(app, &active, "hi"));
    assert!(!script::is_shell_running(&test.app, "send"));
}

#[test]
fn an_invalidated_shell_is_not_reported_running() {
    let mut test = setup(Origin::Local, vec![button("wait", &[SHELL_WITH_SIDE_EFFECT, "insert: stale tail"])]);
    let first = test.session("first");
    let second = test.session("second");
    test.send(Message::Shell(shell::Msg::OpenRecent(first.clone())));
    let side_effect = test.app.shell.workspace.cwd.join("button-side-effect.txt");
    let shell = script::run(&mut test.app, "wait");
    assert!(script::is_shell_running(&test.app, "wait"));

    test.send(Message::Shell(shell::Msg::OpenRecent(second)));
    assert!(!script::is_shell_running(&test.app, "wait"));
    test.run(shell);

    assert!(draft(&test.app).is_empty());
    assert_invalidated(&test.app, &side_effect);
}
