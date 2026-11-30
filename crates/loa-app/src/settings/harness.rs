//! Harness switching and availability: the composer's picker, the palette's "Switch harness" commands, and the
//! Harnesses tab with each probe's result and an executable field per harness.

use std::collections::HashMap;
use std::path::PathBuf;

use iced::widget::{column, row, scrollable, space, text_input};
use iced::{Alignment, Element, Fill, Subscription, Task};
use loa_contracts::harness::{Availability, AvailabilityStatus};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp};
use crate::kit::widgets::{card, label, section_header, text_button};
use crate::live::{self, Change};
use crate::services::Harness;
use crate::sessions::composer::{Choice, picker};

/// Id of the Harnesses panel tab.
pub const TAB: &str = "harnesses";

#[derive(Clone, Debug)]
pub enum Msg {
    /// Route new sessions to the harness with this id.
    Pick(String),
    /// Probe every harness again.
    Recheck,
    /// Harness `id`'s probe number `probe` answered.
    Probed { id: String, probe: u64, availability: Availability },
    /// The executable field of harness `id` changed.
    EditExecutable(String, String),
    /// Run harness `id` on its executable field from now on; empty restores the default.
    SaveExecutable(String),
}

fn own(msg: Msg) -> Message { Message::Harness(msg) }

/// `probes` numbers each harness's latest probe (older answers are dropped); `probing` the ones that haven't answered;
/// `drafts` the executable fields. `[harness] default`, the harness new sessions start on, is read from the config.
#[derive(Default)]
pub struct State { probes: HashMap<String, u64>, probing: Vec<String>, next_probe: u64, drafts: HashMap<String, String> }

pub const COMMANDS: &[Command] = &[
    Command::new("harness.", "", "Harness", |app, id| switch(app, id.to_owned()))
        .each(|app| app.services.harnesses.list.iter().filter(|h| h.available).map(|h| (h.id.clone(), format!("Switch harness: {}", h.label))).collect()),
    Command::new("harness.recheck", "Recheck harness availability", "Harness", |app, _| {
        let open = crate::shell::open_tab(app, TAB);
        Task::batch([open, probe_all(app)])
    }),
];

/// Applies `[harness]` from the central config and probes every harness.
pub fn boot(app: &mut App) -> Task<Message> {
    if let Some(config) = app.read_config("harness settings") {
        let settings = config.harness;
        let (node, omp) = (app.services.node.key.clone(), app.services.dirs.omp.clone());
        for id in app.services.harnesses.set_executables(&settings.executables, &node, &omp) {
            app.harness.drafts.insert(id.to_owned(), settings.executables[id].display().to_string());
        }
        if app.live.active.is_none() && app.services.harnesses.get(&settings.default).is_some_and(|h| h.available) {
            app.live.harness = Some(settings.default);
        }
    }
    probe_all(app)
}

fn probe_all(app: &mut App) -> Task<Message> {
    let ids: Vec<String> = app.services.harnesses.list.iter().map(|h| h.id.clone()).collect();
    Task::batch(ids.into_iter().map(|id| probe(app, id)))
}

/// Runs harness `id`'s availability probe in the background.
fn probe(app: &mut App, id: String) -> Task<Message> {
    let Some(adapter) = app.services.harnesses.adapter(&id) else { return Task::none() };
    let s = &mut app.harness;
    s.next_probe += 1;
    let probe = s.next_probe;
    s.probes.insert(id.clone(), probe);
    if !s.probing.contains(&id) {
        s.probing.push(id.clone());
    }
    Task::perform(async move { adapter.availability().await }, move |availability| own(Msg::Probed { id: id.clone(), probe, availability }))
}

/// Saves approval mode `mode` for new sessions: the `[harness]` table's writer, with `default` and `executables` below.
pub fn save_access(app: &mut App, mode: &str) { app.edit_config("settings", |config| config.harness.approval_mode = Some(mode.to_owned())); }

