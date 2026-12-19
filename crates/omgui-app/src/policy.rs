use std::path::Path;

use omgui_contracts_harness::{Adapter, HarnessSession};
use omgui_core_api::Dom;
use omgui_settings::app::ApprovalPreference;

pub const ACCESS_DEFAULT: &str = "always-ask";

pub fn effective_access(adapter: &dyn Adapter, modes: &[&str], live: Option<&dyn HarnessSession>, dom: Option<&Dom>, preference: Option<&ApprovalPreference>) -> String {
    project_access(adapter, modes, live.and_then(HarnessSession::effective_approval_mode), live.is_some(), dom, preference)
}

pub(crate) fn project_access(adapter: &dyn Adapter, modes: &[&str], effective: Option<String>, bound: bool,
    dom: Option<&Dom>, preference: Option<&ApprovalPreference>) -> String
{
    if bound && matches!(adapter.harness(), "antigravity" | "codex") { return effective.unwrap_or_default(); }
    let preference = preference.filter(|p| modes.contains(&p.mode.as_str()));
    effective.filter(|mode| modes.contains(&mode.as_str())).or_else(|| {
        adapter.saved_approval_mode(dom?, preference.map(|p| p.mode.as_str()), preference.map(|p| p.selection.as_str())).map(str::to_owned)
    }).unwrap_or_else(|| preference.map(|p| p.mode.as_str()).or_else(|| modes.first().copied()).unwrap_or(ACCESS_DEFAULT).to_owned())
}

pub fn plan_access_block(native: bool, modes: &[&str], effective: &str) -> Option<&'static str> {
    if native { return None; }
    if !modes.contains(&ACCESS_DEFAULT) { return Some("This harness cannot enforce Plan mode"); }
    (effective != ACCESS_DEFAULT).then_some("Choose Ask first access to use Plan mode")
}

pub(crate) fn missing_resume_folder(folder: &Path) -> Option<String> {
    (!folder.is_dir()).then(|| format!("Can't resume this session: its folder is unavailable ({})", folder.display()))
}
