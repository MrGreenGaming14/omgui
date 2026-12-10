use omgui_core::PatchSink;
use omgui_ui_session::sessions::StateAccess as _;
use omgui_settings::models::selector::{Catalog, ModelInfo, ModelRef, RoleAssignment};
use omgui_ui_core::app::Message;
use omgui_ui_settings::settings::models::{Msg, StateAccess as _, completions, refresh_models};
use crate::app::Lifecycle as _;

#[test]
fn rename_an_unopened_session_without_switching_chats() {
    use omgui_bus::SessionId;
    use omgui_core::attr;
    use omgui_ui_core::shell::{self, sidebar::{Msg, RenameTarget}};

    let mut test = crate::app::tests::TestApp::test("omp");
    let target = SessionId::from(test.session("The earlier chat"));
    let active = SessionId::from(test.session("The current chat"));
    let close = omgui_ui_session::sessions::close(&mut test.app, target.as_str(), false);
    test.run(close);

    let sidebar = |msg| Message::Shell(shell::Msg::Sidebar(msg));
    test.send(sidebar(Msg::StartRename(RenameTarget::Session(target.to_string()))));
    test.send(sidebar(Msg::RenameInput("  Earlier chat, renamed  ".into())));
    test.send(sidebar(Msg::SaveRename));

    let state = test.app.sessions();
    assert_eq!(state.active.as_ref(), Some(&active));
    assert!(state.get(target.as_str()).is_none());
    assert_eq!(state.stored.get(&target).unwrap().summary.title, "Earlier chat, renamed");
    assert_eq!(state.active().unwrap().summary().unwrap().title, "The current chat");
    let library = &test.app.services.library;
    assert!(library.live(target.as_str()).is_none());
    let dom = library.load(target.as_str()).unwrap();
    assert_eq!(dom.root().unwrap().str_attr(attr::TITLE), Some("Earlier chat, renamed"));
}

#[test]
fn sending_in_a_saved_chat_with_a_missing_folder_keeps_its_draft() {
    use omgui_ui_core::shell;
    use omgui_ui_session::sessions;

    let mut test = crate::app::tests::TestApp::test("fake");
    let folder = test.dir.path().join("removed-project");
    std::fs::create_dir(&folder).unwrap();
    let folder = folder.canonicalize().unwrap();
    test.send(Message::Shell(shell::Msg::FolderChosen(Some(folder.clone()))));
    let id = test.session("The saved chat");
    let close = sessions::close(&mut test.app, &id, false);
    test.run(close);
    std::fs::remove_dir(&folder).unwrap();
    test.send(Message::Shell(shell::Msg::FolderChosen(Some(test.dir.path().to_owned()))));
    test.send(Message::Shell(shell::Msg::OpenRecent(id.clone())));
    let saved = test.app.sessions().active().unwrap();
    assert_eq!(saved.cwd().as_ref(), Some(&folder));
    assert!(saved.harness.is_none());

    test.prompt("Keep this in the saved chat");

    let active = test.app.sessions().active.as_ref();
    assert_eq!(active.map(|id| id.as_str()), Some(id.as_str()));
    assert_eq!(test.app.services.library.ids().unwrap(), [id]);
    assert_eq!(test.harness.seen().configs.len(), 1);
    assert_eq!(omgui_ui_chat::chat::draft_text(&test.app, active), "Keep this in the saved chat");
    assert!(test.app.shell.notice.as_deref().is_some_and(|notice| {
        notice.contains("Can't resume") && notice.contains(folder.to_str().unwrap())
    }));
}

#[test]
fn project_rename_blocks_a_fork_from_a_different_workspace() {
    use omgui_ui_core::shell::sidebar::{Rename, RenameTarget};

    let mut test = crate::app::tests::TestApp::test("omp");
    test.app.shell.workspace.project = Some("source".into());
    let source = test.session("A chat in the project being renamed");
    test.app.shell.workspace.project = Some("other".into());
    test.app.shell.sidebar.rename = Some(Rename { target: RenameTarget::Project("source".into()), name: "after".into(), saving: true });
    test.command("sessions.fork");

    assert_eq!(test.app.services.library.ids().unwrap(), [source]);
    assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.contains("Wait for the project rename to finish")));
    assert!(test.app.sessions().starting.is_none());
}

