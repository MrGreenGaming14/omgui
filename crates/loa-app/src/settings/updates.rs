//! Updates of the app, omp and the harnesses: feed checks, staging, gate checks, holds, swaps between turns, rollback.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use iced::widget::{Column, Space, button, column, container, row, rule};
use iced::{Alignment, Element, Fill, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Prompt, SessionConfig};
use loa_settings::updates::{GateReport, HoldChoice, InstalledStatus, Overview, PeerInfo, PeerStanding, ProductKind, ProductStatus, SignatureStatus, Standing, Verdict};
use loa_updater::{SwapOutcome, TurnGate, Updater, UpdaterConfig, default_products, peers};
use loa_util::error::Result;
use semver::Version;

use crate::kit::widgets::{action, badge, dot, errors, label, labeled, scroll, section};
use crate::app::{App, Message};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{LayoutRole, SpaceRole, TextRole, sp, width};
use crate::sessions::{Change, Target};

/// Detail lines shown per gate check before the rest is folded.
const DETAIL_LINES: usize = 12;
/// Release note lines shown before the rest is folded.
const NOTE_LINES: usize = 16;

/// Operations which keep the product busy until they finish.
#[derive(Clone, Copy, Debug)]
pub enum Step { Check, Stage, Gate, Verify, Swap, Rollback }

#[derive(Clone, Debug)]
pub enum Msg {
    Toggle(String),
    CheckAll,
    Run(String, Step),
    Choose(String, HoldChoice),
    Unpin(String),
    /// A step finished for this product (`None`: every product), with a notice to show.
    Done(Option<String>, Option<String>),
}

pub struct State {
    updater: std::result::Result<Updater, String>,
    /// Running turns, for swaps between turns only.
    turns: Arc<TurnGate>,
    running: usize,
    interval: Duration,
    overview: Option<Overview>,
    peers: Vec<PeerStanding>,
    selected: Option<String>,
    busy: BTreeMap<String, Step>,
}

impl Default for State {
    fn default() -> Self {
        Self { updater: Err("Updates are starting".into()), turns: Arc::default(), running: 0, interval: Duration::from_secs(3600), overview: None, peers: Vec::new(), selected: None, busy: BTreeMap::new() }
    }
}

