//! Shared agent-run details exchanged between host harnesses and the GUI.
//!
//! A live run is summarized as a compact `RunDetails` report. The report is
//! stored as an opaque host-only string on a Job node (`attr::RUN_DETAILS`),
//! so peers never see its contents. Every field is optional so a producer can
//! report exactly what changed; [`RunDetails::merge`] applies only reported
//! fields to a running baseline. Zero and empty values are preserved as real
//! reports: only absent fields are skipped in the compact encoding.

use omgui_core::schema::{attr, native_attr};
use omgui_core::Node;
use serde::{Deserialize, Serialize};

/// What the agent run is doing right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Activity {
    Thinking,
    WritingResponse,
    WritingCall,
    RunningTool,
    Waiting,
    Retrying,
}

/// A tool call attached to a run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<bool>,
}

/// Retry state reported for a waiting or failing run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRetry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_attempts: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Terminal outcome of a run.
///
/// Every field is optional so a sparse terminal update can be merged fieldwise
/// into an earlier outcome; a `None` `RunDetails::result` simply means no
/// terminal outcome has been reported yet.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abort_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aborted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_available: Option<bool>,
}

impl RunResult {
    /// Merge another result in fieldwise.
    ///
    /// Only reported fields (present `Some` values) replace the baseline, so a
    /// sparse follow-up can extend an earlier outcome without erasing
    /// observations that were not re-reported. `None` results are handled by
    /// [`RunDetails::merge`].
    pub fn merge(&mut self, incoming: Self) {
        macro_rules! replace_some {
            ($($field:ident),+ $(,)?) => {$(
                if incoming.$field.is_some() { self.$field = incoming.$field; }
            )+};
        }
        replace_some!(output, stderr, error, abort_reason, structured_status, aborted, truncated, isolated, branch_available, patch_available);
    }
}

/// Live summary of an agent run, reported by the host harness.
///
/// The report is encoded sparsely: absent fields are skipped, while reported
/// zeros and empty values are kept. The empty report encodes as `{}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_intent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_update_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_percent: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_available: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_fallback: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisor: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_override: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<Activity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_tool: Option<RunTool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_tools: Vec<RunTool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_output: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RunRetry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_failure: Option<RunRetry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RunResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<bool>,
}

impl RunDetails {
    /// Encode this report as a stable compact JSON string.
    ///
    /// Field order follows the declaration order of `RunDetails`, absent
    /// fields are skipped, and reported zeros are kept. Older readers ignore
    /// unknown fields, so the encoding stays readable across versions.
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("RunDetails serializes as a flat JSON object")
    }

    /// Decode the host-only run-details attribute of a Job node.
    ///
    /// Returns `None` when the node carries no readable report (including
    /// legacy journals that predate the attribute).
    pub fn from_job(job: &Node) -> Option<Self> {
        let raw = job.str_attr(attr::RUN_DETAILS)?;
        serde_json::from_str(raw).ok()
    }

    /// Merge a reported update into this baseline.
    ///
    /// Only reported fields change anything: a present scalar/string/activity
    /// replaces the old value; a present nonempty vector replaces the old
    /// vector (empty vectors are treated as unreported); the nested result
    /// merges fieldwise via [`RunResult::merge`]. Nothing else is touched.
    pub fn merge(&mut self, incoming: Self) {
        macro_rules! replace_some {
            ($($field:ident),+ $(,)?) => {$(
                if incoming.$field.is_some() { self.$field = incoming.$field; }
            )+};
        }
        replace_some!(
            description, task, assignment, source, model_role, thinking_level, model_route, stage, last_intent,
            index, last_update_ms, completion_percent, requests, tool_count,
            background, transcript_available, model_fallback, advisor,
            activity, current_tool, retry, retry_failure, pending
        );
        if !incoming.model_override.is_empty() { self.model_override = incoming.model_override; }
        if !incoming.recent_tools.is_empty() { self.recent_tools = incoming.recent_tools; }
        if !incoming.recent_output.is_empty() { self.recent_output = incoming.recent_output; }
        if let Some(incoming_result) = incoming.result {
            match &mut self.result {
                Some(current) => current.merge(incoming_result),
                None => self.result = Some(incoming_result),
            }
        }
    }
}

/// The native transcript reference for a job.
///
/// Prefers the host-only session-file attribute (`x-omp-session-file`), then
/// falls back to the legacy session attribute, filtering blank values. Jobs
/// created by older harnesses that stored a path in the legacy attribute still
/// resolve through the fallback; new harnesses store the native path in the
/// host-only attribute so re-sharing old journals cannot expose it.
pub fn transcript_ref(job: &Node) -> Option<&str> {
    [native_attr::OMP_SESSION_FILE, attr::SESSION].into_iter().find_map(|name| {
        job.str_attr(name).map(str::trim).filter(|value| !value.is_empty())
    })
}

#[cfg(test)]
mod tests;
