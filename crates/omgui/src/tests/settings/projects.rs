//! Full-app tests of `omgui_ui_settings::settings::projects`.

use omgui_ui_session::sessions::StateAccess as _;
use std::sync::Arc;
use iced::widget::text_editor::{Action, Edit as TextEdit};
use omgui_projects::model::Notes;
use omgui_util::fs::Snapshot;
use omgui_ui_core::app::Message;
use omgui_ui_settings::settings::projects::*;

#[test]
fn jam_settings_save_app_defaults_and_keep_project_overrides_local() {
    use crate::app::tests::TestApp;
    use iced::{Event, Point, Size, mouse};
    use iced::widget::Id;
    use omgui_ui_core::app::App;
    use omgui_ui_core::shell::{self, sidebar, windows::{self, SettingsTab, jams}};

    const VIEWPORT: Size = Size::new(1280.0, 800.0);

    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        let view = app.shell.windows.overlay.map_or_else(|| view_screen(app), |overlay| crate::shell::windows::overlay_view(app, overlay));
        iced_test::Simulator::with_size(iced::Settings::default(), VIEWPORT, view)
    }
    fn enter(test: &mut TestApp, field: jams::Field, value: &str) {
        let mut ui = render(&test.app);
        let id = Id::new(field.id());
        let target = ui.find(id.clone()).unwrap();
        if target.visible_bounds().is_none() {
            // Scroll the page from its gutter, outside the nested text editors.
            let y = VIEWPORT.height / 2.0;
            let x = if test.app.shell.windows.overlay.is_some() { target.bounds().center_x() } else { VIEWPORT.width * 0.9 };
            ui.point_at(Point::new(x, y));
            ui.simulate([Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: y - target.bounds().center_y() },
            })]);
        }
        ui.click(id).unwrap();
        ui.typewrite(value);
        for message in ui.into_messages() { test.send(message); }
    }
    fn click(test: &mut TestApp, name: &str) {
        let mut ui = render(&test.app);
        ui.click(name).unwrap();
        for message in ui.into_messages() { test.send(message); }
    }
    let window = |msg| Message::Shell(shell::Msg::Window(msg));
    let mut test = TestApp::test("omp");
    let folder = test.app.services.dirs.data.clone();
    let config = test.app.services.config.clone();
    let projects = omgui_projects::FileSettingsStore::in_data_dir(&folder);
    test.send(Message::Shell(shell::Msg::Sidebar(sidebar::Msg::NewProject)));
    test.send(own(Msg::Form(FormEdit::Name("ci".into()))));
    test.send(own(Msg::Form(FormEdit::Folder(folder.display().to_string()))));
    test.send(own(Msg::Form(FormEdit::Instructions(Action::Edit(TextEdit::Paste(Arc::new("Run checks before submitting".into())))))));
    test.send(own(Msg::Create));
    enter(&mut test, jams::Field::ProjectDir, "ci/jams");
    test.until("project Jam settings are autosaved", |_| projects.load("ci").unwrap().jam.project_dir.is_some());

    test.send(window(windows::Msg::OpenSettings(SettingsTab::Jams)));
    enter(&mut test, jams::Field::Model, "@review");
    enter(&mut test, jams::Field::Effort, "high");
    config.edit(|c| {
        c.jam.permissions = "tools".into();
        c.jam.max_depth = 6;
    }).unwrap();
    click(&mut test, "Save");
    let saved = config.load().unwrap().jam;
    assert_eq!(saved.model.as_deref(), Some("@review"));
    assert_eq!(saved.effort.as_deref(), Some("high"));
    assert_eq!((saved.max_depth, saved.permissions.as_str()), (6, "tools"));
    assert!(projects.load("ci").unwrap().jam.model.is_none());

    enter(&mut test, jams::Field::Concurrency, "0");
    click(&mut test, "Save");
    assert_eq!(config.load().unwrap().jam, saved);
    click(&mut test, "Revert");
    test.send(window(windows::Msg::CloseOverlay));
    test.send(own(Msg::Open("ci".into())));
    let project = projects.load("ci").unwrap();
    assert_eq!(project.jam.project_dir.as_deref(), Some(std::path::Path::new("ci/jams")));
    assert!(project.jam.model.is_none() && project.jam.effort.is_none());
    assert_eq!(project.folder, Some(folder));
    assert_eq!(project.instructions, "Run checks before submitting");
    assert_eq!(config.load().unwrap().jam, saved);
}

