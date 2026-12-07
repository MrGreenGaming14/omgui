//! Full-app tests of `omgui_ui_profiles::screens::appearance`.

use omgui_ui_core::app::Message;
use omgui_ui_kit::theme::{self, ColorRole, TextRole};
use crate::app::tests::TestApp;
use omgui_ui_kit::theme::Variant;
use omgui_ui_profiles::screens::appearance::Msg;

fn send(test: &mut TestApp, msg: Msg) {
    test.send(Message::from(msg));
}

#[test]
fn slider_writes_scale_and_reset_removes_it() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::Scale("scale.text".to_owned(), 1.5));
    assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text"), Some(&toml::Value::Float(1.5)));
    let (set, errors) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
    assert!(errors.is_empty());
    assert!((set.text(TextRole::Body) - 21.0).abs() < 0.001);
    send(&mut test, Msg::Reset("scale.text".to_owned()));
    assert!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").is_none());
    let (set, _) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
    assert!((set.text(TextRole::Body) - 14.0).abs() < 0.001);
}

#[test]
fn transcript_width_and_density_resolve_as_independent_overrides() {
    use omgui_ui_kit::theme::LayoutRole;

    let mut test = TestApp::test("fake");
    send(&mut test, Msg::Scale("layout.composer.width".into(), 840.0));
    send(&mut test, Msg::Scale("scale.space".into(), 0.85));
    let (set, errors) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
    assert!(errors.is_empty());
    assert_eq!(set.layout(LayoutRole::ComposerWidth), 840.0);
    assert_eq!(set.space_scale, 0.85);

    send(&mut test, Msg::Reset("layout.composer.width".into()));
    let (set, _) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
    assert_eq!(set.layout(LayoutRole::ComposerWidth), theme::builtin_tokens(Variant::Dark).layout(LayoutRole::ComposerWidth));
    assert_eq!(set.space_scale, 0.85);
}

#[test]
fn valid_hex_sets_color_invalid_leaves_overrides_unchanged() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::Color(ColorRole::Accent, "#ff0000".to_owned()));
    let (set, _) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
    assert_eq!(theme::hex_string(set.color(ColorRole::Accent)), "#ff0000");
    send(&mut test, Msg::Color(ColorRole::Accent, "not-a-color".to_owned()));
    assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "color.accent").and_then(|v| v.as_str()), Some("#ff0000"));
}

#[test]
fn save_as_theme_writes_file_moves_keys_and_keeps_resolved_set() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::Scale("scale.text".to_owned(), 1.5));
    send(&mut test, Msg::Font("font.ui".to_owned(), "Appearance Test Sans".to_owned()));
    send(&mut test, Msg::Color(ColorRole::Accent, "#ff0000".to_owned()));
    let before = theme::resolve(&test.app.shell.appearance, Variant::Dark).0;
    send(&mut test, Msg::SaveName("My Theme".to_owned()));
    send(&mut test, Msg::Save);
    let file = omgui_ui_core::shell::themes_dir(&test.app).join("my-theme.toml");
    assert!(file.exists(), "theme file created");
    assert_eq!(test.app.shell.appearance.theme.as_str(), "my-theme");
    assert!(theme::override_value(&test.app.shell.appearance.overrides, "color.accent").is_none());
    // Fonts and sizing are included by default: scale.text moves into the file too.
    assert!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").is_none());
    assert_eq!(theme::theme_value("my-theme", "scale.text").and_then(|v| v.as_float()), Some(1.5));
    let after = theme::resolve(&test.app.shell.appearance, Variant::Dark).0;
    assert_eq!(after, before);
}

#[test]
fn save_without_sizing_keeps_scale_as_an_override() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::Scale("scale.text".to_owned(), 1.5));
    let before = theme::resolve(&test.app.shell.appearance, Variant::Dark).0;
    send(&mut test, Msg::IncludeSizing(false));
    send(&mut test, Msg::SaveName("Lean".to_owned()));
    send(&mut test, Msg::Save);
    assert_eq!(test.app.shell.appearance.theme.as_str(), "lean");
    assert!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").is_some());
    assert!(theme::theme_value("lean", "scale.text").is_none());
    assert_eq!(theme::resolve(&test.app.shell.appearance, Variant::Dark).0, before);
}

