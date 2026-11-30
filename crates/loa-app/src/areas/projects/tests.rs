use super::*;
use iced::widget::text_editor::{Action, Edit as TextEdit};
use loa_util::fs::Snapshot;

#[test]
fn project_page_saves_ideas_separately_and_leaves_external_edits_alone() {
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
    page.saved(Ok((settings, None)));
    page.edit(Edit::Ideas(Action::Edit(TextEdit::Paste(Arc::new("local ".into())))));
    let (settings, notes) = page.save().unwrap();
    let (text, mut seen) = notes.unwrap();
    std::fs::write(&file, "changed outside").unwrap();
    assert!(!seen.save(text.as_bytes()).unwrap());
    page.ideas_changed_outside(settings);
    assert!(page.is_dirty());
    assert!(page.reload_ideas() && page.save().is_none());
    page.set_overview(load(), 0);
    assert!(!page.is_dirty());
}

#[test]
fn terminal_history_copy_is_independent_of_omp_storage() {
    let dir = tempfile::tempdir().unwrap();
    let (source, copy) = (dir.path().join("source.jsonl"), dir.path().join("copy.jsonl"));
    std::fs::write(&source, "terminal notes").unwrap();
    copy_session(&source, &copy).unwrap();
    std::fs::write(&source, "changed outside").unwrap();
    assert!(copy_session(&source, &copy).is_err(), "never overwrite an imported copy");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "terminal notes");
}