#[test]
fn sidebar_project_rename_preserves_settings_and_refuses_active_peer_grants() {
    use omgui_ui_core::shell::{self, sidebar};
    let mut test = crate::app::tests::TestApp::test("omp");
    let send = |msg| Message::Shell(shell::Msg::Sidebar(msg));
    let folder = test.app.services.dirs.data.clone();
    for name in ["before", "taken"] {
        test.send(send(sidebar::Msg::NewProject));
        test.send(own(Msg::Form(FormEdit::Name(name.into()))));
        test.send(own(Msg::Form(FormEdit::Folder(folder.display().to_string()))));
        test.send(own(Msg::Create));
    }
    test.send(own(Msg::Open("before".into())));
    let chat = test.session("Chat that stays with the project");
    let close = omgui_ui_session::sessions::close(&mut test.app, &chat, false);
    test.run(close);
    assert_eq!(test.app.sessions().summary(&chat).unwrap().project.as_deref(), Some("before"));
    test.command("projects.pin:before");
    let tools = omgui_settings::app::ProjectTools { disabled_tools: ["bash".into()].into(), disabled_mcp_tools: [("server".into(), ["write".into()].into())].into() };
    test.app.services.config.edit(|config| config.projects.insert("before".into(), tools.clone())).unwrap();
    std::fs::write(folder.join("projects/before.ideas.md"), "Saved project notes").unwrap();
    test.send(send(sidebar::Msg::OpenNotes("before".into())));
    test.send(send(sidebar::Msg::StartRename(sidebar::RenameTarget::Project("before".into()))));
    test.send(send(sidebar::Msg::RenameInput("taken".into())));
    test.send(send(sidebar::Msg::SaveRename));
    assert_eq!(test.app.shell.workspace.project.as_deref(), Some("before"));
    assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.starts_with("Can't rename project")));
    test.send(send(sidebar::Msg::RenameInput("  after  ".into())));
    for name in ["before", "after"] {
        use omgui_trust::{Action, GrantSpec, NodeIdentity, Resource, Scope};
        let node = &test.app.services.node;
        let now = omgui_util::time::now_ms();
        let scope = Scope::new(Resource::Project { id: name.into() }, [Action::View]).unwrap();
        let grant = node.grants.issue(&node.identity, NodeIdentity::from_secret_bytes(&[9; 32]).public_key(),
            GrantSpec { scopes: vec![scope], ttl_ms: omgui_trust::DEFAULT_TTL_MS, reshare: false, until_ms: None }, now).unwrap();
        test.send(send(sidebar::Msg::SaveRename));
        assert_eq!(test.app.shell.workspace.project.as_deref(), Some("before"));
        assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.contains("Revoke peer grants")));
        let node = &test.app.services.node;
        node.grants.revoke(&node.identity.public_key(), &grant.id, now).unwrap();
    }
    test.send(send(sidebar::Msg::SaveRename));
    assert_eq!(test.app.shell.workspace.project.as_deref(), Some("after"));
    assert_eq!(test.app.shell.workspace.cwd, folder);
    assert_eq!(test.app.shell.workspace.open_projects, ["after", "taken"]);
    assert!(!names(&test.app).iter().any(|n| n == "before"));
    assert_eq!(test.app.sessions().summary(&chat).unwrap().project.as_deref(), Some("after"));
    assert_eq!(notes::page(&test.app).map(notes::Page::project), Some("after"));
    assert_eq!(notes::page(&test.app).and_then(notes::Page::stored_text), Some("Saved project notes"));
    let saved = test.app.services.config.load().unwrap();
    assert!(saved.pinned_projects.contains("after") && !saved.pinned_projects.contains("before"));
    assert_eq!(saved.projects.get("after"), Some(&tools));
    assert!(!saved.projects.contains_key("before"));
    assert_eq!(saved.active_project.unwrap().name, "after");
}

