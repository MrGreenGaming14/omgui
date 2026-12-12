//! Reusable non-UI projections for a session's Live Agents and Background Jobs.

use crate::agent_run::{Activity, RunDetails, RunResult, RunRetry, RunTool, transcript_ref};
use omgui_core::{CallStatus, Dom, ElementKind, JobKind, JobStatus, Node, NodeId, attr};
use omgui_core::schema::native_attr::OMP_FULL_OUTPUT;
use serde::{Deserialize, Serialize};

const TITLE_CHARS: usize = 240;
const PREVIEW_CHARS: usize = 200;

/// Live agents run a turn, idle ones finished it but keep their process in memory,
/// and asleep ones exist only as a transcript on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentPresence {
    #[default]
    Live,
    Idle,
    Asleep,
}

impl AgentPresence {
    pub const ALL: [Self; 3] = [Self::Live, Self::Idle, Self::Asleep];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Live => "Live",
            Self::Idle => "Idle",
            Self::Asleep => "Asleep",
        }
    }

    pub const fn empty_label(self) -> &'static str {
        match self {
            Self::Live => "No live agents",
            Self::Idle => "No idle agents",
            Self::Asleep => "No asleep agents",
        }
    }
}

/// Runtime state of a delegated child session observed by the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildSessionState {
    Busy,
    Idle,
    Starting,
    Asleep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityTone {
    Accent,
    Ok,
    Warn,
    Danger,
    Muted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_short: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_percent: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDetailField {
    pub label: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDetailSection {
    pub title: String,
    pub fields: Vec<AgentDetailField>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDetailsView {
    pub sections: Vec<AgentDetailSection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentItem {
    pub node_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    pub presence: AgentPresence,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_title: Option<String>,
    pub status_label: String,
    pub tone: ActivityTone,
    pub running: bool,
    pub pending: bool,
    pub waiting_for_input: bool,
    pub waiting_on: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegated_access: Option<String>,
    pub detached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<i64>,
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
    pub can_open: bool,
    pub can_open_session: bool,
    pub has_transcript: bool,
    pub can_detach: bool,
    pub can_stop: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<AgentSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<AgentDetailsView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FullOutputRef {
    Result { #[serde(rename = "callId")] call_id: String },
    Unavailable { status: FullOutputStatus },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FullOutputStatus {
    Unavailable,
}

pub const MAX_FULL_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

/// Use only the final, structured OMP Bash producer metadata; never inspect its displayed text.
pub fn omp_bash_spill(result: &serde_json::Value) -> Option<String> {
    let truncation = result.pointer("/details/meta/truncation")?.as_object()?;
    let id = truncation.get("artifactId").and_then(serde_json::Value::as_str);
    let bytes = truncation.get("totalBytes").and_then(serde_json::Value::as_u64);
    let Some((id, bytes)) = id.zip(bytes).filter(|(id, bytes)| {
        (1..=MAX_FULL_OUTPUT_BYTES).contains(bytes)
            && id.parse::<u64>().is_ok_and(|n| n.to_string() == *id)
            && truncation.get("artifactError").is_none_or(serde_json::Value::is_null)
            && truncation.get("artifactElidedBytes").is_none_or(|value| value.as_u64() == Some(0))
    }) else { return Some(String::new()); };
    Some(format!("{id}:{bytes}"))
}

pub fn full_output_ref(dom: &Dom, call: &Node) -> Option<FullOutputRef> {
    let root = dom.root()?;
    let session = root.str_attr(attr::ID)?;
    let result = dom.children_of_kind(call.id, ElementKind::Result).last()?;
    let spill = omp_bash_result(dom, result)?;
    Some(if spill.is_empty() {
        FullOutputRef::Unavailable { status: FullOutputStatus::Unavailable }
    } else {
        FullOutputRef::Result { call_id: format!("{session}:{}", result.id.0) }
    })
}

pub fn omp_bash_result<'a>(dom: &Dom, result: &'a Node) -> Option<&'a str> {
    let root = dom.root()?;
    let call = dom.get(result.parent)?;
    if root.str_attr(attr::HARNESS) != Some("omp") || result.kind != ElementKind::Result
        || call.kind != ElementKind::Call || call.str_attr(attr::TOOL) != Some("bash")
        || !matches!(call.str_attr(attr::STATUS).and_then(CallStatus::parse), Some(CallStatus::Done | CallStatus::Error)) {
        return None;
    }
    let marker = result.str_attr(OMP_FULL_OUTPUT)?;
    // Versions of the GUI journal inherited by a fork must not point at a newly
    // allocated, same-numbered log in the fork's different artifact namespace.
    let spill = root.str_attr(attr::NATIVE_ID).and_then(|id| marker.strip_prefix(id))
        .and_then(|suffix| suffix.strip_prefix(':')).unwrap_or_default();
    Some(spill)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundJobItem {
    pub node_id: u64,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_title: Option<String>,
    pub status_label: String,
    pub tone: ActivityTone,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<i64>,
    pub detached: bool,
    pub waiting_on: bool,
    pub can_stop: bool,
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_output: Option<FullOutputRef>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActivitySnapshot {
    pub session_id: String,
    pub wait_blocked: bool,
    pub now_ms: i64,
    pub agents: Vec<AgentItem>,
    pub jobs: Vec<BackgroundJobItem>,
}

pub fn attr_of<'a>(node: &'a Node, name: &str) -> Option<&'a str> {
    node.str_attr(name).filter(|s| !s.is_empty())
}

pub fn job_kind(node: &Node) -> Option<JobKind> {
    (node.kind == ElementKind::Job)
        .then(|| node.str_attr(attr::KIND).and_then(JobKind::parse))
        .flatten()
}

pub fn job_status(node: &Node) -> JobStatus {
    node.str_attr(attr::STATUS)
        .and_then(JobStatus::parse)
        .unwrap_or(JobStatus::Running)
}

pub fn job_label(node: &Node) -> &str {
    [attr::TITLE, attr::AGENT, attr::COMMAND]
        .into_iter()
        .find_map(|a| node.str_attr(a))
        .unwrap_or_else(|| job_kind(node).map_or("job", JobKind::as_str))
}

pub fn job_detached(job: &Node) -> bool {
    job.bool_attr(attr::DELEGATION_DETACHED) == Some(true)
}

pub fn running_job(job: &Node) -> bool {
    job.kind == ElementKind::Job && job.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str())
}

pub fn allows_cancel(job: &Node) -> bool {
    job.bool_attr(attr::CANCELLABLE) != Some(false)
}

pub fn can_stop_job(job: &Node) -> bool {
    running_job(job) && allows_cancel(job)
}

pub fn jobs(dom: &Dom, kind: JobKind) -> impl Iterator<Item = &Node> {
    dom.iter().filter(move |n| job_kind(n) == Some(kind))
}

pub fn running_jobs(dom: &Dom, kind: JobKind) -> impl Iterator<Item = &Node> {
    dom.iter().filter(move |job| {
        running_job(job)
            && job.str_attr(attr::KIND) == Some(kind.as_str())
            && !job_detached(job)
    })
}

/// Jobs of `kind`, newest `started` first; jobs without `started` count as newest, ties in reverse document order.
pub fn recent_jobs(dom: &Dom, kind: JobKind) -> Vec<&Node> {
    let mut v: Vec<_> = jobs(dom, kind).collect();
    v.reverse();
    v.sort_by_key(|n| std::cmp::Reverse(n.int_attr(attr::STARTED).unwrap_or(i64::MAX)));
    v
}

/// The latest job of each subagent, newest first. A resumed agent keeps its ID across job rows.
pub fn latest_subagent_jobs(dom: &Dom) -> Vec<&Node> {
    let mut latest: Vec<&Node> = Vec::new();
    for job in recent_jobs(dom, JobKind::Subagent) {
        match attr_of(job, attr::ID).and_then(|id| latest.iter_mut().find(|seen| attr_of(seen, attr::ID) == Some(id))) {
            Some(seen) => *seen = if job.id > seen.id { job } else { seen },
            None => latest.push(job),
        }
    }
    latest
}

pub fn is_wait_blocked(dom: &Dom) -> bool {
    dom.iter().any(|n| {
        n.kind == ElementKind::Call
            && n.str_attr(attr::TOOL) == Some("wait")
            && matches!(
                n.str_attr(attr::STATUS).and_then(CallStatus::parse),
                Some(CallStatus::Pending | CallStatus::Running)
            )
    })
}

pub fn resolve_agent_presence(
    job: &Node,
    parent_live: bool,
    child_state: impl FnOnce(&str) -> ChildSessionState,
) -> AgentPresence {
    let running = !job_detached(job) && job_status(job) == JobStatus::Running;
    // A native subagent lives inside its parent's process; once its run ends only the transcript remains.
    if job.attr(attr::DELEGATED_ACCESS).is_none() {
        return if running && parent_live {
            AgentPresence::Live
        } else {
            AgentPresence::Asleep
        };
    }
    let Some(id) = attr_of(job, attr::SESSION) else {
        return AgentPresence::Asleep;
    };
    match child_state(id) {
        ChildSessionState::Busy => AgentPresence::Live,
        ChildSessionState::Idle => AgentPresence::Idle,
        ChildSessionState::Starting if running => AgentPresence::Live,
        _ => AgentPresence::Asleep,
    }
}

/// Filter and sort agents for a presence tab: running agents lead and live agents blocked on input follow;
/// stable sort keeps newest first within each group.
pub fn order_agents_for_presence<'a>(
    agents: &[(&'a Node, AgentPresence)],
    presence: AgentPresence,
) -> Vec<(&'a Node, bool)> {
    let mut shown: Vec<_> = agents
        .iter()
        .filter(|(_, p)| *p == presence)
        .map(|&(job, p)| (job, p == AgentPresence::Live))
        .collect();
    shown.sort_by_key(|&(job, live)| !live || job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true));
    shown
}

/// `s` cut to `max` chars plus an ellipsis, or `None` when it already fits.
pub fn clip_text(s: &str, max: usize) -> Option<String> {
    s.char_indices().nth(max).map(|(i, _)| format!("{}…", &s[..i]))
}

pub fn output_preview(output: &str) -> Option<String> {
    let line = output.rsplit('\n').map(str::trim).find(|line| !line.is_empty())?;
    Some(clip_text(line, PREVIEW_CHARS).unwrap_or_else(|| line.to_owned()))
}

pub fn format_duration(ms: i64) -> String {
    match ms {
        ..1_000 => format!("{}ms", ms.max(0)),
        1_000..60_000 => format!("{}s", ms / 1000),
        60_000..3_600_000 => format!("{}m {}s", ms / 60_000, ms % 60_000 / 1000),
        _ => format!("{}h {}m", ms / 3_600_000, ms % 3_600_000 / 60_000),
    }
}

/// Compact count for token totals: `950`, `12.3k`, `1.2M`.
pub fn format_count(n: i64) -> String {
    match n.unsigned_abs() {
        ..1_000 => n.to_string(),
        1_000..999_950 => format!("{:.1}k", n as f64 / 1e3).replace(".0k", "k"),
        _ => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
    }
}

pub fn format_cost(cost: f64) -> String {
    if cost == 0.0 {
        "$0".into()
    } else if cost > 0.0 && cost < 0.001 {
        "<$0.001".into()
    } else {
        format!("${cost:.3}")
    }
}

pub fn activity_label(activity: &Activity) -> &'static str {
    match activity {
        Activity::Thinking => "Thinking",
        Activity::WritingResponse => "Writing a response",
        Activity::WritingCall => "Writing a tool call",
        Activity::RunningTool => "Running a tool",
        Activity::Waiting => "Waiting on child work",
        Activity::Retrying => "Backing off before retry",
    }
}

pub fn outcome_label(r: &RunResult, exit_code: Option<i64>) -> Option<String> {
    if r.aborted == Some(true) {
        Some("Aborted".into())
    } else if r.error.as_deref().is_some_and(|e| !e.trim().is_empty()) {
        Some("Error".into())
    } else {
        match exit_code {
            Some(0) => Some("Success".into()),
            Some(code) => Some(format!("Exited with code {code}")),
            None => None,
        }
    }
}

pub fn agent_title<'a>(job: &'a Node, details: Option<&'a RunDetails>) -> &'a str {
    details
        .and_then(|d| {
            attr_of(job, attr::TITLE)
                .or(d.description.as_deref())
                .or_else(|| attr_of(job, attr::ID))
        })
        .unwrap_or_else(|| job_label(job))
}

pub fn agent_activity_text(job: &Node, details: Option<&RunDetails>) -> Option<String> {
    let tool = details
        .and_then(|d| d.current_tool.as_ref())
        .map(|tool| tool.name.as_str())
        .or_else(|| attr_of(job, attr::CURRENT_TOOL));
    let activity = details.and_then(|d| d.activity.as_ref());
    match activity {
        Some(Activity::WritingCall) => Some(tool.map_or_else(
            || "Writing a tool call".into(),
            |name| format!("Writing tool call: {name}"),
        )),
        Some(Activity::RunningTool) | None if tool.is_some() => tool.map(|name| format!("Running {name}")),
        Some(activity) => Some(activity_label(activity).into()),
        None => details.and_then(|d| d.stage.as_ref().or(d.last_intent.as_ref())).cloned(),
    }
}

pub fn parent_call_tool<'a>(dom: &'a Dom, job: &Node) -> Option<&'a str> {
    job.int_attr(attr::CALL)
        .and_then(|id| u64::try_from(id).ok())
        .and_then(|id| dom.get(NodeId(id)))
        .filter(|n| n.kind == ElementKind::Call)
        .and_then(|n| attr_of(n, attr::TOOL))
}

pub fn parent_agent_label<'a>(dom: &'a Dom, job: &Node, has_details: bool) -> Option<&'a str> {
    if !has_details && dom.root().and_then(|n| n.str_attr(attr::HARNESS)) != Some("omp") {
        return None;
    }
    let (parent, _) = attr_of(job, attr::ID)?.rsplit_once('.')?;
    dom.iter()
        .filter(|n| {
            n.id < job.id
                && job_kind(n) == Some(JobKind::Subagent)
                && attr_of(n, attr::ID) == Some(parent)
        })
        .max_by_key(|n| n.id)
        .map(job_label)
}

