//! Sparse, presentation-only view of the job and its saved run snapshot.

use iced::widget::text::Wrapping;
use iced::widget::{Column, Row, container, tooltip};
use iced::{Element, Fill};
use omgui_contracts_base::agent_run::{Activity, RunDetails, RunResult, RunRetry, RunTool, transcript_ref};
use omgui_core::{Dom, ElementKind, Node, NodeId, attr};
use omgui_ui_core::app::Message;
use omgui_ui_kit::style::{self as kit, Tone};
use omgui_ui_kit::text::{format_clock, format_count, format_duration};
use omgui_ui_kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, sp};
use omgui_ui_kit::widgets::{label, tip};

use super::{PREVIEW_CHARS, PREVIEW_LINES, attr_of, clip, lines};

pub(super) struct Card<'a, 'd> {
    dom: &'a Dom,
    job: &'a Node,
    usage: Option<&'a Node>,
    parent: Option<&'a str>,
    details: Option<&'d RunDetails>,
}

impl<'a, 'd> Card<'a, 'd> {
    pub(super) fn new(dom: &'a Dom, job: &'a Node, details: Option<&'d RunDetails>) -> Self {
        let parent = job.int_attr(attr::CALL).and_then(|id| u64::try_from(id).ok())
            .and_then(|id| dom.get(NodeId(id))).filter(|n| n.kind == ElementKind::Call)
            .and_then(|n| attr_of(n, attr::TOOL));
        Self { dom, job, usage: dom.children_of_kind(job.id, ElementKind::Usage).next(), parent, details }
    }

    pub(super) fn title(&self) -> Option<&str> {
        let details = self.details?;
        attr_of(self.job, attr::TITLE)
            .or(details.description.as_deref())
            .or_else(|| attr_of(self.job, attr::ID))
    }

    pub(super) fn runtime(&self) -> Option<i64> { self.usage?.int_attr(attr::DURATION_MS) }