#[test]
fn files_lists_a_directory_created_during_a_completed_turn() {
    use omgui_ui_core::shell;
    use omgui_ui_panels::panels::files;
    use omgui_ui_session::sessions;

    let mut test = crate::app::tests::TestApp::test("omp");
    let project = test.dir.path().join("project");
    std::fs::create_dir(&project).unwrap();
    test.send(Message::Shell(shell::Msg::FolderChosen(Some(project.clone()))));
    let session = test.session("First turn");
    test.prompt("Second turn");
    test.command("session.new");
    assert!(!test.app.sessions().is_active(&session));
    std::fs::create_dir(project.join("created-by-turn")).unwrap();
    test.until("the background turn settles", |app| app.sessions().get(&session).is_some_and(|s| sessions::turns(&s.dom).count() == 2 && !s.busy()));
    assert!(files::paths(&test.app).iter().any(|path| path == "created-by-turn"));
}

#[test]
fn new_access_retires_the_omp_binding_after_confirmed_or_rejected_rewinds() {
    use omgui_contracts_harness::{Prompt, RewindBinding, RewindReceipt};
    use omgui_session::rewind as journal;

    use omgui_ui_session::harness::set_access;
    use omgui_app::session_rewind::RewindFinished;
    use omgui_ui_session::sessions::{Msg, turns};

    for confirmed in [true, false] {
        let mut test = crate::app::tests::TestApp::test("omp");
        let caps = omgui_contracts_harness::Capabilities::builder().features(&[omgui_contracts_harness::Feature::SubagentMessages]).build();
        test.app.services.harnesses.add_adapter(std::sync::Arc::new(test.harness.clone().capabilities(caps)), "OMP", true, None, None);
        let access = set_access(&mut test.app, "yolo".into());
        test.run(access);
        let id = omgui_bus::SessionId::from(test.session("an earlier prompt"));
        let child = omgui_bus::SessionId::from(format!("subagent:{id}:worker"));
        let open = omgui_ui_panels::panels::subagents::open_child(&mut test.app, "worker".into());
        test.run(open);
        assert!(omgui_ui_session::sessions::can_send(&test.app, Some(&child)).is_ok());
        let live = test.app.services.library.live(id.as_str()).unwrap();
        let dom = live.writer.with_dom(omgui_core::Dom::clone);
        let turn = turns(&dom).next().unwrap().id;
        let target = omgui_ui_session::sessions::branch::target_user(&dom, turn).unwrap().id;
        let operation = journal::begin(&live, dom.seq(), target, "an earlier prompt").unwrap();
        let session = test.app.sessions_mut().get_mut(id.as_str()).unwrap();
        let old = session.harness.as_ref().unwrap().clone();
        session.rewinding = true;

        let access = set_access(&mut test.app, "always-ask".into());
        test.run(access);
        assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.contains("pending")));
        let early_callback = omgui_ui_session::sessions::maybe_restart(&mut test.app, &id);
        test.run(early_callback);
        let session = test.app.sessions().get(id.as_str()).unwrap();
        assert!(session.restart_for_access);
        assert!(std::sync::Arc::ptr_eq(session.harness.as_ref().unwrap(), &old));

        assert!(omgui_ui_session::sessions::can_send(&test.app, Some(&child)).is_err());
        let send = omgui_ui_session::sessions::send(&mut test.app, child.clone(), Prompt { text: "blocked".into(), ..Prompt::default() });
        test.run(send);
        assert!(test.harness.seen().child_messages.is_empty());

        let result = if confirmed {
            let receipt = RewindReceipt {
                binding: RewindBinding { session_id: id.to_string(), operation_id: operation.to_string(), target },
                editor_text: "an earlier prompt".into(),
                root_attrs: Vec::new(),
            };
            journal::confirm(&live, operation, &receipt).unwrap();
            RewindFinished::Recover { retire: false, reason: None }
        } else {
            journal::reject(&live, operation).unwrap();
            RewindFinished::Rejected { reason: "declined".into(), checkpoint: None }
        };
        if !confirmed {
            let deactivate = omgui_ui_session::sessions::activate(&mut test.app, None);
            test.run(deactivate);
        }
        test.send(omgui_ui_core::app::Message::from(Msg::Rewound { session: id.clone(), writer: live.writer.clone(), result: Ok(result) }));
        let session = test.app.sessions().get(id.as_str()).unwrap();
        assert_eq!(session.rewind_block(), None, "confirmed={confirmed}, journal={:?}", journal::recover(&live));
        assert!(!session.busy(), "confirmed={confirmed}");
        assert!(!session.restart_for_access, "confirmed={confirmed}");
        assert!(session.harness.is_none(), "confirmed={confirmed}");

        let send = omgui_ui_session::sessions::send(&mut test.app, id, Prompt { text: "the next prompt".into(), ..Prompt::default() });
        test.run(send);
        let seen = test.harness.seen();
        assert_eq!(seen.configs.len(), 2);
        assert_eq!(seen.configs[0].approval_mode.as_deref(), Some("yolo"));
        assert_eq!(seen.configs[1].approval_mode.as_deref(), Some("always-ask"));
        assert_eq!(seen.prompts, ["an earlier prompt", "the next prompt"]);
        assert!(omgui_ui_session::sessions::can_send(&test.app, Some(&child)).is_ok());
        let send = omgui_ui_session::sessions::send(&mut test.app, child, Prompt { text: "new binding".into(), ..Prompt::default() });
        test.run(send);
        assert_eq!(test.harness.seen().child_messages, [("worker".into(), "new binding".into())]);
    }
}

