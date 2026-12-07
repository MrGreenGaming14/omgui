//! Full-app tests of `omgui_ui_profiles::screens::profiles`.

use omgui_ui_profiles::profiles::StateAccess as _;
use std::path::PathBuf;
use omgui_ui_core::app::{App, Message};
use omgui_ui_profiles::profiles;
use crate::app::Lifecycle as _;
use omgui_ui_profiles::screens::profiles::*;
use crate::app::tests::TestApp;
use iced::Size;
use omgui_contracts_account::UrlOpener;
use omgui_settings::app::{ActivityBarPlacement, Layout, Profile, TilePresentation};
use omgui_util::error::{Errc, Result, fail};
use std::path::Path;
use std::sync::{Arc, Mutex};

fn render(app: &App) -> iced_test::Simulator<'_, Message> {
    iced_test::Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), view(app))
}
fn tap(test: &mut TestApp, label: &str) {
    let mut ui = render(&test.app);
    ui.click(label).unwrap();
    for message in ui.into_messages() { test.send(message); }
}
fn notice(test: &TestApp) -> &str { test.app.shell.notice.as_deref().unwrap_or_default() }
fn opener_app() -> (TestApp, Arc<Mutex<Vec<PathBuf>>>) {
    let opened = Arc::new(Mutex::new(Vec::new()));
    (crate::app::tests::TestApp::test_with_opener("fake", Arc::new(CapturingOpener(Arc::clone(&opened)))), opened)
}

#[test]
fn activity_shortcuts_edit_and_reset_only_the_active_profile_while_locked() {
    use omgui_settings::app::{Bar, Place};
    use omgui_ui_core::shell::{tiles::is_editor_tab, windows::{Overlay, SettingsTab}};

    let mut test = TestApp::test("fake");
    let other = Profile { activity_pins: vec!["usage".into()], ..Profile::default() };
    let store = test.app.profiles().store.clone();
    store.create("Other", &other).unwrap();
    profiles::refresh_rows(&mut test.app);
    let profile = &mut test.app.profiles_mut().profile;
    profile.activity_pins = vec!["chat".into(), "action.settings".into(), "terminal".into()];
    profile.bars.push(Bar { id: "review".into(), place: Place::Tile, buttons: Vec::new() });
    test.app.shell.layout_locked = true;
    let layout = test.app.shell.tiles.to_layout(is_editor_tab);

    test.command("activity.pins.open");
    assert_eq!(test.app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::Workspace)));
    for msg in [
        Msg::SetActivityBar(ActivityBarPlacement::Right),
        Msg::SetActivityLabels(false),
        Msg::SetCompactSessions(false),
        Msg::SetTranscriptStyle(TilePresentation::Compact),
        Msg::SetComposerStyle(TilePresentation::Detailed),
        Msg::SetSidebarStyle(TilePresentation::Compact),
        Msg::SetUsageSummary(false),
        Msg::SetSingleTabHeaders(false),
        Msg::AddActivityPin("bar.review".into()),
        Msg::AddActivityPin("bar.review".into()),
        Msg::AddActivityPin("bar.missing".into()),
        Msg::MoveActivityPin(3, 0),
        Msg::RemoveActivityPin(2),
        Msg::AddActivityPin("action.configs".into()),
    ] {
        test.send(own(msg));
    }
    let edited = ["bar.review", "chat", "terminal", "action.configs"];
    assert_eq!(test.app.profiles().profile.activity_pins, edited);
    assert_eq!(test.app.shell.tiles.to_layout(is_editor_tab), layout, "editing shortcuts does not edit the pane layout");

    test.command("profile.other");
    let profile = &test.app.profiles().profile;
    assert_eq!(profile.activity_pins, ["usage"]);
    assert_eq!(profile.activity_bar, ActivityBarPlacement::Hidden);
    assert_eq!(profile.transcript_style, TilePresentation::Preset);
    assert!(profile.show_usage_summary);
    assert!(profile.show_single_tab);
    test.command("profile.default");
    assert_eq!(test.app.profiles().profile.activity_pins, edited);

    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(800.0, 900.0), activity_pins_view(&test.app));
    ui.click("Reset shortcuts").unwrap();
    for message in ui.into_messages() { test.send(message); }

    test.command("profile.other");
    assert_eq!(test.app.profiles().profile.activity_pins, ["usage"]);
    let saved = store.load("default").unwrap();
    assert_eq!(saved.activity_pins, Profile::DEFAULT_ACTIVITY_PINS);
    assert_eq!(saved.activity_bar, ActivityBarPlacement::Right);
    assert!(!saved.activity_labels);
    assert!(!saved.compact_sessions);
    assert_eq!(saved.transcript_style, TilePresentation::Compact);
    assert_eq!(saved.composer_style, TilePresentation::Detailed);
    assert_eq!(saved.sidebar_style, TilePresentation::Compact);
    assert!(!saved.show_usage_summary);
    assert!(!saved.show_single_tab);
}