/// Routes new sessions to harness `id` and makes it the default; an empty idle session gives way to a new one.
fn switch(app: &mut App, id: String) -> Task<Message> {
    if !app.services.harnesses.get(&id).is_some_and(|h| h.available) {
        let label = app.services.harnesses.label(&id).to_owned();
        app.notify(format!("{label} is unavailable"));
        return Task::none();
    }
    if app.live.starting.is_some() {
        app.notify("A session is already starting");
        show_active(app);
        return Task::none();
    }
    app.live.harness = Some(id.clone());
    app.edit_config("harness settings", |config| config.harness.default.clone_from(&id));
    let Some(session) = app.live.active() else { return live::start(app, None) };
    if session.harness_id() == Some(id.as_str()) {
        return Task::none();
    }
    let empty = !session.busy() && live::turns(&session.dom).next().is_none();
    let replace = match app.live.active.clone() {
        Some(active) if empty => live::replace(app, active.as_str(), None, true),
        _ => Task::none(),
    };
    Task::batch([replace, live::start(app, None)])
}

/// The picker and new sessions follow the active session's harness.
fn show_active(app: &mut App) {
    if let Some(id) = app.live.active().and_then(|s| s.harness_id()).map(str::to_owned) {
        app.live.harness = Some(id);
    }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Pick(id) => switch(app, id),
        Msg::Recheck => probe_all(app),
        Msg::Probed { id, probe, availability } => {
            if app.harness.probes.get(&id) != Some(&probe) {
                return Task::none();
            }
            app.harness.probing.retain(|probing| *probing != id);
            app.services.harnesses.set_availability(&id, availability);
            let harnesses = &app.services.harnesses;
            let runnable = |id: &str| harnesses.get(id).is_some_and(|h| h.available);
            if app.live.active.is_none() && app.live.starting.is_none() && !app.live.harness.as_deref().is_some_and(runnable) {
                let default = app.services.config.load().ok().map(|config| config.harness.default);
                app.live.harness = default.filter(|default| runnable(default)).or_else(|| harnesses.default_id());
            }
            Task::none()
        }
        Msg::EditExecutable(id, value) => {
            app.harness.drafts.insert(id, value);
            Task::none()
        }
        Msg::SaveExecutable(id) => {
            let draft = app.harness.drafts.get(&id).map(|draft| draft.trim()).unwrap_or_default();
            let executable = (!draft.is_empty()).then(|| PathBuf::from(draft));
            let saved = app.edit_config("harness settings", |config| match &executable {
                Some(executable) => drop(config.harness.executables.insert(id.clone(), executable.clone())),
                None => drop(config.harness.executables.remove(&id)),
            });
            let (node, omp) = (app.services.node.key.clone(), app.services.dirs.omp.clone());
            if saved.is_none() || !app.services.harnesses.set_executable(&id, executable, &node, &omp) {
                return Task::none();
            }
            probe(app, id)
        }
    }
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    if let Change::Activated(Some(_)) = change {
        show_active(app);
    }
    Task::none()
}

pub fn subscription(_app: &App) -> Subscription<Message> { Subscription::none() }

/// The composer's harness chip: shown with more than one harness; unavailable ones are inert.
pub fn chip(app: &App) -> Option<Element<'_, Message>> {
    let list = &app.services.harnesses.list;
    if list.len() < 2 {
        return None;
    }
    let selected = app.live.active().and_then(|s| s.harness_id()).or(app.live.harness.as_deref());
    let shown = selected.map_or_else(|| "Harness".to_owned(), |id| app.services.harnesses.label(id).to_owned());
    let choices = list.iter().map(|h| Choice { label: h.label.clone(), detail: h.detail.clone(), current: selected == Some(h.id.as_str()), on: h.available.then(|| own(Msg::Pick(h.id.clone()))) });
    Some(picker(app, "harness", Icon::Bot, shown, false, false, choices.collect()))
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    if id != TAB {
        return None;
    }
    let checking = !app.harness.probing.is_empty();
    let recheck = text_button(if checking { "Checking…" } else { "Recheck" }, ButtonKind::Secondary, (!checking).then(|| own(Msg::Recheck)));
    let rows = app.services.harnesses.list.iter().map(|harness| harness_row(app, harness));
    let body = column![section_header("Harnesses", [recheck]), column(rows).spacing(sp(SpaceRole::S))];
    Some(scrollable(body.spacing(sp(SpaceRole::M)).padding(sp(SpaceRole::M))).height(Fill).into())
}

