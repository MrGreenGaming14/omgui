use omgui_contracts::harness::SessionConfig;
use omgui_core::{Dom, SessionMode};

use super::PERMISSION_MODES;

// Pair the native mode with the picker selection it belongs to in one journal patch.
// Older journals have no trusted mode, so the current host preference applies.
pub(super) const LAUNCH_PERMISSION: &str = "x-omgui-host-claude-launch-permission";

fn saved(dom: &Dom) -> Option<(&str, &str)> {
    let [selection, mode] = dom.root()?.attr(LAUNCH_PERMISSION)?.as_list()? else { return None };
    let mode = mode.as_str().filter(|mode| PERMISSION_MODES.contains(mode))?;
    Some((selection.as_str()?, mode))
}

pub fn saved_approval_mode<'a>(dom: &'a Dom, selection: Option<&str>) -> Option<&'a str> {
    let (applied, mode) = saved(dom)?;
    (applied == selection.unwrap_or_default()).then_some(mode)
}

#[derive(Clone)]
pub(super) struct LaunchPermission {
    pub selection: String,
    pub mode: String,
}

impl LaunchPermission {
    pub fn read(dom: &Dom) -> Option<Self> {
        let (selection, mode) = saved(dom)?;
        Some(Self { selection: selection.into(), mode: mode.into() })
    }
}

pub(super) fn requested<'a>(config: &'a SessionConfig, saved: Option<&LaunchPermission>) -> Option<&'a str> {
    let configured = config.approval_mode.as_deref().filter(|mode| PERMISSION_MODES.contains(mode));
    let saved = saved.filter(|p| p.selection == config.approval_selection.as_deref().unwrap_or_default());
    match config.mode {
        Some(SessionMode::Plan) => Some("plan"),
        None if saved.is_some_and(|p| p.mode == "plan") => Some("plan"),
        _ if saved.is_some() && config.approval_selection.is_some() && configured == Some("plan") => Some("default"),
        _ => configured,
    }
}
