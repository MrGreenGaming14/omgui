//! Full-app tests of the script runtime (`omgui_ui_profiles::script`).

use crate::app::Lifecycle as _;
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_session::harness::StateAccess as _;
use std::sync::Arc;

use iced::widget::text_editor::{Action, Edit, Motion};
use omgui_bus::SessionId;
use omgui_core::ElementKind;
use omgui_settings::app::{Button, Origin, Profile};

use omgui_ui_core::app::{App, Message};
use crate::app::tests::TestApp;
use omgui_ui_session::chat::{self, composer};
use omgui_ui_core::shell::windows::Overlay;
use omgui_ui_profiles::script;
use omgui_ui_session::sessions;

fn button(id: &str, steps: &[&str]) -> Button {
    Button {
        id: id.into(), label: id.into(), steps: steps.iter().map(|step| (*step).to_owned()).collect(),
        icon: None, tooltip: None, keys: None, icon_only: false, script: None, file: None,
    }
}

fn save_profile(app: &App, slug: &str, origin: Origin, buttons: Vec<Button>) {
    let profile = Profile { name: slug.into(), origin, buttons, ..Profile::default() };
    app.profiles().store.save(slug, &profile).expect("save test profile");
}

fn setup(origin: Origin, buttons: Vec<Button>) -> TestApp {
    let mut test = crate::app::tests::TestApp::test("fake");
    save_profile(&test.app, "default", origin, buttons);
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    test
}

fn notice(app: &App) -> &str { app.shell.notice.as_deref().unwrap_or_default() }

fn draft(app: &App) -> String { chat::draft_text(app, app.sessions().active.as_ref()) }

fn edit(app: &App, action: Action) -> Message {
    Message::from(chat::Msg::Composer(app.sessions().active.clone(), composer::Message::Edit(action)))
}

fn paste(app: &App, text: &str) -> Message { edit(app, Action::Edit(Edit::Paste(Arc::new(text.into())))) }

fn has_message(app: &App, id: &SessionId, text: &str) -> bool {
    let Some(session) = app.sessions().get(id.as_str()) else { return false };
    sessions::turns(&session.dom).any(|turn| {
        session.dom.children_of_kind(turn.id, ElementKind::Message).any(|node| node.text.as_str() == text)
    })
}

#[test]
fn prompt_without_a_session_waits_for_the_new_context() {
    let mut test = setup(Origin::Local, vec![button("send", &["prompt: hi", "insert: next draft"])]);
    assert!(test.app.sessions().active.is_none());

    test.command("button.send");

    let active = test.app.sessions().active.clone().expect("prompt starts a session");
    test.until("the new session receives the prompt", |app| has_message(app, &active, "hi"));
    assert_eq!(test.harness.seen().prompts, ["hi"]);
    assert_eq!(draft(&test.app), "next draft");
}

#[test]
fn session_new_sends_only_to_the_new_session() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let first = SessionId::from(test.session("first"));
    save_profile(&test.app, "default", Origin::Local, vec![button("send", &["session.new", "prompt: hi"])]);
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));

    test.command("button.send");

    let second = test.app.sessions().active.clone().expect("the second session is active");
    assert_ne!(first, second);
    test.until("only the new session receives the prompt", |app| has_message(app, &second, "hi"));
    assert!(!has_message(&test.app, &first, "hi"));
    assert_eq!(test.harness.seen().prompts, ["first", "hi"]);
}

#[test]
fn insert_appends_and_prompt_queues_without_replacing_the_draft() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let first = test.session("first");
    save_profile(&test.app, "default", Origin::Local, vec![
        button("append", &["insert: World"]),
        button("send", &["prompt: queued by script"]),
    ]);
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    test.prompt("ask");
    test.until("an approval is waiting", |app| app.sessions().active().and_then(|session| sessions::turn_status(&session.dom)) == Some("Waiting"));
    test.send(paste(&test.app, "Hello "));
    test.send(edit(&test.app, Action::Select(Motion::DocumentStart)));
    test.command("button.append");
    assert_eq!(draft(&test.app), "Hello World");
    test.send(Message::from(chat::Msg::Composer(test.app.sessions().active.clone(), composer::Message::Undo)));
    assert_eq!(draft(&test.app), "Hello ");

    test.command("button.send");
    assert_eq!(draft(&test.app), "Hello ");
    assert_eq!(test.harness.seen().prompts, ["first", "ask"]);
    test.command("session.new");
    test.send(Message::Shell(omgui_ui_core::shell::Msg::OpenRecent(first.clone())));
    assert_eq!(draft(&test.app), "Hello ");
    assert_eq!(test.harness.seen().prompts, ["first", "ask"]);

    let first = SessionId::from(first.as_str());
    let decision = test.app.sessions().active().unwrap().dom.iter()
        .find(|node| node.kind == ElementKind::Decision).expect("the waiting approval").id;
    let answer = omgui_contracts::harness::Answer {
        values: vec![omgui_core::answer::ALLOW_ONCE.into()],
        by: "user".into(),
        ..Default::default()
    };
    let task = omgui_ui_session::decisions::answer(&mut test.app, first.clone(), decision, answer);
    test.run(task);
    test.until("the queued prompt is sent in its original session", |app| has_message(app, &first, "queued by script"));
    assert_eq!(test.harness.seen().prompts, ["first", "ask", "queued by script"]);
    assert_eq!(draft(&test.app), "Hello ");
}

