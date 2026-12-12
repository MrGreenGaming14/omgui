use super::{SubagentLifecycle, SubagentProgress, SubagentStatus};
use omgui_contracts_base::agent_run::{Activity, RunDetails, RunResult, RunRetry, RunTool};
use omgui_core::{Value, schema::{JobStatus, attr}};
use serde_json::Value as Json;

const LABEL: usize = 160;
const PREVIEW: usize = 240;
const ASSIGNMENT: usize = 1_200;
const OUTPUT: usize = 1_600;

#[derive(Default)]
pub(in crate::omp) struct AgentRunUpdate {
    pub details: RunDetails,
    // RunDetails treats empty vectors as omitted. Only explicit arrays can clear history.
    pub clear_tools: bool,
    pub clear_output: bool,
    pub model: Option<String>,
    pub context_tokens: Option<i64>,
    pub context_window: Option<i64>,
    pub duration_ms: Option<i64>,
    pub exit_code: Option<i64>,
    pub usage: Vec<(&'static str, Value)>,
    pub status: Option<JobStatus>,
}

impl SubagentLifecycle {
    pub(in crate::omp) fn snapshot(&self) -> AgentRunUpdate {
        let status = match self.status {
            SubagentStatus::Started => JobStatus::Running,
            SubagentStatus::Completed => JobStatus::Done,
            SubagentStatus::Failed => JobStatus::Error,
            SubagentStatus::Aborted => JobStatus::Cancelled,
        };
        AgentRunUpdate {
            details: RunDetails {
                description: self.description.as_deref().and_then(|text| safe_run_text(text, LABEL)),
                source: agent_source(self.agent_source.as_deref()),
                index: self.index,
                background: self.detached,
                transcript_available: transcript_available(self.session_file.as_deref()),
                ..RunDetails::default()
            },
            status: Some(status),
            ..AgentRunUpdate::default()
        }
    }
}

impl SubagentProgress {
    pub(in crate::omp) fn id(&self) -> Option<&str> {
        self.progress["id"].as_str().filter(|id| !id.is_empty())
    }

    fn status(&self) -> Option<JobStatus> {
        match self.progress["status"].as_str() {
            Some("pending" | "running") => Some(JobStatus::Running),
            Some("completed") => Some(JobStatus::Done),
            Some("failed") => Some(JobStatus::Error),
            Some("aborted") => Some(JobStatus::Cancelled),
            _ => None,
        }
    }

    pub(in crate::omp) fn is_live(&self) -> bool {
        // Unlike an absent status, an unknown wire status cannot resolve a live tie.
        self.progress["status"].as_str().is_none() || self.status() == Some(JobStatus::Running)
    }