pub fn has_agent_details(dom: &Dom, job: &Node, details: Option<&RunDetails>, usage: Option<&Node>) -> bool {
    details.is_some()
        || usage.is_some()
        || parent_call_tool(dom, job).is_some()
        || transcript_ref(job).is_some()
        || [
            attr::ID,
            attr::AGENT,
            attr::MODEL,
            attr::CURRENT_TOOL,
            attr::CONTEXT_TOKENS,
            attr::CONTEXT_WINDOW,
            attr::WAITING_FOR_INPUT,
            attr::EXIT_CODE,
            attr::TRUNCATED,
        ]
        .into_iter()
        .any(|key| job.attr(key).is_some())
}

struct SectionBuilder {
    fields: Vec<AgentDetailField>,
}

impl SectionBuilder {
    fn new() -> Self {
        Self { fields: Vec::new() }
    }

    fn field(&mut self, label: &str, value: Option<&str>) {
        self.value(label, value.filter(|s| !s.trim().is_empty()));
    }

    fn value(&mut self, label: &str, value: Option<impl std::fmt::Display>) {
        if let Some(value) = value {
            self.fields.push(AgentDetailField {
                label: label.to_owned(),
                value: value.to_string(),
                timestamp_ms: None,
            });
        }
    }

    fn flag(&mut self, label: &str, value: Option<bool>) {
        self.value(label, value.map(|v| if v { "Yes" } else { "No" }));
    }