#[test]
fn failed_transitions_stop_before_the_next_action() {
    let mut test = setup(Origin::Local, vec![
        button("workspace", &["projects.open:missing-workspace", "insert: tail"]),
        button("profile", &["profile: missing-profile", "insert: tail"]),
        button("session", &["session.new", "insert: tail"]),
    ]);
    test.app.harness_mut().default = None;
    let cwd = test.app.shell.workspace.cwd.clone();

    for id in ["workspace", "profile", "session"] {
        test.app.shell.notice = None;
        test.command(&format!("button.{id}"));
        assert!(draft(&test.app).is_empty(), "{id} applied its tail after a failed transition");
        let message = notice(&test.app);
        assert!(message.contains(&format!("Button `{id}`")), "{id} failure notice: {message}");
        assert_eq!(test.app.shell.workspace.cwd, cwd);
        assert_eq!(test.app.profiles().slug, "default");
        assert!(test.app.sessions().active.is_none());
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
    test.send(Message::Shell(omgui_ui_core::shell::Msg::OpenRecent(first.clone())));
    let side_effect = test.app.shell.workspace.cwd.join("button-side-effect.txt");
    let shell = script::run(&mut test.app, "wait");
    assert!(script::is_shell_running(&test.app, "wait"));

    test.send(Message::Shell(omgui_ui_core::shell::Msg::OpenRecent(second)));
    assert!(!script::is_shell_running(&test.app, "wait"));
    assert_ne!(test.app.sessions().active.as_ref().unwrap().as_str(), first);
    test.send(Message::Shell(omgui_ui_core::shell::Msg::OpenRecent(first.clone())));
    assert_eq!(test.app.sessions().active.as_ref().unwrap().as_str(), first);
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
    assert_eq!(test.app.profiles().slug, "next");
    assert_eq!(draft(&test.app), "switched", "the initiating button is not invalidated by its commit");
    test.command("button.wait");
    assert_eq!(draft(&test.app), "switchedsame id", "same id in the new profile can run");
    test.run(shell);

    assert_eq!(draft(&test.app), "switchedsame id");
    assert_invalidated(&test.app, &side_effect);
}

#[test]
fn imported_run_once_waits_then_continues_across_shell_and_session_start() {
    let mut test = setup(Origin::Imported, vec![
        button("greet", &["insert: before", SHELL_WITH_SIDE_EFFECT, "prompt: hi", "insert: after"]),
    ]);
    let side_effect = test.app.shell.workspace.cwd.join("button-side-effect.txt");
    let run = request_confirmation(&mut test, "greet");
    assert!(!side_effect.exists());
    assert!(draft(&test.app).is_empty());
    assert!(test.app.sessions().active.is_none());

    confirm(&mut test, run, false);
    assert!(side_effect.exists());
    let active = test.app.sessions().active.clone().expect("the approved prompt started a session");
    test.until("the approved prompt was sent", |app| has_message(app, &active, "hi"));
    assert!(draft(&test.app).ends_with("after"));
    assert!(test.app.services.config.load().unwrap().approved_scripts.is_empty());
    assert_ne!(request_confirmation(&mut test, "greet"), run);
}

fn request_confirmation(test: &mut TestApp, id: &str) -> u64 {
    test.command(&format!("button.{id}"));
    match test.app.shell.windows.overlay {
        Some(Overlay::ConfirmScript { run }) => run,
        other => panic!("expected confirmation for {id}, got {other:?}: {}", notice(&test.app)),
    }
}

fn confirm(test: &mut TestApp, run: u64, trust: bool) {
    test.send(Message::from(script::Msg::Confirm { run, trust }));
}

#[test]
fn source_approval_persists_and_recollects_only_on_later_launches() {
    let generated = Button { script: Some("prompt(ctx.draft);".into()), ..button("generate", &[]) };
    let mut test = setup(Origin::Imported, vec![generated]);
    let active = SessionId::from(test.session("initial"));
    test.send(paste(&test.app, "first"));
    let run = request_confirmation(&mut test, "generate");
    assert_eq!(script::pending(&test.app, run).unwrap().1, [script::Action::Prompt("first".into())]);
    test.send(paste(&test.app, " and later"));
    assert_eq!(draft(&test.app), "first and later");
    confirm(&mut test, run, true);
    test.until("the shown prompt was sent unchanged", |app| {
        has_message(app, &active, "first") && app.sessions().active().is_some_and(|session| !session.busy())
    });
    let digest = test.app.profiles().programs["generate"].as_ref().unwrap().digest().to_owned();
    let store = omgui_settings::app::ConfigStore::in_dir(&test.app.services.dirs.data);
    assert_eq!(store.load().unwrap().approved_scripts, std::collections::BTreeSet::from([digest]));

    test.command("button.generate");
    assert!(test.app.shell.windows.overlay.is_none());
    test.until("the same source generated a different prompt", |app| has_message(app, &active, "first and later"));

    omgui_ui_profiles::profiles::edit_button(&mut test.app, Some("generate"), button("generate", &["prompt: changed"]), &[]).unwrap();
    let edited = request_confirmation(&mut test, "generate");
    assert_eq!(script::pending(&test.app, edited).unwrap().1, [script::Action::Prompt("changed".into())]);
}

#[test]
fn old_source_approval_does_not_transfer_across_file_mode_contents_or_button_id() {
    let src = "prompt(\"original\");";
    let mut test = setup(Origin::Imported, vec![Button { script: Some(src.into()), ..button("send", &[]) }]);
    let scripts = test.app.profiles().store.dir("default").join("scripts");
    std::fs::create_dir(&scripts).unwrap();
    let path = scripts.join("prompt.rhai");
    std::fs::write(&path, src).unwrap();
    let file = |id| Button { file: Some("prompt.rhai".into()), ..button(id, &[]) };
    let mut id = "send";
    for (new_id, edited, expected) in [("send", Some(file("send")), "original"), ("send", None, "changed text"), ("renamed", Some(file("renamed")), "changed text")] {
        let digest = test.app.profiles().programs[id].as_ref().unwrap().digest().to_owned();
        test.app.edit_config("script approval", |config| config.approved_scripts.insert(digest)).unwrap();
        if let Some(edited) = edited {
            omgui_ui_profiles::profiles::edit_button(&mut test.app, Some(id), edited, &[]).unwrap();
        } else {
            std::fs::write(&path, "prompt(\"changed text\");").unwrap();
            test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
        }
        id = new_id;
        let run = request_confirmation(&mut test, id);
        assert_eq!(script::pending(&test.app, run).unwrap().1, [script::Action::Prompt(expected.into())]);
        test.send(Message::Shell(omgui_ui_core::shell::Msg::Window(omgui_ui_core::shell::windows::Msg::CloseOverlay)));
        assert!(test.harness.seen().prompts.is_empty());
    }
}

#[test]
fn imported_prompt_cannot_hide_an_unapproved_slash_command() {
    let slash = Button { script: Some(r#"insert("denied"); prompt("  /new  ");"#.into()), ..button("slash", &[]) };
    let mut test = setup(Origin::Imported, vec![slash]);
    let active = test.session("initial");
    test.command("button.slash");
    assert!(notice(&test.app).contains("Command `session.new` is not allowed"));
    assert_eq!(test.app.sessions().active.as_ref().map(|id| id.as_str()), Some(active.as_str()));
    assert_eq!(test.harness.seen().prompts, ["initial"]);
    assert!(test.app.shell.windows.overlay.is_none());
    assert!(draft(&test.app).is_empty());
}

#[test]
fn unapproved_imports_allow_exact_safe_commands_but_deny_entire_unsafe_lists() {
    let mut buttons = vec![button("allowed", &["tab.diff", "open: diff", "insert: allowed"])];
    let denied = [
        ("session.new", "session.new"),
        ("tab.diff-extra", "tab.diff-extra"),
        ("open: terminal", "tab.terminal"),
        ("theme: dark", "theme.dark"),
        ("profile: next", "profile.next"),
    ];
    buttons.extend(denied.iter().enumerate().map(|(i, (step, _))| {
        button(&format!("denied-{i}"), &["insert: denied", "prompt: denied", step])
    }));
    let mut test = setup(Origin::Imported, buttons);
    test.command("button.allowed");
    assert!(test.app.shell.tiles.contains("diff"));
    assert_eq!(draft(&test.app), "allowed");

    for (i, (_, command)) in denied.into_iter().enumerate() {
        test.command(&format!("button.denied-{i}"));
        assert!(notice(&test.app).contains(&format!("Command `{command}` is not allowed")));
        assert!(test.app.shell.windows.overlay.is_none());
        assert_eq!(draft(&test.app), "allowed");
        assert!(test.app.sessions().active.is_none());
    }
}

#[test]
fn confirm_requires_the_current_overlay_and_cannot_replay_a_cancelled_run() {
    let mut test = setup(Origin::Imported, vec![
        button("one", &["prompt: first"]),
        button("two", &["prompt: second"]),
    ]);
    let first = request_confirmation(&mut test, "one");
    assert_eq!(request_confirmation(&mut test, "one"), first);
    assert_eq!(request_confirmation(&mut test, "two"), first);
    test.send(Message::Shell(omgui_ui_core::shell::Msg::Window(omgui_ui_core::shell::windows::Msg::CloseOverlay)));
    assert!(script::pending(&test.app, first).is_none());
    let second = request_confirmation(&mut test, "two");
    confirm(&mut test, first, true);
    assert_eq!(test.app.shell.windows.overlay, Some(Overlay::ConfirmScript { run: second }));

    test.app.shell.windows.overlay = None;
    confirm(&mut test, second, true);
    assert!(test.app.services.config.load().unwrap().approved_scripts.is_empty());
    assert!(test.app.sessions().active.is_none());
    assert!(test.harness.seen().prompts.is_empty());
}

#[test]
fn replacing_program_or_committing_context_discards_pending_actions() {
    let mut test = setup(Origin::Imported, vec![button("send", &["prompt: old"])]);
    let run = request_confirmation(&mut test, "send");
    script::program_replaced(&mut test.app, Some("other"));
    assert_eq!(test.app.shell.windows.overlay, Some(Overlay::ConfirmScript { run }));
    omgui_ui_profiles::profiles::edit_button(&mut test.app, Some("send"), button("send", &["prompt: changed"]), &[]).unwrap();
    assert!(test.app.shell.windows.overlay.is_none());
    confirm(&mut test, run, true);
    let changed = request_confirmation(&mut test, "send");
    assert_eq!(script::pending(&test.app, changed).unwrap().1, [script::Action::Prompt("changed".into())]);
    test.command("session.new");
    assert!(test.app.shell.windows.overlay.is_none());
    confirm(&mut test, changed, false);
    assert!(test.harness.seen().prompts.is_empty());
    assert!(test.app.services.config.load().unwrap().approved_scripts.is_empty());
}

#[test]
fn failure_to_save_approval_never_dispatches_any_pending_action() {
    let mut test = setup(Origin::Imported, vec![button("send", &["insert: denied", "prompt: denied"])]);
    let run = request_confirmation(&mut test, "send");
    std::fs::write(test.app.services.config.path(), "this is malformed TOML").unwrap();
    confirm(&mut test, run, true);
    assert!(notice(&test.app).contains("Can't save the script approval"));
    assert!(test.app.shell.windows.overlay.is_none());
    assert!(draft(&test.app).is_empty());
    assert!(test.app.sessions().active.is_none());
}

#[test]
fn revoking_source_approval_while_shell_runs_blocks_privileged_and_command_tails() {
    for (tail, error) in [
        ("prompt: denied", "requires script approval"),
        ("session.new", "is not allowed"),
        ("shell: echo denied", "requires script approval"),
    ] {
        let mut test = setup(Origin::Imported, vec![button("send", &["shell: echo start", tail, "insert: denied"])]);
        let digest = test.app.profiles().programs["send"].as_ref().unwrap().digest().to_owned();
        test.app.edit_config("script approval", |config| config.approved_scripts.insert(digest)).unwrap();
        let shell = test.app.update(Message::Run("button.send".into()));
        assert!(script::is_shell_running(&test.app, "send"));
        test.app.edit_config("script approval", |config| config.approved_scripts.clear()).unwrap();
        test.run(shell);
        assert!(notice(&test.app).contains(error), "{}", notice(&test.app));
        assert!(draft(&test.app).is_empty());
        assert!(test.app.sessions().active.is_none());
    }
}

#[test]
fn trusted_import_still_cannot_run_a_nested_button() {
    let nested = Button { script: Some(r#"insert("denied"); run("button." + "other");"#.into()), ..button("nested", &[]) };
    let mut test = setup(Origin::Imported, vec![nested, button("other", &["insert: nested"])]);
    let digest = test.app.profiles().programs["nested"].as_ref().unwrap().digest().to_owned();
    test.app.edit_config("script approval", |config| config.approved_scripts.insert(digest)).unwrap();
    test.command("button.nested");
    assert!(notice(&test.app).contains("nested button"));
    assert!(draft(&test.app).is_empty());
    assert!(test.app.shell.windows.overlay.is_none());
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

    let active = test.app.sessions().active.clone().expect("prompt starts a session");
    assert!(!script::is_shell_running(&test.app, "send"));
    test.until("the new session receives the prompt", |app| has_message(app, &active, "hi"));
    assert!(!script::is_shell_running(&test.app, "send"));
}

