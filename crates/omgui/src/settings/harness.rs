use crate::sessions::StateAccess as _;
use std::collections::{BTreeMap, HashMap};
use omgui_settings::app::ApprovalPreference;
use std::path::PathBuf;

use iced::widget::{column, row, scrollable, space, text_input};
use iced::{Alignment, Element, Fill, Task};
use omgui_contracts::harness::{Availability, AvailabilityStatus};

use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Tone};
use crate::kit::theme::{SpaceRole, TextRole, sp, tokens};
use crate::kit::widgets::{card, label, section_header, text_button};
use crate::shell::picker::{Choice, picker};
use crate::services::Harness;
use crate::sessions::{self, Change, Session};

pub const TAB: &str = "harnesses";

pub const ACCESS: [(&str, &str, &str); 10] = [
    ("always-ask", "Ask first", "Reads run; edits and commands ask"),
    ("always-ask-cached", "Ask and remember", "Asks before file reads and writes, remembers answers"),
    ("write", "Auto-edit", "Reads and edits run; commands ask"),
    ("yolo", "Full access", "Everything runs without asking"),
    ("default", "Ask when needed", "Ask before tools that require approval"),
    ("plan", "Plan", "Review a plan before edits"),
    ("dontAsk", "Approved tools only", "Deny tools outside the allow rules"),
    ("acceptEdits", "Accept edits", "Allow file edits while keeping other permission rules"),
    ("bypassPermissions", "Bypass permissions", "Run tools without interactive approval"),
    ("auto", "Automatic", "Let Claude's classifier review tool calls"),
];
pub const ACCESS_DEFAULT: &str = "always-ask";

#[derive(Clone, Debug)]
pub enum Msg {
    Pick(String),
    Access(String),
    Recheck,
    Probed { id: String, probe: u64, availability: Availability },
    EditExecutable(String, String),
    SaveExecutable(String),
}

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

#[derive(Default)]
pub struct State {
    pub default: Option<String>,
    pub access: BTreeMap<String, ApprovalPreference>,
    probes: HashMap<String, u64>,
    probing: Vec<String>,
    next_probe: u64,
    drafts: HashMap<String, String>,
}

/// Reaches this feature's state in [`App`](crate::app::App).
pub trait StateAccess {
    fn harness(&self) -> &State;
    fn harness_mut(&mut self) -> &mut State;
}

impl StateAccess for crate::app::App {
    fn harness(&self) -> &State { self.state() }
    fn harness_mut(&mut self) -> &mut State { self.state_mut() }
}


impl State {
    pub fn new(default: Option<String>) -> Self { Self { default, ..Self::default() } }
}

pub const COMMANDS: &[Command] = &[
    Command::new("harness.", "", "Harness", |app, id| switch(app, id.to_owned()))
        .each(|app| app.services.harnesses.list.iter().filter(|h| h.available).map(|h| (h.id.clone(), format!("Switch harness: {}", h.label))).collect()),
    Command::new("harness.recheck", "Recheck harness availability", "Harness", |app, _| {
        let open = crate::shell::open_tab(app, TAB);
        Task::batch([open, probe_all(app)])
    }),
];

pub fn boot(app: &mut App) -> Task<Message> {
    if let Some(config) = app.read_config("harness settings") {
        let settings = config.harness;
        let (harness, services) = app.state_with_services::<State>();
        for h in &services.harnesses.list {
            if let Some(path) = &h.configured { harness.drafts.insert(h.id.clone(), path.display().to_string()); }
        }
        if app.sessions().active.is_none() && app.services.harnesses.get(&settings.default).is_some_and(|h| h.available) { app.harness_mut().default = Some(settings.default) }
    }
    probe_all(app)
}

pub fn probe_all(app: &mut App) -> Task<Message> {
    let ids: Vec<String> = app.services.harnesses.list.iter().map(|h| h.id.clone()).collect();
    Task::batch(ids.into_iter().map(|id| probe(app, id)))
}

fn probe(app: &mut App, id: String) -> Task<Message> {
    let Some(adapter) = app.services.harnesses.adapter(&id) else { return Task::none() };
    let s = app.harness_mut();
    s.next_probe += 1;
    let probe = s.next_probe;
    s.probes.insert(id.clone(), probe);
    if !s.probing.contains(&id) {
        s.probing.push(id.clone());
    }
    Task::perform(async move { adapter.availability().await }, move |availability| own(Msg::Probed { id: id.clone(), probe, availability }))
}

