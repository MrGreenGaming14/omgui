//! Manage profiles and portable profile archives.

use crate::profiles::StateAccess as _;
use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;

use iced::widget::{Space, column, container, row};
use iced::{Alignment, Element, Fill, Task};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::dialogs;
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{SpaceRole, TextRole, sp};
use omgui_ui_kit::widgets::{self as form, action, badge, confirm, field, icon_button, label, plain, radio, scroll, section, section_header};
use crate::profiles;
use omgui_ui_core::shell;
use omgui_settings::app::{ActivityBarPlacement, Layout, Profile, TilePresentation, valid_slug};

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
    PreviewChatFirst(String),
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
    SetActivityBar(ActivityBarPlacement),
    SetActivityLabels(bool),
    SetCompactSessions(bool),
    SetTranscriptStyle(TilePresentation),
    SetComposerStyle(TilePresentation),
    SetSidebarStyle(TilePresentation),
    SetUsageSummary(bool),
    SetSingleTabHeaders(bool),
    AddActivityPin(String),
    RemoveActivityPin(usize),
    MoveActivityPin(usize, usize),
    ResetActivityPins,
}

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[doc(hidden)]
pub fn own(msg: Msg) -> Message { Message::from(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("profiles.open", "Profiles settings", "Commands", |app, _| open(app)),
    Command::new("profile.new", "New profile from current", "Profiles", |app, _| create_from_current(app, None)),
    Command::new("profile.preview-chat-first", "Make chat-first preview of current profile", "Profiles", |app, _| {
        let slug = app.profiles().slug.clone();
        create_profile(app, &slug, CopyKind::ChatFirst);
        Task::none()
    }),
    Command::new("profile.export", "Export profile…", "Profiles", |app, _| export(app)),
    Command::new("profile.import", "Import profile…", "Profiles", |app, _| import(app)),
    Command::new("profile.switch.", "", "Profiles", |app, slug| profiles::switch(app, slug, false)).hidden(),
    Command::new("profile.", "", "Profiles", |app, slug| profiles::switch(app, slug, false))
        .each(|app| app.profiles().rows.iter().map(|(slug, name)| {
            let arg = match slug.as_str() {
                "new" | "import" | "export" | "preview-chat-first" => format!("switch.{slug}"),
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
        Msg::Duplicate(slug) => create_profile(app, &slug, CopyKind::Duplicate(copy_name(app, &slug))),
        Msg::PreviewChatFirst(slug) => create_profile(app, &slug, CopyKind::ChatFirst),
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
        Msg::SetActivityBar(placement) => set_profile_option(app, |p| &mut p.activity_bar, placement),
        Msg::SetActivityLabels(show) => set_profile_option(app, |p| &mut p.activity_labels, show),
        Msg::SetCompactSessions(compact) => set_profile_option(app, |p| &mut p.compact_sessions, compact),
        Msg::SetTranscriptStyle(style) => set_profile_option(app, |p| &mut p.transcript_style, style),
        Msg::SetComposerStyle(style) => set_profile_option(app, |p| &mut p.composer_style, style),
        Msg::SetSidebarStyle(style) => set_profile_option(app, |p| &mut p.sidebar_style, style),
        Msg::SetUsageSummary(show) => set_profile_option(app, |p| &mut p.show_usage_summary, show),
        Msg::SetSingleTabHeaders(show) => set_profile_option(app, |p| &mut p.show_single_tab, show),
        Msg::AddActivityPin(id) => {
            if !app.profiles().profile.activity_pins.contains(&id)
                && shell::activity_kinds(app).into_iter().any(|(kind, ..)| kind == id.as_str())
            {
                app.profiles_mut().profile.activity_pins.push(id);
                profiles::mark_dirty(app);
            }
        }
        Msg::RemoveActivityPin(index) => {
            let pins = &mut app.profiles_mut().profile.activity_pins;
            if index < pins.len() {
                pins.remove(index);
                profiles::mark_dirty(app);
            }
        }
        Msg::MoveActivityPin(from, to) => {
            let pins = &mut app.profiles_mut().profile.activity_pins;
            if from != to && from < pins.len() && to < pins.len() {
                form::move_item(pins, from, to);
                profiles::mark_dirty(app);
            }
        }
        Msg::ResetActivityPins => {
            let pins = &mut app.profiles_mut().profile.activity_pins;
            if !default_pins(pins) {
                *pins = Profile::default_activity_pins();
                profiles::mark_dirty(app);
            }
        }
    }
    Task::none()
}

fn set_profile_option<T: PartialEq>(app: &mut App, field: impl FnOnce(&mut Profile) -> &mut T, value: T) {
    let option = field(&mut app.profiles_mut().profile);
    if *option != value {
        *option = value;
        profiles::mark_dirty(app);
    }
}

fn copy_name(app: &App, slug: &str) -> String {
    app.profiles().rows.iter().find(|(s, _)| s == slug).map(|(_, name)| format!("{name} copy")).unwrap_or_else(|| format!("{slug} copy"))
}

fn create_from_current(app: &mut App, name: Option<String>) -> Task<Message> {
    let name = name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| copy_name(app, &app.profiles().slug));
    let slug = app.profiles().slug.clone();
    create_profile(app, &slug, CopyKind::Duplicate(name));
    Task::none()
}

enum CopyKind {
    Duplicate(String),
    ChatFirst,
}

fn create_profile(app: &mut App, slug: &str, kind: CopyKind) {
    let mut source = if slug == app.profiles().slug {
        profiles::snapshot(app)
    } else {
        match app.profiles().store.load(slug) {
            Ok(profile) => profile,
            Err(error) => { app.notify(format!("Can't load {slug}: {error}")); return; }
        }
    };
    let (name, hint) = match kind {
        CopyKind::Duplicate(name) => (name, ""),
        CopyKind::ChatFirst => {
            source.chat_first = true;
            source.layout = Layout { windows: std::mem::take(&mut source.layout.windows), ..Layout::chat_first() };
            (format!("{} Chat-first Preview", source.name), " — select Switch to try it")
        }
    };
    match app.profiles().store.create_from(&name, &source, slug) {
        Ok(created) => {
            profiles::refresh_rows(app);
            app.notify(format!("Created profile {created}{hint}"));
        }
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
        section(None, "Workspace layout", workspace_body(app)),
        discard_banner(app),
    ].spacing(sp(SpaceRole::M)))
}

fn default_pins(pins: &[String]) -> bool {
    pins.iter().map(String::as_str).eq(Profile::DEFAULT_ACTIVITY_PINS)
}

#[derive(Clone, PartialEq)]
struct PinChoice<'a> {
    id: Cow<'a, str>,
    title: &'a str,
    icon: Option<Icon>,
}

impl fmt::Display for PinChoice<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.title, self.id)
    }
}

