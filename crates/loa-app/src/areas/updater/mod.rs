//! Updates of the app, omp and the harnesses: feed checks, staging, gate checks, holds, swaps between turns, rollback.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use iced::{Element, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Prompt, SessionConfig};
use loa_settings::updates::{HoldChoice, InstalledStatus, Overview, PeerInfo, PeerStanding, ProductKind};
use loa_updater::{SwapOutcome, TurnGate, Updater, UpdaterConfig, default_products, peers};
use loa_util::error::Result;
use semver::Version;

use crate::area::{Area, AreaCommand, Ctx, Target};
use crate::runtime::session::SessionEvent;
use crate::settings::updates::Step;

#[derive(Clone, Debug)]
pub enum Message {
    /// Show the Updates screen (palette, sidebar row).
    Open,
    /// Show or hide a product's details.
    Toggle(String),
    CheckAll,
    Run(String, Step),
    Choose(String, HoldChoice),
    Unpin(String),
    /// A step finished for this product (`None`: every product), with a notice to show.
    Done(Option<String>, Option<String>),
}

pub struct State {
    pub(crate) updater: std::result::Result<Updater, String>,
    /// Running turns, for swaps between turns only.
    turns: Arc<TurnGate>,
    pub(crate) running: usize,
    version: Version,
    interval: Duration,
    pub(crate) overview: Option<Overview>,
    pub(crate) peers: Vec<PeerStanding>,
    /// The product whose details are open.
    pub(crate) selected: Option<String>,
    pub(crate) busy: BTreeMap<String, Step>,
}

impl State {
    /// Re-reads the updater's overview, the sidebar row and the peers' standings.
    fn refresh(&mut self, ctx: &mut Ctx) {
        let Ok(updater) = &self.updater else { return };
        let overview = updater.overview();
        let waiting = |p: &&loa_settings::updates::ProductStatus| p.offer.is_some() || p.held.is_some() || p.pending_swap.is_some() || p.restart_required;
        ctx.shell.sidebar_mut().set_updates(overview.products.iter().filter(|p| p.current.is_some()).filter(waiting).count());
        // Without a hello there is nothing to compare.
        let known: Vec<PeerInfo> = ctx.node.get().map(|node| node.peers()).unwrap_or_default().into_iter().filter(|p| !p.protocols.is_empty())
            .map(|p| PeerInfo { node: p.key.to_string(), app_version: p.app_version.as_deref().and_then(|v| Version::parse(v.trim_start_matches('v')).ok()), name: p.name, alpns: p.protocols })
            .collect();
        self.peers = peers::classify(&self.version, &loa_p2p::local_protocols(), &known);
        self.selected = self.selected.take().filter(|id| overview.products.iter().any(|p| p.id == *id));
        self.overview = Some(overview);
    }

    /// The products without a running step.
    pub(crate) fn idle(&self) -> impl Iterator<Item = &str> {
        self.overview.iter().flat_map(|o| &o.products).filter(|p| !self.busy.contains_key(&p.id)).map(|p| p.id.as_str())
    }

    /// The updater, when product `id` is listed and idle.
    fn idle_updater(&self, id: &str) -> Option<Updater> { self.idle().any(|idle| idle == id).then(|| self.updater.clone().ok()).flatten() }

    /// Runs step `step` of product `id` on the updater.
    fn step(&mut self, id: String, step: Step) -> Task<Message> {
        let Some(updater) = self.idle_updater(&id) else { return Task::none() };
        self.busy.insert(id.clone(), step);
        let turns = Arc::clone(&self.turns);
        let done = id.clone();
        Task::perform(async move {
            match step {
                Step::Check => { let _ = updater.check(&id).await; }
                Step::Stage => { let _ = updater.stage(&id).await; }
                Step::Verify => { let _ = updater.verify(&id).await; }
                Step::Gate => {
                    let report = updater.gate(&id).await.ok()?;
                    if report.is_clean() { return swap_note(&updater, &id, &updater.swap(&id, &turns)); }
                    return Some(format!("{} {} held: {} gate check(s) found harmful changes", label_of(&updater, &id), report.to, report.harmful().count()));
                }
                Step::Swap => return swap_note(&updater, &id, &updater.swap(&id, &turns)),
                Step::Rollback => return swap_note(&updater, &id, &updater.rollback(&id, &turns)),
            }
            None
        }, move |note| Message::Done(Some(done), note))
    }

    /// Checks every feed of the products without a running step.
    fn check_all(&mut self) -> Task<Message> {
        let idle: Vec<_> = self.idle().map(|id| (id.to_owned(), Step::Check)).collect();
        let Some(updater) = self.updater.clone().ok().filter(|_| !idle.is_empty()) else { return Task::none() };
        self.busy.extend(idle);
        Task::perform(
            async move {
                updater.detect().await;
                match updater.check_all().await.into_iter().filter(|(_, result)| result.is_err()).count() {
                    0 => None,
                    1 => Some("1 update feed couldn't be read; see Updates".to_owned()),
                    n => Some(format!("{n} update feeds couldn't be read; see Updates")),
                }
            },
            |note| Message::Done(None, note),
        )
    }

