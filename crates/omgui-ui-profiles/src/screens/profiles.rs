//! Manage profiles and portable profile archives.

use crate::profiles::StateAccess as _;
use std::path::PathBuf;

use iced::widget::{Space, column, container, row};
use iced::{Alignment, Element, Fill, Task};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::dialogs;
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp};
use omgui_ui_kit::widgets::{action, badge, confirm, field, label, plain, scroll, section, section_header};
use crate::profiles;
use omgui_ui_core::shell;
use omgui_settings::app::valid_slug;

const EXTENSION: &str = "omgui-profile";
const PATTERN: &str = "*.omgui-profile";

#[derive(Default)]
pub struct State {
    new_name: String,
    renaming: Option<(String, String)>,
    confirming_delete: Option<String>,
    #[doc(hidden)]
    pub imported: Option<(String, String)>,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn profile_ui(&self) -> &State;
    fn profile_ui_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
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
    RenameDraft(String),
    Rename,
    CancelRename,
    AskDelete(String),
    Delete,
    CancelDelete,
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[doc(hidden)]
pub fn own(msg: Msg) -> Message { Message::from(msg) }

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
    Command::new("button.", "", "Buttons", crate::script::run)
        .each(button_rows),
];

fn button_rows(app: &App) -> Vec<(String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    app.profiles().profile.buttons.iter().filter(|button| seen.insert(button.id.clone())).map(|button| (button.id.clone(), format!("Button: {}", button.label))).collect()
}

pub fn open(app: &mut App) -> Task<Message> {
    app.shell.windows.overlay = None;
    shell::open_tab(app, "profiles")
}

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
        Msg::RenameDraft(name) => {
            if let Some((_, draft)) = &mut app.profile_ui_mut().renaming { *draft = name; }
        }
        Msg::Rename => {
            if let Some((slug, name)) = app.profile_ui_mut().renaming.take() { rename(app, &slug, &name); }
        }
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

#[doc(hidden)]
pub fn export_after_choice(app: &App, choice: impl Future<Output = Result<Option<PathBuf>, String>> + Send + 'static) -> Task<Message> {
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
    omgui_ui_core::app::task(dialogs::open_file(app.shell.workspace.cwd.clone(), PATTERN), |path| own(Msg::ImportChosen(path)))
}

pub fn import_path(app: &mut App, path: PathBuf) -> Task<Message> {
    let store = app.profiles().store.clone();
    omgui_ui_core::app::task(async move {
        tokio::task::spawn_blocking(move || store.import(&path).map_err(|error| format!("Can't import {}: {error}", path.display())))
            .await.map_err(|error| format!("Can't import profile: {error}"))?
    }, |result| own(Msg::Imported(result)))
}

pub fn import_notice(app: &App) -> Option<Element<'_, Message>> {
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
    if let Some((renaming, draft)) = &app.profile_ui().renaming
        && renaming == slug
    {
        let input = field("Name", draft, |value| own(Msg::RenameDraft(value))).id("profile-rename").on_submit(own(Msg::Rename));
        let save = action("Save", ButtonKind::Primary, Some(own(Msg::Rename)));
        let cancel = action("Cancel", ButtonKind::Ghost, Some(own(Msg::CancelRename)));
        return row![title.width(Fill), input, save, cancel].spacing(sp(SpaceRole::S)).align_y(Alignment::Center).into();
    }
    let mut actions = vec![action("Duplicate", ButtonKind::Ghost, Some(own(Msg::Duplicate(slug.to_owned())))).into()];
    if !active { actions.insert(0, action("Switch", ButtonKind::Secondary, Some(own(Msg::Switch(slug.to_owned())))).into()); }
    actions.push(action("Rename", ButtonKind::Ghost, Some(own(Msg::AskRename(slug.to_owned())))).into());
    if !active { actions.push(action("Delete", ButtonKind::Ghost, Some(own(Msg::AskDelete(slug.to_owned())))).into()); }
    let row = row![title.width(Fill), row(actions).spacing(sp(SpaceRole::S))].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    let prompt = app.profile_ui().confirming_delete.as_ref().is_some_and(|c| c == slug)
        .then(|| confirm(format!("Delete profile {name}?"), "Delete", "Cancel", Some(own(Msg::Delete)), own(Msg::CancelDelete)));
    container(column![row, prompt].spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).style(style::container(if active { Surface::Raised } else { Surface::Card })).into()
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
