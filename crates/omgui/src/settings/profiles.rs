//! Manage profiles and portable profile archives.

use crate::profiles::StateAccess as _;
use std::path::PathBuf;

use iced::widget::{Space, column, container, row};
use iced::{Alignment, Element, Fill, Task};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::dialogs;
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::{action, badge, confirm, field, label, plain, scroll, section, section_header};
use crate::profiles;
use crate::shell;
use omgui_settings::app::valid_slug;

const EXTENSION: &str = "omgui-profile";
const PATTERN: &str = "*.omgui-profile";

#[derive(Default)]
pub struct State {
    new_name: String,
    renaming: Option<(String, String)>,
    confirming_delete: Option<String>,
    imported: Option<(String, String)>,
}

/// Reaches this feature's state in [`App`](crate::app::App).
pub trait StateAccess {
    fn profile_ui(&self) -> &State;
    fn profile_ui_mut(&mut self) -> &mut State;
}

impl StateAccess for crate::app::App {
    fn profile_ui(&self) -> &State { self.state() }
    fn profile_ui_mut(&mut self) -> &mut State { self.state_mut() }
}


#[derive(Clone, Debug)]
pub enum Msg {
    NewName(String),
    NewFromCurrent,
    Duplicate(String),
    Switch(String),
    DiscardAndSwitch,
    OpenFolder,
    Export,
    Import,
    ImportChosen(Option<PathBuf>),
    Imported((String, Vec<String>)),
    SwitchImported,
    DismissImport,
    AskRename(String),
    Rename(String, String),
    CancelRename,
    AskDelete(String),
    Delete,
    CancelDelete,
}

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("profiles.open", "Profiles settings", "Commands", |app, _| open(app)),
    Command::new("profile.new", "New profile from current", "Profiles", |app, _| create_from_current(app, None)),
    Command::new("profile.export", "Export profile…", "Profiles", |app, _| export(app)),
    Command::new("profile.import", "Import profile…", "Profiles", |app, _| import(app)),
    Command::new("profile.switch.", "", "Profiles", |app, slug| profiles::switch(app, slug, false)).hidden(),
    Command::new("profile.", "", "Profiles", |app, slug| profiles::switch(app, slug, false))
        .each(|app| app.profiles().rows.iter().map(|(slug, name)| {
            let arg = match slug.as_str() {
                "new" | "import" | "export" => format!("switch.{slug}"),
                _ => slug.clone(),
            };
            (arg, format!("Profile: {name}"))
        }).collect()),
    Command::new("button.", "", "Buttons", |app, id| crate::script::run(app, id))
        .each(button_rows),
];

fn button_rows(app: &App) -> Vec<(String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    app.profiles().profile.buttons.iter().filter(|button| seen.insert(button.id.clone())).map(|button| (button.id.clone(), format!("Button: {}", button.label))).collect()
}

pub fn open(app: &mut App) -> Task<Message> { shell::open_tab(app, "profiles") }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::NewName(name) => app.profile_ui_mut().new_name = name,
        Msg::NewFromCurrent => return create_from_current(app, Some(app.profile_ui().new_name.clone())),
        Msg::Duplicate(slug) => create_profile(app, &slug, copy_name(app, &slug)),
        Msg::Switch(slug) => return profiles::switch(app, &slug, false),
        Msg::DiscardAndSwitch => {
            let Some(target) = app.profiles_mut().discard_target.take() else { return Task::none() };
            return profiles::switch(app, &target, true);
        }
        Msg::OpenFolder => {
            let slug = &app.profiles().slug;
            if !valid_slug(slug) { app.notify(format!("Can't open the folder of invalid profile slug {slug:?}")); }
            else { app.report("Can't open the profile folder", app.services.opener.open_path(&app.profiles().store.dir(slug))); }
        }
        Msg::Export => return export(app),
        Msg::Import => return import(app),
        Msg::ImportChosen(Some(path)) => return import_path(app, path),
        Msg::ImportChosen(None) => {}
        Msg::Imported((slug, warnings)) => {
            profiles::refresh_rows(app);
            let fonts = shell::rescan_themes(app);
            let notice = with_warnings(format!("Imported profile {slug}"), warnings);
            app.profile_ui_mut().imported = Some((slug, notice));
            return fonts;
        }
        Msg::SwitchImported => {
            if let Some((slug, _)) = app.profile_ui_mut().imported.take() {
                return profiles::switch(app, &slug, false);
            }
        }
        Msg::DismissImport => app.profile_ui_mut().imported = None,
        Msg::AskRename(slug) => {
            let current = app.profiles().rows.iter().find(|(s, _)| s == &slug).map(|(_, name)| name.clone()).unwrap_or_else(|| slug.clone());
            app.profile_ui_mut().renaming = Some((slug, current));
        }
        Msg::Rename(slug, name) => rename(app, &slug, &name),
        Msg::CancelRename => app.profile_ui_mut().renaming = None,
        Msg::AskDelete(slug) => {
            if slug == app.profiles().slug { app.notify(format!("profile `{slug}` is active and can't be deleted")); }
            else if app.profiles().rows.len() <= 1 { app.notify("refusing to delete the last profile"); }
            else { app.profile_ui_mut().confirming_delete = Some(slug); }
        }
        Msg::Delete => {
            let Some(slug) = app.profile_ui_mut().confirming_delete.take() else { return Task::none() };
            match app.profiles().store.delete(&slug, &app.profiles().slug) {
                Ok(()) => profiles::refresh_rows(app),
                Err(error) => app.notify(format!("Can't delete {slug}: {error}")),
            }
        }
        Msg::CancelDelete => app.profile_ui_mut().confirming_delete = None,
    }
    Task::none()
}

