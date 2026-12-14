use super::{HARNESS, str_at};
use omgui_contracts_base::delegation::mode_access;
use serde_json::Value as Json;
use std::path::Path;
use std::sync::Arc;

// Codex app-server v2 (0.177.3) accepts SandboxMode strings, but reports
// SandboxPolicy objects on all three thread opens and on settings changes.
pub(super) struct Preset {
    name: &'static str,
    pub policy: &'static str,
    pub sandbox: &'static str,
    sandbox_type: &'static str,
}

pub(super) const AUTO: Preset = Preset { name: "auto", policy: "on-request", sandbox: "workspace-write", sandbox_type: "workspaceWrite" };
const READ_ONLY: Preset = Preset { name: "read-only", policy: "on-request", sandbox: "read-only", sandbox_type: "readOnly" };
const ASK: Preset = Preset { name: "ask", policy: "untrusted", sandbox: "workspace-write", sandbox_type: "workspaceWrite" };
const FULL: Preset = Preset { name: "full", policy: "never", sandbox: "danger-full-access", sandbox_type: "dangerFullAccess" };
const PRESETS: &[Preset] = &[AUTO, READ_ONLY, ASK, FULL];

/// The first entry is the default for a new session, not an implicit delegation grant.
pub const APPROVAL_MODES: &[&str] = &[AUTO.name, READ_ONLY.name, ASK.name, FULL.name];

pub(super) fn requested(mode: Option<&str>) -> Option<&'static Preset> {
    let mode = mode?;
    PRESETS.iter().find(|p| p.name == mode)
}

fn reported(settings: &Json, sandbox: &Json) -> Option<&'static str> {
    let policy = str_at(settings, "approvalPolicy")?;
    let kind = str_at(sandbox, "type")?;
    let preset = PRESETS.iter().find(|p| p.policy == policy && p.sandbox_type == kind)?;
    if str_at(settings, "approvalsReviewer") != Some("user") { return None; }
    for (field, value) in sandbox.as_object()? {
        match (kind, field.as_str()) {
            (_, "type") => {}
            ("workspaceWrite" | "readOnly", "networkAccess") if value.is_boolean() => {}
            ("workspaceWrite", "excludeSlashTmp" | "excludeTmpdirEnvVar") if value.is_boolean() => {}
            ("workspaceWrite", "writableRoots") if value.as_array()?.iter().all(|root| root.as_str().is_some_and(|s| Path::new(s).is_absolute())) => {}
            _ => return None,
        }
    }
    Some(preset.name)
}

/// Only a fresh app selection can grant authority. Native settings can reduce
/// it, but even a later exact match cannot undo a downgrade on this binding.
#[derive(Default)]
pub(super) struct Approval {
    pub open_id: Option<String>,
    pub thread_id: Option<Arc<str>>,
    pub effective: Option<&'static str>,
    pub caller: Option<&'static str>,
}

impl Approval {
    pub fn new(selected: Option<&Preset>) -> Self {
        Self { caller: selected.map(|p| p.name), ..Self::default() }
    }

    pub fn opened(&mut self, id: &str, result: &Json) {
        if self.open_id.as_deref() != Some(id) { return; }
        self.open_id = None;
        self.thread_id = result.pointer("/thread/id").and_then(Json::as_str).filter(|id| !id.trim().is_empty()).map(Arc::from);
        self.effective = reported(result, &result["sandbox"]);
        // A stronger response is not confirmation of the user's choice.
        self.caller = self.effective.filter(|_| self.caller.is_some() && mode_access(HARNESS, self.effective) <= mode_access(HARNESS, self.caller));
    }

    pub fn updated(&mut self, params: &Json) {
        let Some(thread) = self.thread_id.as_deref() else { return };
        if str_at(params, "threadId").is_some_and(|id| id != thread) { return; }
        let settings = &params["threadSettings"];
        self.effective = str_at(params, "threadId").and_then(|_| reported(settings, &settings["sandboxPolicy"]));
        if mode_access(HARNESS, self.effective) < mode_access(HARNESS, self.caller) {
            self.caller = self.effective;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unconfirmed_and_mismatched_reports_cannot_grant_authority() {
        let full = json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"},"approvalsReviewer":"user"});
        let ask = json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"user"});
        for (selection, mut report, effective, caller) in [
            (Some("unknown"), full.clone(), Some("full"), None),
            (Some("ask"), full, Some("full"), None),
            (Some("full"), ask, Some("ask"), Some("ask")),
            (Some("full"), json!({}), None, None),
            (Some("full"), json!({"approvalPolicy":"never","sandbox":"danger-full-access","approvalsReviewer":"user"}), None, None),
            (Some("full"), json!({"approvalPolicy":"never","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"user"}), None, None),
            (Some("full"), json!({"approvalPolicy":"never","sandbox":{"type":"dangerFullAccess"}}), None, None),
            (Some("ask"), json!({"approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite"},"approvalsReviewer":"auto_review"}), None, None),
            (Some("auto"), json!({"approvalPolicy":"on-request","sandbox":{"type":"workspaceWrite","networkAccess":"yes"},"approvalsReviewer":"user"}), None, None),
        ] {
            let mut approval = Approval::new(requested(selection));
            approval.open_id = Some("open".into());
            report["thread"] = json!({"id":"source"});
            approval.opened("open", &report);
            assert_eq!((approval.effective, approval.caller), (effective, caller), "{selection:?}: {report}");
        }
    }
}
