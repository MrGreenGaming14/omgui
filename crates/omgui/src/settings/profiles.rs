//! Manage profiles and portable profile archives.

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;

use iced::widget::{Space, column, container, row};
use iced::{Alignment, Element, Fill, Task};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::dialogs;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::{self as form, action, badge, confirm, field, icon_button, label, plain, radio, scroll, section, section_header};
use crate::profiles;
use crate::shell;
use omgui_settings::app::{ActivityBarPlacement, Layout, Profile, TilePresentation, valid_slug};

const EXTENSION: &str = "omgui-profile";
const PATTERN: &str = "*.omgui-profile";

#[derive(Default)]
pub struct State {
    new_name: String,
    renaming: Option<(String, String)>,
    confirming_delete: Option<String>,
    imported: Option<(String, String)>,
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
    Rename(String, String),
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
    SetSingleTabHeaders(bool),
    AddActivityPin(String),
    RemoveActivityPin(usize),
    MoveActivityPin(usize, usize),
    ResetActivityPins,
}

fn own(msg: Msg) -> Message { Message::Profiles(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("profiles.open", "Profiles settings", "Commands", |app, _| open(app)),
    Command::new("activity.pins.open", "Customize activity bar shortcuts", "Settings", |app, _| {
        use shell::windows::{Msg, SettingsTab, update};
        update(app, Msg::OpenSettings(SettingsTab::Workspace))
    }),
    Command::new("profile.new", "New profile from current", "Profiles", |app, _| create_from_current(app, None)),
    Command::new("profile.preview-chat-first", "Make chat-first preview of current profile", "Profiles", |app, _| {
        let slug = app.profiles.slug.clone();
        create_profile(app, &slug, CopyKind::ChatFirst);
        Task::none()
    }),
    Command::new("profile.export", "Export profile…", "Profiles", |app, _| export(app)),
    Command::new("profile.import", "Import profile…", "Profiles", |app, _| import(app)),
    Command::new("profile.switch.", "", "Profiles", |app, slug| profiles::switch(app, slug, false)).hidden(),
    Command::new("profile.", "", "Profiles", |app, slug| profiles::switch(app, slug, false))
        .each(|app| app.profiles.rows.iter().map(|(slug, name)| {
            let arg = match slug.as_str() {
                "new" | "import" | "export" | "preview-chat-first" => format!("switch.{slug}"),
                _ => slug.clone(),
            };
            (arg, format!("Profile: {name}"))
        }).collect()),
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
        Msg::Duplicate(slug) => create_profile(app, &slug, CopyKind::Duplicate(copy_name(app, &slug))),
        Msg::PreviewChatFirst(slug) => create_profile(app, &slug, CopyKind::ChatFirst),
        Msg::Switch(slug) => return profiles::switch(app, &slug, false),
        Msg::DiscardAndSwitch => {
            let Some(target) = app.profiles.discard_target.take() else { return Task::none() };
            return profiles::switch(app, &target, true);
        }
        Msg::OpenFolder => {
            let slug = &app.profiles.slug;
            if !valid_slug(slug) { app.notify(format!("Can't open the folder of invalid profile slug {slug:?}")); }
            else { app.report("Can't open the profile folder", app.services.opener.open_directory(&app.profiles.store.dir(slug))); }
        }
        Msg::Export => return export(app),
        Msg::Import => return import(app),
        Msg::ImportChosen(Some(path)) => return import_path(app, path),
        Msg::ImportChosen(None) => {}
        Msg::Imported((slug, warnings)) => {
            profiles::refresh_rows(app);
            let fonts = shell::rescan_themes(app);
            let notice = with_warnings(format!("Imported profile {slug}"), warnings);
            app.profile_ui.imported = Some((slug, notice));
            return fonts;
        }
        Msg::SwitchImported => {
            if let Some((slug, _)) = app.profile_ui.imported.take() {
                return profiles::switch(app, &slug, false);
            }
        }
        Msg::DismissImport => app.profile_ui.imported = None,
        Msg::AskRename(slug) => {
            let current = app.profiles.rows.iter().find(|(s, _)| s == &slug).map(|(_, name)| name.clone()).unwrap_or_else(|| slug.clone());
            app.profile_ui.renaming = Some((slug, current));
        }
        Msg::Rename(slug, name) => rename(app, &slug, &name),
        Msg::CancelRename => app.profile_ui.renaming = None,
        Msg::AskDelete(slug) => {
            if slug == app.profiles.slug { app.notify(format!("profile `{slug}` is active and can't be deleted")); }
            else if app.profiles.rows.len() <= 1 { app.notify("refusing to delete the last profile"); }
            else { app.profile_ui.confirming_delete = Some(slug); }
        }
        Msg::Delete => {
            let Some(slug) = app.profile_ui.confirming_delete.take() else { return Task::none() };
            match app.profiles.store.delete(&slug, &app.profiles.slug) {
                Ok(()) => profiles::refresh_rows(app),
                Err(error) => app.notify(format!("Can't delete {slug}: {error}")),
            }
        }
        Msg::CancelDelete => app.profile_ui.confirming_delete = None,
        Msg::SetActivityBar(placement) => {
            if app.profiles.profile.activity_bar != placement {
                app.profiles.profile.activity_bar = placement;
                profiles::mark_dirty(app);
            }
        }
        Msg::SetActivityLabels(show) => {
            if app.profiles.profile.activity_labels != show {
                app.profiles.profile.activity_labels = show;
                profiles::mark_dirty(app);
            }
        }
        Msg::SetCompactSessions(compact) => {
            if app.profiles.profile.compact_sessions != compact {
                app.profiles.profile.compact_sessions = compact;
                profiles::mark_dirty(app);
            }
        }
        Msg::SetTranscriptStyle(style) => {
            if app.profiles.profile.transcript_style != style {
                app.profiles.profile.transcript_style = style;
                profiles::mark_dirty(app);
            }
        }
        Msg::SetComposerStyle(style) => {
            if app.profiles.profile.composer_style != style {
                app.profiles.profile.composer_style = style;
                profiles::mark_dirty(app);
            }
        }
        Msg::SetSidebarStyle(style) => {
            if app.profiles.profile.sidebar_style != style {
                app.profiles.profile.sidebar_style = style;
                profiles::mark_dirty(app);
            }
        }
        Msg::SetSingleTabHeaders(show) => {
            if app.profiles.profile.show_single_tab != show {
                app.profiles.profile.show_single_tab = show;
                profiles::mark_dirty(app);
            }
        }
        Msg::AddActivityPin(id) => {
            if !app.profiles.profile.activity_pins.contains(&id) && activity_kinds(app).any(|(kind, ..)| kind == id.as_str()) {
                app.profiles.profile.activity_pins.push(id);
                profiles::mark_dirty(app);
            }
        }
        Msg::RemoveActivityPin(index) => {
            let pins = &mut app.profiles.profile.activity_pins;
            if index < pins.len() {
                pins.remove(index);
                profiles::mark_dirty(app);
            }
        }
        Msg::MoveActivityPin(from, to) => {
            let pins = &mut app.profiles.profile.activity_pins;
            if from != to && from < pins.len() && to < pins.len() {
                form::move_item(pins, from, to);
                profiles::mark_dirty(app);
            }
        }
        Msg::ResetActivityPins => {
            let pins = &mut app.profiles.profile.activity_pins;
            if !default_pins(pins) {
                *pins = Profile::default_activity_pins();
                profiles::mark_dirty(app);
            }
        }
    }
    Task::none()
}