#[test]
fn shared_instructions_are_written_without_a_save_click_and_survive_a_restart() {
    use omgui_ui_core::shell::{self, sidebar};
    let mut test = crate::app::tests::TestApp::test("omp");
    let folder = test.app.services.dirs.data.clone();
    for name in ["keep", "other"] {
        test.send(Message::Shell(shell::Msg::Sidebar(sidebar::Msg::NewProject)));
        test.send(own(Msg::Form(FormEdit::Name(name.into()))));
        test.send(own(Msg::Form(FormEdit::Folder(folder.display().to_string()))));
        test.send(own(Msg::Create));
    }
    let stored = |project: &str| std::fs::read_to_string(folder.join(format!("projects/{project}.json"))).unwrap();
    let type_in = |test: &mut crate::app::tests::TestApp, text: &str| {
        test.send(own(Msg::Edit(Edit::Instructions(Action::Edit(TextEdit::Paste(Arc::new(text.into())))))));
    };

    test.send(own(Msg::Open("keep".into())));
    type_in(&mut test, "Use rustls.");
    test.until("the instructions are autosaved", |_| stored("keep").contains("Use rustls."));

    // Leaving the page before the autosave delay still writes the draft.
    test.send(own(Msg::Open("other".into())));
    type_in(&mut test, "Pending edit.");
    test.send(own(Msg::Open("keep".into())));
    assert!(stored("other").contains("Pending edit."));

    // The restarted app loads the saved text into the editor, so a further edit keeps it.
    let mut test = test.reopen();
    test.send(own(Msg::Open("keep".into())));
    type_in(&mut test, "Prefer ");
    test.until("the edit is autosaved", |_| { let saved = stored("keep"); saved.contains("Prefer") && saved.contains("Use rustls.") });
}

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

#[test]
fn delete_project_button_requests_a_scroll_to_the_confirmation() {
    let mut test = crate::app::tests::TestApp::test("omp");
    test.send(own(Msg::Open("demo".into())));
    let task = update(&mut test.app, Msg::Edit(Edit::AskDelete(true)));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 400.0), view_screen(&test.app));
    assert!(ui.find("Delete demo?").unwrap().visible_bounds().is_some());
    let action = iced_runtime::task::into_stream(task)
        .and_then(|mut stream| futures::executor::block_on(futures::StreamExt::next(&mut stream)));
    assert!(matches!(action, Some(iced_runtime::Action::Widget(_))), "the delete request must bring its confirmation into view");
}

fn refresh_after_turn(test: &mut crate::app::tests::TestApp) -> iced::Task<Message> {
    use omgui_ui_session::sessions::Change;
    changed(&mut test.app, &Change::TurnEnded {
        session: omgui_bus::SessionId::from("finished"),
        turn: omgui_core::NodeId(1),
        status: omgui_core::TurnStatus::Done,
    })
}

// Read the real worker responses without delivering them to the UI, so overlaps don't depend on timing.
fn refresh_results(test: &crate::app::tests::TestApp, task: iced::Task<Message>) -> Vec<Msg> {
    use futures::StreamExt;
    use iced_runtime::Action;
    let Some(stream) = iced_runtime::task::into_stream(task) else { return Vec::new() };
    test.runtime.block_on(async {
        let results = stream.filter_map(|action| async move {
            let Action::Output(message) = action else { return None };
            message.into_feature::<Msg>().ok()
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), results.collect()).await.expect("project refresh responses")
    })
}

fn save_project_pin(test: &crate::app::tests::TestApp, project: &str, pin: &str) {
    use omgui_projects::model::{PinnedFile, ProjectSettings};
    let path = test.app.services.dirs.data.join(format!("projects/{project}.json"));
    let settings = ProjectSettings { pinned: vec![PinnedFile { path: pin.into(), note: None }], ..Default::default() };
    omgui_util::fs::write_json_atomic(&path, &settings).unwrap();
}

fn project_page_has(test: &crate::app::tests::TestApp, text: &str) -> bool {
    iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 1000.0), view_screen(&test.app))
        .find(text).is_ok()
}