#[test]
fn new_access_applies_to_the_prompt_waiting_for_an_earlier_launch() {
    use omgui_contracts_harness::Prompt;

    use omgui_ui_session::harness::set_access;

    let mut test = crate::app::tests::TestApp::test("omp");
    let access = set_access(&mut test.app, "yolo".into());
    test.run(access);
    let launch = omgui_ui_session::sessions::start(&mut test.app, Some(Prompt { text: "first prompt".into(), ..Prompt::default() }));
    let access = set_access(&mut test.app, "always-ask".into());
    test.run(access);
    test.run(launch);

    let seen = test.harness.seen();
    assert_eq!(seen.configs.len(), 2);
    assert_eq!(seen.configs[0].approval_mode.as_deref(), Some("yolo"));
    assert_eq!(seen.configs[1].approval_mode.as_deref(), Some("always-ask"));
    assert_eq!(seen.prompts, ["first prompt"]);
}

#[test]
fn bare_model_opens_the_model_picker() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let _ = test.session("start");
    test.prompt("/model");
    assert_eq!(test.app.shell.screen.as_deref(), Some("models"));
}

#[test]
fn a_goal_event_is_authoritative_over_an_empty_inspection() {
    use omgui_core::schema::native_attr;
    use omgui_core::Draft;
    use omgui_ui_core::app::Message;
    use omgui_ui_session::sessions::{self, goal};

    let mut test = crate::app::tests::TestApp::test("omp");
    let id = test.session("start");
    let writer = test.app.sessions().get(&id).unwrap().writer.clone().unwrap();
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    for (name, value) in [
        (native_attr::OMP_GOAL_OBJECTIVE, "ship the release"),
        (native_attr::OMP_GOAL_STATUS, "active"),
        (native_attr::OMP_GOAL_TOKENS, "1200"),
        (native_attr::OMP_GOAL_BUDGET, "5000"),
    ] {
        writer.commit(Draft::set(root, name, value)).unwrap();
    }
    test.until("the goal chip", |app| goal::chip(app).is_some());

    test.app.shell.notice = None;
    let announce = sessions::Msg::GoalLoaded { session: omgui_bus::SessionId::from(id.as_str()), announce: true, result: Ok(None) };
    test.send(Message::from(announce));
    assert_eq!(test.app.shell.notice, None, "a newer goal event must not be contradicted");
    assert!(goal::chip(&test.app).is_some());
}

