//! Profiles tile (#486): switch profiles, New from current, Duplicate,
//! Rename, Delete (confirm) and Open folder.

use iced::widget::{Space, column, container, row};
use iced::{Alignment, Element, Fill, Task};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::{action, badge, confirm, field, plain, scroll, section, section_header};
use crate::profiles;
use crate::shell;
use omgui_settings::app::valid_slug;

#[derive(Default)]
pub struct State {
    new_name: String,
    renaming: Option<(String, String)>,
    confirming_delete: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Msg {
    NewName(String),
    NewFromCurrent,
    Duplicate(String),
    Switch(String),
    DiscardAndSwitch,
    OpenFolder,
    AskRename(String),
    Rename(String, String),
    CancelRename,
    AskDelete(String),
    Delete,
    CancelDelete,
}

fn own(msg: Msg) -> Message { Message::Profiles(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("profiles.open", "Profiles settings", "Commands", |app, _| open(app)),
    Command::new("profile.new", "New profile from current", "Profiles", |app, _| create_from_current(app, None)),
    Command::new("profile.", "", "Profiles", |app, slug| profiles::switch(app, slug, false))
        .each(|app| app.profiles.rows.iter().map(|(slug, name)| (slug.clone(), format!("Profile: {name}"))).collect()),
    Command::new("button.", "", "Buttons", |app, id| crate::script::run(app, id))
        .each(button_rows),
];

fn button_rows(app: &App) -> Vec<(String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    app.profiles.profile.buttons.iter().filter(|button| seen.insert(button.id.clone())).map(|button| (button.id.clone(), format!("Button: {}", button.label))).collect()
}

pub fn open(app: &mut App) -> Task<Message> { shell::open_tab(app, "profiles") }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::NewName(name) => app.profile_ui.new_name = name,
        Msg::NewFromCurrent => return create_from_current(app, Some(app.profile_ui.new_name.clone())),
        Msg::Duplicate(slug) => duplicate(app, &slug),
        Msg::Switch(slug) => return profiles::switch(app, &slug, false),
        Msg::DiscardAndSwitch => {
            let Some(target) = app.profiles.discard_target.take() else { return Task::none() };
            return profiles::switch(app, &target, true);
        }
        Msg::OpenFolder => open_folder(app),
        Msg::AskRename(slug) => {
            let current = app.profiles.rows.iter().find(|(s, _)| s == &slug).map(|(_, name)| name.clone()).unwrap_or_else(|| slug.clone());
            app.profile_ui.renaming = Some((slug, current));
        }
        Msg::Rename(slug, name) => rename(app, &slug, &name),
        Msg::CancelRename => app.profile_ui.renaming = None,
        Msg::AskDelete(slug) => ask_delete(app, slug),
        Msg::Delete => {
            let Some(slug) = app.profile_ui.confirming_delete.take() else { return Task::none() };
            delete(app, &slug);
        }
        Msg::CancelDelete => app.profile_ui.confirming_delete = None,
    }
    Task::none()
}

fn copy_name(app: &App, slug: &str) -> String {
    app.profiles.rows.iter().find(|(s, _)| s == slug).map(|(_, name)| format!("{name} copy")).unwrap_or_else(|| format!("{slug} copy"))
}

fn create_from_current(app: &mut App, name: Option<String>) -> Task<Message> {
    let name = name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| copy_name(app, &app.profiles.slug));
    let slug = app.profiles.slug.clone();
    create_profile(app, &slug, name);
    Task::none()
}

fn duplicate(app: &mut App, slug: &str) { create_profile(app, slug, copy_name(app, slug)) }

fn create_profile(app: &mut App, slug: &str, name: String) {
    let source = if slug == app.profiles.slug {
        profiles::snapshot(app)
    } else {
        match app.profiles.store.load(slug) {
            Ok(profile) => profile,
            Err(error) => { app.notify(format!("Can't load {slug}: {error}")); return; }
        }
    };
    match app.profiles.store.create_from(&name, &source, slug) {
        Ok(created) => { profiles::refresh_rows(app); app.notify(format!("Created profile {created}")); }
        Err(error) => app.notify(format!("Can't create profile: {error}")),
    }
}

fn rename(app: &mut App, slug: &str, name: &str) {
    let saved = if slug == app.profiles.slug {
        profiles::rename_active(app, name);
        Ok(())
    } else {
        app.profiles.store.rename(slug, name)
    };
    app.profile_ui.renaming = None;
    match saved {
        Ok(()) => profiles::refresh_rows(app),
        Err(error) => app.notify(format!("Can't rename {slug}: {error}")),
    }
}

fn ask_delete(app: &mut App, slug: String) {
    if slug == app.profiles.slug { app.notify(format!("profile `{slug}` is active and can't be deleted")); }
    else if app.profiles.rows.len() <= 1 { app.notify("refusing to delete the last profile"); }
    else { app.profile_ui.confirming_delete = Some(slug); }
}

fn delete(app: &mut App, slug: &str) {
    match app.profiles.store.delete(slug, &app.profiles.slug) {
        Ok(()) => profiles::refresh_rows(app),
        Err(error) => app.notify(format!("Can't delete {slug}: {error}")),
    }
}