    pub(in crate::omp) fn snapshot(&self) -> AgentRunUpdate {
        let p = &self.progress;
        let mut update = common(p);
        let details = &mut update.details;
        details.index = self.index.or(details.index);
        details.source = agent_source(self.agent_source.as_deref()).or(details.source.take());
        details.assignment = self.assignment.as_deref().and_then(|text| safe_run_text(text, ASSIGNMENT)).or(details.assignment.take());
        details.task = self.task.as_deref().and_then(|text| safe_run_text(text, ASSIGNMENT)).or(details.task.take());
        details.background = self.detached;
        details.transcript_available = transcript_available(self.session_file.as_deref());
        details.completion_percent = p["completionPercent"].as_i64().filter(|percent| (0..=100).contains(percent));
        details.stage = text(p, "stage", LABEL);
        details.tool_count = p["toolCount"].as_i64();
        update.status = self.status();
        details.pending = update.status.map(|_| p["status"] == "pending");
        if update.status.is_none_or(|status| status == JobStatus::Running) {
            live_activity(p, details);
        }
        details.recent_tools = array(p, "recentTools").take(5).filter_map(|entry| {
            Some(RunTool {
                name: text(entry, "tool", LABEL)?,
                preview: tool_preview(entry, "args", "argsKey"),
                intent: text(entry, "intent", PREVIEW),
                end_ms: entry["endMs"].as_i64(),
                added: entry["added"].as_i64(),
                removed: entry["removed"].as_i64(),
                error: entry["isError"].as_bool(),
                ..RunTool::default()
            })
        }).collect();
        details.recent_output = array(p, "recentOutput").take(8)
            .filter_map(|line| safe_run_text(line.as_str()?, PREVIEW)).collect();
        update.clear_tools = p["recentTools"].is_array() && details.recent_tools.is_empty();
        update.clear_output = p["recentOutput"].is_array() && details.recent_output.is_empty();
        update
    }
}

fn live_activity(p: &Json, details: &mut RunDetails) {
    let streaming = &p["streaming"];
    let streaming_kind = streaming["kind"].as_str();
    details.retry = retry(&p["retryState"]);
    details.current_tool = text(p, "currentTool", LABEL).map(|name| RunTool {
        name,
        preview: tool_preview(p, "currentToolArgs", "currentToolArgsKey"),
        intent: text(p, "currentToolIntent", PREVIEW),
        started_ms: p["currentToolStartMs"].as_i64(),
        ..RunTool::default()
    });
    details.activity = if details.retry.is_some() {
        Some(Activity::Retrying)
    } else if let Some(tool) = details.current_tool.as_ref() {
        Some(if matches!(tool.name.as_str(), "wait" | "vibe_wait") { Activity::Waiting } else { Activity::RunningTool })
    } else {
        match streaming_kind {
            Some("thinking") => Some(Activity::Thinking),
            Some("text") => Some(Activity::WritingResponse),
            Some("call") => {
                details.current_tool = text(streaming, "tool", LABEL).map(|name| RunTool {
                    name,
                    preview: tool_preview(streaming, "args", "argsKey"),
                    intent: text(streaming, "intent", PREVIEW),
                    ..RunTool::default()
                });
                Some(Activity::WritingCall)
            }
            _ => None,
        }
    };
}

/// The caller verifies this result belongs to a `task` call and correlates each
/// entry to that call's run. Top-level content and arbitrary detail keys are not snapshots.
pub(in crate::omp) fn task_run_results(result: &Json) -> impl Iterator<Item = (&str, AgentRunUpdate)> {
    array(&result["details"], "results").filter_map(|r| {
        let id = r["id"].as_str()?.trim();
        if id.is_empty() { return None; }
        let mut update = common(r);
        let aborted = r["aborted"].as_bool();
        update.exit_code = r["exitCode"].as_i64();
        update.status = if aborted == Some(true) {
            Some(JobStatus::Cancelled)
        } else {
            update.exit_code.map(|code| if code == 0 { JobStatus::Done } else { JobStatus::Error })
        };
        update.details.pending = update.status.map(|_| false);
        let result = RunResult {
            output: text(r, "output", OUTPUT),
            stderr: text(r, "stderr", OUTPUT),
            error: text(r, "error", PREVIEW),
            abort_reason: text(r, "abortReason", PREVIEW),
            structured_status: match r["structuredOutput"]["status"].as_str() {
                Some(status @ ("valid" | "invalid" | "unavailable")) => Some(status.to_owned()),
                _ => None,
            },
            aborted,
            truncated: r["truncated"].as_bool(),
            isolated: r["isolated"].as_bool(),
            branch_available: availability(r, "branchName"),
            patch_available: patch_available(r),
        };
        if result != RunResult::default() {
            update.details.result = Some(result);
        }
        Some((id, update))
    })
}

fn common(p: &Json) -> AgentRunUpdate {
    let model = p["resolvedModelIdentity"].as_str().and_then(model_selector)
        .or_else(|| p["resolvedModel"].as_str().and_then(model_selector));
    let selector = &p["modelOverride"];
    let model_override = if let Some(selector) = selector.as_str() {
        model_selector(selector).into_iter().collect()
    } else {
        array(p, "modelOverride").take(8).filter_map(|s| model_selector(s.as_str()?)).collect()
    };
    let usage = &p["usage"];
    // Unlike the run's cumulative `tokens`, Usage.totalTokens includes cache reads.
    let counts = [
        (attr::TOTAL_TOKENS, p["tokens"].as_i64()),
        (attr::INPUT_TOKENS, usage["input"].as_i64()),
        (attr::OUTPUT_TOKENS, usage["output"].as_i64()),
        (attr::CACHE_READ_TOKENS, usage["cacheRead"].as_i64()),
        (attr::CACHE_WRITE_TOKENS, usage["cacheWrite"].as_i64()),
    ];
    let mut usage_attrs: Vec<_> = counts.into_iter().filter_map(|(name, count)| Some((name, count?.into()))).collect();
    usage_attrs.extend(p["cost"].as_f64().or_else(|| usage["cost"]["total"].as_f64()).map(|cost| (attr::COST, cost.into())));
    AgentRunUpdate {
        details: RunDetails {
            description: text(p, "description", LABEL),
            task: text(p, "task", ASSIGNMENT),
            assignment: text(p, "assignment", ASSIGNMENT),
            source: agent_source(p["agentSource"].as_str()),
            index: p["index"].as_i64(),
            model_role: text(p, "modelRole", LABEL),
            model_override,
            thinking_level: text(p, "resolvedThinkingLevel", LABEL),
            model_route: text(p, "resolvedModelRoute", PREVIEW),
            model_fallback: p["resolvedModelIsFallback"].as_bool(),
            advisor: p["advisor"].as_bool(),
            last_intent: text(p, "lastIntent", PREVIEW),
            requests: p["requests"].as_i64(),
            retry_failure: retry(&p["retryFailure"]),
            ..RunDetails::default()
        },
        model,
        context_tokens: p["contextTokens"].as_i64(),
        context_window: p["contextWindow"].as_i64(),
        duration_ms: p["durationMs"].as_i64(),
        usage: usage_attrs,
        ..AgentRunUpdate::default()
    }
}

fn retry(value: &Json) -> Option<RunRetry> {
    let retry = RunRetry {
        attempt: value["attempt"].as_i64(),
        max_attempts: value["maxAttempts"].as_i64(),
        delay_ms: value["delayMs"].as_i64(),
        reason: text(value, "errorMessage", PREVIEW),
    };
    (retry != RunRetry::default()).then_some(retry)
}

fn availability(value: &Json, key: &str) -> Option<bool> {
    value[key].as_str().map(|s| !s.trim().is_empty())
}

fn transcript_available(session_file: Option<&str>) -> Option<bool> {
    session_file.map(|path| !path.trim().is_empty())
}

fn patch_available(result: &Json) -> Option<bool> {
    let root = availability(result, "patchPath")
        .map(|has_path| has_path && result["hasRootChanges"].as_bool() != Some(false));
    let nested = result["nestedPatchPaths"].as_array()
        .map(|paths| paths.iter().any(|path| path.as_str().is_some_and(|path| !path.trim().is_empty())));
    match (root, nested) {
        (Some(root), Some(nested)) => Some(root || nested),
        _ => root.or(nested),
    }
}

fn agent_source(source: Option<&str>) -> Option<String> {
    match source? {
        source @ ("bundled" | "user" | "project") => Some(source.to_owned()),
        _ => None,
    }
}

fn array<'a>(value: &'a Json, key: &str) -> impl Iterator<Item = &'a Json> {
    value[key].as_array().into_iter().flatten()
}