    fn time(&mut self, label: &str, value: Option<i64>) {
        if let Some(ms) = value {
            self.fields.push(AgentDetailField {
                label: label.to_owned(),
                value: format!("{ms} ms since epoch"),
                timestamp_ms: (ms > 0).then_some(ms),
            });
        }
    }

    fn retry(&mut self, label: &str, retry: Option<&RunRetry>) {
        let Some(retry) = retry else { return };
        self.value(
            label,
            retry.attempt.map(|n| match retry.max_attempts {
                Some(max) => format!("attempt {n} of {max}"),
                None => format!("attempt {n}"),
            }),
        );
        if retry.attempt.is_none() {
            self.value("Maximum attempts", retry.max_attempts);
        }
        self.value("Retry delay", retry.delay_ms.map(format_duration));
        self.field(
            if label == "Retry failure" { "Failure reason" } else { "Retry reason" },
            retry.reason.as_deref(),
        );
    }

    fn tool(&mut self, label: &str, tool: &RunTool, now_ms: Option<i64>) {
        self.field(label, Some(&tool.name));
        self.field("Intent", tool.intent.as_deref());
        self.field("Arguments preview", tool.preview.as_deref());
        self.time("Tool started", tool.started_ms);
        self.time("Finished", tool.end_ms);
        self.value(
            "Tool elapsed",
            tool.started_ms
                .zip(tool.end_ms.or(now_ms))
                .map(|(start, end)| format_duration(end.saturating_sub(start).max(0))),
        );
        self.flag("Tool error", tool.error);
        self.value("Lines added", tool.added);
        self.value("Lines removed", tool.removed);
    }