#[test]
fn theme_fonts_and_sizing_show_as_from_theme() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let dir = omgui_ui_core::shell::themes_dir(&test.app);
    std::fs::create_dir_all(&dir).expect("themes dir");
    std::fs::write(dir.join("serif.toml"), "name = \"Serif\"\nbase = \"dark\"\nfont.ui = \"Georgia\"\nscale.space = 1.5\nscale.text = 3.0\nline.height = 0.8\n").expect("theme written");
    let fonts = omgui_ui_core::shell::rescan_themes(&mut test.app);
    test.run(fonts);
    send(&mut test, Msg::SetTheme(omgui_settings::app::ThemeRef("serif".to_owned())));
    assert_eq!(test.app.shell.appearance.theme.as_str(), "serif");
    let overrides = &test.app.shell.appearance.overrides;
    assert!(overrides.is_empty());
    let set = theme::tokens();
    assert_eq!(omgui_ui_profiles::screens::appearance::font_choice(&set, "font.ui"), "Georgia");
    assert!(omgui_ui_profiles::screens::appearance::from_theme(overrides, "serif", "font.ui"));
    assert!(omgui_ui_profiles::screens::appearance::from_theme(overrides, "serif", "scale.space"));
    {
        let mut ui = iced_test::Simulator::new(omgui_ui_profiles::screens::appearance::view(&test.app));
        for value in ["150%", "300%", "0.80", "From theme"] {
            assert!(ui.find(value).is_ok(), "{value} must be shown");
        }
    }
    // An override wins and is no longer "from theme".
    send(&mut test, Msg::Font("font.ui".to_owned(), "Default".to_owned()));
    let overrides = &test.app.shell.appearance.overrides;
    assert_eq!(omgui_ui_profiles::screens::appearance::font_choice(&theme::tokens(), "font.ui"), theme::font_name(omgui_ui_kit::fonts::DEFAULT).unwrap());
    assert!(!omgui_ui_profiles::screens::appearance::from_theme(overrides, "serif", "font.ui"));
    send(&mut test, Msg::Reset("font.ui".to_owned()));
    assert_eq!(omgui_ui_profiles::screens::appearance::font_choice(&theme::tokens(), "font.ui"), "Georgia");
}

#[test]
fn a_missing_font_override_gives_one_notice() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::Font("font.ui".to_owned(), "No Such Font 590".to_owned()));
    let notice = test.app.shell.font_notice.as_deref().unwrap_or_default();
    assert_eq!(notice.matches("No Such Font 590").count(), 1, "notice: {notice}");
}

#[test]
fn color_rows_are_labeled_with_role_names() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::ToggleColors);
    let mut ui = iced_test::Simulator::new(omgui_ui_profiles::screens::appearance::view(&test.app));
    for role in ColorRole::ALL.iter() {
        assert!(ui.find(role.as_str()).is_ok(), "{role} not labeled");
    }
}

#[test]
fn theme_switch_replaces_invalid_color_draft_in_the_view() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let dir = omgui_ui_core::shell::themes_dir(&test.app);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("switch.toml"), "base = \"dark\"\ncolor.accent = \"#1276ab\"\n").unwrap();
    let task = omgui_ui_core::shell::rescan_themes(&mut test.app);
    test.run(task);
    send(&mut test, Msg::ToggleColors);
    send(&mut test, Msg::Color(ColorRole::Accent, "#unfinished".to_owned()));
    test.command("theme.switch");
    let mut ui = iced_test::Simulator::new(omgui_ui_profiles::screens::appearance::view(&test.app));
    assert!(ui.find("#1276ab").is_ok(), "the new theme's colour is shown");
    assert!(ui.find("#unfinished").is_err(), "the old draft is discarded");
}