fn own(msg: Msg) -> Message { Message::Updates(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("updater.open", "Updates", "Commands", |app, _| open(app)),
    Command::new("updater.check", "Check for updates", "Commands", |app, _| Task::batch([open(app), check_all(app)])),
];

fn version() -> Version { Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is semver") }

/// Opens the updater under `<data>/updates` with the saved settings and checks every feed.
pub fn boot(app: &mut App) -> Task<Message> {
    let mut problems = Vec::new();
    let settings = app.services.config.load().map(|config| config.updater).unwrap_or_else(|error| {
        problems.push(format!("Update settings unreadable ({error}); using defaults"));
        loa_settings::app::UpdaterSettings::default()
    });
    let mut config = UpdaterConfig::new(app.services.dirs.data.join("updates"), default_products(version()));
    config.github_token = settings.github_token.clone().filter(|token| !token.is_empty());
    config.adapters = Some(loa_updater::omp::adapters());
    for key in &settings.trusted_keys {
        match loa_updater::parse_public_key(key) {
            Ok(key) => config.trusted_keys.push(key),
            Err(error) => problems.push(format!("updater.trusted_keys: {error}")),
        }
    }
    let updater = Updater::open(config).map_err(|error| format!("Updates are unavailable: {error}"));
    if let Ok(updater) = &updater {
        let mut pins = BTreeMap::new();
        for (id, pin) in &settings.pins {
            match Version::parse(pin.trim_start_matches('v')) {
                Ok(version) => drop(pins.insert(id.clone(), version)),
                Err(error) => problems.push(format!("updater.pins.{id}: {error}")),
            }
        }
        if let Err(error) = updater.set_pins(pins) {
            problems.push(format!("updater.pins: {error}"));
        }
    }
    if !problems.is_empty() {
        app.notify(problems.join("; "));
    }
    (app.updates.updater, app.updates.interval) = (updater, settings.check_interval());
    refresh(app);
    check_all(app)
}

/// Re-reads the updater's overview and the peers' standings.
fn refresh(app: &mut App) {
    let Ok(updater) = &app.updates.updater else { return };
    let overview = updater.overview();
    // Without a hello there is nothing to compare.
    let known: Vec<PeerInfo> = app.services.peer.get().map(|node| node.peers()).unwrap_or_default().into_iter().filter(|p| !p.protocols.is_empty())
        .map(|p| PeerInfo { node: p.key.to_string(), app_version: p.app_version.as_deref().and_then(|v| Version::parse(v.trim_start_matches('v')).ok()), name: p.name, alpns: p.protocols })
        .collect();
    let s = &mut app.updates;
    s.peers = peers::classify(&version(), &loa_p2p::local_protocols(), &known);
    s.selected = s.selected.take().filter(|id| overview.products.iter().any(|p| p.id == *id));
    s.overview = Some(overview);
}

/// The products without a running step.
fn idle(s: &State) -> impl Iterator<Item = &str> { s.overview.iter().flat_map(|o| &o.products).filter(|p| !s.busy.contains_key(&p.id)).map(|p| p.id.as_str()) }

/// The updater, when product `id` is listed and idle.
fn idle_updater(s: &State, id: &str) -> Option<Updater> { idle(s).any(|idle| idle == id).then(|| s.updater.clone().ok()).flatten() }

fn step(app: &mut App, id: String, step: Step) -> Task<Message> {
    let s = &mut app.updates;
    let Some(updater) = idle_updater(s, &id) else { return Task::none() };
    s.busy.insert(id.clone(), step);
    let (turns, done) = (Arc::clone(&s.turns), id.clone());
    Task::perform(async move {
        match step {
            Step::Check => drop(updater.check(&id).await),
            Step::Stage => drop(updater.stage(&id).await),
            Step::Verify => drop(updater.verify(&id).await),
            Step::Gate => {
                let report = updater.gate(&id).await.ok()?;
                if report.is_clean() { return swap_note(&updater, &id, &updater.swap(&id, &turns)); }
                return Some(format!("{} {} held: {} gate check(s) found harmful changes", label_of(&updater, &id), report.to, report.harmful().count()));
            }
            Step::Swap => return swap_note(&updater, &id, &updater.swap(&id, &turns)),
            Step::Rollback => return swap_note(&updater, &id, &updater.rollback(&id, &turns)),
        }
        None
    }, move |note| own(Msg::Done(Some(done.clone()), note)))
}

/// Checks every feed of the products without a running step.
fn check_all(app: &mut App) -> Task<Message> {
    let s = &mut app.updates;
    let idle: Vec<_> = idle(s).map(|id| (id.to_owned(), Step::Check)).collect();
    let Some(updater) = s.updater.clone().ok().filter(|_| !idle.is_empty()) else { return Task::none() };
    s.busy.extend(idle);
    Task::perform(async move {
        updater.detect().await;
        match updater.check_all().await.into_iter().filter(|(_, result)| result.is_err()).count() {
            0 => None,
            1 => Some("1 update feed couldn't be read; see Updates".to_owned()),
            n => Some(format!("{n} update feeds couldn't be read; see Updates")),
        }
    }, |note| own(Msg::Done(None, note)))
}

/// An instant change of a listed, idle product; the pins it leaves are saved.
fn instant(app: &mut App, id: String, change: impl FnOnce(&Updater, &str) -> Option<String>) -> Task<Message> {
    let Some(updater) = idle_updater(&app.updates, &id) else { return Task::none() };
    let note = change(&updater, &id);
    let pins: BTreeMap<String, String> = updater.overview().products.into_iter().filter_map(|p| p.pin.map(|pin| (p.id, pin.to_string()))).collect();
    app.edit_config("pins", |config| config.updater.pins = pins);
    Task::done(own(Msg::Done(Some(id), note)))
}

/// Records how many sessions are mid turn; once none is, swaps in the versions cleared meanwhile.
fn set_running(app: &mut App, running: usize) {
    let s = &mut app.updates;
    if running == s.running {
        return;
    }
    s.running = running;
    s.turns.set(running);
    let notes: Vec<String> = match &s.updater {
        Ok(updater) if running == 0 => updater.apply_pending(&s.turns).into_iter().filter_map(|(id, outcome)| swap_note(updater, &id, &outcome)).collect(),
        _ => Vec::new(),
    };
    if !notes.is_empty() {
        app.notify(notes.join("; "));
    }
    refresh(app);
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    match msg {
        Msg::Toggle(id) => app.updates.selected = if app.updates.selected.as_ref() == Some(&id) { None } else { Some(id) },
        Msg::CheckAll => return check_all(app),
        Msg::Run(id, s) => return step(app, id, s),
        Msg::Choose(id, choice) => {
            let turns = Arc::clone(&app.updates.turns);
            return instant(app, id, move |u, id| match u.choose(id, choice) {
                Ok(Some(_)) => swap_note(u, id, &u.swap(id, &turns)),
                Ok(None) | Err(_) => None,
            });
        }
        Msg::Unpin(id) => return instant(app, id, |u, id| { let _ = u.unpin(id); None }),
        Msg::Done(id, note) => {
            match id {
                Some(id) => drop(app.updates.busy.remove(&id)),
                None => app.updates.busy.clear(),
            }
            refresh(app);
            if let Some(note) = note {
                app.notify(note);
            }
            // A check, swap or rollback may have found or replaced a harness install.
            return super::harness::probe_all(app);
        }
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    if matches!(change, Change::TurnStarted { .. } | Change::TurnEnded { .. } | Change::Closed(_) | Change::Loaded(_)) {
        let running = app.sessions.open.values().filter(|s| s.busy()).count();
        set_running(app, running);
    }
    Task::none()
}

/// A harness the updater manages runs from the updater's install.
pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    // The updater names Claude Code's product `claude`.
    let product = if target.harness == loa_harness::claude::HARNESS { "claude" } else { target.harness };
    if let Some(p) = app.updates.overview.as_ref().and_then(|o| o.products.iter().find(|p| p.id == product))
        && let InstalledStatus::Managed(path) = &p.installed
    {
        config.executable = Some(path.clone());
    }
}

pub fn subscription(app: &App) -> Subscription<Message> { iced::time::every(app.updates.interval).map(|_| own(Msg::CheckAll)) }

/// Updates waiting, for the sidebar footer.
pub fn count(app: &App) -> usize {
    let waiting = |p: &&ProductStatus| p.offer.is_some() || p.held.is_some() || p.pending_swap.is_some() || p.restart_required;
    app.updates.overview.iter().flat_map(|o| &o.products).filter(|p| p.current.is_some()).filter(waiting).count()
}

pub fn open(app: &mut App) -> Task<Message> {
    crate::shell::show_screen(app, "updates");
    refresh(app);
    Task::none()
}

/// The turn starts now; a swap must not slip in before its patch.
pub fn before_send(app: &mut App, session: &SessionId, _prompt: &mut Prompt) {
    let others = app.sessions.open.iter().filter(|(id, s)| s.busy() && *id != session).count();
    set_running(app, others + 1);
}

fn label_of(updater: &Updater, id: &str) -> String { updater.config().products.iter().find(|p| p.id == id).map_or_else(|| id.to_owned(), |p| p.label.clone()) }

/// The notice for a swap or rollback of `id`; errors show on the product instead.
fn swap_note(updater: &Updater, id: &str, outcome: &Result<SwapOutcome>) -> Option<String> {
    let name = label_of(updater, id);
    let app = updater.config().products.iter().any(|p| p.id == id && p.kind == ProductKind::App);
    match outcome {
        Ok(SwapOutcome::Deferred) => Some(format!("{name} swaps in once the running turn ends")),
        Ok(SwapOutcome::AlreadyActive) | Err(_) => None,
        Ok(SwapOutcome::Swapped { to, .. }) if app => Some(format!("{name} {to} is installed; restart Loa to use it")),
        Ok(SwapOutcome::Swapped { to, .. }) => Some(format!("{name} is now {to}; new sessions use it")),
    }
}

/// A status line in its tone when the rule holds for a product, given whether a turn runs.
type Rule = (Tone, fn(&ProductStatus, bool) -> Option<String>);

/// A product's status line: the first rule with a line wins.
const STATUS_RULES: &[Rule] = &[
    (Tone::Warn, |p, _| p.restart_required.then(|| format!("Installed{}; restart the app to use it", p.active.as_ref().map_or_else(String::new, |a| format!(" {}", a.current))))),
    (Tone::Danger, |p, _| p.held.as_ref().map(|h| match h.report.harmful().count() { 1 => format!("{} held: 1 harmful check. Update anyway, pin or wait.", h.version), n => format!("{} held: {n} harmful checks. Update anyway, pin or wait.", h.version) })),
    (Tone::Ok, |p, running| p.pending_swap.as_ref().filter(|_| running).map(|v| format!("Checks passed; {v} swaps in when the running turn ends"))),
    (Tone::Ok, |p, _| p.pending_swap.as_ref().map(|v| format!("Checks passed; ready to swap to {v}"))),
    (Tone::Muted, |p, _| (p.current.is_none() && p.installed == InstalledStatus::Unknown).then(|| "Looking for the installed version…".to_owned())),
    (Tone::Muted, |p, _| p.current.is_none().then(|| p.newest.as_ref().map_or_else(|| "Not installed".to_owned(), |n| format!("Not installed; latest is {n}")))),
    (Tone::Warn, |p, _| p.offer.as_ref().filter(|o| p.staged.contains(&o.version)).map(|o| format!("{} downloaded; run the gate checks", o.version))),
    (Tone::Warn, |p, _| p.offer.as_ref().map(|o| format!("Update available: {}", o.version))),
    (Tone::Muted, |p, _| p.pin.as_ref().map(|v| format!("Pinned to {v}"))),
    (Tone::Muted, |p, _| p.waiting_past.as_ref().map(|v| format!("Waiting for a version after {v}"))),
    (Tone::Muted, |p, _| p.last_check_unix.is_none().then(|| "Not checked yet".to_owned())),
    (Tone::Ok, |_, _| Some("Up to date".to_owned())),
];

fn status(p: &ProductStatus, turn_running: bool) -> (Tone, String) {
    STATUS_RULES.iter().find_map(|(tone, rule)| rule(p, turn_running).map(|line| (*tone, line))).expect("the last rule always matches")
}

fn step_label(step: Step) -> &'static str {
    match step {
        Step::Check => "Checking feed…",
        Step::Stage => "Downloading…",
        Step::Gate => "Running gate checks…",
        Step::Verify => "Checking signature…",
        Step::Swap | Step::Rollback => "Swapping…",
    }
}

/// The Updates screen, or why updates are unavailable.
pub fn view_screen(app: &App) -> Element<'_, Message> {
    let s = &app.updates;
    if let Err(error) = &s.updater {
        return container(label(error.as_str(), TextRole::Body, Tone::Normal)).center_x(Fill).padding([sp(SpaceRole::M), sp(SpaceRole::Xl)]).into();
    }
    let check = idle(s).next().is_some().then_some(own(Msg::CheckAll));
    let head = row![label("Updates", TextRole::Body, Tone::Normal), Space::new().width(Fill), action("Check all", ButtonKind::Ghost, check)].align_y(Alignment::Center);
    let intro = label("Updates install side by side, pass the gate checks, and swap in between sessions. The previous version stays for rollback.", TextRole::Label, Tone::Muted);
    let products = Column::with_children(s.overview.iter().flat_map(|o| &o.products).map(|p| product(s, p))).spacing(sp(SpaceRole::S));
    let limit = s.overview.as_ref().and_then(|o| o.github_rate_limit).map(|l| label(format!("GitHub API: {} requests left this hour", l.remaining), TextRole::Caption, Tone::Muted));
    let body = scroll(column![head, intro, section(None, "Products", products), limit, section(None, "Peers", peers_view(s))].spacing(sp(SpaceRole::L)));
    container(container(body).max_width(width(LayoutRole::ContentWidth))).center_x(Fill).padding([sp(SpaceRole::M), sp(SpaceRole::Xl)]).into()
}

