use super::*;

#[test]
fn layout_stacks_when_enlarged_text_needs_more_room() {
    let mut s = State::default();
    let wide_enough_at_regular_size = 50.0 * text_size(T::Label) + sp(S::M);
    assert!(s.split_layout(wide_enough_at_regular_size));
    let _ = s.update(Msg::Enlarge(true));
    assert!(!s.split_layout(wide_enough_at_regular_size));
    assert!(s.split_layout(wide_enough_at_regular_size * 2.0));
    let _ = s.update(Msg::Narrow(true));
    assert!(!s.split_layout(wide_enough_at_regular_size * 2.0));
}

#[test]
fn destructive_preview_requires_current_confirmation() {
    let mut s = State::default();
    let _ = s.update(Msg::Toggle);
    let _ = s.update(Msg::AskDelete);
    let _ = s.update(Msg::CancelDelete);
    let _ = s.update(Msg::Delete);
    assert_eq!(s.sample.as_deref(), Some(SAMPLE_MESSAGE));

    let _ = s.update(Msg::AskDelete);
    let _ = s.update(Msg::Toggle);
    let _ = s.update(Msg::Toggle);
    let _ = s.update(Msg::Delete);
    assert_eq!(s.sample.as_deref(), Some(SAMPLE_MESSAGE));

    let _ = s.update(Msg::AskDelete);
    let _ = s.update(Msg::Delete);
    assert!(s.sample.is_none());
    assert!(!s.confirming);
}

#[test]
fn sample_composer_ignores_whitespace_and_can_replace_deleted_message() {
    let mut s = State::default();
    let _ = s.update(Msg::AskDelete);
    let _ = s.update(Msg::Delete);
    s.draft = text_editor::Content::with_text(" \n\t");
    let _ = s.update(Msg::Send);
    assert!(s.sample.is_none());
    assert!(!s.draft.is_empty());

    s.draft = text_editor::Content::with_text("First line\nSecond line");
    let _ = s.update(Msg::Send);
    assert_eq!(s.sample.as_deref(), Some("First line\nSecond line"));
    assert!(s.draft.is_empty());
}

#[test]
fn a_sample_session_survives_switching_the_layout_and_selection() {
    let mut s = State::default();
    assert!(!s.sessions().contains(&Session::Draft));
    let _ = s.update(Msg::NewSession);
    assert_eq!(s.session, Session::Draft);
    let _ = s.update(Msg::Session(Session::Review));
    let _ = s.update(Msg::Narrow(true));
    assert_eq!(s.session, Session::Review);
    assert!(s.sessions().contains(&Session::Draft));
}