#[test]
fn export_writes_a_full_theme() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::Scale("scale.text".to_owned(), 1.25));
    send(&mut test, Msg::SaveName("Snap".to_owned()));
    test.command("appearance.export");
    let notice = test.app.shell.notice.clone().unwrap_or_default();
    let id = notice.strip_prefix("Exported theme as ").expect("an export notice").to_owned();
    assert!(theme::theme_choices().iter().any(|(choice, name)| *choice == id && name == "Snap (full)"));
    assert_eq!(theme::theme_value(&id, "scale.text").and_then(|v| v.as_float()), Some(1.25));
}

#[test]
fn exported_geometry_still_works_without_the_parent_theme() {
    use omgui_settings::app::ThemeRef;
    use theme::{StyleKey, StyleState};

    let mut test = TestApp::test("fake");
    let dir = omgui_ui_core::shell::themes_dir(&test.app);
    std::fs::create_dir_all(&dir).unwrap();
    let parent = dir.join("cut.toml");
    std::fs::write(&parent, "base = 'dark'\n[style.button.new_session.base]\ncut.bottom_right = 12\n[style.sidebar.list.base]\nrail.color = 'accent'\nrail.width = 2\nrail.gap = 8\n").unwrap();
    let rescan = omgui_ui_core::shell::rescan_themes(&mut test.app);
    test.run(rescan);
    send(&mut test, Msg::SetTheme(ThemeRef("cut".into())));
    send(&mut test, Msg::SaveName("Portable".into()));
    test.command("appearance.export");
    let id = test.app.shell.notice.as_deref().unwrap().strip_prefix("Exported theme as ").unwrap().to_owned();
    std::fs::remove_file(parent).unwrap();
    let rescan = omgui_ui_core::shell::rescan_themes(&mut test.app);
    test.run(rescan);
    send(&mut test, Msg::SetTheme(ThemeRef(id)));
    let (set, errors) = theme::resolve(&test.app.shell.appearance, Variant::Dark);
    assert!(errors.is_empty(), "{errors:?}");
    let look = |component, part| set.look(StyleKey { component, part }, StyleState::Base);
    assert_eq!(look("button", "new_session").cut.bottom_right, 12.0);
    let rail = look("sidebar", "list").rail.expect("export preserves the rail");
    assert_eq!((rail.width, rail.gap, rail.color), (2.0, 8.0, set.color(ColorRole::Accent)));
}

#[test]
fn picker_reserves_the_popup_and_row_padding_from_the_active_profile() {
    use omgui_ui_core::shell::picker::{Choice, menu};
    let mut test = TestApp::test("fake");
    let title_left = || {
        let options = vec![Choice { label: "Local model".into(), detail: None, current: false, on: None }];
        let mut ui = iced_test::Simulator::new(menu(options, false, 280.0));
        ui.find("Local model").unwrap().bounds().x
    };
    let padding = |test: &mut TestApp, key: &str, px| send(test, Msg::Num(key.into(), format!("{px}")));
    padding(&mut test, "style.container.popup.base.padding_x", 2);
    padding(&mut test, "style.button.row.base.padding_x", 4);
    let before = title_left();
    padding(&mut test, "style.container.popup.base.padding_x", 8);
    assert_eq!(title_left() - before, 6.0);
    padding(&mut test, "style.button.row.base.padding_x", 12);
    assert_eq!(title_left() - before, 14.0);
}

#[test]
fn gallery_actions_do_not_create_a_session_or_edit_the_profile() {
    use iced::{Settings, Size};
    use iced_test::Simulator;
    use omgui_ui_profiles::screens::appearance::view;
    use omgui_ui_session::sessions::StateAccess as _;

    let mut test = TestApp::test("fake");
    let profile = test.app.shell.appearance.clone();
    let initial = test.app.sessions().active.clone();
    let size = Size::new(920.0, 980.0);
    let click = |test: &mut TestApp, label: &str| {
        let mut ui = Simulator::with_size(Settings::default(), size, view(&test.app));
        ui.click(label).unwrap();
        for message in ui.into_messages() { test.send(message); }
    };
    click(&mut test, "Appearance gallery");
    click(&mut test, "New session");
    click(&mut test, "Narrow");
    let mut ui = Simulator::with_size(Settings::default(), size, view(&test.app));
    assert!(ui.find("Untitled sample").is_ok(), "sample selection survives the compact layout");
    assert_eq!(test.app.sessions().active, initial);
    assert_eq!(test.app.shell.appearance, profile);
}