fn copy_name(app: &App, slug: &str) -> String {
    app.profiles().rows.iter().find(|(s, _)| s == slug).map(|(_, name)| format!("{name} copy")).unwrap_or_else(|| format!("{slug} copy"))
}

fn create_from_current(app: &mut App, name: Option<String>) -> Task<Message> {
    let name = name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| copy_name(app, &app.profiles().slug));
    let slug = app.profiles().slug.clone();
    create_profile(app, &slug, name);
    Task::none()
}


fn create_profile(app: &mut App, slug: &str, name: String) {
    let source = if slug == app.profiles().slug {
        profiles::snapshot(app)
    } else {
        match app.profiles().store.load(slug) {
            Ok(profile) => profile,
            Err(error) => { app.notify(format!("Can't load {slug}: {error}")); return; }
        }
    };
    match app.profiles().store.create_from(&name, &source, slug) {
        Ok(created) => { profiles::refresh_rows(app); app.notify(format!("Created profile {created}")); }
        Err(error) => app.notify(format!("Can't create profile: {error}")),
    }
}

fn rename(app: &mut App, slug: &str, name: &str) {
    let saved = if slug == app.profiles().slug {
        profiles::rename_active(app, name);
        Ok(())
    } else {
        app.profiles().store.rename(slug, name)
    };
    app.profile_ui_mut().renaming = None;
    match saved {
        Ok(()) => profiles::refresh_rows(app),
        Err(error) => app.notify(format!("Can't rename {slug}: {error}")),
    }
}


fn with_warnings(mut message: String, warnings: Vec<String>) -> String {
    for warning in warnings {
        message.push_str("; ");
        message.push_str(&warning);
    }
    message
}

fn export(app: &App) -> Task<Message> {
    let start = app.shell.workspace.cwd.clone();
    let name = format!("{}.{}", app.profiles().slug, EXTENSION);
    export_after_choice(app, async move { dialogs::save_file(start, &name).await })
}

fn export_after_choice(app: &App, choice: impl Future<Output = Result<Option<PathBuf>, String>> + Send + 'static) -> Task<Message> {
    let store = app.profiles().store.clone();
    let slug = app.profiles().slug.clone();
    let profile = profiles::snapshot(app);
    Task::perform(async move {
        let Some(path) = choice.await? else { return Ok(None) };
        tokio::task::spawn_blocking(move || {
            store.export_snapshot(&slug, &profile, &path)
                .map(|warnings| Some(with_warnings(format!("Exported profile {slug} to {}", path.display()), warnings)))
                .map_err(|error| format!("Can't export profile {slug}: {error}"))
        }).await.map_err(|error| format!("Can't export profile: {error}"))?
    }, std::convert::identity).then(|result| match result {
        Ok(None) => Task::none(),
        Ok(Some(notice)) | Err(notice) => Task::done(Message::Notice(notice)),
    })
}

fn import(app: &App) -> Task<Message> {
    crate::app::task(dialogs::open_file(app.shell.workspace.cwd.clone(), PATTERN), |path| own(Msg::ImportChosen(path)))
}

pub(crate) fn import_path(app: &mut App, path: PathBuf) -> Task<Message> {
    let store = app.profiles().store.clone();
    crate::app::task(async move {
        tokio::task::spawn_blocking(move || store.import(&path).map_err(|error| format!("Can't import {}: {error}", path.display())))
            .await.map_err(|error| format!("Can't import profile: {error}"))?
    }, |result| own(Msg::Imported(result)))
}

pub(crate) fn import_notice(app: &App) -> Option<Element<'_, Message>> {
    let (_, notice) = app.profile_ui().imported.as_ref()?;
    let body = row![
        label(notice.as_str(), TextRole::Label, Tone::Normal).width(Fill),
        action("Switch now", ButtonKind::Secondary, Some(own(Msg::SwitchImported))),
        action("Dismiss", ButtonKind::Ghost, Some(own(Msg::DismissImport))),
    ].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    Some(container(body).padding(sp(SpaceRole::S)).style(style::container(Surface::Raised)).width(Fill).into())
}


pub fn view(app: &App) -> Element<'_, Message> {
    scroll(column![
        profiles_body(app),
        section(None, "New profile", new_body(app)),
        discard_banner(app),
    ].spacing(sp(SpaceRole::M)))
}

