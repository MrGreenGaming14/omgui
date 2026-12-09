use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;

use iced::{Size, Task};
use iced_test::Simulator;
use omgui_ui_core::app::{App, Message};
use omgui_ui_session::sessions::StateAccess as _;

use crate::app::tests::TestApp;

const PICKER_ZIP: &str = "OMGUI_TEST_JAM_IMPORT_ZIP";

fn tile(app: &App) -> Simulator<'_, Message> {
    Simulator::with_size(iced::Settings::default(), Size::new(1180.0, 760.0), omgui_ui_shell::shell::tiles::view_kind(app, "jam"))
}

fn click(test: &mut TestApp, label: &str) -> Task<Message> {
    let messages = {
        let mut ui = tile(&test.app);
        ui.click(label).unwrap();
        ui.into_messages()
    };
    let _entered = test.runtime.enter();
    Task::batch(messages.into_iter().map(|message| crate::app::update(&mut test.app, message)))
}

fn open_picker(test: &mut TestApp) -> Task<Message> {
    let menu = click(test, "Saved jam configs ⌄");
    test.run(menu);
    click(test, "Import jam (.zip)…")
}

fn archive(path: &Path, name: &str) {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    zip.start_file(format!("{name}/{name}.jam"), zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"[[node]]\nid = 'hello'\nrun = ['echo', 'hello']\noutcomes = ['ok']\n").unwrap();
    zip.finish().unwrap();
}

#[test]
fn jam_import_picker_completes_in_the_opening_root() {
    let Some(zip) = std::env::var_os(PICKER_ZIP) else {
        // The child substitutes the native picker without changing PATH for concurrent tests.
        let fixture = tempfile::tempdir().unwrap();
        let zenity = fixture.path().join("zenity");
        std::fs::write(&zenity, b"#!/bin/sh\nprintf '%s\\n' \"$OMGUI_TEST_JAM_IMPORT_ZIP\"\n").unwrap();
        std::fs::set_permissions(zenity, std::fs::Permissions::from_mode(0o755)).unwrap();
        let old_path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(fixture.path().to_owned()).chain(std::env::split_paths(&old_path))).unwrap();
        let zip = fixture.path().join("choice.zip");
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::jam_ui_import_picker::jam_import_picker_completes_in_the_opening_root"])
            .env("PATH", path).env(PICKER_ZIP, &zip)
            .output().unwrap();
        assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(zip.is_file(), "the isolated test must run");
        return;
    };

    let mut test = TestApp::test("omp");
    let a_dir = test.dir.path().join("a");
    let b_dir = test.dir.path().join("b");
    std::fs::create_dir(&a_dir).unwrap();
    std::fs::create_dir(&b_dir).unwrap();
    test.app.shell.workspace.cwd = a_dir.clone();
    let a = test.session("Open project A");
    test.app.shell.workspace.cwd = b_dir.clone();
    let b = test.session("Open project B");
    for root in [&a, &b] { test.app.services.boards.create(root, "lead", "ask").unwrap(); }
    test.command("jam.open");
    let more = click(&mut test, "⋯");
    test.run(more);
    let b_notice = test.app.shell.notice.clone();

    for (next, name) in [(Some(b.clone()), "switched"), (None, "inactive")] {
        archive(Path::new(&zip), name);
        test.app.sessions_mut().active = Some(a.clone().into());
        test.app.shell.workspace.cwd = a_dir.clone();
        test.command("jam.open");
        let task = open_picker(&mut test);
        test.app.sessions_mut().active = next.map(Into::into);
        if test.app.sessions().active.is_some() { test.app.shell.workspace.cwd = b_dir.clone(); }
        test.run(task);

        let file = format!(".omp/jams/{name}/{name}.jam");
        assert!(a_dir.join(&file).is_file(), "the chosen archive should be imported in A");
        assert!(!b_dir.join(&file).exists(), "the chosen archive must not be imported in B");
        if test.app.sessions().active.is_some() {
            assert!(tile(&test.app).find("Session settings").is_ok(), "B's open menu must not change");
            assert_eq!(test.app.shell.notice, b_notice, "A's import must not notify B");
        }
        test.app.sessions_mut().active = Some(a.clone().into());
        test.app.shell.workspace.cwd = a_dir.clone();
        assert!(tile(&test.app).find("Import jam (.zip)…").is_err(), "A's menu must not reopen while A is inactive");
    }

    // The most recent archive now collides in A; its error belongs there even while B is active.
    let task = open_picker(&mut test);
    test.app.sessions_mut().active = Some(b.into());
    test.app.shell.workspace.cwd = b_dir;
    test.run(task);
    let error = format!("A jam named \"inactive\" already exists in {}.", a_dir.join(".omp/jams").display());
    assert!(tile(&test.app).find(error.as_str()).is_err());
    assert!(tile(&test.app).find("Session settings").is_ok());
    assert_eq!(test.app.shell.notice, b_notice);
    test.app.sessions_mut().active = Some(a.into());
    test.app.shell.workspace.cwd = a_dir;
    assert!(tile(&test.app).find(error.as_str()).is_ok());
}
