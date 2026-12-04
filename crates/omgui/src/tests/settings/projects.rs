//! Full-app tests of `omgui_ui_settings::settings::projects`.

use omgui_ui_session::sessions::StateAccess as _;
use std::sync::Arc;
use omgui_projects::model::{Ideas, ProjectOverview, ProjectSettings};
use omgui_util::fs::Snapshot;
use omgui_ui_core::app::Message;
use omgui_ui_settings::settings::projects::*;

#[test]
fn project_page_saves_ideas_separately_and_leaves_external_edits_alone() {
    use iced::widget::text_editor::{Action, Edit as TextEdit};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("project.ideas.md");
    let load = || {
        let file = Snapshot::load(&file).unwrap();
        let text = String::from_utf8(file.contents().unwrap().to_vec()).unwrap();
        ProjectOverview { name: "project".into(), cwd: None, settings: ProjectSettings::default(), ideas: Ok(Ideas { text, file }), sessions: vec![] }
    };
    std::fs::write(&file, "terminal\r\n").unwrap();
    let mut page = Page::new("project".into());
    page.set_overview(load(), 0);
    assert!(!page.is_dirty());
    page.edit(Edit::ShareIdeas(true));
    let (settings, notes) = page.save().unwrap();
    assert!(settings.ideas_in_context && notes.is_none());
    page.saved(Ok((settings, SavedIdeas::Stored(None))));
    page.edit(Edit::Ideas(Action::Edit(TextEdit::Paste(Arc::new("local ".into())))));
    let (settings, notes) = page.save().unwrap();
    let (text, mut seen) = notes.unwrap();
    std::fs::write(&file, "changed outside").unwrap();
    assert!(!seen.save(text.as_bytes()).unwrap());
    page.saved(Ok((settings, SavedIdeas::ChangedOnDisk(load().ideas))));
    assert!(page.is_dirty());
    assert!(page.reload_ideas() && page.save().is_none());
    page.set_overview(load(), 0);
    assert!(!page.is_dirty());
}

fn replace_notes(page: &mut Page, text: &str) {
    use iced::widget::text_editor::{Action, Edit as TextEdit};
    page.edit(Edit::Ideas(Action::SelectAll));
    page.edit(Edit::Ideas(Action::Edit(TextEdit::Paste(Arc::new(text.into())))));
}

fn notes_overview(path: &std::path::Path, text: &str) -> ProjectOverview {
    std::fs::write(path, text).unwrap();
    let file = Snapshot::load(path).unwrap();
    ProjectOverview { name: "project".into(), cwd: None, settings: ProjectSettings::default(), ideas: Ok(Ideas { text: text.into(), file }), sessions: vec![] }
}

#[test]
fn notes_conflict_tracks_disk_through_undo_and_convergence_in_either_order() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("project.ideas.md");
    for refresh_first in [false, true] {
        let mut page = Page::new("project".into());
        page.set_overview(notes_overview(&file, "A"), 0);
        replace_notes(&mut page, "B");
        let (settings, _) = page.save().unwrap();
        let external = notes_overview(&file, "C");
        let conflict = SavedIdeas::ChangedOnDisk(external.ideas.clone());
        if refresh_first {
            page.set_overview(external, 0);
            replace_notes(&mut page, "C");
            page.saved(Ok((settings, conflict)));
        } else {
            page.saved(Ok((settings, conflict)));
            replace_notes(&mut page, "A");
            assert!(page.is_dirty() && page.ideas_conflict());
            assert_eq!(page.ideas.text(), "A");
            assert!(!page.original_ideas.as_ref().unwrap().is_current().unwrap());
            page.set_overview(external, 0);
            assert_eq!(page.ideas.text(), "A");
            replace_notes(&mut page, "C");
        }
        assert!(!page.is_dirty() && !page.ideas_conflict());
        replace_notes(&mut page, "D");
        assert!(page.save().unwrap().1.unwrap().1.is_current().unwrap());
    }
}

#[test]
fn successful_notes_save_preserves_later_edits_and_observed_external_changes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("project.ideas.md");
    for refreshed in [None, Some("B"), Some("C")] {
        let mut page = Page::new("project".into());
        page.set_overview(notes_overview(&file, "A"), 0);
        replace_notes(&mut page, "B");
        let (settings, notes) = page.save().unwrap();
        let (text, mut snapshot) = notes.unwrap();
        assert!(snapshot.save(text.as_bytes()).unwrap());
        replace_notes(&mut page, "A");
        if let Some(text) = refreshed { page.set_overview(notes_overview(&file, text), 0); }
        page.saved(Ok((settings, SavedIdeas::Stored(Some(Ideas { text, file: snapshot })))));
        assert_eq!(page.ideas.text(), "A");
        assert!(page.is_dirty());
        let (_, next) = page.save().unwrap().1.unwrap();
        assert_eq!(next.is_current().unwrap(), refreshed != Some("C"));
    }
}

#[test]
fn retry_after_disk_reverts_advances_the_baseline_for_later_edits() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("project.ideas.md");
    for disk_after_save in ["B", "E"] {
        let mut page = Page::new("project".into());
        page.set_overview(notes_overview(&file, "A"), 0);
        replace_notes(&mut page, "B");
        page.set_overview(notes_overview(&file, "C"), 0);
        assert!(page.ideas_conflict());
        std::fs::write(&file, "A").unwrap();
        let (settings, notes) = page.save().unwrap();
        let (text, mut snapshot) = notes.unwrap();
        assert!(snapshot.save(text.as_bytes()).unwrap());
        replace_notes(&mut page, "D");
        page.saved(Ok((settings, SavedIdeas::Stored(Some(Ideas { text, file: snapshot })))));
        page.set_overview(notes_overview(&file, disk_after_save), 0);
        assert_eq!(page.ideas.text(), "D");
        assert_eq!(page.ideas_conflict(), disk_after_save != "B");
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
