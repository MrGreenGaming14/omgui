use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use iced::widget::text_editor::{Action, Edit};
use omgui_bus::SessionId;
use omgui_contracts::harness::{Answer, QueueKind};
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
    assert_eq!(crate::shell::tray::active_work(&test.app).1, 1);
    writer.commit(Draft::set(job, attr::DELEGATION_DETACHED, true)).unwrap();
    test.app.sessions_mut().get_mut(parent.as_str()).unwrap().dom = writer.with_dom(Clone::clone);
    assert_eq!(indicator(&test.app, Some(&parent)), baseline);
    #[cfg(windows)]
    assert_eq!(crate::shell::tray::active_work(&test.app).1, 0);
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
fn upload_selection_refocuses_the_active_draft_at_its_caret() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let key = Some(SessionId::from(test.session("first")));
    test.send(AppMessage::Shell(omgui_ui_core::shell::Msg::OpenRecent(key.as_ref().unwrap().to_string())));
    composer(&mut test.app, &key).unwrap().set_text("Keep draft");
    test.send(own(&key, Message::Edit(Action::Move(iced::widget::text_editor::Motion::Left))));
    let cursor = composer(&mut test.app, &key).unwrap().content.cursor();
    let ticket = open_upload(&mut test.app, &key);
    let task = test.app.update(own(&key, Message::FileChosen(ticket, Ok(Some("my notes.txt".into())))));
    assert_eq!(task.units(), 1);
    assert_eq!(composer(&mut test.app, &key).unwrap().content.cursor(), cursor);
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
    let model: omgui_contracts::Summarize = {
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