fn product<'a>(s: &'a State, p: &'a ProductStatus) -> Element<'a, Message> {
    let open = s.selected.as_deref() == Some(p.id.as_str());
    let (tone, line) = status(p, s.running > 0);
    let kind = match p.kind { ProductKind::App => "app", ProductKind::Omp => "omp", ProductKind::Harness(_) => "harness" };
    let name = row![tinted(if open { Icon::ChevronDown } else { Icon::ChevronRight }, TextRole::Caption, Tone::Muted), label(p.label.as_str(), TextRole::Body, Tone::Normal), badge(kind, Tone::Muted)];
    let name = button(name.spacing(sp(SpaceRole::S)).align_y(Alignment::Center)).padding(sp(SpaceRole::Xs)).style(style::button(ButtonKind::Flat)).on_press(own(Msg::Toggle(p.id.clone())));
    let versions = match (&p.current, &p.offer) {
        (Some(current), Some(offer)) => format!("{current} → {}", offer.version),
        (Some(current), None) => current.to_string(),
        (None, _) => "not installed".to_owned(),
    };
    let top = row![name, label(versions, TextRole::Mono, Tone::Normal), Space::new().width(Fill), actions(s, p)].spacing(sp(SpaceRole::M)).align_y(Alignment::Center);
    let line = row![dot(tone), label(line, TextRole::Label, tone)].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    let error = p.error.as_ref().map(|e| errors([e.clone()]));
    let details = open.then(|| column![rule::horizontal(1).style(style::rule), details(p)].spacing(sp(SpaceRole::S)));
    container(column![top, line, error, details].spacing(sp(SpaceRole::S))).padding(sp(SpaceRole::S)).width(Fill).style(style::container(Surface::Card)).into()
}