#[test]
fn profiles_tile_creates_from_current_and_switches() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let slug = test.app.profiles().store.create("Other", &Profile { name: "Other".into(), ..Default::default() }).unwrap();
    assert_eq!(slug, "other");
    omgui_ui_profiles::profiles::refresh_rows(&mut test.app);
    test.command("profiles.open");
    tap(&mut test, "Switch");
    assert_eq!(test.app.profiles().slug, "other", "notice: {}", notice(&test));

    tap(&mut test, "New from current");
    assert!(notice(&test).contains("Created profile other-copy"), "notice names the slug: {}", notice(&test));
}

#[test]
fn profile_delete_confirmation_fits_narrow_dock() {
    use iced_test::selector::{Candidate, Selector as _};

    let mut test = TestApp::test("fake");
    let name = "Quarterly planning notes for Lagoon";
    let slug = test.app.profiles().store.create(name, &Profile { name: name.into(), ..Profile::default() }).unwrap();
    profiles::refresh_rows(&mut test.app);
    test.send(own(Msg::AskDelete(slug)));

    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(360.0, 800.0), view(&test.app));
    let ask = ui.find("Delete").unwrap().bounds();
    let mut seen = 0;
    let confirm = ui.find(|candidate: Candidate<'_>| "Delete".select(candidate).filter(|_| { seen += 1; seen == 2 })).unwrap().bounds();
    assert_eq!(confirm.width, ask.width, "the confirmation's Delete is squeezed: {confirm:?}");
}

#[test]
fn profile_rename_keeps_edits_as_a_draft_until_saved() {
    let mut test = TestApp::test("fake");
    let slug = test.app.profiles().store.create("Other", &Profile { name: "Other".into(), ..Profile::default() }).unwrap();
    profiles::refresh_rows(&mut test.app);
    test.send(own(Msg::AskRename(slug.clone())));

    let mut ui = render(&test.app);
    ui.click(iced::advanced::widget::Id::new("profile-rename")).unwrap();
    ui.tap_key(iced::keyboard::key::Named::End);
    ui.typewrite(" Name");
    for message in ui.into_messages() { test.send(message); }
    assert_eq!(test.app.profiles().store.load(&slug).unwrap().name, "Other");

    tap(&mut test, "Save");
    assert_eq!(test.app.profiles().store.load(&slug).unwrap().name, "Other Name");
    assert!(render(&test.app).find("Save").is_err());
}

#[test]
fn profiles_command_reveals_tab_from_general_settings() {
    use omgui_ui_core::shell::{self, windows::{self, Overlay, SettingsTab}};

    let mut test = TestApp::test("fake");
    test.send(Message::Shell(shell::Msg::Window(windows::Msg::OpenSettings(SettingsTab::General))));
    assert_eq!(test.app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::General)));

    test.command("profiles.open");

    assert_eq!(test.app.shell.windows.overlay, None);
    assert!(test.app.shell.tiles.rendered("profiles"));
}

#[test]
fn legacy_profiles_with_reserved_command_slugs_can_still_switch_from_the_palette() {
    let mut test = crate::app::tests::TestApp::test("fake");
    for slug in ["new", "import", "export", "preview-chat-first"] {
        let name = format!("Legacy {slug}");
        test.app.profiles().store.save(slug, &Profile { name: name.clone(), ..Profile::default() }).unwrap();
        profiles::refresh_rows(&mut test.app);
        let title = format!("Profile: {name}");
        let rows = omgui_ui_core::commands::palette(&test.app);
        let row = rows.iter().find(|row| row.title == title).expect("the legacy profile is listed");
        test.command(row.id.as_str());
        assert_eq!(test.app.profiles().slug, slug);
    }
}

