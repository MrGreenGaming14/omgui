use crate::app::tests::TestApp;
use iced::Size;
use omgui_settings::app::{Bar, Button, Place, Profile};
use omgui_ui_core::app::{App, Message};
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_shell::shell;

fn button_def(id: &str, label: &str, steps: &[&str]) -> Button {
    Button {
        id: id.into(), label: label.into(), icon: Some("zap".into()), tooltip: None, keys: None,
        icon_only: false, steps: steps.iter().map(|step| (*step).into()).collect(), script: None, file: None,
    }
}

fn setup(place: Place, buttons: Vec<Button>) -> TestApp {
    let mut test = crate::app::tests::TestApp::test("fake");
    let bar = Bar { id: "review-tools".into(), place, buttons: buttons.iter().map(|button| button.id.clone()).collect() };
    let profile = Profile { bars: vec![bar], buttons, ..Profile::default() };
    test.app.profiles().store.save("default", &profile).unwrap();
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    test
}

fn click(app: &App, label: &str) -> Vec<Message> {
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), shell::view(app));
    ui.click(label).unwrap();
    ui.into_messages().collect()
}

#[test]
fn topbar_runs_enabled_buttons_and_disables_broken_ones() {
    let mut broken = button_def("broken", "Broken script", &[]);
    broken.script = Some("let =".into());
    let mut test = setup(Place::Topbar, vec![broken, button_def("review", "Review draft", &["insert: Review notes", "notify: Review ready"])]);
    let messages = click(&test.app, "Broken script");
    assert!(!messages.iter().any(|message| matches!(message, Message::Run(_))), "a disabled button must not dispatch");
    for message in messages { test.send(message); }
    for message in click(&test.app, "Review draft") { test.send(message); }
    assert_eq!(omgui_ui_chat::chat::draft_text(&test.app, None), "Review notes");
    assert_eq!(test.app.shell.notice.as_deref(), Some("Review ready"));
}

#[test]
fn tile_bar_opens_from_palette_catalog_and_runs_button_commands() {
    let mut test = setup(Place::Tile, vec![button_def("review", "Tile review", &["insert: Review notes"])]);
    let rows = omgui_ui_core::commands::palette(&test.app);
    assert!(rows.iter().any(|row| row.id.as_str() == "tab.bar.review-tools"));
    assert!(rows.iter().any(|row| row.id.as_str() == "button.review"));
    test.command("tab.bar.review-tools");
    for message in click(&test.app, "Tile review") { test.send(message); }
    assert_eq!(omgui_ui_chat::chat::draft_text(&test.app, None), "Review notes");
    test.command("button.review");
    assert_eq!(omgui_ui_chat::chat::draft_text(&test.app, None), "Review notesReview notes");
}