fn actions<'a>(s: &'a State, p: &'a ProductStatus) -> Element<'a, Message> {
    if let Some(step) = s.busy.get(&p.id) {
        return label(step_label(*step), TextRole::Caption, Tone::Muted).into();
    }
    let id = || p.id.clone();
    let run = |step| Some(own(Msg::Run(id(), step)));
    let choose = |c| Some(own(Msg::Choose(id(), c)));
    let mut actions = row![].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center);
    let offer = p.offer.as_ref().map(|o| &o.version);
    let staged_offer = offer.filter(|v| p.staged.contains(v));
    if let Some(held) = &p.held {
        actions = actions.push(action(format!("Update anyway to {}", held.version), ButtonKind::Danger, choose(HoldChoice::UpdateAnyway)));
        actions = actions.push(p.current.as_ref().map(|c| action(format!("Pin {c}"), ButtonKind::Ghost, choose(HoldChoice::PinCurrent))));
        actions = actions.push(action("Wait", ButtonKind::Ghost, choose(HoldChoice::Wait)));
    } else if let Some(pending) = &p.pending_swap {
        actions = actions.push(action(format!("Swap to {pending}"), ButtonKind::Primary, run(Step::Swap)));
    } else if let Some(offer) = offer.filter(|_| p.current.is_some()) {
        if staged_offer.is_none() {
            actions = actions.push(action(format!("Download {offer}"), ButtonKind::Primary, run(Step::Stage)));
        } else if p.report.as_ref().is_none_or(|r| &r.to != offer) {
            actions = actions.push(action("Run gate checks", ButtonKind::Primary, run(Step::Gate)));
        }
    }
    actions = actions.push((p.kind == ProductKind::App && staged_offer.is_some()).then(|| action("Verify signature", ButtonKind::Ghost, run(Step::Verify))));
    actions = actions.push(p.active.as_ref().and_then(|a| a.previous.as_ref()).map(|v| action(format!("Roll back to {v}"), ButtonKind::Ghost, run(Step::Rollback))));
    actions = actions.push((p.pin.is_some() || p.waiting_past.is_some()).then(|| action("Unpin", ButtonKind::Ghost, Some(own(Msg::Unpin(id()))))));
    actions.push(action("Check", ButtonKind::Ghost, run(Step::Check))).into()
}