fn presentation_control(
    name: &'static str,
    compact: &'static str,
    detailed: &'static str,
    current: TilePresentation,
    on: fn(TilePresentation) -> Msg,
) -> Element<'static, Message> {
    use TilePresentation::{Compact, Detailed, Preset};
    let choices = row([("Follow preset", Preset), (compact, Compact), (detailed, Detailed)].into_iter().map(|(label, style)| {
        radio(label, style, Some(current), move |style| own(on(style))).into()
    })).spacing(sp(SpaceRole::M)).wrap();
    column![plain(name, TextRole::Label), choices].spacing(sp(SpaceRole::Xs)).into()
}

pub fn activity_pins_view(app: &App) -> Element<'_, Message> {
    let profile = &app.profiles().profile;
    use ActivityBarPlacement::{Auto, Bottom, Hidden, Left, Right, Top};
    let placements = row([
        ("Automatic", Auto), ("Left", Left), ("Right", Right),
        ("Top", Top), ("Bottom", Bottom), ("Hidden", Hidden),
    ].into_iter().map(|(name, placement)| {
        radio(name, placement, Some(profile.activity_bar), |placement| own(Msg::SetActivityBar(placement))).into()
    })).spacing(sp(SpaceRole::M)).wrap();
    let pins = &profile.activity_pins;
    let mut choices: Vec<_> = shell::activity_kinds(app).into_iter().map(|(id, title, icon)| PinChoice { id, title, icon }).collect();
    let mut rows = column(pins.iter().enumerate().map(|(i, id)| {
        let (title, icon) = choices.iter().find(|kind| kind.id.as_ref() == id.as_str())
            .map_or(("Unavailable shortcut", None), |kind| (kind.title, kind.icon));
        let name = column![plain(title, TextRole::Body), label(id.as_str(), TextRole::Caption, Tone::Muted)];
        let name = row![icon.map(|icon| tinted(icon, TextRole::Body, Tone::Muted)), name]
            .spacing(sp(SpaceRole::S)).align_y(Alignment::Center).width(Fill);
        let controls = row![
            form::reorder(i, pins.len(), &|from, to| own(Msg::MoveActivityPin(from, to))),
            icon_button(Icon::X, "Remove shortcut", Some(own(Msg::RemoveActivityPin(i)))),
        ].align_y(Alignment::Center);
        container(row![name, controls].spacing(sp(SpaceRole::S)).align_y(Alignment::Center))
            .width(Fill).padding(sp(SpaceRole::S)).style(style::container(Surface::Card)).into()
    })).spacing(sp(SpaceRole::Xs));
    if pins.is_empty() {
        rows = rows.push(label("No activity bar shortcuts.", TextRole::Body, Tone::Muted));
    }
    choices.retain(|choice| !pins.iter().any(|pin| pin.as_str() == choice.id.as_ref()));
    let add = if choices.is_empty() {
        label("All available shortcuts are pinned.", TextRole::Caption, Tone::Muted).into()
    } else {
        form::pick(choices, None, "Add a shortcut…", |choice: PinChoice<'_>| own(Msg::AddActivityPin(choice.id.into_owned())))
    };
    let reset = action("Reset shortcuts", ButtonKind::Ghost, (!default_pins(pins)).then(|| own(Msg::ResetActivityPins)));
    scroll(column![
        section_header("Activity bar placement", []),
        placements,
        form::check(profile.activity_labels, "Show text labels on the activity bar", |show| own(Msg::SetActivityLabels(show))),
        form::check(profile.compact_sessions, "Collapse the sessions sidebar in narrow windows", |compact| own(Msg::SetCompactSessions(compact))),
        section_header("Tile appearance", []),
        presentation_control("Transcript", "Quiet", "Detailed", profile.transcript_style, Msg::SetTranscriptStyle),
        presentation_control("Composer", "Compact", "Full controls", profile.composer_style, Msg::SetComposerStyle),
        presentation_control("Sidebar", "Compact", "Directory", profile.sidebar_style, Msg::SetSidebarStyle),
        form::check(profile.show_usage_summary, "Show highest usage in the compact sidebar", |show| own(Msg::SetUsageSummary(show))),
        form::check(profile.show_single_tab, "Show tab headers on single-tile panes", |show| own(Msg::SetSingleTabHeaders(show))),
        section_header("Activity bar shortcuts", [reset.into()]),
        label("Choose which views and actions appear on the activity bar for this profile. Use the arrows to change their order.", TextRole::Caption, Tone::Muted),
        add,
        rows,
    ].spacing(sp(SpaceRole::S)))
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
    let title = row![plain(name, TextRole::Body)].spacing(sp(SpaceRole::Xs));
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
    actions.push(action("Make chat-first preview", ButtonKind::Ghost, Some(own(Msg::PreviewChatFirst(slug.to_owned())))).into());
    actions.push(action("Rename", ButtonKind::Ghost, Some(own(Msg::AskRename(slug.to_owned())))).into());
    if !active { actions.push(action("Delete", ButtonKind::Ghost, Some(own(Msg::AskDelete(slug.to_owned())))).into()); }
    let body = column![title, row(actions).spacing(sp(SpaceRole::S)).wrap()].spacing(sp(SpaceRole::Xs));
    let prompt = app.profile_ui().confirming_delete.as_ref().is_some_and(|c| c == slug)
        .then(|| confirm(format!("Delete profile {name}?"), "Delete", "Cancel", Some(own(Msg::Delete)), own(Msg::CancelDelete)));
    container(column![body, prompt].spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).width(Fill).style(style::container(if active { Surface::Raised } else { Surface::Card })).into()
}

