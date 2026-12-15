use omgui_contracts_base::delegation::mode_access;
use omgui_contracts_harness::SessionConfig;
use omgui_core::{Dom, NodeId, SessionMode, attr};

use super::{HARNESS, PERMISSION_MODES};

fn known(mode: &str) -> Option<&'static str> {
    PERMISSION_MODES.iter().copied().find(|candidate| *candidate == mode)
}

// Claude can announce the mode restored by ExitPlanMode before OMGUI even
// receives the approval request. Keep Plan latched independently of that report.
#[derive(Clone, Copy, Default)]
struct Ceiling {
    normal: Option<&'static str>,
    plan: bool,
}

impl Ceiling {
    fn lower(&mut self, reported: Option<&str>) {
        if reported == Some("plan") {
            self.plan = true;
        } else if mode_access(HARNESS, reported) < mode_access(HARNESS, self.normal) {
            self.normal = reported.and_then(known);
        }
    }
}

/// Process-local authority. Neither the public mode nor the journal's effective
/// Claude mode is evidence that the user selected a more permissive policy.
#[derive(Default)]
pub(super) struct CallerPermission {
    current: Ceiling,
    switching: Ceiling,
    disabled: Option<&'static str>,
    exit: Option<NodeId>,
}

impl CallerPermission {
    pub fn launch(&mut self, config: &SessionConfig, requested: Option<&str>) {
        let normal = match config.approval_mode.as_deref() {
            Some("plan") => Some("default"),
            mode => mode.and_then(known),
        };
        self.current = Ceiling { normal, plan: requested == Some("plan") };
    }

    pub fn mode(&self) -> Option<&'static str> {
        if self.current.plan { Some("plan") } else { self.current.normal }
    }

    pub fn observe(&mut self, mode: Option<&str>) {
        self.current.lower(mode);
        // A native downgrade can race either side of a set_permission_mode reply.
        self.switching.lower(mode);
    }

    pub fn begin_switch(&mut self, requested: &str) {
        self.switching = if requested == "plan" {
            Ceiling { plan: true, ..self.current }
        } else {
            Ceiling { normal: known(requested), plan: false }
        };
    }

    pub fn acknowledge_switch(&mut self, fallback: &str, applied: Option<&str>) {
        self.current = self.switching;
        self.exit = None;
        self.current.lower(Some(fallback));
        self.current.lower(applied);
        self.enforce_policy();
    }

    pub fn disable(&mut self, mode: &str) {
        self.disabled = known(mode);
        self.enforce_policy();
    }

    fn enforce_policy(&mut self) {
        // Keep a confirmed lower mode; a contradictory report isn't a grant.
        if !self.current.plan && self.current.normal == self.disabled {
            self.current.normal = None;
        }
    }

    pub fn request_exit(&mut self, decision: NodeId) {
        if self.current.plan { self.exit = Some(decision); }
    }

    pub fn approve_exit(&mut self, decision: NodeId, restored: &str) {
        if self.exit == Some(decision) {
            self.exit = None;
            self.current.plan = false;
            self.current.lower(Some(restored));
            self.enforce_policy();
        }
    }
}

// Store the effective mode and the host preference that produced it in one journal patch.
pub(super) const LAUNCH_PERMISSION: &str = "x-omgui-host-claude-launch-permission";

fn saved(dom: &Dom) -> Option<(&str, &str, &str)> {
    let root = dom.root()?;
    if let Some(record) = root.attr(LAUNCH_PERMISSION) {
        let [selection, configured, mode] = record.as_list()? else { return None };
        let mode = mode.as_str().filter(|mode| PERMISSION_MODES.contains(mode))?;
        return Some((selection.as_str()?, configured.as_str()?, mode));
    }
    // Old sessions recorded Plan only in the public projection. That projection
    // can only restore the restrictive Plan state when the host has no preference.
    (root.str_attr(attr::MODE) == Some("plan")).then_some(("", "", "plan"))
}

pub(super) fn saved_approval_mode<'a>(dom: &'a Dom, configured: Option<&str>, selection: Option<&str>) -> Option<&'a str> {
    let (applied, original, mode) = saved(dom)?;
    (applied == selection.unwrap_or_default() && original == configured.unwrap_or_default()).then_some(mode)
}

#[derive(Clone)]
pub(super) struct LaunchPermission {
    pub selection: String,
    pub configured: String,
    pub mode: String,
    pub persisted: bool,
}

impl LaunchPermission {
    pub fn read(dom: &Dom) -> Option<Self> {
        let (selection, configured, mode) = saved(dom)?;
        let persisted = dom.root()?.attr(LAUNCH_PERMISSION).is_some();
        Some(Self { selection: selection.into(), configured: configured.into(), mode: mode.into(), persisted })
    }
}

pub(super) fn requested<'a>(config: &'a SessionConfig, saved: Option<&LaunchPermission>) -> Option<&'a str> {
    if let Some(grant) = config.delegated_access { return Some(super::target::mode(grant)); }
    let configured = config.approval_mode.as_deref().filter(|mode| PERMISSION_MODES.contains(mode));
    let saved = saved.filter(|p| p.selection == config.approval_selection.as_deref().unwrap_or_default() && p.configured == configured.unwrap_or_default());
    match config.mode {
        Some(SessionMode::Plan) => Some("plan"),
        Some(SessionMode::Normal) if configured == Some("plan") => Some("default"),
        None if saved.is_some_and(|p| p.mode == "plan") => Some("plan"),
        _ if saved.is_some() && configured == Some("plan") => Some("default"),
        _ => configured,
    }
}