fn harness_row<'a>(app: &'a App, harness: &'a Harness) -> Element<'a, Message> {
    let id = harness.id.as_str();
    let probing = app.harness.probing.iter().any(|probing| probing == id);
    let status = harness.availability.as_ref().filter(|_| !probing).map(|availability| availability.status);
    let (icon, tone) = match status {
        Some(AvailabilityStatus::Ready) => (Icon::Check, Tone::Ok),
        None | Some(AvailabilityStatus::Unknown) => (Icon::CircleDot, Tone::Muted),
        Some(_) => (Icon::TriangleAlert, Tone::Danger),
    };
    let action = if app.live.harness.as_deref() == Some(id) {
        Some(label("New sessions", TextRole::Label, Tone::Accent).into())
    } else {
        harness.available.then(|| text_button("Use", ButtonKind::Secondary, Some(own(Msg::Pick(id.to_owned())))))
    };
    let word = match status {
        None => "Checking…",
        Some(AvailabilityStatus::Ready) => "Ready",
        Some(AvailabilityStatus::NotInstalled) => "Not installed",
        Some(AvailabilityStatus::Unreachable) => "Not running",
        Some(AvailabilityStatus::Incompatible) => "Incompatible",
        Some(AvailabilityStatus::Failed) => "Failed",
        Some(AvailabilityStatus::Unknown) => "Unknown",
    };
    let title = row![tinted(icon, TextRole::Body, tone), label(harness.label.as_str(), TextRole::Body, Tone::Normal), label(word, TextRole::Label, tone), space::horizontal()];
    let note = |s: String| label(s, TextRole::Label, Tone::Muted);
    let version = harness.availability.as_ref().and_then(|availability| availability.version.as_deref());
    let detail = harness.detail.as_deref().filter(|detail| Some(*detail) != version).map(|detail| note(detail.to_owned()));
    let body = column![title.push(action).spacing(sp(SpaceRole::S)).align_y(Alignment::Center)].push(detail).push(version.map(|version| note(format!("Version {version}"))));
    let body = if harness.traits.server_url {
        body.push(note(format!("Server {}", harness.program)))
    } else {
        let executable = harness.executable.as_ref().map(|executable| label(executable.display().to_string(), TextRole::Mono, Tone::Muted));
        let draft = app.harness.drafts.get(id).map_or("", String::as_str);
        let field = text_input(harness.program, draft).padding(sp(SpaceRole::Xs)).style(style::input).on_input(move |value| own(Msg::EditExecutable(id.to_owned(), value))).on_submit(own(Msg::SaveExecutable(id.to_owned())));
        let configured = harness.configured.as_ref().map(|path| path.display().to_string());
        let changed = configured.as_deref().unwrap_or("") != draft.trim();
        let save = text_button("Save", ButtonKind::Secondary, changed.then(|| own(Msg::SaveExecutable(id.to_owned()))));
        body.push(executable).push(row![field, save].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center))
    };
    card(body.spacing(sp(SpaceRole::Xs))).width(Fill).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_to_an_unknown_or_starting_harness_says_why() {
        let mut test = App::test("omp");
        // (starting session, harness, notice)
        let cases = [(false, "nope", "nope is unavailable"), (true, "omp", "A session is already starting")];
        for (starting, id, notice) in cases {
            test.app.live.starting = starting.then(|| loa_bus::SessionId::from("s".to_owned()));
            drop(update(&mut test.app, Msg::Pick(id.to_owned())));
            assert_eq!(test.app.shell.notice.as_deref(), Some(notice));
        }
    }
}
