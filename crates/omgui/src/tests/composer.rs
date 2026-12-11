use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use iced::widget::text_editor::{Action, Edit};
use omgui_bus::SessionId;
use omgui_contracts_harness::{Answer, QueueKind};
use omgui_session::rewind::DraftAttachments;

use crate::app::Lifecycle as _;
use omgui_ui_core::app::{App, Message as AppMessage};
use omgui_ui_chat::chat::Key;
use omgui_ui_chat::chat::composer::*;
use omgui_ui_session::sessions::{self, StateAccess as _};
use omgui_ui_session::harness;

#[test]
fn detached_jobs_leave_the_parent_indicator_and_quit_count() {
    use omgui_core::{Draft, ElementKind, PatchSink, attr};
    let mut test = crate::app::tests::TestApp::test("omp");
    let parent = SessionId::from(test.session("Parent"));
    let writer = test.app.sessions().get(parent.as_str()).unwrap().writer.clone().unwrap();
    let turn = writer.with_dom(|dom| sessions::turns(dom).last().unwrap().id);
    let baseline = indicator(&test.app, Some(&parent));
    let job = writer.commit(Draft::insert(turn, ElementKind::Job, [(attr::ID, "worker"), (attr::TITLE, "Worker"),
        (attr::KIND, "subagent"), (attr::STATUS, "running"), (attr::DELEGATED_ACCESS, "read-only")], "")).unwrap().node;
    test.app.sessions_mut().get_mut(parent.as_str()).unwrap().dom = writer.with_dom(Clone::clone);
    assert_eq!(indicator(&test.app, Some(&parent)).as_deref(), Some("Worker working…"));
    #[cfg(windows)]
    assert_eq!(omgui_ui_shell::shell::tray::active_work(&test.app).1, 1);
    writer.commit(Draft::set(job, attr::DELEGATION_DETACHED, true)).unwrap();
    test.app.sessions_mut().get_mut(parent.as_str()).unwrap().dom = writer.with_dom(Clone::clone);
    assert_eq!(indicator(&test.app, Some(&parent)), baseline);
    #[cfg(windows)]
    assert_eq!(omgui_ui_shell::shell::tray::active_work(&test.app).1, 0);
}

fn open_upload(app: &mut App, key: &Key) -> u64 {
    drop(app.update(omgui_ui_core::shell::picker::picked(own(key, Message::UploadFile))));
    composer(app, key).unwrap().file_picker.unwrap()
}

#[test]
fn upload_selection_follows_the_original_draft_across_tabs() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let first = Some(SessionId::from(test.session("first")));
    let second = Some(SessionId::from(test.session("second")));
    test.send(AppMessage::Shell(omgui_ui_core::shell::Msg::OpenRecent(first.as_ref().unwrap().to_string())));
    let ticket = open_upload(&mut test.app, &first);
    test.send(own(&first, Message::Edit(Action::Edit(Edit::Insert('x')))));
    test.send(AppMessage::Shell(omgui_ui_core::shell::Msg::OpenRecent(second.as_ref().unwrap().to_string())));
    test.send(omgui_ui_core::shell::picker::toggle_message(ATTACH_PICKER));
    test.send(own(&first, Message::FileChosen(ticket, Ok(Some("my notes.txt".into())))));
    let state = composer(&mut test.app, &first).unwrap();
    assert_eq!(state.draft(), "x");
    assert_eq!(state.files, [PathBuf::from("my notes.txt")]);
    assert_eq!(state.draft_attachments(&state.draft()).files, ["my notes.txt"]);
    assert!(composer(&mut test.app, &second).unwrap().draft().is_empty());
    assert_eq!(test.app.shell.picker, Some(ATTACH_PICKER));
}

#[test]
fn upload_selection_refocuses_the_active_draft() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let key = Some(SessionId::from(test.session("first")));
    let ticket = open_upload(&mut test.app, &key);
    let task = test.app.update(own(&key, Message::FileChosen(ticket, Ok(Some("my notes.txt".into())))));
    assert_eq!(task.units(), 1);
}

#[test]
fn upload_completion_leaves_a_new_picker_open_in_the_same_tab() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let key = Some(SessionId::from(test.session("first")));
    for picker in ["project", ATTACH_PICKER] {
        let ticket = open_upload(&mut test.app, &key);
        test.send(omgui_ui_core::shell::picker::toggle_message(picker));
        let task = test.app.update(own(&key, Message::FileChosen(ticket, Ok(Some("notes.txt".into())))));
        assert_eq!(task.units(), 0);
        assert_eq!(test.app.shell.picker, Some(picker));
    }
    let state = composer(&mut test.app, &key).unwrap();
    assert!(state.draft().is_empty());
    assert_eq!(state.files, [PathBuf::from("notes.txt")]);
}