pub fn set_access(app: &mut App, id: String) -> Task<Message> {
    let Some(adapter) = current(app).map(str::to_owned) else { return Task::none() };
    let modes = app.services.harnesses.traits(&adapter).approval_modes;
    if !modes.contains(&id.as_str()) { return Task::none() }
    let saved = configured_access(app, &adapter).map(|p| p.mode.as_str()).or_else(|| modes.first().copied());
    if saved == Some(id.as_str()) && access_options(app).1 == id { return Task::none() }
    let preference = ApprovalPreference { mode: id.clone(), selection: omgui_util::text::unique("access") };
    if app.edit_config("settings", |config| config.harness.approval_modes.insert(adapter.clone(), preference.clone())).is_none() { return Task::none() }
    let label = ACCESS.iter().find(|(each, _, _)| *each == id).map_or("", |(_, label, _)| *label);
    app.harness_mut().access.insert(adapter.clone(), preference);
    let (now, restart) = sessions::restart_for_access(app, &adapter);
    app.notify(if now { format!("{label} applies from your next message") } else { format!("{label} is pending and will apply before your next message can run") });
    restart
}

pub fn access_chip(app: &App) -> Option<Element<'_, Message>> {
    let (options, current) = access_options(app);
    if options.is_empty() {
        return None;
    }
    let label = options.iter().find(|(id, ..)| *id == current.as_str()).map_or("Permissions", |(_, label, _)| *label).to_owned();
    let choices = options.iter().map(|(id, label, detail)| Choice { label: (*label).to_owned(), detail: Some((*detail).to_owned()), current: *id == current.as_str(), on: Some(own(Msg::Access((*id).to_owned()))) }).collect();
    Some(picker(app, "access", Icon::Shield, label, false, true, choices))
}

pub fn current(app: &App) -> Option<&str> { app.sessions().active().and_then(Session::harness_id).or(app.harness().default.as_deref()) }

pub const OMP_ONLY: &str = "Available with OMP sessions";

pub fn is_omp(app: &App) -> bool { current(app) == Some(omgui_harness::omp::HARNESS) }

pub fn configured_access<'a>(app: &'a App, adapter: &str) -> Option<&'a ApprovalPreference> {
    let modes = app.services.harnesses.traits(adapter).approval_modes;
    app.harness().access.get(adapter).filter(|pref| modes.contains(&pref.mode.as_str()))
}

pub fn access_options(app: &App) -> (Vec<&'static (&'static str, &'static str, &'static str)>, String) {
    let adapter = current(app).unwrap_or_default();
    let modes = app.services.harnesses.traits(adapter).approval_modes;
    let effective = app.sessions().active().and_then(|s| s.harness.as_ref())
        .filter(|h| h.state() != omgui_contracts::harness::SessionState::Closed)
        .and_then(|h| h.effective_approval_mode()).filter(|mode| modes.contains(&mode.as_str()));
    let preference = configured_access(app, adapter);
    let effective = effective.or_else(|| {
        let session = app.sessions().active().filter(|s| s.is_local())?;
        let owner = app.services.harnesses.adapter(adapter)?;
        session.with_journal(|dom| owner.saved_approval_mode(dom, preference.map(|p| p.mode.as_str()), preference.map(|p| p.selection.as_str())).map(str::to_owned))
    });
    let current = effective.unwrap_or_else(|| preference.map(|pref| pref.mode.as_str())
        .or_else(|| modes.first().copied()).unwrap_or(ACCESS_DEFAULT).to_owned());
    (ACCESS.iter().filter(|(id, _, _)| modes.contains(id)).collect(), current)
}

fn switch(app: &mut App, id: String) -> Task<Message> {
    if !app.services.harnesses.get(&id).is_some_and(|h| h.available) {
        let label = app.services.harnesses.label(&id).to_owned();
        app.notify(format!("{label} is unavailable"));
        return Task::none();
    }
    if app.sessions().starting.is_some() {
        app.notify("A session is already starting");
        show_active(app);
        return Task::none();
    }
    app.harness_mut().default = Some(id.clone());
    app.edit_config("harness settings", |config| config.harness.default.clone_from(&id));
    let Some(session) = app.sessions().active() else { return sessions::start_from_center(app, None) };
    if session.harness_id() == Some(id.as_str()) {
        return Task::none();
    }
    let empty = !session.turn_busy() && sessions::turns(&session.dom).next().is_none();
    let replace = match app.sessions().active.clone() {
        Some(active) if empty => sessions::replace(app, active.as_str(), None, true),
        _ => Task::none(),
    };
    Task::batch([replace, sessions::start(app, None)])
}