fn text(value: &Json, key: &str, limit: usize) -> Option<String> {
    safe_run_text(value[key].as_str()?, limit)
}

fn tool_preview(value: &Json, key: &str, key_name: &str) -> Option<String> {
    match value[key_name].as_str() {
        Some("path" | "file_path" | "url") => {
            return availability(value, key).filter(|present| *present).map(|_| "[redacted]".into());
        }
        // The executor projects only these display arguments, never arbitrary values.
        None | Some("command" | "pattern" | "query" | "task" | "prompt") => {}
        Some(_) => return None,
    }
    text(value, key, PREVIEW)
}

// Model selectors legitimately contain `/` (including namespaced model IDs).
// Treat them as identifiers rather than free-form text, but reject paths and URLs.
fn model_selector(selector: &str) -> Option<String> {
    let selector = selector.trim();
    let first = selector.split('/').next()?;
    if first.is_empty() || selector.len() > LABEL || selector.contains("//") ||
        first.starts_with(['.', '~']) || (selector.contains('/') && first.contains(':')) ||
        selector.split('/').any(|s| matches!(s, "." | ".." | ".omp" | ".ssh")) ||
        !selector.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:/@*+?".contains(&b)) ||
        sensitive(&selector.to_ascii_lowercase()) {
        return None;
    }
    Some(selector.to_owned())
}

