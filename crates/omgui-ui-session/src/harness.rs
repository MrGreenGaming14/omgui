//! Harness settings: the state, the access-mode queries and wrappers over the lifecycle's harness behaviour.
use crate::sessions::StateAccess as _;
use std::collections::{BTreeMap, HashMap};
use omgui_settings::app::ApprovalPreference;

use iced::{Element, Task};
use omgui_contracts::harness::Availability;

use omgui_ui_core::app::{App, Message};
use crate::hooks::lifecycle;
use crate::sessions::Session;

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

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}

#[derive(Default)]
pub struct State {
    pub default: Option<String>,
    pub access: BTreeMap<String, ApprovalPreference>,
    pub probes: HashMap<String, u64>,
    pub probing: Vec<String>,
    pub next_probe: u64,
    pub drafts: HashMap<String, String>,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn harness(&self) -> &State;
    fn harness_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn harness(&self) -> &State { self.state() }
    fn harness_mut(&mut self) -> &mut State { self.state_mut() }
}

impl State {
    pub fn new(default: Option<String>) -> Self { Self { default, ..Self::default() } }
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

pub fn boot(app: &mut App) -> Task<Message> { let f = lifecycle(app).harness_boot; f(app) }
pub fn probe_all(app: &mut App) -> Task<Message> { let f = lifecycle(app).probe_all; f(app) }
pub fn set_access(app: &mut App, id: String) -> Task<Message> { let f = lifecycle(app).set_access; f(app, id) }
pub fn update(app: &mut App, msg: Msg) -> Task<Message> { let f = lifecycle(app).harness_update; f(app, msg) }
pub fn access_chip(app: &App) -> Option<Element<'_, Message>> { (lifecycle(app).access_chip)(app) }
pub fn chip(app: &App) -> Option<Element<'_, Message>> { (lifecycle(app).harness_chip)(app) }
pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> { (lifecycle(app).harness_tab)(app, id) }
