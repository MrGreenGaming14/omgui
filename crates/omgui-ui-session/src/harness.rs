//! Harness settings: the state, the access-mode queries and wrappers over the lifecycle's harness behaviour.
use crate::sessions::StateAccess as _;
use std::collections::{BTreeMap, HashMap};
use omgui_settings::app::ApprovalPreference;

use iced::{Element, Task};
use omgui_contracts_harness::Availability;
use omgui_core::SessionMode;

use omgui_ui_core::app::{App, Message};
use omgui_ui_core::shell::picker::Choice;
use crate::hooks::lifecycle;
use crate::sessions::Session;

pub const TAB: &str = "harnesses";

pub const ACCESS: [(&str, &str, &str); 11] = [
    ("always-ask", "Ask first", "Reads run; edits and commands ask"),
    ("always-ask-cached", "Ask and remember", "Asks before file reads and writes, remembers answers"),
    ("write", "Auto-edit", "Reads and edits run; commands ask"),
    ("yolo", "Full access", "Everything runs without asking"),
    ("default", "Ask when needed", "Ask before tools that require approval"),
    ("plan", "Plan", "Review a plan before edits"),
    ("dontAsk", "Approved tools only", "Deny tools outside the allow rules"),
    ("acceptEdits", "Accept edits", "Allow file edits while keeping other permission rules"),
    ("accept-edits", "Accept edits", "Allow edits; commands still ask"),
    ("bypassPermissions", "Bypass permissions", "Run tools without interactive approval"),
    ("auto", "Automatic", "Let Claude's classifier review tool calls"),
];
pub const ACCESS_DEFAULT: &str = "always-ask";

#[derive(Clone, Debug)]
pub enum Msg {
    Pick(String),
    PickForDraft(String),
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
    launch_mode: Option<(String, SessionMode)>,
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

/// An explicit mode for the center draft on this harness. It is not a persisted default.
pub fn launch_mode(app: &App, harness: &str) -> Option<SessionMode> {
    app.harness().launch_mode.as_ref().filter(|(id, _)| id == harness).map(|(_, mode)| *mode)
}

pub fn set_launch_mode(app: &mut App, harness: String, mode: SessionMode) {
    app.harness_mut().launch_mode = Some((harness, mode));
}

pub fn clear_launch_mode(app: &mut App) { app.harness_mut().launch_mode = None; }

pub const OMP_ONLY: &str = "Available with OMP sessions";

pub fn is_omp(app: &App) -> bool { current(app) == Some(omgui_harness::omp::HARNESS) }

pub fn configured_access<'a>(app: &'a App, adapter: &str) -> Option<&'a ApprovalPreference> {
    let modes = app.services.harnesses.traits(adapter).approval_modes;
    app.harness().access.get(adapter).filter(|pref| modes.contains(&pref.mode.as_str()))
}

pub fn effective_access(app: &App, session: Option<&Session>, adapter: &str) -> String {
    let modes = app.services.harnesses.traits(adapter).approval_modes;
    let live = session.and_then(Session::live_harness);
    let effective = live.and_then(|h| h.effective_approval_mode());
    if adapter == "antigravity" && live.is_some() {
        return effective.unwrap_or_default();
    }
    let effective = effective.filter(|mode| modes.contains(&mode.as_str()));
    let preference = configured_access(app, adapter);
    let effective = effective.or_else(|| {
        let session = session.filter(|s| s.is_local())?;
        let owner = app.services.harnesses.adapter(adapter)?;
        session.with_journal(|dom| owner.saved_approval_mode(dom, preference.map(|p| p.mode.as_str()), preference.map(|p| p.selection.as_str())).map(str::to_owned))
    });
    effective.unwrap_or_else(|| preference.map(|pref| pref.mode.as_str())
        .or_else(|| modes.first().copied()).unwrap_or(ACCESS_DEFAULT).to_owned())
}

pub fn access_options(app: &App) -> (Vec<&'static (&'static str, &'static str, &'static str)>, String) {
    let adapter = current(app).unwrap_or_default();
    let modes = app.services.harnesses.traits(adapter).approval_modes;
    let current = effective_access(app, app.sessions().active(), adapter);
    (ACCESS.iter().filter(|(id, _, _)| modes.contains(id)).collect(), current)
}

pub fn boot(app: &mut App) -> Task<Message> { let f = lifecycle(app).harness_boot; f(app) }
pub fn probe_all(app: &mut App) -> Task<Message> { let f = lifecycle(app).probe_all; f(app) }
pub fn set_access(app: &mut App, id: String) -> Task<Message> { let f = lifecycle(app).set_access; f(app, id) }
pub fn update(app: &mut App, msg: Msg) -> Task<Message> { let f = lifecycle(app).harness_update; f(app, msg) }
pub fn access_choices(app: &App) -> Option<(String, Vec<Choice>)> {
    let (options, current) = access_options(app);
    if options.is_empty() { return None; }
    let label = options.iter().find(|(id, ..)| *id == current.as_str()).map_or("Permissions", |(_, label, _)| *label).to_owned();
    let antigravity = self::current(app) == Some("antigravity");
    let copy = |id, label, detail| if antigravity && id == "auto" {
        ("Automatic", "Antigravity's most permissive mode; tools can run without asking")
    } else { (label, detail) };
    let choices = options.into_iter().map(|&(id, label, detail)| {
        let (label, detail) = copy(id, label, detail);
        Choice {
            label: label.to_owned(), detail: Some(detail.to_owned()), current: id == current.as_str(),
            on: Some(Message::from(Msg::Access(id.to_owned()))),
        }
    }).collect();
    Some((label, choices))
}
pub fn access_chip(app: &App) -> Option<Element<'_, Message>> { (lifecycle(app).access_chip)(app) }
pub fn chip(app: &App, compact: bool) -> Option<Element<'_, Message>> { (lifecycle(app).harness_chip)(app, compact) }
pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> { (lifecycle(app).harness_tab)(app, id) }