#[test]
fn cancelling_an_upload_preserves_the_prediction_and_the_active_picker() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let first = Some(SessionId::from(test.session("first")));
    let state = composer(&mut test.app, &first).unwrap();
    state.set_text("draft");
    assert!(state.show_ghost(state.ghost_gen, "draft", " prediction".into()));
    let generation = state.ghost_gen;
    let ticket = open_upload(&mut test.app, &first);
    let second = Some(SessionId::from(test.session("second")));
    test.send(omgui_ui_core::shell::picker::toggle_message(ATTACH_PICKER));
    test.send(own(&first, Message::FileChosen(ticket, Ok(None))));
    let state = composer(&mut test.app, &first).unwrap();
    assert!(state.file_picker.is_none());
    assert_eq!(state.ghost_gen, generation);
    assert_eq!(state.content.text(), "draft prediction");
    assert_eq!(state.draft(), "draft");
    assert!(composer(&mut test.app, &second).unwrap().draft().is_empty());
    assert_eq!(test.app.shell.picker, Some(ATTACH_PICKER));
}

#[test]
fn sending_a_center_or_session_draft_invalidates_its_picker() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let center = open_upload(&mut test.app, &None);
    let key = Some(SessionId::from(test.session("center prompt")));
    test.send(own(&None, Message::FileChosen(center, Ok(Some("old.png".into())))));
    assert!(composer(&mut test.app, &None).unwrap().draft().is_empty());
    let session = open_upload(&mut test.app, &key);
    test.prompt("session prompt");
    test.send(own(&key, Message::Edit(Action::Edit(Edit::Insert('x')))));
    test.send(own(&key, Message::FileChosen(session, Ok(Some("old.png".into())))));
    let state = composer(&mut test.app, &key).unwrap();
    assert_eq!(state.draft(), "x");
    assert!(state.images.is_empty());
}

#[test]
fn a_replacement_picker_accepts_only_its_own_image() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let key = Some(SessionId::from(test.session("first")));
    let stale = open_upload(&mut test.app, &key);
    let image = PathBuf::from("current.png");
    let current = open_upload(&mut test.app, &key);
    test.send(own(&key, Message::FileChosen(stale, Ok(None))));
    test.send(own(&key, Message::FileChosen(current, Ok(Some(image.clone())))));
    let state = composer(&mut test.app, &key).unwrap();
    assert_eq!(state.draft_attachments(&state.draft()).images, [(1, image)].into());
    let stale = open_upload(&mut test.app, &key);
    let _ = omgui_ui_chat::chat::rewind_draft(&mut test.app, key.as_ref().unwrap(), "restored", DraftAttachments::default(), "");
    test.send(own(&key, Message::FileChosen(stale, Ok(Some("old.txt".into())))));
    let state = composer(&mut test.app, &key).unwrap();
    assert_eq!(state.draft(), "restored\n\n[Image #1] ");
    assert!(state.files.is_empty());
}

#[test]
fn reopening_the_same_session_does_not_reuse_its_pending_picker() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let id = test.session("first");
    let key = Some(SessionId::from(id.clone()));
    let stale = open_upload(&mut test.app, &key);
    let close = sessions::close(&mut test.app, &id, false);
    test.run(close);
    test.send(AppMessage::Shell(omgui_ui_core::shell::Msg::OpenRecent(id)));
    let current = open_upload(&mut test.app, &key);
    test.send(own(&key, Message::FileChosen(stale, Ok(Some("old.png".into())))));
    let state = composer(&mut test.app, &key).unwrap();
    assert!(state.draft().is_empty());
    assert_eq!(state.file_picker, Some(current));
}

#[test]
fn releasing_the_final_queued_prompt_keeps_an_image_reachable_by_redo() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let key = Some(SessionId::from(test.session("first")));
    composer(&mut test.app, &key).unwrap().queue.push("queued followup".into(), Vec::new());
    let file = PathBuf::from("history.png");
    let drop = file_dropped(&mut test.app, &key, file.clone());
    test.run(drop);
    let undo = update(&mut test.app, key.clone(), Message::Undo);
    test.run(undo);
    assert!(composer(&mut test.app, &key).unwrap().draft().is_empty());
    let send = release(&mut test.app, &key);
    test.run(send);
    assert!(test.harness.seen().prompts.iter().any(|text| text == "queued followup"));
    let redo = update(&mut test.app, key.clone(), Message::Redo);
    test.run(redo);
    let state = composer(&mut test.app, &key).unwrap();
    let text = state.draft();
    assert_eq!(state.prompt(&text, &[], Vec::new(), false).editor_files.images, [(1, file)].into());
}