#[test]
fn chat_first_preview_copies_live_profile_without_touching_source_or_trust() {
    use omgui_settings::app::{Bar, Button, Origin, Place};
    use omgui_ui_core::shell::{self, windows::{Detached, Msg as Window}};
    use std::fs;

    let mut test = TestApp::test("fake");
    let store = test.app.profiles().store.clone();
    let script_path = store.dir("default").join("scripts/review.rhai");
    fs::create_dir_all(script_path.parent().unwrap()).unwrap();
    fs::write(&script_path, r#"notify("Reviewed");"#).unwrap();
    let button = Button {
        id: "review".into(), label: "Review".into(), icon: None, tooltip: None,
        keys: Some("ctrl+shift+r".into()), icon_only: false, steps: Vec::new(),
        script: None, file: Some("review.rhai".into()),
    };
    let profile = &mut test.app.profiles_mut().profile;
    profile.origin = Origin::Imported;
    profile.bars.push(Bar { id: "review-tools".into(), place: Place::Composer, buttons: vec![button.id.clone()] });
    profiles::edit_button(&mut test.app, None, button, &["review-tools".into()]).unwrap();
    test.send(Message::Shell(shell::Msg::Window(Window::Detach("files".into()))));
    test.app.services.config.edit(|config| config.approved_scripts.insert("existing-approval".into())).unwrap();
    let config = fs::read(test.app.services.config.path()).unwrap();
    let source_bytes = fs::read(store.path("default")).unwrap();
    let detached = test.app.shell.windows.detached.clone();
    assert!(detached.iter().any(|(_, what)| matches!(what, Detached::Tab(tab) if tab == "files")));
    let live = profiles::snapshot(&test.app);

    tap(&mut test, "Make chat-first preview");
    let slug = "default-chat-first-preview";
    assert_eq!(test.app.profiles().slug, "default");
    assert_eq!(fs::read(test.app.services.config.path()).unwrap(), config);
    assert_eq!(fs::read(store.path("default")).unwrap(), source_bytes);
    assert_eq!(test.app.shell.windows.detached, detached);
    assert_eq!(fs::read(store.dir(slug).join("scripts/review.rhai")).unwrap(), fs::read(script_path).unwrap());
    let copy = store.load(slug).unwrap();
    assert_eq!(copy, Profile {
        name: "Default Chat-first Preview".into(), chat_first: true,
        layout: Layout { windows: live.layout.windows.clone(), ..Layout::chat_first() }, ..live
    });

    test.command("profile.default-chat-first-preview");
    assert_eq!(test.app.profiles().slug, slug);
    assert_eq!(test.app.shell.windows.detached, detached, "the same native window survives the switch");
    assert!(test.app.profiles().programs["review"].is_ok());
    profiles::rename_active(&mut test.app, "Custom preview");
    test.command("profile.default");
    let saved = store.load(slug).unwrap();
    assert_eq!(saved, Profile { name: "Custom preview".into(), ..copy });
}

#[test]
fn chat_first_preview_of_inactive_profile_copies_that_profiles_windows() {
    let mut test = TestApp::test("fake");
    let store = test.app.profiles().store.clone();
    let windows = vec![omgui_settings::app::WindowTab { tab: "usage".into(), width: 480.0, height: 320.0 }];
    let source = Profile {
        name: "Work".into(),
        layout: Layout { windows: windows.clone(), ..Layout::default() },
        ..Profile::default()
    };
    store.save("work", &source).unwrap();
    profiles::refresh_rows(&mut test.app);

    test.send(own(Msg::PreviewChatFirst("work".into())));
    assert_eq!(test.app.profiles().slug, "default");
    assert_eq!(store.load("work").unwrap(), source);
    assert_eq!(store.load("work-chat-first-preview").unwrap(), Profile {
        name: "Work Chat-first Preview".into(), chat_first: true,
        layout: Layout { windows, ..Layout::chat_first() }, ..source
    });
}

#[test]
fn export_keeps_the_live_snapshot_and_drop_offers_an_explicit_switch() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("portable.omgui-profile");
    profiles::rename_active(&mut test.app, "Live edits");
    test.app.shell.appearance.theme = omgui_settings::app::ThemeRef("missing-portable-theme".into());
    let chosen = path.clone();
    let export = export_after_choice(&test.app, async { Ok(Some(chosen)) });
    profiles::rename_active(&mut test.app, "Later edits");
    let other = test.app.profiles().store.create("Other", &Profile::default()).unwrap();
    test.command(&format!("profile.{other}"));
    test.run(export);
    assert!(notice(&test).contains("Exported profile default"));
    assert!(notice(&test).contains("missing-portable-theme"));

    test.send(Message::Window(iced::window::Id::unique(), iced::window::Event::FileDropped(path)));
    assert_eq!(test.app.profiles().slug, other);
    assert!(test.app.profiles().rows.iter().any(|(slug, name)| slug == "live-edits" && name == "Live edits"));
    assert!(test.app.profile_ui().imported.as_ref().unwrap().1.contains("missing-portable-theme"));
    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(800.0, 150.0), import_notice(&test.app).unwrap());
    ui.click("Switch now").unwrap();
    for message in ui.into_messages() { test.send(message); }
    assert_eq!(test.app.profiles().slug, "live-edits");
    assert_eq!(test.app.profiles().profile.origin, omgui_settings::app::Origin::Imported);
    assert!(import_notice(&test.app).is_none());
}