    fn model(&self) -> Option<&'a str> {
        attr_of(self.job, attr::MODEL).or_else(|| attr_of(self.usage?, attr::MODEL))
    }

    fn parent_agent(&self) -> Option<&'a str> {
        if self.details.is_none() && self.dom.root().and_then(|n| n.str_attr(attr::HARNESS)) != Some("omp") {
            return None;
        }
        let (parent, _) = attr_of(self.job, attr::ID)?.rsplit_once('.')?;
        self.dom.iter().filter(|n| n.id < self.job.id && super::job_kind(n) == Some(omgui_core::JobKind::Subagent) && attr_of(n, attr::ID) == Some(parent))
            .max_by_key(|n| n.id).map(super::job_label)
    }

    pub(super) fn has_details(&self) -> bool {
        self.details.is_some() || self.usage.is_some() || self.parent.is_some() || transcript_ref(self.job).is_some()
            || [attr::ID, attr::AGENT, attr::MODEL, attr::CURRENT_TOOL, attr::CONTEXT_TOKENS, attr::CONTEXT_WINDOW,
                attr::WAITING_FOR_INPUT, attr::EXIT_CODE, attr::TRUNCATED].into_iter().any(|key| self.job.attr(key).is_some())
    }

    pub(super) fn summary(&self, running: bool, waiting_for_input: bool) -> Option<Element<'a, Message>> {
        let model = self.model().map(|full| {
            let short = full.rsplit_once('/').map_or(full, |(_, id)| id);
            tip(label(short, T::Caption, Tone::Muted).wrapping(Wrapping::WordOrGlyph), full, tooltip::Position::Bottom)
        });
        let tokens = self.usage.and_then(|u| u.int_attr(attr::TOTAL_TOKENS)).map(|n| summary_label(format!("{} tokens", format_count(n)), Tone::Muted));
        let context = self.job.int_attr(attr::CONTEXT_TOKENS).zip(self.job.int_attr(attr::CONTEXT_WINDOW)).map(|(used, window)| {
            let mut value = format!("{} / {}", format_count(used), format_count(window));
            let mut tone = Tone::Muted;
            if window > 0 {
                let pct = i128::from(used) * 100 / i128::from(window);
                value.push_str(&format!(" ({pct}%)"));
                if pct >= 80 { tone = Tone::Warn; }
            }
            summary_label(value, tone)
        });
        let cost = self.cost().map(|c| summary_label(format_cost(c), Tone::Muted));
        let activity = (running && !waiting_for_input).then(|| self.activity()).flatten().map(|hint| {
            lines(label(clip(&hint, PREVIEW_CHARS).unwrap_or(hint), T::Caption, Tone::Muted).wrapping(Wrapping::WordOrGlyph).width(Fill), T::Caption, PREVIEW_LINES)
        });
        let parts: Vec<_> = [model, tokens, context, cost].into_iter().flatten().collect();
        let meta = (!parts.is_empty()).then(|| Row::from_vec(parts).spacing(sp(Sp::M)).wrap());
        (meta.is_some() || activity.is_some()).then(|| Column::new().push(meta).push(activity).spacing(sp(Sp::Xs)).into())
    }

    fn cost(&self) -> Option<f64> { self.usage?.attr(attr::COST)?.as_float() }

    fn activity(&self) -> Option<String> {
        let details = self.details;
        let tool = details.and_then(|d| d.current_tool.as_ref()).map(|tool| tool.name.as_str()).or_else(|| attr_of(self.job, attr::CURRENT_TOOL));
        let activity = details.and_then(|d| d.activity.as_ref());
        match activity {
            Some(Activity::WritingCall) => Some(tool.map_or_else(|| "Writing a tool call".into(), |name| format!("Writing tool call: {name}"))),
            Some(Activity::RunningTool) | None if tool.is_some() => tool.map(|name| format!("Running {name}")),
            Some(activity) => Some(activity_label(activity).into()),
            None => details.and_then(|d| d.stage.as_ref().or(d.last_intent.as_ref())).cloned(),
        }
    }

    pub(super) fn view(&self, running: bool, now: i64) -> Element<'a, Message> {
        let mut body = Column::new().spacing(sp(Sp::S)).width(Fill);
        let mut identity = Section::new();
        identity.field("Run ID", attr_of(self.job, attr::ID));
        identity.field("Agent type", attr_of(self.job, attr::AGENT));
        identity.field("Parent tool call", self.parent);
        identity.field("Parent agent", self.parent_agent());
        identity.flag("Transcript available", self.details.and_then(|d| d.transcript_available).or_else(|| transcript_ref(self.job).map(|_| true)));
        if let Some(d) = self.details {
            identity.field("Definition source", d.source.as_deref());
            identity.field("Description", d.description.as_deref());
            identity.field("Task", d.task.as_deref());
            if d.assignment.as_deref().map(str::trim) != d.task.as_deref().map(str::trim) {
                identity.field("Assignment", d.assignment.as_deref());
            }
            identity.value("Batch position", d.index.map(|i| i.saturating_add(1)));
            identity.flag("Spawned in background", d.background);
        }
        body = body.push(identity.finish("Assignment"));

        let mut state = Section::new();
        if running {
            let activity = self.details.and_then(|d| d.activity.as_ref());
            state.field("Activity", activity.map(activity_label).or_else(|| {
                (self.job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true)).then_some("Waiting for input")
            }));
        }
        if let Some(d) = self.details {
            state.time("Last update", d.last_update_ms);
            state.field(if running { "Stage" } else { "Last reported stage" }, d.stage.as_deref());
            state.field("Last intent", d.last_intent.as_deref());
            state.value("Agent-reported completion estimate", d.completion_percent.map(|p| format!("{p}%")));
            if running { state.retry("Retry", d.retry.as_ref()); }
            state.retry("Retry failure", d.retry_failure.as_ref());
        }
        body = body.push(state.finish("State and activity"));

        let mut model = Section::new();
        model.field("Model", self.model());
        if let Some(d) = self.details {
            model.field("Thinking level", d.thinking_level.as_deref());
            model.field("Model role", d.model_role.as_deref());
            model.value("Model override", (!d.model_override.is_empty()).then(|| d.model_override.join(", ")));
            model.flag("Fallback model", d.model_fallback);
            model.field("Routing note", d.model_route.as_deref());
            model.flag("Advisor attached", d.advisor);
            model.value("Requests", d.requests);
            model.value("Tool calls", d.tool_count);
        }
        if let Some(u) = self.usage {
            for (title, key) in [("Total tokens", attr::TOTAL_TOKENS), ("Input tokens", attr::INPUT_TOKENS), ("Output tokens", attr::OUTPUT_TOKENS),
                ("Cache read tokens", attr::CACHE_READ_TOKENS), ("Cache write tokens", attr::CACHE_WRITE_TOKENS)] {
                model.value(title, u.int_attr(key));
            }
            model.value("Runtime", u.int_attr(attr::DURATION_MS).map(format_duration));
            model.value("Cost", self.cost().map(format_cost));
            if self.job.str_attr(attr::MODEL).is_some_and(|m| !m.is_empty()) && attr_of(u, attr::MODEL) != self.model() {
                model.field("Usage model", attr_of(u, attr::MODEL));
            }
        }
        model.value("Occupied context tokens", self.job.int_attr(attr::CONTEXT_TOKENS));
        model.value("Context window tokens", self.job.int_attr(attr::CONTEXT_WINDOW));
        body = body.push(model.finish("Model and usage"));

        let mut recent = Section::new();
        if running {
            if let Some(tool) = self.details.and_then(|d| d.current_tool.as_ref()) {
                recent.tool("Current tool", tool, Some(now));
            } else {
                recent.field("Current tool", attr_of(self.job, attr::CURRENT_TOOL));
            }
        }
        if let Some(d) = self.details {
            for tool in &d.recent_tools { recent.tool("Recent tool", tool, None); }
            for output in &d.recent_output { recent.field("Recent output preview", Some(output)); }
        }
        body = body.push(recent.finish("Recent activity"));

        let mut result = Section::new();
        result.value("Exit code", self.job.int_attr(attr::EXIT_CODE));
        let outcome = self.details.and_then(|d| d.result.as_ref());
        if let Some(r) = outcome {
            result.field("Outcome", outcome_label(r, self.job.int_attr(attr::EXIT_CODE)).as_deref());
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
        result.flag("Output truncated", outcome.and_then(|r| r.truncated).or_else(|| self.job.bool_attr(attr::TRUNCATED)));
        body = body.push(result.finish("Result"));

        container(body).padding(sp(Sp::S)).width(Fill).style(kit::fill(C::Raised, 0.0)).into()
    }
}

