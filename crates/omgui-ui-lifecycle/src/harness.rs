use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_session::harness::StateAccess as _;
use omgui_settings::app::ApprovalPreference;
use std::path::PathBuf;

use iced::widget::{column, row, space};
use iced::{Alignment, Element, Fill, Length, Task};
use omgui_contracts_harness::AvailabilityStatus;
use omgui_harness::{claude, codex, omp, omp2};

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::commands::Command;
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use omgui_ui_kit::widgets::{card, input, label, scrollable, section_header, text_button};
use omgui_ui_core::shell::picker::{Choice, menu, picker};
use omgui_ui_core::shell::{TAB_COMMAND, picker_with};
use omgui_ui_core::services::Harness;
use omgui_ui_session::harness::{ACCESS, Msg, State, TAB, access_choices, access_options, clear_launch_mode, configured_access, current};
use omgui_ui_session::sessions::{self, Change};

fn own(msg: Msg) -> Message { Message::from(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("harness.", "", "Harness", |app, id| switch(app, id.to_owned(), false))
        .each(|app| app.services.harnesses.list.iter().filter(|h| h.available).map(|h| (h.id.clone(), format!("Switch harness: {}", h.label))).collect()),
    Command::new("harness.recheck", "Recheck harness availability", "Harness", |app, _| {
        let open = omgui_ui_core::shell::open_tab(app, TAB);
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
    let saved = configured_access(app, &adapter).map(|p| p.mode.as_str())
        .or_else(|| (adapter != "antigravity").then(|| modes.first().copied()).flatten());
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
    let (label, choices) = access_choices(app)?;
    Some(picker(app, "access", Icon::Shield, label, false, true, choices))
}

fn switch(app: &mut App, id: String, draft: bool) -> Task<Message> {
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
    let in_center = app.sessions().active.is_none();
    if in_center && app.harness().default.as_deref() != Some(id.as_str()) { clear_launch_mode(app); }
    app.harness_mut().default = Some(id.clone());
    app.edit_config("harness settings", |config| config.harness.default.clone_from(&id));
    let Some(session) = app.sessions().active() else {
        return if !draft { sessions::start_from_center(app, None) }
            else if app.services.harnesses.traits(&id).has_roles { (omgui_ui_session::hooks::configuration(app).read_model_catalog)(app) }
            else { Task::none() };
    };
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
        Msg::Pick(id) => switch(app, id, false),
        Msg::PickForDraft(id) if app.sessions().active.is_none() => switch(app, id, true),
        Msg::PickForDraft(_) => Task::none(),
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

fn picker_recovery(harness: &Harness, omp_ready: bool) -> Option<String> {
    let status = harness.availability.as_ref()?.status;
    if harness.available || status == AvailabilityStatus::Unknown {
        return None;
    }
    Some(match harness.id.as_str() {
        claude::HARNESS | codex::HARNESS => {
            let action = if status == AvailabilityStatus::NotInstalled { "Install" } else { "Update or reinstall" };
            format!("{action} the {} CLI, or set its executable in Harnesses. Then choose Recheck.", harness.label)
        }
        omp2::HARNESS => {
            let fallback = if omp_ready { " Use regular omp for now." } else { "" };
            format!("Use an omp build with RPC DOM streaming. Set its executable in Harnesses, then choose Recheck.{fallback}")
        }
        _ => return None,
    })
}

fn harness_choices(app: &App) -> Option<(String, Vec<Choice>, bool)> {
    let list = &app.services.harnesses.list;
    if list.is_empty() {
        return None;
    }
    let selected = current(app);
    let shown = selected.map_or_else(|| "Harness".to_owned(), |id| app.services.harnesses.label(id).to_owned());
    let draft = app.sessions().active.is_none();
    let omp_ready = app.services.harnesses.get(omp::HARNESS).and_then(|h| h.availability.as_ref()).is_some_and(|a| a.is_ready());
    let mut recovery = false;
    let mut choices: Vec<_> = list.iter().map(|h| {
        let detail = match picker_recovery(h, omp_ready) {
            Some(help) => {
                recovery = true;
                Some(match h.detail.as_deref() {
                    Some(reason) => format!("{reason}\n{help}"),
                    None => help,
                })
            }
            None => h.detail.clone(),
        };
        Choice {
            label: h.label.clone(), detail, current: selected == Some(h.id.as_str()),
            on: h.available.then(|| own(if draft { Msg::PickForDraft(h.id.clone()) } else { Msg::Pick(h.id.clone()) })),
        }
    }).collect();
    if recovery {
        choices.push(Choice {
            label: "Open Harnesses".into(), detail: None, current: false,
            on: Some(Message::Run(format!("{TAB_COMMAND}{TAB}"))),
        });
    }
    Some((shown, choices, recovery))
}

pub fn chip(app: &App, compact: bool) -> Option<Element<'_, Message>> {
    let (shown, choices, recovery) = harness_choices(app)?;
    let menu_width = width(if recovery { LayoutRole::ListWidth } else { LayoutRole::NavWidth });
    let list = scrollable(menu(choices, recovery, menu_width)).width(menu_width).height(Length::Shrink);
    Some(picker_with(app, "harness", Icon::Bot, shown, compact, list.into()))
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
        let field = input(harness.program, draft, TextRole::Body, sp(SpaceRole::Xs)).on_input(move |value| own(Msg::EditExecutable(id.to_owned(), value))).on_submit(own(Msg::SaveExecutable(id.to_owned())));
        let configured = harness.configured.as_ref().map(|path| path.display().to_string());
        let changed = configured.as_deref().unwrap_or("") != draft.trim();
        let save = text_button("Save", ButtonKind::Secondary, changed.then(|| own(Msg::SaveExecutable(id.to_owned()))));
        body.push(executable).push(row![field, save].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center))
    };
    card(body.spacing(sp(SpaceRole::Xs))).width(Fill).into()
}