#[test]
fn a_follow_up_edited_to_steer_returns_to_the_draft_when_the_turn_ends() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let key = Some(SessionId::from(test.session("first")));
    test.send(own(&key, Message::Edit(Action::Edit(Edit::Paste(Arc::new("/ren".into()))))));
    let state = composer(&mut test.app, &key).unwrap();
    state.queue.push("/steer Change direction".into(), vec!["notes.txt".into()]);
    state.queue.push("Next follow-up".into(), Vec::new());

    let task = release(&mut test.app, &key);
    test.run(task);
    assert_eq!(test.harness.seen().prompts, ["first", "Next follow-up"]);
    test.send(own(&key, Message::PopupAccept(Some(0))));
    let state = composer(&mut test.app, &key).unwrap();
    assert_eq!(state.draft(), "/steer Change direction\n\n/ren");
    assert_eq!(state.files, [PathBuf::from("notes.txt")]);
}

#[test]
fn queued_followup_promotion_requires_the_current_access_binding() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let access = harness::set_access(&mut test.app, "yolo".into());
    test.run(access);
    let id = SessionId::from(test.session("first"));
    test.prompt("ask");
    test.until("the turn is waiting", |app| app.sessions().active().unwrap().dom.iter().any(|n| n.is_waiting_decision()));
    let session = test.app.sessions().active().unwrap();
    let old = Arc::downgrade(promotion_binding(session).unwrap());
    let decision = session.dom.iter().find(|n| n.is_waiting_decision()).unwrap().id;
    let queue = |app: &mut App| app.sessions_mut().get_mut(id.as_str()).unwrap().queue.follow_up.push("follow-up".into());
    queue(&mut test.app);
    let action = |binding| own(&Some(id.clone()), Message::PromoteQueued(binding, "follow-up".into()));
    let stale = action(old.clone());
    test.send(action(old.clone()));
    assert_eq!(test.harness.seen().promoted, ["follow-up"]);

    let access = harness::set_access(&mut test.app, "always-ask".into());
    test.run(access);
    let session = test.app.sessions().active().unwrap();
    assert!(session.busy() && session.restart_for_access);
    assert!(promotion_binding(session).is_none());
    test.send(stale.clone());
    assert_eq!(test.harness.seen().promoted, ["follow-up"]);
    test.send(own(&Some(id.clone()), Message::RemoveQueued(QueueKind::FollowUp, "follow-up".into())));
    assert_eq!(test.harness.seen().removed, [(QueueKind::FollowUp, "follow-up".into())]);

    let answer = Answer { values: vec![omgui_core::answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default() };
    let complete = omgui_ui_decisions::decisions::answer(&mut test.app, id.clone(), decision, answer);
    test.run(complete);
    test.until("the old process detaches", |app| app.sessions().active().unwrap().harness.is_none());
    test.prompt("resume");
    test.until("the resumed turn settles", |app| app.sessions().active().is_some_and(|s| s.harness.is_some() && !s.busy()));
    queue(&mut test.app);
    let current = Arc::downgrade(promotion_binding(test.app.sessions().active().unwrap()).unwrap());
    assert!(!old.ptr_eq(&current));
    test.send(stale);
    assert_eq!(test.harness.seen().promoted, ["follow-up"]);
    test.send(action(current));
    assert_eq!(test.harness.seen().promoted, ["follow-up", "follow-up"]);
}

#[test]
fn reduce_motion_leaves_the_composer_without_shimmer_subscriptions() {
    let mut test = crate::app::tests::TestApp::test("omp");
    composer(&mut test.app, &None).unwrap().set_text("ultrathink");
    omgui_ui_kit::motion::set_preference(Some(false));
    assert_eq!(subscription(&test.app).units(), 1, "the keyword shimmer ticks");
    omgui_ui_kit::motion::set_preference(Some(true));
    assert_eq!(subscription(&test.app).units(), 0, "Reduce motion schedules no ticks");
    omgui_ui_kit::motion::set_preference(None);
}

/// A session whose second turn just finished, with the small model answering `reply`.
fn predicting(reply: &'static str, alternatives: bool) -> (crate::app::tests::TestApp, Key, Arc<AtomicUsize>) {
    let mut test = crate::app::tests::TestApp::test("omp");
    let asked = Arc::new(AtomicUsize::new(0));
    let model: omgui_contracts_base::Summarize = {
        let asked = asked.clone();
        Arc::new(move |_: String, _: String| -> futures::future::BoxFuture<'static, omgui_util::error::Result<String>> {
            asked.fetch_add(1, SeqCst);
            Box::pin(async move { Ok(reply.to_owned()) })
        })
    };
    test.app.services.summarizer = Arc::new(move |_: Option<&str>| (model.clone(), None));
    set_predictions(&mut test, true, alternatives);
    let key = Some(SessionId::from(test.session("fix the build")));
    test.prompt("and lint it");
    turns(&mut test, 2);
    (test, key, asked)
}

