use omgui_core_api::schema::{attr, native_attr};
use omgui_core_api::Node;
use serde::{Deserialize, Serialize};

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
    pub fn merge(&mut self, incoming: Self) {
        macro_rules! replace_some {
            ($($field:ident),+ $(,)?) => {$(
                if incoming.$field.is_some() { self.$field = incoming.$field; }
            )+};
        }
        replace_some!(output, stderr, error, abort_reason, structured_status, aborted, truncated, isolated, branch_available, patch_available);
    }
}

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
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("RunDetails serializes as a flat JSON object")
    }

    pub fn from_job(job: &Node) -> Option<Self> {
        let raw = job.str_attr(attr::RUN_DETAILS)?;
        serde_json::from_str(raw).ok()
    }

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

pub fn transcript_ref(job: &Node) -> Option<&str> {
    [native_attr::OMP_SESSION_FILE, attr::SESSION].into_iter().find_map(|name| {
        job.str_attr(name).map(str::trim).filter(|value| !value.is_empty())
    })
}

#[cfg(test)]
mod tests;