fn new_body(app: &App) -> Element<'_, Message> {
    row![field("Profile name…", &app.profile_ui().new_name, move |value| own(Msg::NewName(value))), action("New from current", ButtonKind::Primary, Some(own(Msg::NewFromCurrent)))]
        .spacing(sp(SpaceRole::S))
        .align_y(Alignment::Center)
        .into()
}

fn workspace_body(app: &App) -> Element<'_, Message> {
    let arrange = if app.shell.arranging_tiles { "Finish arranging tiles" } else { "Arrange tiles" };
    column![
        label("Open a tile from Panels, then choose Arrange tiles to move or resize it.", TextRole::Caption, Tone::Muted),
        row![
            action(arrange, ButtonKind::Secondary, Some(Message::Run("layout.arrange.toggle".into()))),
            action("Activity bar and tiles…", ButtonKind::Ghost, Some(Message::Run("activity.pins.open".into()))),
            action("Appearance…", ButtonKind::Ghost, Some(Message::Run("appearance.open".into()))),
            action("Custom buttons…", ButtonKind::Ghost, Some(Message::Run("tab.buttons".into()))),
        ].spacing(sp(SpaceRole::S)).wrap(),
    ].spacing(sp(SpaceRole::S)).into()
}

fn discard_banner(app: &App) -> Element<'_, Message> {
    if app.profiles().discard_target.is_none() { return Space::new().height(0.0).into(); }
    row![plain("Unsaved edits block the switch.", TextRole::Caption), Space::new().width(Fill), action("Discard unsaved edits and switch", ButtonKind::Danger, Some(own(Msg::DiscardAndSwitch)))]
        .spacing(sp(SpaceRole::S))
        .align_y(Alignment::Center)
        .into()
}