fn show_active(app: &mut App) {
    if let Some(id) = app.sessions().active().and_then(|s| s.harness_id()).map(str::to_owned) { app.harness_mut().default = Some(id) }
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Pick(id) => switch(app, id),
        Msg::Access(id) => set_access(app, id),
        Msg::Recheck => probe_all(app),
        Msg::Probed { id, probe, availability } => {
            if app.harness().probes.get(&id) != Some(&probe) {
                return Task::none();
            }
            app.harness_mut().probing.retain(|probing| *probing != id);
            app.services.harnesses.set_availability(&id, availability);
            let harnesses = &app.services.harnesses;
            let runnable = |id: &str| harnesses.get(id).is_some_and(|h| h.available);
            if app.sessions().active.is_none() && app.sessions().starting.is_none() && !app.harness().default.as_deref().is_some_and(runnable) {
                let default = app.services.config.load().ok().map(|config| config.harness.default);
                app.harness_mut().default = default.filter(|default| runnable(default)).or_else(|| harnesses.default_id());
            }
            Task::none()
        }
        Msg::EditExecutable(id, value) => {
            app.harness_mut().drafts.insert(id, value);
            Task::none()
        }
        Msg::SaveExecutable(id) => {
            let draft = app.harness().drafts.get(&id).map(|draft| draft.trim()).unwrap_or_default();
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

pub fn chip(app: &App) -> Option<Element<'_, Message>> {
    let list = &app.services.harnesses.list;
    if list.len() < 2 {
        return None;
    }
    let selected = current(app);
    let shown = selected.map_or_else(|| "Harness".to_owned(), |id| app.services.harnesses.label(id).to_owned());
    let choices = list.iter().map(|h| Choice { label: h.label.clone(), detail: h.detail.clone(), current: selected == Some(h.id.as_str()), on: h.available.then(|| own(Msg::Pick(h.id.clone()))) });
    Some(picker(app, "harness", Icon::Bot, shown, false, false, choices.collect()))
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    if id != TAB {
        return None;
    }
    let checking = !app.harness().probing.is_empty();
    let recheck = text_button(if checking { "Checking…" } else { "Recheck" }, ButtonKind::Secondary, (!checking).then(|| own(Msg::Recheck)));
    let rows = app.services.harnesses.list.iter().map(|harness| harness_row(app, harness));
    let body = column![section_header("Harnesses", [recheck]), column(rows).spacing(sp(SpaceRole::S))];
    Some(scrollable(body.spacing(sp(SpaceRole::M)).padding(sp(SpaceRole::M))).height(Fill).into())
}

fn harness_row<'a>(app: &'a App, harness: &'a Harness) -> Element<'a, Message> {
    let id = harness.id.as_str();
    let probing = app.harness().probing.iter().any(|probing| probing == id);
    let status = harness.availability.as_ref().filter(|_| !probing).map(|availability| availability.status);
    let (icon, tone) = match status {
        Some(AvailabilityStatus::Ready) => (Icon::Check, Tone::Ok),
        None | Some(AvailabilityStatus::Unknown) => (Icon::CircleDot, Tone::Muted),
        Some(_) => (Icon::TriangleAlert, Tone::Danger),
    };
    let action = if app.harness().default.as_deref() == Some(id) {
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
        let draft = app.harness().drafts.get(id).map_or("", String::as_str);
        let field = text_input(harness.program, draft).font(tokens().font(TextRole::Body)).padding(sp(SpaceRole::Xs)).style(style::input).on_input(move |value| own(Msg::EditExecutable(id.to_owned(), value))).on_submit(own(Msg::SaveExecutable(id.to_owned())));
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
        let mut test = crate::app::tests::TestApp::test("omp");
        let cases = [(false, "nope", "nope is unavailable"), (true, "omp", "A session is already starting")];
        for (starting, id, notice) in cases {
            test.app.sessions_mut().starting = starting.then(|| omgui_bus::SessionId::from("s".to_owned()));
            drop(update(&mut test.app, Msg::Pick(id.to_owned())));
            assert_eq!(test.app.shell.notice.as_deref(), Some(notice));
        }
    }
}
