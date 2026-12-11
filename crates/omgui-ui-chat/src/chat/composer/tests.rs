use super::*;

#[test]
fn clipboard_image_ignores_only_the_known_wrong_type_unknown_error() {
    let wrong_type = arboard::Error::Unknown { description: "incorrect type received from clipboard".into() };
    assert!(matches!(clipboard_image(Err(wrong_type)), Ok(None)));

    assert!(clipboard_image(Err(arboard::Error::Unknown { description: "failed to read clipboard image data".into() })).is_err());
}

#[test]
fn the_model_argument_completes_only_its_own_token() {
    let mut state = State::default();
    state.set_text("/model ant");
    let trigger = input::detect(0, "/model ant", "/model ant".len()).expect("the model argument");
    assert_eq!((trigger.kind, trigger.start, trigger.end, trigger.query.as_str()), (PopupKind::Model, 7, 10, "ant"));
    let name = "anthropic/claude-opus".to_owned();
    state.popup = Some(Popup { selected: 0, trigger: trigger.clone(), matches: vec![(name.clone(), String::new())] });
    state.accept(PopupTarget::Highlighted { trigger, name }, false);
    assert_eq!(state.draft(), "/model anthropic/claude-opus ");

    let command = input::detect(0, "/mod", 4).expect("the command name");
    assert_eq!((command.kind, command.start, command.query.as_str()), (PopupKind::Command, 0, "mod"));
    assert_eq!(input::detect(0, "/model", 6).map(|trigger| trigger.kind), Some(PopupKind::Command));
    assert_eq!(input::detect(0, "/model ", 7).map(|trigger| trigger.kind), None);
    let trigger = input::detect(0, "/model a", 8).expect("a one-letter model argument");
    assert_eq!((trigger.kind, trigger.query.as_str()), (PopupKind::Model, "a"));
    assert_eq!(input::detect(1, "/model ant", 10).map(|trigger| trigger.kind), None);
    assert_eq!(input::detect(0, "/models ant", 11).map(|trigger| trigger.kind), None);
}

#[test]
fn recovered_mentions_require_an_original_binding_or_an_explicit_file_selection() {
    let mut state = State::default();
    let visible = vec!["local.png".to_owned(), "original.png".to_owned()];
    // The peer's text names a visible file that the host used earlier.
    state.select_mention("local.png".into());
    let text = "@local.png @original.png";
    let files = DraftAttachments { mentions: vec!["original.png".into()], ..Default::default() };
    let _ = state.restore_draft(text, files, "", &visible);
    let prompt = state.prompt(text, &visible, Vec::new(), true);
    assert_eq!(prompt.editor_files.mentions, ["original.png"]);
    assert_eq!(prompt.attachments.iter().map(|a| a.path.as_path()).collect::<Vec<_>>(), [Path::new("original.png")]);
    // Accept the very same filename in the visible file picker.
    state.popup = Some(Popup { selected: 0, trigger: Trigger { kind: PopupKind::File, line: 0, start: 0, end: 10, query: "local.png".into() },
        matches: vec![("local.png".into(), String::new())] });
    state.accept(PopupTarget::Row(0), false);
    let text = state.draft();
    assert_eq!(state.prompt(&text, &visible, Vec::new(), true).editor_files.mentions, ["local.png", "original.png"]);
    state.step(History::undo);
    let text = state.draft();
    assert_eq!(state.prompt(&text, &visible, Vec::new(), true).editor_files.mentions, ["original.png"]);
    state.step(History::redo);
    let text = state.draft();
    assert_eq!(state.draft_attachments(&text).mentions, ["local.png", "original.png"]);
}

#[test]
fn pending_submission_reserves_its_image_while_a_redo_restores_the_local_image() {
    let mut state = State::default();
    state.restore_attachments(DraftAttachments { images: [(1, "local.png".into())].into(), ..Default::default() });
    let text = "Edit [Image #1] 中 [Image #1]";
    state.set_text(text);
    state.content.move_to(Cursor { position: Position { line: 0, column: text.len() }, selection: Some(Position { line: 0, column: 16 }) });
    state.step(History::undo);

    // The pending text owns #1 and reserves #2 through #9. Its editor is empty,
    // leaving the redo branch available when recovery is first shown.
    let pending = (1..=9).map(highlight::image_token).collect::<Vec<_>>().join(" ");
    let files = DraftAttachments { images: [(1, "submitted.png".into())].into(), ..Default::default() };
    let _ = state.restore_draft("", files, &pending, &[]);
    state.step(History::redo);
    let restored = state.snapshot();
    assert_eq!(restored.text, "Edit [Image #10] 中 [Image #10]");
    assert_eq!(restored.cursor.position.column, restored.text.len());
    assert_eq!(restored.cursor.selection.unwrap().column, 17);
    assert_eq!(state.draft_attachments(&restored.text).images, [(10, "local.png".into())].into());
    assert_eq!(state.draft_attachments(&pending).images, [(1, "submitted.png".into())].into());
}

#[test]
fn settling_a_delivery_keeps_images_in_the_editor_history_and_queue() {
    let mut state = State::default();
    let bindings = (1..=4).map(|n| (n, PathBuf::from(format!("{n}.png")))).collect();
    let _ = state.restore_draft("", DraftAttachments { images: bindings, ..Default::default() }, "[Image #1]", &[]);
    state.set_text("[Image #2]");
    state.set_text("[Image #3]");
    state.queue.push("[Image #4]".into(), Vec::new());
    state.finish_image_delivery();
    assert!(state.prompt("literal [Image #1]", &[], Vec::new(), false).attachments.is_empty());
    assert_eq!(state.draft_attachments(&state.draft()).images, [(3, "3.png".into())].into());
    state.step(History::undo);
    assert_eq!(state.draft_attachments(&state.draft()).images, [(2, "2.png".into())].into());
    let queued = state.queue.pop_sendable().unwrap();
    assert_eq!(state.prompt(&queued.text, &[], queued.files, false).editor_files.images, [(4, "4.png".into())].into());
    assert!(state.prompt("literal [Image #4]", &[], Vec::new(), false).attachments.is_empty());
    state.step(History::redo);
    assert_eq!(state.draft_attachments(&state.draft()).images, [(3, "3.png".into())].into());
}

#[test]
fn unqueue_restores_files_without_inserting_mentions() {
    let mut state = State::default();
    let file = PathBuf::from("my notes.txt");
    state.files.push(file.clone());
    state.queue.push("first followup".into(), vec![file.clone(), "report.pdf".into()]);
    state.queue.push("second followup".into(), vec![file]);
    state.unqueue();
    assert_eq!(state.draft(), "first followup\n\nsecond followup");
    assert_eq!(state.draft_attachments(&state.draft()).files, ["my notes.txt", "report.pdf"]);
}