    fn finish(self, title: &str) -> Option<AgentDetailSection> {
        (!self.fields.is_empty()).then(|| AgentDetailSection {
            title: title.to_owned(),
            fields: self.fields,
        })
    }
}

pub fn project_agent_details(
    dom: &Dom,
    job: &Node,
    details: Option<&RunDetails>,
    running: bool,
    now_ms: i64,
) -> Option<AgentDetailsView> {
    let usage = dom.children_of_kind(job.id, ElementKind::Usage).next();
    if !has_agent_details(dom, job, details, usage) {
        return None;
    }

    let mut sections = Vec::new();
    let mut identity = SectionBuilder::new();
    identity.field("Run ID", attr_of(job, attr::ID));
    identity.field("Agent type", attr_of(job, attr::AGENT));
    identity.field("Parent tool call", parent_call_tool(dom, job));
    identity.field("Parent agent", parent_agent_label(dom, job, details.is_some()));
    identity.flag(
        "Transcript available",
        details
            .and_then(|d| d.transcript_available)
            .or_else(|| transcript_ref(job).map(|_| true)),
    );
    if let Some(d) = details {
        identity.field("Definition source", d.source.as_deref());
        identity.field("Description", d.description.as_deref());
        identity.field("Task", d.task.as_deref());
        if d.assignment.as_deref().map(str::trim) != d.task.as_deref().map(str::trim) {
            identity.field("Assignment", d.assignment.as_deref());
        }
        identity.value("Batch position", d.index.map(|i| i.saturating_add(1)));
        identity.flag("Spawned in background", d.background);
    }
    if let Some(section) = identity.finish("Assignment") {
        sections.push(section);
    }

    let mut state = SectionBuilder::new();
    if running {
        let activity = details.and_then(|d| d.activity.as_ref());
        state.field(
            "Activity",
            activity.map(activity_label).or_else(|| {
                (job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true)).then_some("Waiting for input")
            }),
        );
    }
    if let Some(d) = details {
        state.time("Last update", d.last_update_ms);
        state.field(if running { "Stage" } else { "Last reported stage" }, d.stage.as_deref());
        state.field("Last intent", d.last_intent.as_deref());
        state.value(
            "Agent-reported completion estimate",
            d.completion_percent.map(|p| format!("{p}%")),
        );
        if running {
            state.retry("Retry", d.retry.as_ref());
        }
        state.retry("Retry failure", d.retry_failure.as_ref());
    }
    if let Some(section) = state.finish("State and activity") {
        sections.push(section);
    }

    let job_model = attr_of(job, attr::MODEL).or_else(|| usage.and_then(|u| attr_of(u, attr::MODEL)));
    let mut model = SectionBuilder::new();
    model.field("Model", job_model);
    if let Some(d) = details {
        model.field("Thinking level", d.thinking_level.as_deref());
        model.field("Model role", d.model_role.as_deref());
        model.value(
            "Model override",
            (!d.model_override.is_empty()).then(|| d.model_override.join(", ")),
        );
        model.flag("Fallback model", d.model_fallback);
        model.field("Routing note", d.model_route.as_deref());
        model.flag("Advisor attached", d.advisor);
        model.value("Requests", d.requests);
        model.value("Tool calls", d.tool_count);
    }
    if let Some(u) = usage {
        for (title, key) in [
            ("Total tokens", attr::TOTAL_TOKENS),
            ("Input tokens", attr::INPUT_TOKENS),
            ("Output tokens", attr::OUTPUT_TOKENS),
            ("Cache read tokens", attr::CACHE_READ_TOKENS),
            ("Cache write tokens", attr::CACHE_WRITE_TOKENS),
        ] {
            model.value(title, u.int_attr(key));
        }
        model.value("Runtime", u.int_attr(attr::DURATION_MS).map(format_duration));
        model.value("Cost", u.attr(attr::COST).and_then(|c| c.as_float()).map(format_cost));
        if job.str_attr(attr::MODEL).is_some_and(|m| !m.is_empty()) && attr_of(u, attr::MODEL) != job_model {
            model.field("Usage model", attr_of(u, attr::MODEL));
        }
    }
    model.value("Occupied context tokens", job.int_attr(attr::CONTEXT_TOKENS));
    model.value("Context window tokens", job.int_attr(attr::CONTEXT_WINDOW));
    if let Some(section) = model.finish("Model and usage") {
        sections.push(section);
    }

    let mut recent = SectionBuilder::new();
    if running {
        if let Some(tool) = details.and_then(|d| d.current_tool.as_ref()) {
            recent.tool("Current tool", tool, Some(now_ms));
        } else {
            recent.field("Current tool", attr_of(job, attr::CURRENT_TOOL));
        }
    }
    if let Some(d) = details {
        for tool in &d.recent_tools {
            recent.tool("Recent tool", tool, None);
        }
        for output in &d.recent_output {
            recent.field("Recent output preview", Some(output.as_str()));
        }
    }
    if let Some(section) = recent.finish("Recent activity") {
        sections.push(section);
    }

    let mut result = SectionBuilder::new();
    result.value("Exit code", job.int_attr(attr::EXIT_CODE));
    let outcome = details.and_then(|d| d.result.as_ref());
    if let Some(r) = outcome {
        result.field("Outcome", outcome_label(r, job.int_attr(attr::EXIT_CODE)).as_deref());
        result.field("Error", r.error.as_deref());
        result.flag("Aborted", r.aborted);
        result.field("Abort reason", r.abort_reason.as_deref());
        match (r.output.as_deref(), r.stderr.as_deref()) {
            (Some(o), Some(s)) if o == s => result.field("Output preview", Some(o)),
            (output, stderr) => {
                result.field("Output preview", output);
                result.field("Stderr preview", stderr);
            }
        }
        result.field("Structured result validation", r.structured_status.as_deref());
        result.flag("Isolated", r.isolated);
        result.flag("Branch available", r.branch_available);
        result.flag("Patch available", r.patch_available);
    }
    result.flag(
        "Output truncated",
        outcome.and_then(|r| r.truncated).or_else(|| job.bool_attr(attr::TRUNCATED)),
    );
    if let Some(section) = result.finish("Result") {
        sections.push(section);
    }

    (!sections.is_empty()).then_some(AgentDetailsView { sections })
}