fn copy_name(app: &App, slug: &str) -> String {
    app.profiles.rows.iter().find(|(s, _)| s == slug).map(|(_, name)| format!("{name} copy")).unwrap_or_else(|| format!("{slug} copy"))
}

fn create_from_current(app: &mut App, name: Option<String>) -> Task<Message> {
    let name = name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| copy_name(app, &app.profiles.slug));
    let slug = app.profiles.slug.clone();
    create_profile(app, &slug, CopyKind::Duplicate(name));
    Task::none()
}

enum CopyKind {
    Duplicate(String),
    ChatFirst,
}

fn create_profile(app: &mut App, slug: &str, kind: CopyKind) {
    let mut source = if slug == app.profiles.slug {
        profiles::snapshot(app)
    } else {
        match app.profiles.store.load(slug) {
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
    match app.profiles.store.create_from(&name, &source, slug) {
        Ok(created) => {
            profiles::refresh_rows(app);
            app.notify(format!("Created profile {created}{hint}"));
        }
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


fn with_warnings(mut message: String, warnings: Vec<String>) -> String {
    for warning in warnings {
        message.push_str("; ");
        message.push_str(&warning);
    }
    message
}

fn export(app: &App) -> Task<Message> {
    let start = app.shell.workspace.cwd.clone();
    let name = format!("{}.{}", app.profiles.slug, EXTENSION);
    export_after_choice(app, async move { dialogs::save_file(start, &name).await })
}

fn export_after_choice(app: &App, choice: impl Future<Output = Result<Option<PathBuf>, String>> + Send + 'static) -> Task<Message> {
    let store = app.profiles.store.clone();
    let slug = app.profiles.slug.clone();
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
    let store = app.profiles.store.clone();
    crate::app::task(async move {
        tokio::task::spawn_blocking(move || store.import(&path).map_err(|error| format!("Can't import {}: {error}", path.display())))
            .await.map_err(|error| format!("Can't import profile: {error}"))?
    }, |result| own(Msg::Imported(result)))
}

pub(crate) fn import_notice(app: &App) -> Option<Element<'_, Message>> {
    let (_, notice) = app.profile_ui.imported.as_ref()?;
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

fn activity_kinds(app: &App) -> impl Iterator<Item = (Cow<'_, str>, &str, Option<Icon>)> + '_ {
    shell::workbench::ACTIONS.iter().map(|&(id, title, icon)| (Cow::Borrowed(id), title, Some(icon)))
        .chain(shell::tiles::kinds(app))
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

pub(crate) fn activity_pins_view(app: &App) -> Element<'_, Message> {
    let profile = &app.profiles.profile;
    use ActivityBarPlacement::{Auto, Bottom, Hidden, Left, Right, Top};
    let placements = row([
        ("Automatic", Auto), ("Left", Left), ("Right", Right),
        ("Top", Top), ("Bottom", Bottom), ("Hidden", Hidden),
    ].into_iter().map(|(name, placement)| {
        radio(name, placement, Some(profile.activity_bar), |placement| own(Msg::SetActivityBar(placement))).into()
    })).spacing(sp(SpaceRole::M)).wrap();
    let pins = &profile.activity_pins;
    let mut choices: Vec<_> = activity_kinds(app).map(|(id, title, icon)| PinChoice { id, title, icon }).collect();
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
        form::check(profile.show_single_tab, "Show tab headers on single-tile panes", |show| own(Msg::SetSingleTabHeaders(show))),
        section_header("Activity bar shortcuts", [reset.into()]),
        label("Choose which views and actions appear on the activity bar for this profile. Use the arrows to change their order.", TextRole::Caption, Tone::Muted),
        add,
        rows,
    ].spacing(sp(SpaceRole::S)))
}

fn profiles_body(app: &App) -> Element<'_, Message> {
    let rows = column(app.profiles.rows.iter().map(|(slug, name)| row_view(app, slug, name))).spacing(sp(SpaceRole::S));
    column![section_header("Profiles", [
        action("Export…", ButtonKind::Ghost, Some(own(Msg::Export))).into(),
        action("Import…", ButtonKind::Ghost, Some(own(Msg::Import))).into(),
        action("Open folder", ButtonKind::Ghost, Some(own(Msg::OpenFolder))).into(),
    ]), rows].spacing(sp(SpaceRole::S)).into()
}

fn row_view<'a>(app: &'a App, slug: &'a str, name: &'a str) -> Element<'a, Message> {
    let active = slug == app.profiles.slug;
    let title = row![plain(name, TextRole::Body)].spacing(sp(SpaceRole::Xs));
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
    actions.push(action("Make chat-first preview", ButtonKind::Ghost, Some(own(Msg::PreviewChatFirst(slug.to_owned())))).into());
    actions.push(action("Rename", ButtonKind::Ghost, Some(own(Msg::AskRename(slug.to_owned())))).into());
    if !active { actions.push(action("Delete", ButtonKind::Ghost, Some(own(Msg::AskDelete(slug.to_owned())))).into()); }
    let mut body = column![title, row(actions).spacing(sp(SpaceRole::S)).wrap()].spacing(sp(SpaceRole::Xs));
    if app.profile_ui.confirming_delete.as_ref().is_some_and(|c| c == slug) {
        body = body.push(confirm(format!("Delete profile {name}?"), "Delete", "Cancel", Some(own(Msg::Delete)), own(Msg::CancelDelete)));
    }
    container(body).padding(sp(SpaceRole::S)).width(Fill).style(style::container(if active { Surface::Raised } else { Surface::Card })).into()
}