fn profiles_body(app: &App) -> Element<'_, Message> {
    let rows = column(app.profiles().rows.iter().map(|(slug, name)| row_view(app, slug, name))).spacing(sp(SpaceRole::S));
    column![section_header("Profiles", [
        action("Export…", ButtonKind::Ghost, Some(own(Msg::Export))).into(),
        action("Import…", ButtonKind::Ghost, Some(own(Msg::Import))).into(),
        action("Open folder", ButtonKind::Ghost, Some(own(Msg::OpenFolder))).into(),
    ]), rows].spacing(sp(SpaceRole::S)).into()
}

fn row_view<'a>(app: &'a App, slug: &'a str, name: &'a str) -> Element<'a, Message> {
    let active = slug == app.profiles().slug;
    let title = row![plain(name, TextRole::Body)];
    let title = if active { title.push(badge("Active", Tone::Ok)) } else { title };
    if let Some((renaming, draft)) = &app.profile_ui().renaming {
        if renaming == slug {
            let input = field("Name", draft, move |value| own(Msg::Rename(slug.to_owned(), value)));
            let save = action("Save", ButtonKind::Primary, Some(own(Msg::Rename(slug.to_owned(), draft.clone()))));
            let cancel = action("Cancel", ButtonKind::Ghost, Some(own(Msg::CancelRename)));
            return row![title.width(Fill), input, save, cancel].spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into();
        }
    }
    let mut actions = vec![action("Duplicate", ButtonKind::Ghost, Some(own(Msg::Duplicate(slug.to_owned())))).into()];
    if !active { actions.insert(0, action("Switch", ButtonKind::Secondary, Some(own(Msg::Switch(slug.to_owned())))).into()); }
    actions.push(action("Rename", ButtonKind::Ghost, Some(own(Msg::AskRename(slug.to_owned())))).into());
    if !active { actions.push(action("Delete", ButtonKind::Ghost, Some(own(Msg::AskDelete(slug.to_owned())))).into()); }
    let mut row = row![title.width(Fill), row(actions).spacing(sp(SpaceRole::S))].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    if app.profile_ui().confirming_delete.as_ref().is_some_and(|c| c == slug) {
        row = row.push(confirm(format!("Delete profile {name}?"), "Delete", "Cancel", Some(own(Msg::Delete)), own(Msg::CancelDelete)));
    }
    container(row).padding(sp(SpaceRole::S)).style(style::container(if active { Surface::Raised } else { Surface::Card })).into()
}

fn new_body(app: &App) -> Element<'_, Message> {
    row![field("Profile name…", &app.profile_ui().new_name, move |value| own(Msg::NewName(value))), action("New from current", ButtonKind::Primary, Some(own(Msg::NewFromCurrent)))]
        .spacing(sp(SpaceRole::S))
        .align_y(Alignment::Center)
        .into()
}

fn discard_banner(app: &App) -> Element<'_, Message> {
    if app.profiles().discard_target.is_none() { return Space::new().height(0.0).into(); }
    row![plain("Unsaved edits block the switch.", TextRole::Caption), Space::new().width(Fill), action("Discard unsaved edits and switch", ButtonKind::Danger, Some(own(Msg::DiscardAndSwitch)))]
        .spacing(sp(SpaceRole::S))
        .align_y(Alignment::Center)
        .into()
}

#[cfg(test)]
mod tests {
    use crate::app::Lifecycle as _;
    use super::*;
    use crate::app::tests::TestApp;
    use iced::Size;
    use omgui_contracts::harness::UrlOpener;
    use omgui_settings::app::Profile;
    use omgui_util::error::{Errc, Result, fail};
    use std::path::{Path, PathBuf};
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
    fn profiles_tile_creates_from_current_and_switches() {
        let mut test = crate::app::tests::TestApp::test("fake");
        let slug = test.app.profiles().store.create("Other", &Profile { name: "Other".into(), ..Default::default() }).unwrap();
        assert_eq!(slug, "other");
        crate::profiles::refresh_rows(&mut test.app);
        test.command("profiles.open");
        tap(&mut test, "Switch");
        assert_eq!(test.app.profiles().slug, "other", "notice: {}", notice(&test));

        tap(&mut test, "New from current");
        assert!(notice(&test).contains("Created profile other-copy"), "notice names the slug: {}", notice(&test));
    }

    #[test]
    fn legacy_profiles_with_reserved_command_slugs_can_still_switch_from_the_palette() {
        let mut test = crate::app::tests::TestApp::test("fake");
        for slug in ["new", "import", "export"] {
            let name = format!("Legacy {slug}");
            test.app.profiles().store.save(slug, &Profile { name: name.clone(), ..Profile::default() }).unwrap();
            profiles::refresh_rows(&mut test.app);
            let title = format!("Profile: {name}");
            let rows = crate::commands::palette(&test.app);
            let row = rows.iter().find(|row| row.title == title).expect("the legacy profile is listed");
            test.command(row.id.as_str());
            assert_eq!(test.app.profiles().slug, slug);
        }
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
        use crate::kit::{fonts, theme::{self, TextRole}};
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

        test.send(Message::from(crate::settings::appearance::Msg::RescanFonts));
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
}