fn details(p: &ProductStatus) -> Element<'_, Message> {
    let checked = p.last_check_unix.map_or_else(|| "not checked yet".to_owned(), |at| format!("checked {}", loa_util::time::ago(loa_util::time::now_ms(), at as i64 * 1000)));
    let in_use = match &p.installed {
        InstalledStatus::Unknown => "not looked for yet".to_owned(),
        InstalledStatus::Running => "this app".to_owned(),
        InstalledStatus::Managed(path) => format!("{} (installed by the updater)", path.display()),
        InstalledStatus::System(path) => path.display().to_string(),
        InstalledStatus::Missing(reason) => format!("not installed: {reason}"),
    };
    let signature = match &p.signature {
        None => "not checked (download the update first)".to_owned(),
        Some(SignatureStatus::Verified) => "verified with a trusted key".to_owned(),
        Some(SignatureStatus::Unsigned) => "unsigned: it will not be swapped in".to_owned(),
        Some(SignatureStatus::NoTrustedKeys) => "no trusted release key configured: updates cannot be verified".to_owned(),
        Some(SignatureStatus::Rejected(reason)) => reason.clone(),
    };
    let staged = if p.staged.is_empty() { "none".to_owned() } else { p.staged.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ") };
    let facts = [
        Some(("Feed", format!("{} · {checked}", p.source))),
        p.newest.as_ref().map(|n| ("Newest release", n.to_string())),
        Some(("In use", in_use)),
        p.active.as_ref().map(|a| ("Active", format!("{} (rollback to {})", a.current, a.previous.as_ref().map_or_else(|| "none".to_owned(), ToString::to_string)))),
        Some(("Staged", staged)),
        p.pin.as_ref().map(|v| ("Pinned", v.to_string())),
        p.waiting_past.as_ref().map(|v| ("Waiting", format!("skipping {v} and older"))),
        (p.kind == ProductKind::App).then_some(("Signature", signature)),
    ];
    let facts = Column::with_children(facts.into_iter().flatten().map(|(name, value)| labeled(name, label(value, TextRole::Caption, Tone::Normal)))).spacing(sp(SpaceRole::Xs));
    let report = p.report.as_ref().map_or_else(|| label("No gate report yet.", TextRole::Caption, Tone::Muted).into(), report);
    let notes = (!p.changelog.trim().is_empty()).then(|| folded(Some("Release notes"), p.changelog.lines(), NOTE_LINES, " lines"));
    column![facts, report, notes].spacing(sp(SpaceRole::M)).into()
}

