use std::path::{Path, PathBuf};

use iced::{Event, Size, advanced::{input_method, widget::Id}, keyboard::{self, Key, Modifiers, key::{Named, NativeCode, Physical}}};
use iced_test::Simulator;
use omgui_bus::SessionId;
use omgui_ui_core::app::{App, Message};
use omgui_ui_session::sessions;

use crate::app::tests::TestApp;

const WIDE: Size = Size::new(900.0, 760.0);
const MODEL: &str = "omgui-jam-model";
const FOLDER: &str = "omgui-jam-project-dir";

fn tile(app: &App, size: Size) -> Simulator<'_, Message> {
    Simulator::with_size(iced::Settings::default(), size, omgui_ui_shell::shell::tiles::view_kind(app, "jam"))
}

fn interact(test: &mut TestApp, simulate: impl FnOnce(&mut Simulator<'_, Message>)) {
    let messages = {
        let mut ui = tile(&test.app, WIDE);
        simulate(&mut ui);
        ui.into_messages()
    };
    for msg in messages { test.send(msg); }
}

fn click(test: &mut TestApp, label: &str) { interact(test, |ui| { ui.click(label).unwrap(); }); }

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed { modified_key: key.clone(), key,
        physical_key: Physical::Unidentified(NativeCode::Unidentified), location: keyboard::Location::Standard,
        modifiers, repeat: false, text: None })
}

fn input(test: &mut TestApp, id: &'static str, value: &str) {
    interact(test, |ui| {
        ui.click(Id::from(id)).unwrap();
        ui.simulate([Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::CTRL)),
            key(Key::Character("a".into()), Modifiers::CTRL), Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::empty())),
            key(Key::Named(Named::Backspace), Modifiers::empty())]);
        if !value.is_empty() { ui.simulate([Event::InputMethod(input_method::Event::Commit(value.into()))]); }
    });
}

fn open_form(test: &mut TestApp) {
    test.command("jam.open");
    click(test, "⋯");
    click(test, "Session settings");
}

fn capture(test: &TestApp) {
    let Some(dir) = std::env::var_os("OMGUI_JAM_SETTINGS_PNG").map(PathBuf::from) else { return; };
    std::fs::create_dir_all(&dir).unwrap();
    for (name, size) in [("session-settings-wide.png", WIDE), ("session-settings-narrow.png", Size::new(360.0, 760.0))] {
        assert!(tile(&test.app, size).snapshot(&iced::Theme::Dark).unwrap().matches_image(dir.join(name)).unwrap());
    }
}

#[test]
fn jam_session_settings_save_and_clear_without_changing_another_session() {
    let mut test = TestApp::test("omp");
    let boards = test.app.services.boards.clone();
    let first = test.session("Linux CI");
    boards.create(&first, "lead", "ask").unwrap();
    open_form(&mut test);
    input(&mut test, FOLDER, ".omp/linux-ci");
    input(&mut test, MODEL, "@slow");
    capture(&test);
    click(&mut test, "Save");
    let settings = &boards.load(&first).unwrap().settings;
    assert_eq!(settings.project_dir.as_deref(), Some(Path::new(".omp/linux-ci")));
    assert_eq!(settings.model.as_deref(), Some("@slow"));

    let second = test.session("Windows CI");
    boards.create(&second, "lead", "ask").unwrap();
    open_form(&mut test);
    input(&mut test, FOLDER, ".omp/windows-ci");
    input(&mut test, MODEL, "@smol");
    click(&mut test, "Save");

    let task = sessions::open(&mut test.app, SessionId::from(first.as_str()));
    test.run(task);
    open_form(&mut test);
    input(&mut test, FOLDER, "");
    click(&mut test, "Save");
    let snapshot = boards.load(&first).unwrap();
    assert_eq!(snapshot.settings.project_dir, None);
    assert_eq!(snapshot.settings.model.as_deref(), Some("@slow"));
    let snapshot = boards.load(&second).unwrap();
    assert_eq!(snapshot.settings.project_dir.as_deref(), Some(Path::new(".omp/windows-ci")));
    assert_eq!(snapshot.settings.model.as_deref(), Some("@smol"));
}