#[test]
fn imported_folder_theme_registers_its_font_in_fresh_data_dir() {
    use omgui_ui_kit::{fonts, theme::{self, TextRole}};
    use omgui_settings::app::{Appearance, ProfileStore, ThemeRef};

    const FAMILY: &str = "KaTeX_Main";
    const UNKNOWN: &str = "No Such Portable Font 590";
    const FILE: &str = "KaTeX_Main-Regular.ttf";
    let source = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(source.path().join("profiles"));
    let folder = source.path().join("themes/space-font");
    std::fs::create_dir_all(folder.join("fonts")).unwrap();
    // RaTeX already ships these SIL OFL-licensed KaTeX bytes for math rendering.
    let bytes = ratex_katex_fonts::ttf_bytes(FILE).unwrap();
    std::fs::write(folder.join("fonts").join(FILE), bytes.as_ref()).unwrap();
    std::fs::write(folder.join("theme.toml"), format!(
        "base = \"dark\"\nfont.ui = \"{FAMILY}\"\nfont.title = \"{UNKNOWN}\"\n"
    )).unwrap();
    let profile = Profile {
        name: "Space Font".into(),
        appearance: Appearance { theme: ThemeRef("space-font".into()), ..Default::default() },
        ..Default::default()
    };
    let slug = store.create("Space Font", &profile).unwrap();
    let archive = source.path().join("space.omgui-profile");
    assert!(store.export(&slug, &archive).unwrap().is_empty());

    let count_faces = || iced_graphics::text::font_system().write().unwrap()
        .raw().db().faces().filter(|face| face.families.iter().any(|(name, _)| name == FAMILY)).count();
    let before = count_faces();
    let mut test = crate::app::tests::TestApp::test("fake");
    // Prime the family cache before importing. Loading must invalidate it.
    fonts::families();
    test.send(own(Msg::ImportChosen(Some(archive))));
    assert_eq!(test.app.profiles().slug, "default");
    assert_eq!(count_faces(), before, "import must not load inactive profile fonts");

    let load = test.app.update(own(Msg::SwitchImported));
    assert!(test.app.shell.font_notice.is_none(), "don't diagnose fonts while loading");
    test.run(load);
    assert_eq!(count_faces(), before + 1, "the imported font reached iced's database");
    assert!(fonts::families().iter().any(|name| name == FAMILY));
    assert_eq!(theme::font_name(theme::tokens().font(TextRole::Body)), Some(FAMILY));
    let notice = test.app.shell.font_notice.as_deref().unwrap_or_default();
    assert!(!notice.contains(FAMILY), "{notice}");
    assert_eq!(notice.matches(UNKNOWN).count(), 1, "{notice}");

    test.send(Message::from(omgui_ui_profiles::screens::appearance::Msg::RescanFonts));
    assert_eq!(count_faces(), before + 1, "rescan does not reload unchanged fonts");
    assert_eq!(test.app.shell.font_notice.as_deref().unwrap_or_default().matches(UNKNOWN).count(), 1);
}

#[test]
fn invalid_archive_chosen_in_the_picker_reports_failure_without_switch_offer() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.omgui-profile");
    std::fs::write(&path, b"not an archive").unwrap();
    let before = test.app.profiles().rows.clone();
    test.send(own(Msg::ImportChosen(Some(path))));
    assert!(notice(&test).contains("Can't import"));
    assert_eq!(test.app.profiles().rows, before);
    assert!(import_notice(&test.app).is_none());
}

#[derive(Default)]
struct CapturingOpener(Arc<Mutex<Vec<PathBuf>>>);

impl UrlOpener for CapturingOpener {
    fn open_url(&self, _url: &str) -> Result<()> { fail(Errc::Unsupported, "no web opening in tests") }
    fn open_path(&self, path: &Path) -> Result<()> {
        self.0.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }
}

#[test]
fn open_folder_opens_only_valid_active_profile_directories() {
    for (slug, expect_opened) in [("default", true), ("../escape", false)] {
        let (mut test, opened) = opener_app();
        test.app.profiles_mut().slug = slug.to_owned();
        test.command("profiles.open");
        tap(&mut test, "Open folder");
        let paths = opened.lock().unwrap();
        assert_eq!(paths.len(), usize::from(expect_opened), "opened {paths:?} for {slug}");
        if expect_opened {
            assert_eq!(paths[0], test.app.profiles().store.dir(slug));
            assert!(paths[0].starts_with(test.app.profiles().store.dir("")));
        } else {
            assert!(notice(&test).contains("invalid profile slug"));
        }
    }
}