fn sensitive(lower: &str) -> bool {
    const MARKERS: &[&str] = &[
        "authorization", "bearer ", "api_key", "api-key", "apikey", "api key", "password", "passwd", "secret",
        "access_token", "access-token", "refresh_token", "refresh-token", "auth_token", "auth-token", "token=", "token:",
        "credential", "private key", "proxy-user", "cookie:", "cookie=", "--token", "--user ",
    ];
    const PREFIXES: &[&str] = &["sk-", "sk_", "ghp_", "github_pat_", "gho_", "xoxb-", "xoxp-", "akia", "eyj"];
    MARKERS.iter().any(|marker| lower.contains(marker)) ||
        lower.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
            .any(|word| PREFIXES.iter().any(|prefix| word.len() > prefix.len() + 5 && word.starts_with(prefix)))
}

/// Produce a bounded display preview, not a copy of the underlying payload.
/// Redact a whole suspect line so quoted paths and credential values with spaces
/// cannot survive a token-level replacement, then cap the sanitized characters.
pub(in crate::omp) fn safe_run_text(input: &str, limit: usize) -> Option<String> {
    if limit == 0 { return None; }
    let input = input.trim();
    // Serialized structured output, patch bodies and fenced payloads do not
    // belong in the snapshot, even if the producer also exposes them as text.
    if input.starts_with(['{', '"']) || input.starts_with("[\n") || input.starts_with("[\"") ||
        input.starts_with("diff --git") || input.starts_with("*** Begin Patch") {
        return None;
    }
    let mut output = String::new();
    let mut len = 0;
    let mut fence = None;
    let mut private_key = false;
    for line in input.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if line.starts_with("-----END ") && private_key {
            private_key = false;
            continue;
        }
        if private_key { continue; }
        if line.starts_with("-----BEGIN ") { private_key = true; }
        if let Some(delimiter) = fence {
            if line.starts_with(delimiter) { fence = None; }
            continue;
        }
        if let Some(delimiter) = ["```", "~~~"].into_iter().find(|delimiter| line.starts_with(*delimiter)) {
            fence = Some(delimiter);
            continue;
        }
        if line.starts_with("diff --git") || line.starts_with("*** Begin Patch") || line.starts_with("@@") { break; }
        // Never allocate an unbounded lowercase copy of a raw log line.
        let line = if line.len() > 4_096 || private_key {
            "[redacted]"
        } else {
            let lower = line.to_ascii_lowercase();
            if line.starts_with(['{', '<', '"']) ||
                lower.contains("outputschema") || lower.contains("output_schema") || lower.contains("$schema") {
                continue;
            }
            let path = line.contains('\\') || line.split_whitespace().any(|word| {
                let word = word.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '`' | ','));
                word.starts_with('/') || (word.contains('/') && !word.bytes().all(|b| b.is_ascii_digit() || b == b'/')) ||
                    word.starts_with(".omp") || word.starts_with(".ssh") || word.ends_with(".jsonl")
            });
            let unsafe_control = line.chars().any(|c| (c.is_control() && c != '\t') || matches!(c,
                '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'));
            if path || sensitive(&lower) || unsafe_control { "[redacted]" } else { line }
        };
        let newline = (!output.is_empty()).then_some('\n');
        for ch in newline.into_iter().chain(line.chars()) {
            if len == limit {
                output.pop();
                output.push('…');
                return Some(output);
            }
            output.push(if ch == '\t' { ' ' } else { ch });
            len += 1;
        }
    }
    (!output.is_empty()).then_some(output)
}