#[test]
fn turn_end_refresh_burst_keeps_the_last_catalogue_and_overview() {
    let mut test = crate::app::tests::TestApp::test("omp");
    save_project_pin(&test, "demo", "initial.txt");
    test.send(own(Msg::Open("demo".into())));
    assert!(project_page_has(&test, "initial.txt"));

    let first = refresh_after_turn(&mut test);
    let first = refresh_results(&test, first);
    assert_eq!(first.len(), 2);
    assert!(first.iter().any(|msg| matches!(msg, Msg::Listed(_, Ok(_)))));
    assert!(first.iter().any(|msg| matches!(msg, Msg::Overview(_, _, Ok(_)))));

    for _ in 0..5 {
        let extra = refresh_after_turn(&mut test);
        assert!(refresh_results(&test, extra).is_empty(), "turns don't start redundant scans");
    }
    let trailing = iced::Task::batch(first.into_iter().map(|msg| update(&mut test.app, msg)));
    // The trailing read fails; a turn that arrives while it is in flight must still be serviced.
    std::fs::write(test.app.services.dirs.data.join("projects/demo.json"), "{").unwrap();
    let failed = refresh_results(&test, trailing);
    assert_eq!(failed.len(), 2);
    assert!(failed.iter().any(|msg| matches!(msg, Msg::Listed(_, Err(_)))));
    assert!(failed.iter().any(|msg| matches!(msg, Msg::Overview(_, _, Err(_)))));

    save_project_pin(&test, "demo", "latest.txt");
    save_project_pin(&test, "new-project", "new.txt");
    for _ in 0..5 {
        let extra = refresh_after_turn(&mut test);
        assert!(refresh_results(&test, extra).is_empty(), "the trailing scans are coalesced too");
    }
    let final_refresh = iced::Task::batch(failed.into_iter().map(|msg| update(&mut test.app, msg)));
    assert!(!test.app.shell.notice.as_deref().is_some_and(|notice| notice.starts_with("Can't list projects")));
    test.run(final_refresh);
    assert_eq!(names(&test.app), ["demo", "new-project"]);
    assert!(project_page_has(&test, "latest.txt"));
}

#[test]
fn turn_end_refresh_does_not_replace_a_reselected_project_with_an_old_snapshot() {
    let mut test = crate::app::tests::TestApp::test("omp");
    save_project_pin(&test, "alpha", "initial.txt");
    save_project_pin(&test, "beta", "beta.txt");
    test.send(own(Msg::Open("alpha".into())));

    save_project_pin(&test, "alpha", "obsolete.txt");
    let old = refresh_after_turn(&mut test);
    let old = refresh_results(&test, old);

    test.send(own(Msg::Open("beta".into())));
    save_project_pin(&test, "alpha", "fresh.txt");
    test.send(own(Msg::Open("alpha".into())));
    let trailing = iced::Task::batch(old.into_iter().map(|msg| update(&mut test.app, msg)));
    assert!(!project_page_has(&test, "obsolete.txt"));
    test.run(trailing);
    assert!(project_page_has(&test, "fresh.txt"));
}

#[test]
fn turn_end_refresh_recovers_after_a_failure_without_a_queued_turn() {
    let mut test = crate::app::tests::TestApp::test("omp");
    save_project_pin(&test, "demo", "initial.txt");
    test.send(own(Msg::Open("demo".into())));

    std::fs::write(test.app.services.dirs.data.join("projects/demo.json"), "{").unwrap();
    let refresh = refresh_after_turn(&mut test);
    let results = refresh_results(&test, refresh);
    let error = results.iter().find_map(|msg| match msg {
        Msg::Overview(_, name, Err(error)) => Some(format!("Can't load project {name}: {error}")),
        _ => None,
    }).expect("the damaged project settings fail to load");
    for msg in results { test.send(own(msg)); }
    assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.starts_with("Can't list projects")));
    assert!(project_page_has(&test, &error));

    save_project_pin(&test, "demo", "recovered.txt");
    let refresh = refresh_after_turn(&mut test);
    test.run(refresh);
    assert_eq!(names(&test.app), ["demo"]);
    assert!(project_page_has(&test, "recovered.txt"));
    assert!(!project_page_has(&test, &error));
}