fn peers_view(s: &State) -> Element<'_, Message> {
    if s.peers.is_empty() {
        return label("No peers yet.", TextRole::Label, Tone::Muted).into();
    }
    let summary = match s.peers.iter().filter(|p| matches!(p.standing, Standing::Behind { .. })).count() {
        0 => "No peer is behind.".to_owned(),
        1 => "1 peer is behind.".to_owned(),
        n => format!("{n} peers are behind."),
    };
    let rows = s.peers.iter().map(|p| {
        let (tone, standing) = standing(p);
        let name = p.name.clone().unwrap_or_else(|| crate::kit::text::truncate_trailing(&p.node, 13));
        let shared = p.protocols.iter().map(|s| s.shared.map_or_else(|| format!("{} none", s.family), |v| format!("{} {v}", s.family))).collect::<Vec<_>>().join(" · ");
        let version = p.app_version.as_ref().map_or_else(|| "unknown".to_owned(), ToString::to_string);
        row![dot(tone), label(name, TextRole::Label, Tone::Normal), label(version, TextRole::Mono, Tone::Normal), label(standing, TextRole::Label, tone), label(shared, TextRole::Caption, Tone::Muted)].spacing(sp(SpaceRole::M)).align_y(Alignment::Center).into()
    });
    column![label(summary, TextRole::Label, Tone::Muted)].extend(rows).spacing(sp(SpaceRole::S)).into()
}

/// An optional heading over the first `shown` of `lines`, then how many more there are.
fn folded<'a>(head: Option<&'a str>, lines: impl Iterator<Item = &'a str> + Clone, shown: usize, unit: &str) -> Element<'a, Message> {
    let total = lines.clone().count();
    let more = (total > shown).then(|| label(format!("… {} more{unit}", total - shown), TextRole::Caption, Tone::Muted));
    let head = head.map(|h| label(h, TextRole::Label, Tone::Normal));
    column![head].extend(lines.take(shown).map(|l| label(l, TextRole::Caption, Tone::Muted).into())).push(more).spacing(sp(SpaceRole::Xs)).into()
}

