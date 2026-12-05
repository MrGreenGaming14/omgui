//! Full-app tests of `omgui_ui_settings::settings::projects`.

use omgui_ui_session::sessions::StateAccess as _;
use std::sync::Arc;
use iced::widget::text_editor::{Action, Edit as TextEdit};
use omgui_projects::model::Notes;
use omgui_util::fs::Snapshot;
use omgui_ui_core::app::Message;
use omgui_ui_settings::settings::projects::*;

#[test]
fn notes_open_for_the_sidebar_or_active_project_without_discarding_drafts() {
    use omgui_ui_core::shell::{self, sidebar};
    let mut test = crate::app::tests::TestApp::test("omp");
    test.command(notes::COMMAND);
    assert_eq!(test.app.shell.notice.as_deref(), Some("Open a project to edit its notes"));
    assert!(!test.app.shell.tiles.contains(notes::TAB));

    let dir = test.app.services.dirs.data.join("projects");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("other.ideas.md");
    std::fs::write(&file, "terminal\r\n").unwrap();
    test.send(own(Msg::Activate("active".into())));
    test.send(Message::Shell(shell::Msg::Sidebar(sidebar::Msg::OpenNotes("other".into()))));
    assert_eq!(notes::page(&test.app).and_then(notes::Page::stored_text), Some("terminal\r\n"));
    assert!(test.app.shell.tiles.dock_tabs().iter().any(|tab| tab == notes::TAB));
    assert_eq!(test.app.shell.workspace.project.as_deref(), Some("active"));

    test.send(notes::Msg::Edit(Action::SelectAll).into());
    test.send(notes::Msg::Edit(Action::Edit(TextEdit::Paste(Arc::new("local".into())))).into());
    test.command(notes::COMMAND);
    assert_eq!(notes::page(&test.app).unwrap().project(), "other");
    assert_eq!(notes::page(&test.app).unwrap().notes.text(), "local");
    std::fs::write(&file, "changed outside").unwrap();
    test.send(notes::Msg::Save.into());
    assert!(notes::page(&test.app).is_some_and(notes::Page::conflict));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed outside");
    test.send(notes::Msg::Reload.into());
    assert_eq!(notes::page(&test.app).unwrap().notes.text(), "changed outside");
    test.command(notes::COMMAND);
    assert_eq!(notes::page(&test.app).unwrap().project(), "active");
}

fn replace_notes(page: &mut notes::Page, text: &str) {
    page.edit(Action::SelectAll);
    page.edit(Action::Edit(TextEdit::Paste(Arc::new(text.into()))));
}

fn write_notes(path: &std::path::Path, text: &str) -> Notes {
    std::fs::write(path, text).unwrap();
    Notes { text: text.into(), file: Snapshot::load(path).unwrap() }
}

#[test]
fn notes_conflict_keeps_undo_to_original_text_even_while_saving() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("project.ideas.md");
    for undo_before_reply in [false, true] {
        let mut page = notes::Page::new("project".into());
        page.set_loaded(false, Ok(write_notes(&file, "A")));
        replace_notes(&mut page, "B");
        let (shared, _) = page.save().unwrap();
        let external = write_notes(&file, "C");
        if undo_before_reply { replace_notes(&mut page, "A"); }
        page.saved(shared, Ok(notes::SavedNotes::ChangedOnDisk(Ok(external.clone()))));
        if !undo_before_reply { replace_notes(&mut page, "A"); }
        assert!(page.is_dirty() && page.conflict());
        page.set_loaded(false, Ok(external));
        assert_eq!(page.notes.text(), "A");
        replace_notes(&mut page, "C");
        assert!(!page.is_dirty() && !page.conflict());
        replace_notes(&mut page, "D");
        assert!(page.save().unwrap().1.unwrap().1.is_current().unwrap());
    }
}

#[test]
fn successful_notes_save_preserves_later_edits() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("project.ideas.md");
    let mut page = notes::Page::new("project".into());
    page.set_loaded(false, Ok(write_notes(&file, "A")));
    replace_notes(&mut page, "B");
    let (shared, notes) = page.save().unwrap();
    let (text, mut snapshot) = notes.unwrap();
    assert!(snapshot.save(text.as_bytes()).unwrap());
    replace_notes(&mut page, "A");
    page.saved(shared, Ok(notes::SavedNotes::Stored(Some(Notes { text, file: snapshot }))));
    assert_eq!(page.notes.text(), "A");
    assert!(page.is_dirty());
    let (_, next) = page.save().unwrap().1.unwrap();
    assert!(next.is_current().unwrap());
}

#[test]
fn retry_after_disk_reverts_advances_the_baseline_for_later_edits() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("project.ideas.md");
    for disk_after_save in ["B", "E"] {
        let mut page = notes::Page::new("project".into());
        page.set_loaded(false, Ok(write_notes(&file, "A")));
        replace_notes(&mut page, "B");
        page.set_loaded(false, Ok(write_notes(&file, "C")));
        assert!(page.conflict());
        std::fs::write(&file, "A").unwrap();
        let (shared, notes) = page.save().unwrap();
        let (text, mut snapshot) = notes.unwrap();
        assert!(snapshot.save(text.as_bytes()).unwrap());
        replace_notes(&mut page, "D");
        page.saved(shared, Ok(notes::SavedNotes::Stored(Some(Notes { text, file: snapshot }))));
        page.set_loaded(false, Ok(write_notes(&file, disk_after_save)));
        assert_eq!(page.notes.text(), "D");
        assert_eq!(page.conflict(), disk_after_save != "B");
        let (draft, mut next) = page.save().unwrap().1.unwrap();
        assert_eq!(next.save(draft.as_bytes()).unwrap(), disk_after_save == "B");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), if disk_after_save == "B" { "D" } else { "E" });
    }
}

#[test]
fn activating_a_project_shows_it_active_and_gives_new_sessions_its_tools() {
    let mut test = crate::app::tests::TestApp::test("omp");
    test.send(own(Msg::Activate("demo".into())));
    assert_eq!(test.app.shell.workspace.project.as_deref(), Some("demo"));
    assert!(test.app.shell.workspace.open_projects.iter().any(|p| p == "demo"), "the project gets a tab");
    test.send(Message::Run("session.new".into()));
    test.until("the session started", |app| app.sessions().active.is_some());
    let config = test.harness.seen().configs.remove(0);
    assert_eq!(config.project.as_deref(), Some("demo"));
    for tool in [omgui_projects::PROJECT_SEARCH, omgui_projects::PROJECT_READ] {
        assert!(config.host_tools.iter().any(|t| t.name == tool), "{tool} is a host tool");
    }
}

#[test]
fn project_commands_route_by_prefix() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let cases = [("projects.pin:demo", true), ("projects.pin:demo", false)];
    for (id, pinned) in cases {
        test.send(Message::Run(id.into()));
        assert_eq!(test.app.shell.sidebar.pinned_projects.contains("demo"), pinned);
    }
    test.send(Message::Run("projects.bogus".into()));
    assert_eq!(test.app.shell.notice.as_deref(), Some("Unknown command projects.bogus"));
}