fn open_folder(app: &mut App) {
    let slug = &app.profiles.slug;
    if !valid_slug(slug) { app.notify(format!("Can't open the folder of invalid profile slug {slug:?}")); return; }
    let dir = app.profiles.store.dir(slug);
    app.report("Can't open the profile folder", app.services.opener.open_directory(&dir));
}

pub fn view(app: &App) -> Element<'_, Message> {
    scroll(column![
        profiles_body(app),
        section(None, "New profile", new_body(app)),
        discard_banner(app),
    ].spacing(sp(SpaceRole::M)))
}

fn profiles_body(app: &App) -> Element<'_, Message> {
    let rows = column(app.profiles.rows.iter().map(|(slug, name)| row_view(app, slug, name))).spacing(sp(SpaceRole::S));
    column![section_header("Profiles", [action("Open folder", ButtonKind::Ghost, Some(own(Msg::OpenFolder))).into()]), rows].spacing(sp(SpaceRole::S)).into()
}

fn row_view<'a>(app: &'a App, slug: &'a str, name: &'a str) -> Element<'a, Message> {
    let active = slug == app.profiles.slug;
    let title = row![plain(name, TextRole::Body)];
    let title = if active { title.push(badge("Active", Tone::Ok)) } else { title };
    if let Some((renaming, draft)) = &app.profile_ui.renaming {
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
    if app.profile_ui.confirming_delete.as_ref().is_some_and(|c| c == slug) {
        row = row.push(confirm(format!("Delete profile {name}?"), "Delete", Some(own(Msg::Delete)), own(Msg::CancelDelete)));
    }
    container(row).padding(sp(SpaceRole::S)).style(style::container(if active { Surface::Raised } else { Surface::Card })).into()
}

fn new_body(app: &App) -> Element<'_, Message> {
    row![field("Profile name…", &app.profile_ui.new_name, move |value| own(Msg::NewName(value))), action("New from current", ButtonKind::Primary, Some(own(Msg::NewFromCurrent)))]
        .spacing(sp(SpaceRole::S))
        .align_y(Alignment::Center)
        .into()
}

fn discard_banner(app: &App) -> Element<'_, Message> {
    if app.profiles.discard_target.is_none() { return Space::new().height(0.0).into(); }
    row![plain("Unsaved edits block the switch.", TextRole::Caption), Space::new().width(Fill), action("Discard unsaved edits and switch", ButtonKind::Danger, Some(own(Msg::DiscardAndSwitch)))]
        .spacing(sp(SpaceRole::S))
        .align_y(Alignment::Center)
        .into()
}

#[cfg(test)]
mod tests {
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
        (App::test_with_opener("fake", Arc::new(CapturingOpener(Arc::clone(&opened)))), opened)
    }

    #[test]
    fn tile_opens_and_new_from_current_creates_a_profile() {
        let mut test = App::test("fake");
        test.command("profiles.open");
        tap(&mut test, "New from current");
        assert!(notice(&test).contains("Created profile default-copy"), "notice names the slug: {}", notice(&test));
    }

    #[test]
    fn tile_switch_changes_the_active_profile() {
        let mut test = App::test("fake");
        let slug = test.app.profiles.store.create("Other", &Profile { name: "Other".into(), ..Default::default() }).unwrap();
        assert_eq!(slug, "other");
        crate::profiles::refresh_rows(&mut test.app);
        tap(&mut test, "Switch");
        assert_eq!(test.app.profiles.slug, "other", "notice: {}", notice(&test));
    }

    #[derive(Default)]
    struct CapturingOpener(Arc<Mutex<Vec<PathBuf>>>);

    impl UrlOpener for CapturingOpener {
        fn open_url(&self, _url: &str) -> Result<()> { fail(Errc::Unsupported, "no web opening in tests") }
        fn open_directory(&self, path: &Path) -> Result<()> {
            self.0.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }
    }

    #[test]
    fn open_folder_opens_the_active_profiles_directory_scoped_to_the_store() {
        let (mut test, opened) = opener_app();
        test.command("profiles.open");
        tap(&mut test, "Open folder");
        let paths = opened.lock().unwrap();
        assert_eq!(paths.len(), 1, "the opener was called exactly once");
        let expected = test.app.profiles.store.dir(&test.app.profiles.slug);
        assert_eq!(&paths[0], &expected, "the opened path is the active profile's own directory");
        assert!(paths[0].starts_with(test.app.profiles.store.dir("")), "the opened path stays inside the profiles store");
    }

    #[test]
    fn open_folder_refuses_an_invalid_configured_slug() {
        let (mut test, opened) = opener_app();
        test.app.profiles.slug = "../escape".to_owned();
        test.command("profiles.open");
        tap(&mut test, "Open folder");
        assert!(opened.lock().unwrap().is_empty(), "no directory is opened for an invalid slug");
        assert!(notice(&test).contains("invalid profile slug"), "notice: {}", notice(&test));
    }
}