#[test]
fn deleting_active_theme_switches_to_system_and_removes_file() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::SaveName("My Theme".to_owned()));
    send(&mut test, Msg::Save);
    assert_eq!(test.app.shell.appearance.theme.as_str(), "my-theme");
    send(&mut test, Msg::DeleteTheme("my-theme".to_owned()));
    assert_eq!(test.app.shell.appearance.theme.as_str(), "system");
    assert!(!omgui_ui_core::shell::themes_dir(&test.app).join("my-theme.toml").exists());
}

#[test]
fn step_text_clamps_at_three() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let _ = omgui_ui_profiles::screens::appearance::step_text(&mut test.app, 10.0);
    assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "scale.text").and_then(|v| v.as_float()), Some(3.0));
}

#[test]
fn reduce_motion_choice_is_saved_and_applied() {
    let mut test = crate::app::tests::TestApp::test("fake");
    for choice in [Some(true), Some(false), None] {
        send(&mut test, Msg::ReduceMotion(choice));
        assert_eq!(test.app.services.config.load().unwrap().reduce_motion, choice);
        assert_eq!(omgui_ui_kit::motion::preference(), choice);
    }
    send(&mut test, Msg::ReduceMotion(Some(true)));
    assert!(omgui_ui_kit::motion::reduced());
    send(&mut test, Msg::ReduceMotion(None));
}

#[test]
fn plain_background_writes_the_window_plain_override() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::PlainBackground(true));
    assert_eq!(theme::override_value(&test.app.shell.appearance.overrides, "window.plain"), Some(&toml::Value::Boolean(true)));
    assert!(theme::resolve(&test.app.shell.appearance, Variant::Dark).0.window.plain);
    send(&mut test, Msg::PlainBackground(false));
    assert!(theme::override_value(&test.app.shell.appearance.overrides, "window.plain").is_none());
    assert!(!theme::resolve(&test.app.shell.appearance, Variant::Dark).0.window.plain);
}

#[test]
fn extending_saves_a_child_and_deleting_the_parent_names_it() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let dir = omgui_ui_core::shell::themes_dir(&test.app);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("parent.toml"), "name = \"Parent\"\nbase = \"dark\"\ncolor.accent = \"#1276ab\"\n").unwrap();
    let task = omgui_ui_core::shell::rescan_themes(&mut test.app);
    test.run(task);
    send(&mut test, Msg::SetTheme(omgui_settings::app::ThemeRef("parent".to_owned())));
    send(&mut test, Msg::Color(ColorRole::Accent, "#ff0000".to_owned()));
    send(&mut test, Msg::ExtendTheme(true));
    send(&mut test, Msg::SaveName("Child".to_owned()));
    send(&mut test, Msg::Save);
    let child = theme::user_themes().into_iter().find(|t| t.id == "child").expect("the child theme");
    assert_eq!(child.extends.as_deref(), Some("parent"));
    let question = omgui_ui_profiles::screens::appearance::delete_question("parent", &theme::theme_children("parent"));
    assert!(question.contains("Child") && question.contains("Parent"), "{question}");
    assert_eq!(omgui_ui_profiles::screens::appearance::delete_question("child", &theme::theme_children("child")), "Delete this theme?");

    send(&mut test, Msg::SetTheme(omgui_settings::app::ThemeRef("parent".to_owned())));
    send(&mut test, Msg::ExtendTheme(false));
    send(&mut test, Msg::SaveName("Flat".to_owned()));
    send(&mut test, Msg::Save);
    assert_eq!(theme::user_themes().into_iter().find(|t| t.id == "flat").expect("the flat theme").extends, None);
}

#[test]
fn extending_a_built_in_theme_saves_a_standalone_theme() {
    let mut test = crate::app::tests::TestApp::test("fake");
    send(&mut test, Msg::ExtendTheme(true));
    send(&mut test, Msg::SaveName("Alone".to_owned()));
    send(&mut test, Msg::Save);
    assert_eq!(theme::user_themes().into_iter().find(|t| t.id == "alone").expect("the theme").extends, None);
}