fn new_body(app: &App) -> Element<'_, Message> {
    row![field("Profile name…", &app.profile_ui.new_name, move |value| own(Msg::NewName(value))), action("New from current", ButtonKind::Primary, Some(own(Msg::NewFromCurrent)))]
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
            action("Appearance…", ButtonKind::Ghost, Some(Message::Run("appearance.open".into()))),
            action("Custom buttons…", ButtonKind::Ghost, Some(Message::Run("tab.buttons".into()))),
        ].spacing(sp(SpaceRole::S)).wrap(),
    ].spacing(sp(SpaceRole::S)).into()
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
    fn activity_shortcuts_edit_and_reset_only_the_active_profile_while_locked() {
        use omgui_settings::app::{Bar, Place};
        use shell::windows::{Overlay, SettingsTab};

        let mut test = App::test("fake");
        let other = Profile { activity_pins: vec!["usage".into()], ..Profile::default() };
        let store = test.app.profiles.store.clone();
        store.create("Other", &other).unwrap();
        profiles::refresh_rows(&mut test.app);
        test.app.profiles.profile.activity_pins = vec!["chat".into(), "action.settings".into(), "terminal".into()];
        test.app.profiles.profile.bars.push(Bar { id: "review".into(), place: Place::Tile, buttons: Vec::new() });
        test.app.shell.layout_locked = true;
        let layout = test.app.shell.tiles.to_layout();

        test.command("activity.pins.open");
        assert_eq!(test.app.shell.windows.overlay, Some(Overlay::Settings(SettingsTab::Workspace)));
        test.send(own(Msg::SetActivityBar(ActivityBarPlacement::Right)));
        test.send(own(Msg::SetActivityLabels(false)));
        test.send(own(Msg::SetCompactSessions(false)));
        test.send(own(Msg::SetTranscriptStyle(TilePresentation::Compact)));
        test.send(own(Msg::SetComposerStyle(TilePresentation::Detailed)));
        test.send(own(Msg::SetSidebarStyle(TilePresentation::Compact)));
        test.send(own(Msg::SetSingleTabHeaders(false)));
        test.send(own(Msg::AddActivityPin("bar.review".into())));
        test.send(own(Msg::AddActivityPin("bar.review".into())));
        test.send(own(Msg::AddActivityPin("bar.missing".into())));
        test.send(own(Msg::MoveActivityPin(3, 0)));
        test.send(own(Msg::RemoveActivityPin(2)));
        test.send(own(Msg::AddActivityPin("action.configs".into())));
        let edited = ["bar.review", "chat", "terminal", "action.configs"];
        assert_eq!(test.app.profiles.profile.activity_pins, edited);
        assert_eq!(test.app.shell.tiles.to_layout(), layout, "editing shortcuts does not edit the pane layout");

        test.command("profile.other");
        assert_eq!(test.app.profiles.profile.activity_pins, ["usage"]);
        assert_eq!(test.app.profiles.profile.activity_bar, ActivityBarPlacement::Hidden);
        assert_eq!(test.app.profiles.profile.transcript_style, TilePresentation::Preset);
        assert!(test.app.profiles.profile.show_single_tab);
        test.command("profile.default");
        assert_eq!(test.app.profiles.profile.activity_pins, edited);

        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(800.0, 600.0), activity_pins_view(&test.app));
        ui.click("Reset shortcuts").unwrap();
        for message in ui.into_messages() { test.send(message); }

        test.command("profile.other");
        assert_eq!(test.app.profiles.profile.activity_pins, ["usage"]);
        let saved = store.load("default").unwrap();
        assert_eq!(saved.activity_pins, Profile::DEFAULT_ACTIVITY_PINS);
        assert_eq!(saved.activity_bar, ActivityBarPlacement::Right);
        assert!(!saved.activity_labels);
        assert!(!saved.compact_sessions);
        assert_eq!(saved.transcript_style, TilePresentation::Compact);
        assert_eq!(saved.composer_style, TilePresentation::Detailed);
        assert_eq!(saved.sidebar_style, TilePresentation::Compact);
        assert!(!saved.show_single_tab);
    }

    #[test]
    fn profiles_tile_creates_from_current_and_switches() {
        let mut test = App::test("fake");
        let slug = test.app.profiles.store.create("Other", &Profile { name: "Other".into(), ..Default::default() }).unwrap();
        assert_eq!(slug, "other");
        crate::profiles::refresh_rows(&mut test.app);
        test.command("profiles.open");
        tap(&mut test, "Switch");
        assert_eq!(test.app.profiles.slug, "other", "notice: {}", notice(&test));

        tap(&mut test, "New from current");
        assert!(notice(&test).contains("Created profile other-copy"), "notice names the slug: {}", notice(&test));
    }

    #[test]
    fn legacy_profiles_with_reserved_command_slugs_can_still_switch_from_the_palette() {
        let mut test = App::test("fake");
        for slug in ["new", "import", "export", "preview-chat-first"] {
            let name = format!("Legacy {slug}");
            test.app.profiles.store.save(slug, &Profile { name: name.clone(), ..Profile::default() }).unwrap();
            profiles::refresh_rows(&mut test.app);
            let title = format!("Profile: {name}");
            let rows = crate::commands::palette(&test.app);
            let row = rows.iter().find(|row| row.title == title).expect("the legacy profile is listed");
            test.command(row.id.as_str());
            assert_eq!(test.app.profiles.slug, slug);
        }
    }

    #[test]
    fn chat_first_preview_copies_live_profile_without_touching_source_or_trust() {
        use omgui_settings::app::{Bar, Button, Origin, Place};
        use shell::windows::{Detached, Msg as Window};

        let mut test = App::test("fake");
        let store = test.app.profiles.store.clone();
        let script_path = store.dir("default").join("scripts/review.rhai");
        std::fs::create_dir_all(script_path.parent().unwrap()).unwrap();
        std::fs::write(&script_path, r#"notify("Reviewed");"#).unwrap();
        let button = Button {
            id: "review".into(), label: "Review".into(), icon: None, tooltip: None,
            keys: Some("ctrl+shift+r".into()), icon_only: false, steps: Vec::new(),
            script: None, file: Some("review.rhai".into()),
        };
        let bar = Bar { id: "review-tools".into(), place: Place::Composer, buttons: vec![button.id.clone()] };
        test.app.profiles.profile.origin = Origin::Imported;
        test.app.profiles.profile.bars.push(bar);
        profiles::edit_button(&mut test.app, None, button, &["review-tools".into()]).unwrap();
        test.send(Message::Shell(shell::Msg::Window(Window::Detach("files".into()))));
        test.app.services.config.edit(|config| config.approved_scripts.insert("existing-approval".into())).unwrap();
        let config = std::fs::read(test.app.services.config.path()).unwrap();
        let source_bytes = std::fs::read(store.path("default")).unwrap();
        let detached = test.app.shell.windows.detached.clone();
        assert!(detached.iter().any(|(_, what)| matches!(what, Detached::Tab(tab) if tab == "files")));
        let live = profiles::snapshot(&test.app);

        tap(&mut test, "Make chat-first preview");
        let slug = "default-chat-first-preview";
        assert_eq!(test.app.profiles.slug, "default");
        assert_eq!(std::fs::read(test.app.services.config.path()).unwrap(), config);
        assert_eq!(std::fs::read(store.path("default")).unwrap(), source_bytes);
        assert_eq!(test.app.shell.windows.detached, detached);
        assert_eq!(std::fs::read(store.dir(slug).join("scripts/review.rhai")).unwrap(), std::fs::read(script_path).unwrap());
        let copy = store.load(slug).unwrap();
        assert_eq!(copy, Profile {
            name: "Default Chat-first Preview".into(), chat_first: true,
            layout: Layout { windows: live.layout.windows.clone(), ..Layout::chat_first() }, ..live
        });

        test.command("profile.default-chat-first-preview");
        assert_eq!(test.app.profiles.slug, slug);
        assert_eq!(test.app.shell.windows.detached, detached, "the same native window survives the switch");
        assert!(test.app.profiles.programs["review"].is_ok());
        profiles::rename_active(&mut test.app, "Custom preview");
        test.command("profile.default");
        let saved = store.load(slug).unwrap();
        assert_eq!(saved, Profile { name: "Custom preview".into(), ..copy });
    }

    #[test]
    fn chat_first_preview_of_inactive_profile_copies_that_profiles_windows() {
        let mut test = App::test("fake");
        let store = test.app.profiles.store.clone();
        let windows = vec![omgui_settings::app::WindowTab { tab: "usage".into(), width: 480.0, height: 320.0 }];
        let source = Profile {
            name: "Work".into(),
            layout: Layout { windows: windows.clone(), ..Layout::default() },
            ..Profile::default()
        };
        store.save("work", &source).unwrap();
        profiles::refresh_rows(&mut test.app);

        test.send(own(Msg::PreviewChatFirst("work".into())));
        assert_eq!(test.app.profiles.slug, "default");
        assert_eq!(store.load("work").unwrap(), source);
        assert_eq!(store.load("work-chat-first-preview").unwrap(), Profile {
            name: "Work Chat-first Preview".into(), chat_first: true,
            layout: Layout { windows, ..Layout::chat_first() }, ..source
        });
    }

    #[test]
    fn export_keeps_the_live_snapshot_and_drop_offers_an_explicit_switch() {
        let mut test = App::test("fake");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("portable.omgui-profile");
        profiles::rename_active(&mut test.app, "Live edits");
        test.app.shell.appearance.theme = omgui_settings::app::ThemeRef("missing-portable-theme".into());
        let chosen = path.clone();
        let export = export_after_choice(&test.app, async { Ok(Some(chosen)) });
        profiles::rename_active(&mut test.app, "Later edits");
        let other = test.app.profiles.store.create("Other", &Profile::default()).unwrap();
        test.command(&format!("profile.{other}"));
        test.run(export);
        assert!(notice(&test).contains("Exported profile default"));
        assert!(notice(&test).contains("missing-portable-theme"));

        test.send(Message::Window(iced::window::Id::unique(), iced::window::Event::FileDropped(path)));
        assert_eq!(test.app.profiles.slug, other);
        assert!(test.app.profiles.rows.iter().any(|(slug, name)| slug == "live-edits" && name == "Live edits"));
        assert!(test.app.profile_ui.imported.as_ref().unwrap().1.contains("missing-portable-theme"));
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(800.0, 150.0), import_notice(&test.app).unwrap());
        ui.click("Switch now").unwrap();
        for message in ui.into_messages() { test.send(message); }
        assert_eq!(test.app.profiles.slug, "live-edits");
        assert_eq!(test.app.profiles.profile.origin, omgui_settings::app::Origin::Imported);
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
        let mut test = App::test("fake");
        // Prime the family cache before importing. Loading must invalidate it.
        fonts::families();
        test.send(own(Msg::ImportChosen(Some(archive))));
        assert_eq!(test.app.profiles.slug, "default");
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

        test.send(Message::Appearance(crate::settings::appearance::Msg::RescanFonts));
        assert_eq!(count_faces(), before + 1, "rescan does not reload unchanged fonts");
        assert_eq!(test.app.shell.font_notice.as_deref().unwrap_or_default().matches(UNKNOWN).count(), 1);
    }

    #[test]
    fn invalid_archive_chosen_in_the_picker_reports_failure_without_switch_offer() {
        let mut test = App::test("fake");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.omgui-profile");
        std::fs::write(&path, b"not an archive").unwrap();
        let before = test.app.profiles.rows.clone();
        test.send(own(Msg::ImportChosen(Some(path))));
        assert!(notice(&test).contains("Can't import"));
        assert_eq!(test.app.profiles.rows, before);
        assert!(import_notice(&test.app).is_none());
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
    fn open_folder_opens_only_valid_active_profile_directories() {
        for (slug, expect_opened) in [("default", true), ("../escape", false)] {
            let (mut test, opened) = opener_app();
            test.app.profiles.slug = slug.to_owned();
            test.command("profiles.open");
            tap(&mut test, "Open folder");
            let paths = opened.lock().unwrap();
            assert_eq!(paths.len(), usize::from(expect_opened), "opened {paths:?} for {slug}");
            if expect_opened {
                assert_eq!(paths[0], test.app.profiles.store.dir(slug));
                assert!(paths[0].starts_with(test.app.profiles.store.dir("")));
            } else {
                assert!(notice(&test).contains("invalid profile slug"));
            }
        }
    }
}