fn status_presentation(job: &Node, running: bool, pending: bool) -> (&'static str, ActivityTone) {
    let effective = match job_status(job) {
        _ if running => JobStatus::Running,
        JobStatus::Running => JobStatus::Cancelled,
        other => other,
    };
    match effective {
        JobStatus::Running if running && pending => ("Pending", ActivityTone::Muted),
        JobStatus::Running => ("Running", ActivityTone::Accent),
        JobStatus::Cancelled => ("Stopped", ActivityTone::Muted),
        JobStatus::Error => ("Failed", ActivityTone::Danger),
        JobStatus::Done => ("Done", ActivityTone::Ok),
    }
}

fn project_agent_summary(
    job: &Node,
    usage: Option<&Node>,
    details: Option<&RunDetails>,
    running: bool,
    waiting_for_input: bool,
) -> Option<AgentSummary> {
    let model = attr_of(job, attr::MODEL)
        .or_else(|| usage.and_then(|u| attr_of(u, attr::MODEL)))
        .map(str::to_owned);
    let model_short = model
        .as_deref()
        .map(|full| full.rsplit_once('/').map_or(full, |(_, id)| id).to_owned());
    let total_tokens = usage.and_then(|u| u.int_attr(attr::TOTAL_TOKENS));
    let context_tokens = job.int_attr(attr::CONTEXT_TOKENS);
    let context_window = job.int_attr(attr::CONTEXT_WINDOW);
    let context_percent = context_tokens.zip(context_window).and_then(|(used, window)| {
        (window > 0).then(|| (i128::from(used) * 100 / i128::from(window)) as i64)
    });
    let cost = usage.and_then(|u| u.attr(attr::COST)).and_then(|c| c.as_float());
    let cost_label = cost.map(format_cost);
    let activity = (running && !waiting_for_input)
        .then(|| agent_activity_text(job, details))
        .flatten()
        .map(|hint| clip_text(&hint, PREVIEW_CHARS).unwrap_or(hint));
    if model.is_none()
        && total_tokens.is_none()
        && context_percent.is_none()
        && context_tokens.zip(context_window).is_none()
        && cost.is_none()
        && activity.is_none()
    {
        return None;
    }
    Some(AgentSummary {
        model,
        model_short,
        total_tokens,
        context_tokens,
        context_window,
        context_percent,
        cost,
        cost_label,
        activity,
    })
}