fn set_predictions(test: &mut crate::app::tests::TestApp, on: bool, alternatives: bool) {
    test.send(AppMessage::Shell(omgui_ui_core::shell::Msg::Window(omgui_ui_core::shell::windows::Msg::SetPredictions(on, alternatives))));
}

fn turns(test: &mut crate::app::tests::TestApp, count: usize) {
    test.until("the turn finished", |app| app.sessions().active().is_some_and(|s| sessions::turns(&s.dom).count() == count && !s.busy()));
}

#[test]
fn finished_turns_offer_a_predicted_prompt_that_tab_inserts() {
    let (mut test, key, asked) = predicting("`now run the tests`", false);
    assert_eq!(composer(&mut test.app, &key).unwrap().predicted(), Some("now run the tests"));
    let asked_before = asked.load(SeqCst);
    test.send(own(&key, Message::GhostAccept));
    assert_eq!(composer(&mut test.app, &key).unwrap().draft(), "now run the tests", "Tab inserts the prediction without sending it");
    test.send(own(&key, Message::Undo));
    for c in "now r".chars() {
        test.send(own(&key, Message::Edit(Action::Edit(Edit::Insert(c)))));
    }
    let state = composer(&mut test.app, &key).unwrap();
    assert_eq!((state.draft(), state.content.text()), ("now r".to_owned(), "now run the tests".to_owned()), "a draft that starts the prediction shows its rest");
    test.send(own(&key, Message::Submit));
    assert_eq!(composer(&mut test.app, &key).unwrap().predicted(), None, "sending drops the prediction");
    turns(&mut test, 3);
    assert_eq!(asked.load(SeqCst), asked_before + 1, "each finished turn asks again");
    assert_eq!(test.harness.seen().prompts.last().map(String::as_str), Some("now r"), "the painted rest is not sent");
    set_predictions(&mut test, false, false);
    assert_eq!(composer(&mut test.app, &key).unwrap().predicted(), None);
    test.prompt("thanks");
    turns(&mut test, 4);
    assert_eq!(asked.load(SeqCst), asked_before + 1, "turned off, finished turns ask nothing");
}

#[test]
fn prediction_alternatives_follow_the_draft_and_tab_cycles_them() {
    let (mut test, key, _) = predicting("1. run the tests\n2. open a PR\n3. ship it", true);
    assert_eq!(composer(&mut test.app, &key).unwrap().predicted(), Some("run the tests"), "the empty composer offers the most likely");
    for c in "op".chars() {
        test.send(own(&key, Message::Edit(Action::Edit(Edit::Insert(c)))));
    }
    assert_eq!(composer(&mut test.app, &key).unwrap().content.text(), "open a PR", "a draft shows the first alternative it begins");
    let drafts: Vec<String> = (0..3).map(|_| {
        test.send(own(&key, Message::GhostAccept));
        composer(&mut test.app, &key).unwrap().draft()
    }).collect();
    assert_eq!(drafts, ["open a PR", "ship it", "run the tests"], "Tab inserts it, then swaps in the next");
    test.send(own(&key, Message::Undo));
    assert_eq!(composer(&mut test.app, &key).unwrap().draft(), "ship it");
}

mod presentation {
    use super::*;
    use crate::app::tests::TestApp;
    use iced::advanced::input_method;
    use iced::keyboard::{self, Key, Modifiers, key::{Code, Named, Physical}};
    use iced::{Event, Size, mouse};
    use iced_test::selector::Candidate;
    use omgui_contracts_harness::{Capabilities, Feature, HarnessModel};
    use omgui_core::SessionMode;
    use omgui_harness::testing::ScriptedAdapter;
    use omgui_settings::app::{Bar, Button, PINNED_COMPOSER_BAR, Place, TilePresentation};
    use omgui_ui_chat::chat;
    use omgui_ui_core::shell::Msg;
    use omgui_ui_profiles::profiles::StateAccess as _;
    use omgui_ui_settings::settings::models::{self, StateAccess as _};

    fn listed(test: &mut TestApp, models: Vec<HarnessModel>) {
        let harness = String::from("fake");
        let request = 1;
        test.app.models_mut().listing.insert(harness.clone(), request);
        test.send(AppMessage::from(models::Msg::Listed { harness, request, result: Ok(models) }));
    }