fn summary_label<'a>(text: String, tone: Tone) -> Element<'a, Message> {
    label(text, T::Caption, tone).wrapping(Wrapping::WordOrGlyph).into()
}

fn activity_label(activity: &Activity) -> &'static str {
    match activity {
        Activity::Thinking => "Thinking",
        Activity::WritingResponse => "Writing a response",
        Activity::WritingCall => "Writing a tool call",
        Activity::RunningTool => "Running a tool",
        Activity::Waiting => "Waiting on child work",
        Activity::Retrying => "Backing off before retry",
    }
}

fn format_cost(cost: f64) -> String {
    if cost == 0.0 { "$0".into() }
    else if cost > 0.0 && cost < 0.001 { "<$0.001".into() }
    else { format!("${cost:.3}") }
}

/// One-line summary of a reported terminal outcome, distinct from the raw
/// exit-code attribute and from the lifecycle badge.
fn outcome_label(r: &RunResult, exit_code: Option<i64>) -> Option<String> {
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

struct Section<'a>(Vec<Element<'a, Message>>);

impl<'a> Section<'a> {
    fn new() -> Self { Self(Vec::new()) }

    fn field(&mut self, title: &str, value: Option<&str>) {
            self.value(title, value.filter(|s| !s.trim().is_empty()));
        }

    fn value(&mut self, title: &str, value: Option<impl std::fmt::Display>) {
        if let Some(value) = value {
            self.0.push(label(format!("{title}: {value}"), T::Caption, Tone::Muted).wrapping(Wrapping::WordOrGlyph).width(Fill).into());
        }
    }

    fn flag(&mut self, title: &str, value: Option<bool>) {
        self.value(title, value.map(|v| if v { "Yes" } else { "No" }));
    }

    fn time(&mut self, title: &str, value: Option<i64>) {
        self.value(title, value.map(|ms| format_clock(ms).unwrap_or_else(|| format!("{ms} ms since epoch"))));
    }

    fn retry(&mut self, title: &str, retry: Option<&RunRetry>) {
        let Some(retry) = retry else { return };
        self.value(title, retry.attempt.map(|n| match retry.max_attempts {
            Some(max) => format!("attempt {n} of {max}"),
            None => format!("attempt {n}"),
        }));
        if retry.attempt.is_none() { self.value("Maximum attempts", retry.max_attempts); }
        self.value("Retry delay", retry.delay_ms.map(format_duration));
        self.field(if title == "Retry failure" { "Failure reason" } else { "Retry reason" }, retry.reason.as_deref());
    }

    fn tool(&mut self, title: &str, tool: &RunTool, now: Option<i64>) {
        self.field(title, Some(&tool.name));
        self.field("Intent", tool.intent.as_deref());
        self.field("Arguments preview", tool.preview.as_deref());
        self.time("Tool started", tool.started_ms);
        self.time("Finished", tool.end_ms);
        self.value("Tool elapsed", tool.started_ms.zip(tool.end_ms.or(now)).map(|(start, end)| format_duration(end.saturating_sub(start).max(0))));
        self.flag("Tool error", tool.error);
        self.value("Lines added", tool.added);
        self.value("Lines removed", tool.removed);
    }

    fn finish(self, title: &'static str) -> Option<Element<'a, Message>> {
        (!self.0.is_empty()).then(|| Column::new().push(label(title, T::Label, Tone::Normal)).extend(self.0).spacing(sp(Sp::Xs)).width(Fill).into())
    }
}