#[test]
fn goal_inspection_fills_a_goal_no_event_projected() {
    use omgui_contracts_harness::GoalInfo;
    use omgui_ui_core::app::Message;
    use omgui_ui_session::sessions::{self, goal};

    let mut test = crate::app::tests::TestApp::test("omp");
    let id = test.session("start");
    assert!(goal::chip(&test.app).is_none());
    test.app.shell.notice = None;
    let goal = GoalInfo { objective: "ship the release".into(), status: "active".into(), tokens_used: 3, token_budget: Some(9) };
    let announce = sessions::Msg::GoalLoaded { session: omgui_bus::SessionId::from(id.as_str()), announce: true, result: Ok(Some(goal)) };
    test.send(Message::from(announce));
    test.until("the inspected goal chip", |app| goal::chip(app).is_some());
    assert_eq!(test.app.shell.notice, None);
}

#[test]
fn an_empty_goal_inspection_only_speaks_for_the_live_session() {
    use omgui_ui_core::app::Message;
    use omgui_ui_session::sessions;

    let mut test = crate::app::tests::TestApp::test("omp");
    let first = test.session("start");
    test.send(Message::from(sessions::Msg::GoalLoaded { session: omgui_bus::SessionId::from(first.as_str()), announce: true, result: Ok(None) }));
    assert_eq!(test.app.shell.notice.as_deref(), Some("No active goal"));

    let _ = test.session("next");
    test.app.shell.notice = None;
    test.send(Message::from(sessions::Msg::GoalLoaded { session: omgui_bus::SessionId::from(first.as_str()), announce: true, result: Ok(None) }));
    assert_eq!(test.app.shell.notice, None, "a background session's reply is ignored");
}