    /// An instant change of a listed, idle product; the pins it leaves are saved.
    fn instant(&mut self, id: String, ctx: &mut Ctx, change: impl FnOnce(&Updater, &str) -> Option<String>) -> Task<Message> {
        let Some(updater) = self.idle_updater(&id) else { return Task::none() };
        let note = change(&updater, &id);
        let pins: BTreeMap<String, String> = updater.overview().products.into_iter().filter_map(|p| p.pin.map(|pin| (p.id, pin.to_string()))).collect();
        ctx.edit_config("pins", |config| config.updater.pins = pins);
        Task::done(Message::Done(Some(id), note))
    }

    /// Records how many sessions are mid turn; once none is, swaps in the versions cleared meanwhile.
    fn set_running(&mut self, running: usize, ctx: &mut Ctx) {
        if running == self.running {
            return;
        }
        self.running = running;
        self.turns.set(running);
        if running == 0
            && let Ok(updater) = &self.updater
        {
            let notes: Vec<String> = updater.apply_pending(&self.turns).into_iter().filter_map(|(id, outcome)| swap_note(updater, &id, &outcome)).collect();
            if !notes.is_empty() {
                ctx.notify(notes.join("; "));
            }
        }
        self.refresh(ctx);
    }
}

impl Area for State {
    const ID: &'static str = "updater";
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("updater.open", "Updates", "Commands", |state, _, ctx| state.update(Message::Open, ctx)),
        AreaCommand::<Self>::new("updater.check", "Check for updates", "Commands", |state, _, ctx| {
            let open = state.update(Message::Open, ctx);
            Task::batch([open, state.check_all()])
        }),
    ];

    type Message = Message;

    /// Opens the updater under `<data>/updates` and checks every feed.
    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let version = Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is semver");
        let mut problems = Vec::new();
        let settings = ctx.services.storage.config.load().map(|config| config.updater).unwrap_or_else(|error| {
            problems.push(format!("Update settings unreadable ({error}); using defaults"));
            loa_settings::app::UpdaterSettings::default()
        });
        let mut config = UpdaterConfig::new(ctx.services.storage.dirs.data.join("updates"), default_products(version.clone()));
        config.github_token = settings.github_token.clone().filter(|token| !token.is_empty());
        config.adapters = Some(crate::adapters::update_gates::adapters());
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
                    Ok(version) => { pins.insert(id.clone(), version); }
                    Err(error) => problems.push(format!("updater.pins.{id}: {error}")),
                }
            }
            if let Err(error) = updater.set_pins(pins) {
                problems.push(format!("updater.pins: {error}"));
            }
        }
        if !problems.is_empty() {
            ctx.notify(problems.join("; "));
        }
        let (turns, interval) = (Arc::default(), settings.check_interval());
        let mut state = Self { updater, turns, running: 0, version, interval, overview: None, peers: Vec::new(), selected: None, busy: BTreeMap::new() };
        state.refresh(ctx);
        let task = state.check_all();
        (state, task)
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        match message {
            Message::Open => {
                ctx.show_screen(Self::ID);
                self.refresh(ctx);
            }
            Message::Toggle(id) => self.selected = if self.selected.as_ref() == Some(&id) { None } else { Some(id) },
            Message::CheckAll => return self.check_all(),
            Message::Run(id, step) => return self.step(id, step),
            Message::Choose(id, choice) => {
                let turns = Arc::clone(&self.turns);
                return self.instant(id, ctx, move |u, id| match u.choose(id, choice) {
                    Ok(Some(_)) => swap_note(u, id, &u.swap(id, &turns)),
                    Ok(None) | Err(_) => None,
                });
            }
            Message::Unpin(id) => return self.instant(id, ctx, |u, id| { let _ = u.unpin(id); None }),
            Message::Done(id, note) => {
                match id {
                    Some(id) => { self.busy.remove(&id); }
                    None => self.busy.clear(),
                }
                self.refresh(ctx);
                if let Some(note) = note {
                    ctx.notify(note);
                }
            }
        }
        Task::none()
    }

    fn view_screen<'a>(&'a self, _: &'a Ctx) -> Option<Element<'a, Message>> { Some(self.view()) }

    fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, _: &Ctx) {
        // The updater names Claude Code's product `claude`.
        let product = if target.harness == loa_harness::claude::HARNESS { "claude" } else { target.harness };
        if let Some(p) = self.overview.as_ref().and_then(|o| o.products.iter().find(|p| p.id == product))
            && let InstalledStatus::Managed(path) = &p.installed
        { config.executable = Some(path.clone()); }
    }

    fn before_send(&mut self, session: &SessionId, _: &mut Prompt, ctx: &mut Ctx) {
        // The turn starts now; a swap must not slip in before its patch.
        let others = ctx.runtime.sessions().iter().filter(|open| open.is_busy() && open.id() != session).count();
        self.set_running(others + 1, ctx);
    }

    fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        if matches!(event, SessionEvent::TurnStarted { .. } | SessionEvent::TurnEnded { .. } | SessionEvent::Closed(_) | SessionEvent::Loaded(_)) {
            let running = ctx.runtime.sessions().iter().filter(|open| open.is_busy()).count();
            self.set_running(running, ctx);
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> { iced::time::every(self.interval).map(|_| Message::CheckAll) }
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