fn report(r: &GateReport) -> Element<'_, Message> {
    let (tone, verdict) = match (r.checks.len(), r.harmful().count()) {
        (0, _) => (Tone::Ok, "No gate checks apply; the signature is checked at swap.".to_owned()),
        (n, 0) => (Tone::Ok, format!("All {n} checks passed.")),
        (n, h) => (Tone::Danger, format!("{h} of {n} checks found something harmful.")),
    };
    let head = row![label(format!("Gate report {} → {}", r.from, r.to), TextRole::Label, Tone::Normal), label(verdict, TextRole::Label, tone)].spacing(sp(SpaceRole::M));
    let checks = r.checks.iter().map(|c| {
        let (icon, tone, verdict) = if c.verdict == Verdict::Pass { (Icon::Check, Tone::Ok, "pass") } else { (Icon::TriangleAlert, Tone::Danger, "harmful") };
        let title = row![tinted(icon, TextRole::Caption, tone), label(c.check.label(), TextRole::Caption, Tone::Normal), label(verdict, TextRole::Caption, tone)].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center);
        let details = (!c.details.is_empty()).then(|| container(folded(None, c.details.iter().map(String::as_str), DETAIL_LINES, "")).padding(iced::Padding::ZERO.left(sp(SpaceRole::L))));
        column![title, details].into()
    });
    column![head].extend(checks).spacing(sp(SpaceRole::S)).into()
}

/// A peer's standing: it can't talk without a shared protocol, else its version against this app.
fn standing(p: &PeerStanding) -> (Tone, String) {
    if !p.can_talk {
        return (Tone::Danger, "can't talk: no shared protocol".to_owned());
    }
    match p.standing {
        Standing::Current => (Tone::Ok, "current".to_owned()),
        Standing::Ahead => (Tone::Muted, "ahead of this app".to_owned()),
        Standing::Unknown => (Tone::Muted, "version unknown".to_owned()),
        Standing::Behind { majors, minors, patches } => {
            let (n, one, many) = if majors > 0 { (majors, "major", "majors") } else if minors > 0 { (minors, "minor", "minors") } else { (patches, "patch", "patches") };
            (Tone::Warn, match n { 0 => "behind (prerelease)".to_owned(), 1 => format!("behind by 1 {one}"), n => format!("behind by {n} {many}") })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines_follow_the_first_matching_rule() {
        use loa_settings::updates::{CheckResult, GateCheck, HeldUpdate};
        let v = |s: &str| Version::parse(s).unwrap();
        let product = |kind, current: Option<&str>| ProductStatus {
            id: "p".into(), label: "p".into(), kind, source: String::new(), current: current.map(v), installed: InstalledStatus::Running, offer: None, newest: None,
            changelog: String::new(), last_check_unix: Some(100), staged: Vec::new(), active: None, report: None, held: None, pending_swap: None, pin: None, waiting_past: None,
            signature: None, restart_required: false, error: None,
        };
        let mut held = product(ProductKind::Omp, Some("19.0.0"));
        let report = GateReport { product: "omp".into(), from: v("19.0.0"), to: v("19.1.0"), checks: vec![CheckResult::harmful(GateCheck::ToolSchemas, vec![]); 2] };
        held.held = Some(HeldUpdate { version: v("19.1.0"), report, held_at_unix: 0 });
        let mut pending = product(ProductKind::App, Some("0.1.0"));
        pending.pending_swap = Some(v("0.2.0"));
        let mut missing = product(ProductKind::Harness("claude".into()), None);
        (missing.installed, missing.newest) = (InstalledStatus::Missing("not on PATH".into()), Some(v("2.0.14")));
        let cases = [
            (&held, false, Tone::Danger, "19.1.0 held: 2 harmful checks. Update anyway, pin or wait."),
            (&pending, true, Tone::Ok, "Checks passed; 0.2.0 swaps in when the running turn ends"),
            (&missing, false, Tone::Muted, "Not installed; latest is 2.0.14"),
            (&product(ProductKind::Omp, Some("1.0.0")), false, Tone::Ok, "Up to date"),
        ];
        for (p, running, tone, line) in cases {
            assert_eq!(status(p, running), (tone, line.to_owned()));
        }
    }
}