pub fn project_session_activity(
    session_id: &str,
    dom: &Dom,
    parent_live: bool,
    now_ms: i64,
    child_state: impl Fn(&str) -> (ChildSessionState, bool),
) -> SessionActivitySnapshot {
    let wait_blocked = is_wait_blocked(dom);
    let latest_agents = latest_subagent_jobs(dom);
    let mut with_presence: Vec<(&Node, AgentPresence, bool)> = Vec::with_capacity(latest_agents.len());
    for job in latest_agents {
        let delegated = job.attr(attr::DELEGATED_ACCESS).is_some();
        let (presence, open_local) = if delegated {
            if let Some(child_id) = attr_of(job, attr::SESSION) {
                let (state, open_local) = child_state(child_id);
                let presence = resolve_agent_presence(job, parent_live, |_| state);
                (presence, open_local)
            } else {
                (AgentPresence::Asleep, false)
            }
        } else {
            (resolve_agent_presence(job, parent_live, |_| ChildSessionState::Asleep), false)
        };
        with_presence.push((job, presence, open_local));
    }

    let presence_pairs: Vec<(&Node, AgentPresence)> = with_presence.iter().map(|&(j, p, _)| (j, p)).collect();
    let mut agents = Vec::with_capacity(with_presence.len());
    for presence_tab in AgentPresence::ALL {
        for (job, running) in order_agents_for_presence(&presence_pairs, presence_tab) {
            let open_local = with_presence
                .iter()
                .find(|&&(j, _, _)| j.id == job.id)
                .is_some_and(|&(_, _, open)| open);
            let details_data = RunDetails::from_job(job);
            let usage = dom.children_of_kind(job.id, ElementKind::Usage).next();
            let detached = job_detached(job);
            let pending = running && details_data.as_ref().and_then(|d| d.pending) == Some(true);
            let waiting_for_input = running && job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true);
            let (status_label, tone) = status_presentation(job, running, pending);
            let raw_title = agent_title(job, details_data.as_ref());
            let clipped = clip_text(raw_title, TITLE_CHARS);
            let title = clipped.clone().unwrap_or_else(|| raw_title.to_owned());
            let full_title = clipped.map(|_| raw_title.to_owned());
            let elapsed_ms = (!running)
                .then(|| usage.and_then(|u| u.int_attr(attr::DURATION_MS)))
                .flatten()
                .or_else(|| {
                    job.int_attr(attr::STARTED)
                        .zip(job.int_attr(attr::ENDED).or(running.then_some(now_ms)))
                        .map(|(start, end)| (end - start).max(0))
                });
            let delegated = job.attr(attr::DELEGATED_ACCESS).is_some();
            let child_session_id = delegated.then(|| attr_of(job, attr::SESSION).map(str::to_owned)).flatten();
            let can_open = attr_of(job, attr::ID).is_some();
            let can_open_session = child_session_id.is_some();
            let has_transcript = transcript_ref(job).is_some();
            let can_detach = open_local && delegated && !detached;
            let can_stop = !detached && can_stop_job(job);
            let summary = project_agent_summary(job, usage, details_data.as_ref(), running, waiting_for_input);
            let details = project_agent_details(dom, job, details_data.as_ref(), running, now_ms);
            agents.push(AgentItem {
                node_id: job.id.0,
                id: attr_of(job, attr::ID).map(str::to_owned),
                child_session_id,
                harness: attr_of(job, attr::HARNESS).map(str::to_owned),
                presence: presence_tab,
                title,
                full_title,
                status_label: status_label.to_owned(),
                tone,
                running,
                pending,
                waiting_for_input,
                waiting_on: wait_blocked && running,
                delegated_access: attr_of(job, attr::DELEGATED_ACCESS).map(str::to_owned),
                detached,
                exit_code: job.int_attr(attr::EXIT_CODE).filter(|&c| c != 0 && !running),
                elapsed_ms,
                output: job.text.clone(),
                output_preview: output_preview(&job.text),
                can_open,
                can_open_session,
                has_transcript,
                can_detach,
                can_stop,
                summary,
                details,
            });
        }
    }

    let jobs = recent_jobs(dom, JobKind::Shell)
        .into_iter()
        .map(|job| {
            let detached = job_detached(job);
            let running = !detached && job_status(job) == JobStatus::Running;
            let (status_label, tone) = status_presentation(job, running, false);
            let raw_title = job_label(job);
            let clipped = clip_text(raw_title, TITLE_CHARS);
            let title = clipped.clone().unwrap_or_else(|| raw_title.to_owned());
            let full_title = clipped.map(|_| raw_title.to_owned());
            let elapsed_ms = job
                .int_attr(attr::STARTED)
                .zip(job.int_attr(attr::ENDED).or(running.then_some(now_ms)))
                .map(|(start, end)| (end - start).max(0));
            BackgroundJobItem {
                node_id: job.id.0,
                title,
                full_title,
                status_label: status_label.to_owned(),
                tone,
                running,
                exit_code: job.int_attr(attr::EXIT_CODE).filter(|&c| c != 0 && !running),
                elapsed_ms,
                detached,
                waiting_on: wait_blocked && running,
                can_stop: !detached && can_stop_job(job),
                output: job.text.clone(),
                output_preview: output_preview(&job.text),
                full_output: job.int_attr(attr::CALL).and_then(|id| u64::try_from(id).ok())
                    .and_then(|id| dom.get(NodeId(id))).and_then(|call| full_output_ref(dom, call)),
            }
        })
        .collect();

    SessionActivitySnapshot {
        session_id: session_id.to_owned(),
        wait_blocked,
        now_ms,
        agents,
        jobs,
    }
}

#[cfg(test)]
mod tests;