    fn render(app: &App, width: f32) -> iced_test::Simulator<'_, AppMessage> {
        iced_test::Simulator::with_size(iced::Settings::default(), Size::new(width, 540.0), chat::view_composer(app, app.sessions().active.as_ref()))
    }

    fn click(test: &mut TestApp, width: f32, label: &str) {
        let mut ui = render(&test.app, width);
        ui.click(label).unwrap();
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
    }

    fn editor(candidate: Candidate<'_>) -> Option<iced::Rectangle> {
        match candidate {
            Candidate::Focusable { bounds, .. } => Some(bounds),
            _ => None,
        }
    }

    fn type_and_enter(test: &mut TestApp, key: &chat::Key, text: &str) {
        for c in text.chars() {
            test.send(own(key, Message::Edit(Action::Edit(Edit::Insert(c)))));
        }
        let mut ui = render(&test.app, 640.0);
        let center = ui.find(editor).unwrap().center();
        ui.point_at(center);
        ui.simulate([
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        ui.tap_key(Key::Named(Named::Enter));
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
    }

    fn assert_visible_notice(app: &App, notice: &str) {
        let view = omgui_ui_shell::shell::chat_tile(app);
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), view);
        assert!(ui.find(notice).unwrap().visible_bounds().is_some(), "{notice}");
    }

    fn waiting_omp() -> (TestApp, SessionId) {
        let mut test = TestApp::test("omp");
        let id = SessionId::from(test.session("Start"));
        test.prompt("ask");
        test.until("the turn waits for approval", |app| app.sessions().get(id.as_str())
            .and_then(|session| sessions::turn_status(&session.dom)) == Some("Waiting"));
        (test, id)
    }

    #[test]
    fn typed_resume_and_branch_are_unavailable_without_consuming_the_idle_draft() {
        let mut test = TestApp::test("omp");
        let key = Some(SessionId::from(test.session("Start")));
        let file = PathBuf::from("notes.txt");
        let attached = file_dropped(&mut test.app, &key, file.clone());
        test.run(attached);
        for (text, notice) in [
            ("/resume", "/resume is not available in OMGUI"),
            ("/resume backend-id", "/resume is not available in OMGUI"),
            ("/branch", "/branch is not available in OMGUI"),
            ("/branch new-name", "/branch is not available in OMGUI"),
        ] {
            test.send(AppMessage::Shell(Msg::DismissNotice));
            test.send(own(&key, Message::Edit(Action::SelectAll)));
            type_and_enter(&mut test, &key, text);

            assert_visible_notice(&test.app, notice);
            let state = composer(&mut test.app, &key).unwrap();
            assert_eq!(state.draft(), text);
            assert_eq!(state.files, [file.clone()]);
            assert_eq!(test.harness.seen().prompts, ["Start"]);
        }
    }

    #[test]
    fn typing_unavailable_resume_while_busy_preserves_the_draft_without_queueing() {
        let (mut test, id) = waiting_omp();
        let key = Some(id);
        let file = PathBuf::from("draft.txt");
        let attached = file_dropped(&mut test.app, &key, file.clone());
        test.run(attached);
        type_and_enter(&mut test, &key, "/resume backend-id");

        assert_visible_notice(&test.app, "/resume is not available in OMGUI");
        let state = composer(&mut test.app, &key).unwrap();
        assert_eq!(state.draft(), "/resume backend-id");
        assert_eq!(state.files, [file]);
        assert!(state.queue.items.is_empty());
        assert_eq!(test.harness.seen().prompts, ["Start", "ask"]);
    }

    #[test]
    fn editing_a_queued_follow_up_to_unavailable_branch_restores_it_and_drains_the_queue() {
        let (mut test, id) = waiting_omp();
        let key = Some(id.clone());
        let file = PathBuf::from("queued.txt");
        let attached = file_dropped(&mut test.app, &key, file.clone());
        test.run(attached);
        test.prompt("Original follow-up");
        test.prompt("Next follow-up");
        let queued = composer(&mut test.app, &key).unwrap().queue.items.front().unwrap().id;
        test.send(own(&key, Message::Queue(queued, Some("/branch new-name".into()))));
        test.send(own(&key, Message::Edit(Action::Edit(Edit::Paste(Arc::new("Existing draft".into()))))));
        assert_eq!(test.harness.seen().prompts, ["Start", "ask"]);

        let session = test.app.sessions().get(id.as_str()).unwrap();
        let decision = session.dom.iter().find(|node| node.is_waiting_decision()).unwrap().id;
        let answer = Answer { values: vec![omgui_core::answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default() };
        let complete = omgui_ui_decisions::decisions::answer(&mut test.app, id, decision, answer);
        test.run(complete);
        turns(&mut test, 3);

        assert_visible_notice(&test.app, "/branch is not available in OMGUI");
        let state = composer(&mut test.app, &key).unwrap();
        assert_eq!(state.draft(), "/branch new-name\n\nExisting draft");
        assert_eq!(state.files, [file]);
        assert_eq!(test.harness.seen().prompts, ["Start", "ask", "Next follow-up"]);
    }

    #[test]
    fn typed_nonmatching_slash_literals_and_prose_reach_the_model() {
        let mut test = TestApp::test("omp");
        let key = Some(SessionId::from(test.session("Start")));
        let prompts = ["/resume-later", "/branch/path", "/Resume backend-id", "Explain /resume and /branch"];
        for (index, text) in prompts.into_iter().enumerate() {
            type_and_enter(&mut test, &key, text);
            turns(&mut test, index + 2);
        }
        assert_eq!(test.harness.seen().prompts, ["Start", "/resume-later", "/branch/path", "/Resume backend-id", "Explain /resume and /branch"]);
    }

    #[test]
    fn an_advertised_native_resume_still_reaches_the_harness() {
        let mut test = TestApp::test("omp");
        let id = SessionId::from(test.session("Start"));
        let writer = test.app.sessions().get(id.as_str()).unwrap().writer.clone().unwrap();
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        omgui_core::DomWriter::new(&*writer).ext(root, "omp", sessions::COMMANDS_EXT,
            r#"{"commands":[{"name":"resume","description":"Resume a session"}]}"#).unwrap();
        test.until("OMP advertises its command", |app| app.sessions().get(id.as_str())
            .is_some_and(|s| sessions::native_command(&s.dom, "/resume backend-id")));

        type_and_enter(&mut test, &Some(id), "/resume backend-id");
        turns(&mut test, 2);
        assert_eq!(test.harness.seen().prompts, ["Start", "/resume backend-id"]);
    }

    fn shortcut() -> AppMessage {
        AppMessage::Key(keyboard::Event::KeyPressed {
            key: Key::Character("m".into()), modified_key: Key::Character("M".into()), physical_key: Physical::Code(Code::KeyM),
            location: keyboard::Location::Standard, modifiers: Modifiers::COMMAND | Modifiers::SHIFT, repeat: false, text: None,
        })
    }

    fn more_key(test: &mut TestApp, key: Named) {
        let mut ui = render(&test.app, 320.0);
        assert_eq!(ui.tap_key(Key::Named(key)), iced::event::Status::Captured);
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
    }

    #[test]
    fn narrow_composer_keeps_effort_below_the_editor_and_applies_it() {
        let mut test = TestApp::test("fake");
        let capabilities = Capabilities::builder().features(&[Feature::PlanMode]).build();
        let adapter = test.harness.clone().capabilities(capabilities).models(&[("example/model", &["low", "high"])]).effort();
        test.app.services.harnesses.add_adapter(Arc::new(adapter), "Fixture harness", true, None, None);
        listed(&mut test, vec![HarnessModel {
            id: "example/model".into(), name: "Example Model".into(), provider: "example".into(), efforts: vec!["low".into(), "high".into()],
        }]);
        let choose = models::set_model(&mut test.app, "example/model", None);
        test.run(choose);
        let id = test.session("Read the brief");
        let target = |title: &'static str| move |candidate: Candidate<'_>| match candidate {
            Candidate::Text { bounds, content, .. } if content == title => Some(bounds),
            _ => None,
        };
        for layout in [TilePresentation::Detailed, TilePresentation::Compact] {
            test.app.profiles_mut().profile.composer_style = layout;
            let mut ui = render(&test.app, 230.0);
            let editor = ui.find(editor).unwrap();
            let harness = ui.find(target("Fixture harness")).unwrap();
            let mode = ui.find(target("Normal")).unwrap();
            let effort = ui.find(target("Effort")).unwrap();
            assert!(harness.y < editor.y && mode.y < editor.y);
            assert!(effort.y >= editor.y + editor.height && effort.x + effort.width <= 230.0);
        }
        click(&mut test, 230.0, "Normal");
        click(&mut test, 230.0, "Plan");
        test.until("the active session is in Plan mode", |app| app.sessions().get(&id).is_some_and(|s| s.mode() == SessionMode::Plan));
        click(&mut test, 230.0, "Effort");
        click(&mut test, 230.0, "High");
        test.until("the live adapter records high effort", |app| {
            app.sessions().get(&id).and_then(|s| s.dom.root()).and_then(|root| root.str_attr(omgui_core::attr::EFFORT)) == Some("high")
        });
    }

    #[test]
    fn center_plan_survives_launch_failure_and_does_not_leak_to_unrelated_sessions() {
        let mut test = TestApp::test("first");
        let adapter = ScriptedAdapter::new("planner").capabilities(Capabilities::builder().features(&[Feature::PlanMode]).build());
        test.app.services.harnesses.add_adapter(Arc::new(adapter.clone()), "Planning harness", true, None, None);
        click(&mut test, 320.0, "first");
        click(&mut test, 320.0, "Planning harness");
        click(&mut test, 320.0, "Normal");
        click(&mut test, 320.0, "Plan");
        assert!(adapter.seen().configs.is_empty(), "configuration must not start a session");

        let temp = tempfile::tempdir().unwrap();
        let blocked = temp.path().join("blocked");
        let services = &mut test.app.services;
        let store = services.library.store().with_root(&blocked).unwrap();
        std::fs::remove_dir(&blocked).unwrap();
        std::fs::write(&blocked, "block journal creation").unwrap();
        let unavailable = omgui_session::library::Library::new(store, services.node.bus_key(), Arc::new(services.peer.authorizer()));
        let library = std::mem::replace(&mut services.library, Arc::new(unavailable));
        test.prompt("Plan this draft.");
        assert!(test.app.sessions().active.is_none());
        assert_eq!(chat::draft_text(&test.app, None).trim(), "Plan this draft.");
        test.app.services.library = library;

        test.command("session.new");
        let unrelated = test.app.sessions().active.clone().unwrap();
        assert_eq!(adapter.seen().configs[0].mode, Some(SessionMode::Normal));
        let close = sessions::close(&mut test.app, unrelated.as_str(), false);
        test.run(close);
        test.prompt("");
        let seen = adapter.seen();
        assert_eq!(seen.configs[1].mode, Some(SessionMode::Plan));
        assert!(seen.prompts.iter().any(|prompt| prompt == "Plan this draft."));

        let drafted = test.app.sessions().active.clone().unwrap();
        let close = sessions::close(&mut test.app, drafted.as_str(), false);
        test.run(close);
        test.prompt("Next draft.");
        assert_eq!(adapter.seen().configs[2].mode, Some(SessionMode::Normal));
    }

    #[test]
    fn center_plan_wraps_the_first_prompt_when_the_app_enforces_plan_mode() {
        let mut test = TestApp::test("omp");
        click(&mut test, 320.0, "Normal");
        click(&mut test, 320.0, "Plan");
        let id = test.session("Investigate without edits.");
        let seen = test.harness.seen();
        assert_eq!(seen.configs[0].mode, Some(SessionMode::Normal), "OMP has no native Plan mode");
        assert_eq!(seen.prompts, [omgui_session::plan::wrap_prompt("Investigate without edits.")]);
        assert_eq!(test.app.sessions().get(&id).unwrap().mode(), SessionMode::Plan);
    }

    #[test]
    fn unrestricted_access_cannot_turn_a_draft_or_live_omp_session_into_a_plan() {
        let mut test = TestApp::test("omp");
        let access = harness::set_access(&mut test.app, "yolo".into());
        test.run(access);
        test.command("composer.mode.plan");
        let id = test.session("Normal request");
        assert_eq!(test.app.sessions().get(&id).unwrap().mode(), SessionMode::Normal);
        test.command("composer.mode.plan");
        assert_eq!(test.app.sessions().get(&id).unwrap().mode(), SessionMode::Normal);
        assert!(test.app.shell.notice.as_deref().is_some_and(|n| n.contains("Ask first")));
    }

    #[test]
    fn compact_composer_pins_actions_and_runs_unpinned_actions_from_the_keyboard() {
        let mut test = TestApp::test("fake");
        let button = |id: &str, label: &str, step: &str| Button {
            id: id.into(), label: label.into(), steps: vec![step.into()], icon: None, tooltip: None, keys: None,
            icon_only: false, script: None, file: None,
        };
        let mut broken = button("broken", "Broken command", "insert: Wrong");
        broken.steps.clear();
        broken.script = Some("let =".into());
        let slug = test.app.profiles().slug.clone();
        let mut profile = test.app.profiles().profile.clone();
        profile.chat_first = true;
        profile.bars = vec![
            Bar { id: PINNED_COMPOSER_BAR.into(), place: Place::Composer, buttons: vec!["pin".into()] },
            Bar { id: "review-tools".into(), place: Place::Composer, buttons: vec!["pin".into(), "review".into(), "broken".into()] },
        ];
        profile.buttons = vec![button("pin", "Pin draft", "insert: Pinned"), button("review", "Review draft", "insert: Reviewed"), broken];
        test.app.profiles().store.save(&slug, &profile).unwrap();
        test.send(AppMessage::Shell(Msg::CheckProfile));
        let mut ui = render(&test.app, 320.0);
        assert!(ui.find("Review draft").is_err());
        let pinned = ui.find("Pin draft").unwrap();
        ui.click("Pin draft").unwrap();
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
        assert_eq!(chat::draft_text(&test.app, None), "Pinned");

        test.send(shortcut());
        let mut ui = render(&test.app, 320.0);
        assert_eq!(ui.find("Pin draft").unwrap(), pinned);
        assert!(ui.find("Review draft").is_ok());
        assert!(ui.find("Broken command").is_ok());
        drop(ui);

        more_key(&mut test, Named::End);
        more_key(&mut test, Named::Enter);
        assert_eq!(chat::draft_text(&test.app, None), "PinnedReviewed");
        assert!(render(&test.app, 320.0).find("Review draft").is_err());

        test.send(shortcut());
        more_key(&mut test, Named::Escape);
        assert!(render(&test.app, 320.0).find("Review draft").is_err());
        assert_eq!(chat::draft_text(&test.app, None), "PinnedReviewed");
    }

    #[test]
    fn cascade_navigation_restores_the_parent_row_and_runs_the_child_choice() {
        let mut test = TestApp::test("omp");
        test.app.profiles_mut().profile.chat_first = true;
        test.send(shortcut());
        click(&mut test, 320.0, "Workflow");

        more_key(&mut test, Named::ArrowLeft);
        assert!(render(&test.app, 320.0).find("Edit workflows…").is_err());
        more_key(&mut test, Named::ArrowRight);
        assert!(render(&test.app, 320.0).find("Edit workflows…").is_ok(), "Right reopens the parent row after Left");
        more_key(&mut test, Named::Escape);
        assert!(render(&test.app, 320.0).find("Workflow").is_ok(), "Escape closes only the child");

        more_key(&mut test, Named::ArrowUp);
        more_key(&mut test, Named::ArrowRight);
        assert!(render(&test.app, 320.0).find("Ask and remember").is_ok(), "Up from Workflow selects Access");
        more_key(&mut test, Named::Tab);
        more_key(&mut test, Named::Enter);
        assert_eq!(harness::access_options(&test.app).1, "always-ask-cached");
        assert!(render(&test.app, 320.0).find("Ask and remember").is_err(), "choosing an item dismisses both panels");
    }

    #[test]
    fn long_model_child_scrolls_without_moving_the_parent() {
        let mut test = TestApp::test("fake");
        test.app.profiles_mut().profile.chat_first = true;
        listed(&mut test, (0..12).map(|i| HarnessModel {
                id: format!("provider/model-{i}"), name: format!("Choice {i}"), provider: "provider".to_owned(), efforts: Vec::new(),
        }).collect());
        test.send(shortcut());
        click(&mut test, 320.0, "Model");

        let mut ui = render(&test.app, 320.0);
        let parent = ui.find("Model").unwrap().visible_bounds().unwrap();
        let first = ui.find("Choice 0").unwrap().visible_bounds().unwrap();
        assert!(ui.find("Choice 11").unwrap().visible_bounds().is_none());
        ui.point_at(first.center());
        ui.simulate([Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -1000.0 } })]);
        assert_eq!(ui.find("Model").unwrap().visible_bounds(), Some(parent));
        ui.click("Choice 11").unwrap();
        for message in ui.into_messages().collect::<Vec<_>>() { test.send(message); }
        assert_eq!(models::current(&test.app).model.as_deref(), Some("provider/model-11"));
    }

    #[test]
    fn compact_composer_commits_ime_text_without_submitting_or_opening_more() {
        let mut test = TestApp::test("fake");
        test.app.profiles_mut().profile.chat_first = true;
        test.send(chat::Msg::Composing(true).into());
        test.send(shortcut());
        assert!(test.app.shell.picker.is_none());

        let mut ui = render(&test.app, 320.0);
        let center = ui.find(editor).unwrap().center();
        ui.point_at(center);
        ui.simulate([
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            Event::InputMethod(input_method::Event::Opened),
            Event::InputMethod(input_method::Event::Preedit("に".into(), None)),
        ]);
        ui.tap_key(Key::Named(Named::Enter));
        ui.simulate([Event::InputMethod(input_method::Event::Commit("日本語".into()))]);
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(!messages.iter().any(|m| matches!(m.feature::<chat::Msg>(), Some(chat::Msg::Composer(_, Message::Submit)))));
        for message in messages { test.send(message); }
        test.send(chat::Msg::Composing(false).into());
        assert_eq!(chat::draft_text(&test.app, None), "日本語");
        assert!(test.app.sessions().active.is_none());
    }
}
