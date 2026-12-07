use omgui_contracts::harness::SessionConfig;
use omgui_core::{Dom, SessionMode, attr};

use super::PERMISSION_MODES;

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