#[test]
fn a_slash_command_is_forwarded_without_the_turn_wrappers() {
    use omgui_core::{Draft, ElementKind, attr};

    let mut test = crate::app::tests::TestApp::test("omp");
    // This test needs both omp's advertised commands and OMGUI's fallback turn hooks.
    let caps = omgui_contracts_harness::Capabilities::builder().host_tools().mcp_servers().build();
    let adapter = std::sync::Arc::new(test.harness.clone().capabilities(caps));
    let missing = test.app.services.dirs.data.join("no-omp");
    test.app.services.harnesses.add_adapter(adapter, "omp", true, None, Some(missing));
    let id = test.session("start");
    let rules = test.app.services.home.join(".omp/agent/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("tone.md"), "Answer briefly.").unwrap();
    test.prompt("hello");
    let prompts = test.harness.seen().prompts;
    assert!(prompts.last().unwrap().contains("Answer briefly."), "{prompts:?}");

    let session = test.app.sessions().get(&id).unwrap();
    let writer = session.writer.clone().unwrap();
    let root = session.dom.root().unwrap().id;
    let commands = r#"{"commands":[{"name":"frobnicate","description":"Does a thing"}]}"#;
    writer.commit(Draft::insert(root, ElementKind::Ext, [(attr::HARNESS, "omp"), (attr::TYPE, "available_commands_update")], commands)).unwrap();
    test.until("the advertised command", |app| app.sessions().get(&id).is_some_and(|s| omgui_ui_session::sessions::native_command(&s.dom, "/frobnicate")));
    std::fs::write(rules.join("tone.md"), "Answer briefly, please.").unwrap();
    test.prompt("/frobnicate a b");
    assert_eq!(test.harness.seen().prompts.last().map(String::as_str), Some("/frobnicate a b"));

    test.prompt("/tmp a b");
    let prompts = test.harness.seen().prompts;
    assert_ne!(prompts.last().map(String::as_str), Some("/tmp a b"), "an unadvertised slash token goes through the wrappers: {prompts:?}");
}

#[test]
fn an_advertised_compact_command_is_forwarded_to_omp() {
    use omgui_core::{Draft, ElementKind, attr};

    let mut test = crate::app::tests::TestApp::test("omp");
    let id = test.session("start");
    let session = test.app.sessions().get(&id).unwrap();
    let writer = session.writer.clone().unwrap();
    let root = session.dom.root().unwrap().id;
    let commands = r#"{"commands":[{"name":"compact","subcommands":[{"name":"handoff"}]}]}"#;
    writer.commit(Draft::insert(root, ElementKind::Ext, [(attr::HARNESS, "omp"), (attr::TYPE, "available_commands_update")], commands)).unwrap();
    test.until("the advertised compact command", |app| app.sessions().get(&id).is_some_and(|s| omgui_ui_session::sessions::native_command(&s.dom, "/compact")));
    test.prompt("/compact handoff keep the API");
    assert_eq!(test.harness.seen().prompts.last().map(String::as_str), Some("/compact handoff keep the API"), "the native subcommand wins over the app's compaction");
}

#[test]
fn slash_export_prefers_the_native_command_only_when_it_is_advertised() {
    use omgui_core::{Draft, ElementKind, attr};

    let mut test = crate::app::tests::TestApp::test("omp");
    let id = test.session("start");
    let before = test.harness.seen().prompts.len();
    test.prompt("/export");
    assert_eq!(test.harness.seen().prompts.len(), before, "an unadvertised /export stays on the app's export");

    let session = test.app.sessions().get(&id).unwrap();
    let writer = session.writer.clone().unwrap();
    let root = session.dom.root().unwrap().id;
    let commands = r#"{"commands":[{"name":"export","description":"Export the transcript"}]}"#;
    writer.commit(Draft::insert(root, ElementKind::Ext, [(attr::HARNESS, "omp"), (attr::TYPE, "available_commands_update")], commands)).unwrap();
    test.until("the advertised command", |app| app.sessions().get(&id).is_some_and(|session| omgui_ui_session::sessions::harness_commands(&session.dom).iter().any(|(name, _)| name == "export")));
    test.prompt("/export");
    assert_eq!(test.harness.seen().prompts.last().map(String::as_str), Some("/export"));
}

#[test]
fn slash_command_ids_are_unique() {
    use omgui_ui_core::commands;
    let test = crate::app::tests::TestApp::test("omp");
    let mut seen = std::collections::HashSet::new();
    for command in commands::all(commands::table(&test.app)) {
        assert!(seen.insert(command.id), "duplicate command id {}", command.id);
    }
}

#[test]
fn goal_is_not_offered_on_a_session_without_session_extras() {
    use omgui_ui_core::commands;
    let mut test = crate::app::tests::TestApp::test("fake");
    let _ = test.session("start");
    let names: Vec<_> = commands::slash_rows(&test.app).map(|(_, name, _)| name).collect();
    assert!(!names.contains(&"goal"), "{names:?}");
    assert!(names.contains(&"compact"), "the slash list still serves the session: {names:?}");
}

#[test]
fn model_completions_offer_the_known_models_and_thinking_levels() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let role = |id: &str| RoleAssignment { role: "default".into(), model: ModelRef::new("anthropic", id) };
    let info = |id: &str| ModelInfo { model: ModelRef::new("anthropic", id), name: id.into(), provider_name: String::new() };
    let catalog = Catalog { models: vec![info("sonnet"), info("opus")], roles: vec![role("sonnet")] };
    let request = test.app.models().catalog_request();
    drop(test.app.update(Message::from(Msg::Catalog(request, Ok(catalog)))));
    let options = completions(&test.app);
    for expected in ["anthropic/sonnet", "anthropic/sonnet:high", "anthropic/opus", "@default", "@default:off"] {
        assert!(options.iter().any(|each| each == expected), "{expected} missing from {options:?}");
    }
    assert_eq!(options.iter().filter(|each| *each == "anthropic/sonnet").count(), 1);
}

#[test]
fn the_model_slash_switches_the_model_before_applying_its_thinking_level() {
    let mut test = crate::app::tests::TestApp::model_test();
    let _ = test.session("start");
    test.prompt("/model anthropic/opus:low");
    assert_eq!(test.harness.seen().calls, ["model:anthropic/opus", "effort:low"]);

    test.prompt("/model anthropic/unknown:high");
    assert_eq!(test.harness.seen().calls, ["model:anthropic/opus", "effort:low"], "a failed switch never applies the level");
}

#[test]
fn a_thinking_level_the_destination_model_does_not_support_is_rejected_before_switching() {
    let mut test = crate::app::tests::TestApp::model_test();
    let _ = test.session("start");
    let refresh = refresh_models(&mut test.app);
    test.run(refresh);
    test.prompt("/model anthropic/sonnet:high");
    assert_eq!(test.harness.seen().calls, ["model:anthropic/sonnet", "effort:high"]);
    test.prompt("/model anthropic/opus:high");
    assert_eq!(test.harness.seen().calls, ["model:anthropic/sonnet", "effort:high"]);
    assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.contains("doesn't support the high thinking level")));
}
