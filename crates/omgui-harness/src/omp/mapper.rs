use super::HARNESS;
use super::rpc::{AskAnswer, AskQuestion, AssistantEvent, CompactionResult, Event, Incoming, PromptError, PromptStatus, SubagentLifecycle, SubagentProgress, SubagentStatus, TodoItem, TodoStatus, UiRequest, UiResponse};
use crate::kit::TurnLedger;
use omgui_contracts::harness::{Answer, Prompt, SessionState};
use omgui_core::schema::{TEXT, native_attr};
use omgui_core::{CallStatus, DecisionKind, DecisionStatus, DomWriter, ElementKind as K, JobStatus, MessageKind, MessageStatus, NodeId, Role, TodoState, TurnStatus, Value, answer, attr};
use omgui_util::error::{Errc, Error, Result};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::mem::take;

pub const COMMANDS: &str = "available_commands_update";
const COMMAND_OUTPUT: &str = "command_output";
pub const RENAME: &str = "/rename";
const RENAMED: &str = "Session renamed to ";
const OTHER: &str = "Other (type your own)";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Rename { #[default] Idle, Due, Sent, Done }

#[derive(Clone, Debug)]
pub enum Input {
    Sent { id: String, prompt: Prompt },
    Frame(Incoming),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub response: UiResponse,
    pub steer: Option<String>,
}

#[derive(Debug, Default)]
struct Open {
    prompt: Option<String>,
    echo: bool,
    calls: HashMap<String, NodeId>,
    messages: HashMap<String, NodeId>,
    jobs: HashMap<String, NodeId>,
    decisions: HashMap<String, NodeId>,
    requests: HashMap<NodeId, UiRequest>,
    blocks: HashMap<u32, String>,
    text: HashMap<String, String>,
    inputs: HashMap<String, NodeId>,
    input_text: HashMap<String, String>,
    closed: HashSet<NodeId>,
    typed: Option<String>,
}

#[derive(Debug)]
struct SubagentJob {
    node: NodeId,
    status: JobStatus,
    /// Last progress values written to the job and its single `<usage>` child, so ticks only patch changes.
    shown: Vec<(&'static str, Value)>,
    usage: Option<NodeId>,
    usage_shown: Vec<(&'static str, Value)>,
}

#[derive(Debug)]
pub struct Mapper {
    ledger: TurnLedger<String>,
    open: Open,
    subagents: HashMap<String, SubagentJob>,
    queued: VecDeque<(String, Prompt)>,
    turns: Vec<NodeId>,
    todos: HashMap<String, NodeId>,
    status_items: BTreeMap<String, String>,
    current_message: Option<String>,
    commands: Option<Json>,
    titled: bool,
    rename: Rename,
    retrying: Option<NodeId>,
    compaction: Option<NodeId>,
}

impl Mapper {
    pub fn new(session: NodeId) -> Self {
        let ledger = TurnLedger::new(session);
        Self { ledger, open: Open::default(), subagents: HashMap::new(), queued: VecDeque::new(), turns: Vec::new(), todos: HashMap::new(), status_items: BTreeMap::new(), current_message: None, commands: None, titled: false, rename: Rename::Idle, retrying: None, compaction: None }
    }

    pub fn apply(&mut self, input: Input, w: &DomWriter) -> Result<Vec<Reply>> {
        let reply = match input {
            Input::Sent { id, prompt } => {
                self.queued.push_back((id, prompt));
                None
            }
            Input::Frame(Incoming::Event(event)) => self.event(w, &event).map(|()| None)?,
            Input::Frame(Incoming::Ui(request)) => match self.auto_reply(&request) {
                Some(response) => Some(Reply { response, steer: None }),
                None => self.ui(w, &request).map(|()| None)?,
            },
            Input::Frame(Incoming::Audio(_) | Incoming::Exited { .. }) => None,
        };
        Ok(reply.into_iter().collect())
    }

    pub fn answer(&mut self, decision: NodeId, answer: &Answer, w: &DomWriter) -> Result<Option<Reply>> {
        let reply = self.reply(decision, answer)?;
        self.answered(w, decision, answer)?;
        Ok(Some(reply))
    }

    pub fn titled(mut self, titled: bool) -> Self {
        self.titled = titled;
        self
    }

    pub fn take_rename(&mut self) -> bool {
        let due = self.rename == Rename::Due && !self.titled && self.state() == SessionState::Idle;
        if due {
            self.rename = Rename::Sent;
        }
        due
    }

    pub fn cancel_subagents(&mut self, w: &DomWriter) -> Result<()> {
        for job in self.subagents.values_mut().filter(|job| job.status == JobStatus::Running) {
            w.set(job.node, attr::STATUS, JobStatus::Cancelled)?;
            w.set(job.node, attr::ENDED, w.now())?;
            job.status = JobStatus::Cancelled;
        }
        Ok(())
    }

    pub fn rename_failed(&mut self) {
        if self.rename == Rename::Sent {
            self.rename = Rename::Done;
        }
    }

    pub fn session(&self) -> NodeId {
        self.ledger.session
    }

    fn turn(&self) -> Option<NodeId> {
        self.ledger.turn().map(|t| t.node)
    }

    pub fn state(&self) -> SessionState {
        match self.ledger.state() {
            SessionState::Idle if !self.queued.is_empty() => SessionState::Running,
            state => state,
        }
    }

    pub fn withdraw(&mut self, id: &str) {
        self.queued.retain(|(queued, _)| queued != id);
    }

    pub fn reset_after_rewind(&mut self) {
        self.open = Open::default();
        self.subagents.clear();
        self.ledger = TurnLedger::new(self.session());
        self.turns.clear();
        self.current_message = None;
    }

    fn close(&mut self, w: &DomWriter, node: NodeId, status: impl Into<Value>) -> Result<()> {
        self.open.closed.insert(node);
        w.set(node, attr::STATUS, status)
    }

    fn open_turn(&mut self, w: &DomWriter) -> Result<NodeId> {
        self.finish(w, TurnStatus::Done)?;
        let prompt = self.queued.pop_front();
        let turn = self.ledger.begin_with(w, None)?;
        if let Some((_, p)) = &prompt {
            w.commit(p.journal_message(turn, [(attr::ROLE, "user"), (attr::STATUS, MessageStatus::Done.as_str()), (attr::BY, p.by.as_str())])?)?;
        }
        w.set(turn, attr::STARTED, w.now())?;
        self.turns.push(turn);
        self.open.echo = prompt.is_some();
        self.open.prompt = prompt.map(|(id, _)| id);
        Ok(turn)
    }

    fn ensure_turn(&mut self, w: &DomWriter) -> Result<NodeId> {
        match self.turn() {
            Some(turn) => Ok(turn),
            None => self.open_turn(w),
        }
    }

    fn event(&mut self, w: &DomWriter, event: &Event) -> Result<()> {
        let command_output = matches!(event, Event::Unknown(raw) if raw["type"] == COMMAND_OUTPUT);
        if self.rename == Rename::Sent && command_output && matches!(event, Event::Unknown(raw) if raw["text"].as_str().is_some_and(|t| t.starts_with(RENAMED))) {
            self.rename = Rename::Done;
            return Ok(());
        }
        let needs_turn = matches!(event, Event::MessageStart { .. } | Event::MessageUpdate { .. } | Event::MessageEnd { .. } | Event::ToolExecutionStart { .. } | Event::ToolExecutionUpdate { .. } | Event::ToolExecutionEnd { .. });
        if needs_turn || (command_output && !self.queued.is_empty()) {
            self.ensure_turn(w)?;
        }
        let session = self.session();
        match event {
            Event::AgentStart | Event::TurnStart => self.ensure_turn(w).map(drop),
            Event::SessionSettled => {
                tracing::info!("omp session settled");
                self.finish(w, TurnStatus::Done)
            }
            Event::PromptResult { id, agent_invoked, status, error } => {
                tracing::info!(id = id.as_deref().unwrap_or_default(), ?status, agent_invoked, "omp prompt result");
                self.prompt_result(w, id.as_deref(), *agent_invoked, *status, error.as_ref())
            }
            Event::MessageStart { message, message_id } => self.message_start(w, message, message_id),
            Event::MessageUpdate { role, event, message_id } if role == "assistant" => self.assistant(w, event, message_id.as_deref()),
            Event::MessageEnd { message, message_id } => self.message_end(w, message, message_id.as_deref()),
            Event::ToolExecutionStart { tool_call_id, tool_name, args, intent } => self.tool_start(w, tool_call_id, tool_name, args.as_ref(), intent.as_deref()),
            Event::ToolExecutionUpdate { tool_call_id, args, partial_result } => self.tool_update(w, tool_call_id, args.as_ref(), partial_result.as_ref()),
            Event::ToolExecutionEnd { tool_call_id, result, is_error } => self.tool_end(w, tool_call_id, result.as_ref(), *is_error),
            Event::TodoReminder { todos } => self.update_todos(w, todos),
            Event::TodoAutoClear => self.todos.values().try_for_each(|id| w.set(*id, attr::STATE, TodoState::Cancelled)),
            Event::SubagentLifecycle(l) => self.subagent(w, l),
            Event::SubagentProgress(progress) => self.subagent_progress(w, progress),
            Event::AutoCompactionStart { reason, .. } => self.compaction_start(w, Some(reason.as_str())),
            Event::ManualCompactionStart { mode } => self.compaction_start(w, mode.as_deref()),
            Event::CompactionEnd { result, aborted, skipped, error_message } => self.compaction_end(w, result.as_ref(), *aborted, *skipped, error_message.as_deref()),
            Event::AutoRetryStart { attempt, max_attempts, delay_ms, error_message } => {
                let delay = if *delay_ms >= 1000 { format!("{}s", (*delay_ms + 500) / 1000) } else { format!("{delay_ms}ms") };
                self.retry_row(w, MessageStatus::Streaming, with_detail(format!("Retrying ({attempt}/{max_attempts}) in {delay}"), ": ", Some(error_message), ""), false)
            }
            Event::AutoRetryEnd { success, attempt, final_error } => {
                let (status, text) = if *success {
                    (MessageStatus::Done, format!("Retry succeeded on attempt {attempt}"))
                } else {
                    (MessageStatus::Error, with_detail(format!("Retry failed after attempt {attempt}"), ": ", final_error.as_deref(), ""))
                };
                self.retry_row(w, status, text, true)
            }
            Event::RetryFallbackApplied { from, to, role, reason } => self.status(w, Some(MessageKind::Warning), MessageStatus::Done, "fallback", with_detail(format!("Fallback ({role}): {from} -> {to}"), " (", reason.as_deref(), ")")).map(drop),
            Event::RetryFallbackSucceeded { model, role } => self.status(w, None, MessageStatus::Done, "fallback", format!("Fallback ({role}) succeeded with {model}")).map(drop),
            Event::TtsrTriggered { rules } => {
                let names: Vec<&str> = rules.iter().filter_map(|r| r.get("name").and_then(Json::as_str)).collect();
                let text = if names.is_empty() { "TTSR rule triggered".into() } else { format!("TTSR triggered: {}", names.join(", ")) };
                self.status(w, None, MessageStatus::Done, "ttsr", text).map(drop)
            }
            Event::IrcMessage { message } => {
                let text = message.get("content").map(|c| super::native::content_text(Some(c))).filter(|s| !s.is_empty()).unwrap_or_else(|| json_text(message));
                self.status(w, None, MessageStatus::Done, "irc", text).map(drop)
            }
            Event::ExtensionError { extension_path, event, error } => self.status(w, None, MessageStatus::Error, "extension", format!("Extension error ({extension_path} on {event}): {error}")).map(drop),
            Event::ConfigWarningsChanged => self.status(w, Some(MessageKind::Warning), MessageStatus::Done, "config", "Configuration warnings updated").map(drop),
            Event::ConfigUpdate { model, thinking_level } => {
                model.iter().try_for_each(|m| w.set(session, attr::MODEL, m.selector()))?;
                thinking_level.iter().try_for_each(|l| w.set(session, attr::EFFORT, l.as_str()))
            }
            Event::ThinkingLevelChanged { thinking_level: Some(level) } => w.set(session, attr::EFFORT, level.as_str()),
            Event::SessionInfoUpdate { title, session_id } => {
                w.set(session, attr::NATIVE_ID, session_id.as_str())?;
                if let Some(title) = title.as_deref().filter(|t| !t.trim().is_empty()) {
                    self.titled = true;
                    w.set(session, attr::TITLE, title)?;
                }
                Ok(())
            }
            Event::Notice { level, message, source } => {
                let (kind, status) = match level.as_str() {
                    "error" => (None, MessageStatus::Error),
                    "warning" | "warn" => (Some(MessageKind::Warning), MessageStatus::Done),
                    _ => (None, MessageStatus::Done),
                };
                self.status(w, kind, status, source.as_deref().unwrap_or("notice"), message.as_str()).map(drop)
            }
            Event::AdvisorCostChanged => w.set(session, "x-advisor-cost", w.now()),
            Event::GoalUpdated { goal } => {
                // omp clears its goal state after `drop` without emitting a second update, so the
                // terminal event still carries the dropped goal; it must not leave a live chip.
                let goal = goal.as_ref().filter(|goal| goal.status != "dropped");
                let (obj, status, tokens, budget) = goal.map_or(("", "dropped", 0, 0), |g| {
                    (g.objective.as_str(), g.status.as_str(), g.tokens_used as i64, g.token_budget.unwrap_or(0) as i64)
                });
                w.set(session, native_attr::OMP_GOAL_OBJECTIVE, obj)?;
                w.set(session, native_attr::OMP_GOAL_STATUS, status)?;
                w.set(session, native_attr::OMP_GOAL_TOKENS, tokens)?;
                w.set(session, native_attr::OMP_GOAL_BUDGET, budget)
            }
            Event::Unknown(raw) => self.unknown(w, raw),
            _ => Ok(()),
        }
    }

    fn message_start(&mut self, w: &DomWriter, message: &Json, message_id: &Option<String>) -> Result<()> {
        self.current_message.clone_from(message_id);
        let user_prompt = message["role"] == "user" && message.get("attribution").and_then(Json::as_str).is_none_or(|by| by == "user");
        if !user_prompt {
            return Ok(());
        }
        if self.open.echo {
            self.open.echo = false;
        } else if !self.queued.is_empty() {
            match self.turn() {
                Some(turn) => {
                    let (_, prompt) = self.queued.pop_front().expect("queued prompt");
                    w.commit(prompt.journal_message(turn, [(attr::ROLE, "user"), (attr::STATUS, MessageStatus::Done.as_str()), (attr::BY, prompt.by.as_str())])?)?;
                }
                None => {
                    self.open_turn(w)?;
                    self.open.echo = false;
                }
            }
        }
        Ok(())
    }

    fn message_end(&mut self, w: &DomWriter, message: &Json, message_id: Option<&str>) -> Result<()> {
        let prefix = format!("{}:", message_id.or(self.current_message.as_deref()).unwrap_or(""));
        let status = match message["stopReason"].as_str() {
            Some("aborted") => MessageStatus::Cancelled,
            Some("error") => MessageStatus::Error,
            _ => MessageStatus::Done,
        };
        let blocks: Vec<NodeId> = self.open.messages.iter().filter(|(key, _)| key.starts_with(&prefix)).map(|(_, id)| *id).collect();
        for id in blocks.iter().copied().filter(|id| !self.open.closed.contains(id)).collect::<Vec<_>>() {
            self.close(w, id, status)?;
        }
        if message["role"] == "assistant" {
            self.current_message = None;
            if let (Some(target), Some(attrs)) = (blocks.into_iter().max().or(self.turn()), usage(message)) {
                w.insert(target, K::Usage, attrs, "")?;
            }
        }
        Ok(())
    }

    fn tool_start(&mut self, w: &DomWriter, id: &str, tool: &str, args: Option<&Json>, intent: Option<&str>) -> Result<()> {
        let turn = self.ensure_turn(w)?;
        let mut attrs = vec![(attr::TOOL, tool.into()), (attr::CALL_ID, id.into()), (attr::STATUS, CallStatus::Running.into()), (attr::STARTED, w.now().into())];
        attrs.extend(intent.map(|i| (attr::TITLE, Value::from(i))));
        let call = w.insert(turn, K::Call, attrs, "")?;
        self.open.calls.insert(id.to_owned(), call);
        if matches!(tool, "bash" | "shell" | "exec" | "remote_bash") {
            let mut attrs = vec![(attr::KIND, Value::from("shell")), (attr::STATUS, JobStatus::Running.into()), (attr::ID, id.into()), (attr::CALL, call.into()), (attr::STARTED, w.now().into())];
            let command = args.and_then(|v| v.get("command").or_else(|| v.get("cmd"))).and_then(Json::as_str);
            attrs.extend(command.map(|c| (attr::COMMAND, Value::from(c))));
            self.open.jobs.insert(id.to_owned(), w.insert(turn, K::Job, attrs, "")?);
        }
        if let Some(args) = args {
            let text = json_text(args);
            self.open.input_text.insert(id.to_owned(), text.clone());
            self.open.inputs.insert(id.to_owned(), w.insert(call, K::Input, [(attr::FORMAT, "json")], text)?);
        }
        Ok(())
    }

    fn tool_update(&mut self, w: &DomWriter, id: &str, args: Option<&Json>, partial: Option<&Json>) -> Result<()> {
        if let (Some(input), Some(args)) = (self.open.inputs.get(id), args) {
            let value = args.to_string();
            let old = self.open.input_text.entry(id.to_owned()).or_default();
            match value.strip_prefix(old.as_str()) {
                Some("") => {}
                Some(delta) => w.append(*input, delta)?,
                None => w.set(*input, TEXT, value.as_str())?,
            }
            *old = value;
        }
        if let (Some(result), Some(job)) = (partial, self.open.jobs.get(id)) {
            w.set(*job, TEXT, tool_text(result))?;
        }
        Ok(())
    }

    fn tool_end(&mut self, w: &DomWriter, id: &str, result: Option<&Json>, is_error: bool) -> Result<()> {
        for node in [self.open.calls.get(id), self.open.jobs.get(id)].into_iter().flatten() { w.set(*node, attr::ENDED, w.now())?; }
        if let Some(call) = self.open.calls.get(id).copied() {
            w.insert(call, K::Result, [(attr::IS_ERROR, is_error)], result.map(tool_text).unwrap_or_default())?;
            self.close(w, call, if is_error { CallStatus::Error } else { CallStatus::Done })?;
        }
        if let Some(job) = self.open.jobs.get(id).copied() {
            self.close(w, job, if is_error { JobStatus::Error } else { JobStatus::Done })?;
        }
        Ok(())
    }

    fn unknown(&mut self, w: &DomWriter, raw: &Json) -> Result<()> {
        if raw["type"] == COMMANDS {
            let commands = raw.get("commands").cloned().unwrap_or(Json::Null);
            if self.commands.as_ref() != Some(&commands) {
                self.commands = Some(commands);
                let mut raw = raw.clone();
                raw.sort_all_objects();
                w.ext(self.session(), HARNESS, COMMANDS, raw)?;
            }
        } else if raw["type"] == COMMAND_OUTPUT {
            let text = raw["text"].as_str().unwrap_or_default();
            match self.turn().or_else(|| self.turns.last().copied()) {
                Some(turn) => {
                    w.insert(turn, K::Message, [(attr::ROLE, "assistant"), (attr::KIND, MessageKind::Text.as_str()), (attr::STATUS, MessageStatus::Done.as_str())], text)?;
                }
                None => self.ext(w, COMMAND_OUTPUT, raw)?,
            }
        } else {
            tracing::debug!(kind = %raw["type"], "omp event without an element, ignored");
        }
        Ok(())
    }

    fn assistant(&mut self, w: &DomWriter, event: &AssistantEvent, message_id: Option<&str>) -> Result<()> {
        let prefix = message_id.or(self.current_message.as_deref()).unwrap_or("assistant").to_owned();
        match event {
            AssistantEvent::TextStart { content_index } | AssistantEvent::ThinkingStart { content_index } => {
                if self.open.blocks.contains_key(content_index) {
                    return Ok(());
                }
                let key = format!("{prefix}:{content_index}");
                self.open.blocks.insert(*content_index, key.clone());
                let kind = if matches!(event, AssistantEvent::ThinkingStart { .. }) { MessageKind::Thinking } else { MessageKind::Text };
                let turn = self.ensure_turn(w)?;
                let attrs = [(attr::ROLE, "assistant"), (attr::KIND, kind.as_str()), (attr::STATUS, MessageStatus::Streaming.as_str()), (attr::ID, prefix.as_str())];
                self.open.messages.insert(key, w.insert(turn, K::Message, attrs, "")?);
            }
            AssistantEvent::TextDelta { content_index, delta } | AssistantEvent::ThinkingDelta { content_index, delta } => {
                let Some(key) = self.open.blocks.get(content_index) else { return Ok(()) };
                self.open.text.entry(key.clone()).or_default().push_str(delta);
                if let Some(node) = self.open.messages.get(key) {
                    w.append(*node, delta.as_str())?;
                }
            }
            AssistantEvent::TextEnd { content_index, content } | AssistantEvent::ThinkingEnd { content_index, content } => {
                let Some(key) = self.open.blocks.remove(content_index) else { return Ok(()) };
                let old = self.open.text.remove(&key).unwrap_or_default();
                let Some(node) = self.open.messages.get(&key).copied() else { return Ok(()) };
                if old != *content {
                    w.set(node, TEXT, content.as_str())?;
                }
                self.close(w, node, MessageStatus::Done)?;
            }
            AssistantEvent::ToolcallStart { content_index, block, partial } => {
                let value = block.as_ref().or_else(|| partial.as_ref().and_then(|p| p.get("content")?.as_array()?.get(*content_index as usize)));
                if let Some(id) = value.and_then(|v| v.get("id")).and_then(Json::as_str) {
                    self.open.blocks.insert(*content_index, id.to_owned());
                }
            }
            AssistantEvent::ToolcallDelta { content_index, delta } => {
                if let Some(node) = self.open.blocks.get(content_index).and_then(|key| self.open.inputs.get(key)) {
                    w.append(*node, delta.as_str())?;
                }
            }
            AssistantEvent::ToolcallEnd { content_index, tool_call } => {
                self.open.blocks.remove(content_index);
                if let Some(input) = tool_call.get("id").and_then(Json::as_str).and_then(|id| self.open.inputs.get(id)) {
                    w.set(*input, TEXT, tool_call.get("arguments").map(json_text).unwrap_or_default())?;
                }
            }
            AssistantEvent::Done | AssistantEvent::Error => {
                let status = if matches!(event, AssistantEvent::Error) { MessageStatus::Error } else { MessageStatus::Done };
                self.open.blocks.clear();
                for id in self.open.messages.values().copied().filter(|id| !self.open.closed.contains(id)).collect::<Vec<_>>() {
                    self.close(w, id, status)?;
                }
            }
            AssistantEvent::Other => {}
        }
        Ok(())
    }

    fn subagent(&mut self, w: &DomWriter, l: &SubagentLifecycle) -> Result<()> {
        let status = match l.status {
            SubagentStatus::Started => JobStatus::Running,
            SubagentStatus::Completed => JobStatus::Done,
            SubagentStatus::Failed => JobStatus::Error,
            SubagentStatus::Aborted => JobStatus::Cancelled,
        };
        if let Some(job) = self.subagents.get_mut(&l.id) {
            if job.status == JobStatus::Running && status != JobStatus::Running {
                w.set(job.node, attr::STATUS, status)?;
                w.set(job.node, attr::ENDED, w.now())?;
                job.status = status;
                return Ok(());
            }
            // Only an explicit restart of a finished agent creates another job.
            if status != JobStatus::Running || job.status == JobStatus::Running { return Ok(()) }
        }
        let mut attrs = vec![(attr::KIND, Value::from("subagent")), (attr::STATUS, status.into()), (attr::ID, l.id.as_str().into()), (attr::AGENT, l.agent.as_str().into()), (attr::STARTED, w.now().into())];
        attrs.extend((status != JobStatus::Running).then(|| (attr::ENDED, w.now().into())));
        attrs.extend(l.description.as_deref().map(|t| (attr::TITLE, t.into())));
        attrs.extend(l.session_file.as_deref().filter(|s| !s.trim().is_empty()).map(|s| (attr::SESSION, s.into())));
        let node = w.insert(self.ensure_turn(w)?, K::Job, attrs, l.description.as_deref().unwrap_or(""))?;
        self.subagents.insert(l.id.clone(), SubagentJob { node, status, shown: Vec::new(), usage: None, usage_shown: Vec::new() });
        Ok(())
    }

    fn subagent_progress(&mut self, w: &DomWriter, update: &SubagentProgress) -> Result<()> {
        let p = &update.progress;
        let Some(id) = p["id"].as_str() else { return Ok(()) };
        let Some(job) = self.subagents.get_mut(id).filter(|job| job.status == JobStatus::Running) else { return Ok(()) };
        match p["currentTool"].as_str() {
            Some(tool) => w.set(job.node, attr::CURRENT_TOOL, tool)?,
            None => w.clear(job.node, attr::CURRENT_TOOL)?,
        }
        let int = |key: &str| p[key].as_i64().map(Value::from);
        let attrs = [(attr::MODEL, p["resolvedModel"].as_str().filter(|m| !m.is_empty()).map(Value::from)), (attr::CONTEXT_TOKENS, int("contextTokens")), (attr::CONTEXT_WINDOW, int("contextWindow"))];
        for (name, value) in attrs.into_iter().filter_map(|(name, value)| Some((name, value?))) {
            if job.shown.iter().any(|(n, v)| *n == name && *v == value) { continue }
            w.set(job.node, name, value.clone())?;
            job.shown.retain(|(n, _)| *n != name);
            job.shown.push((name, value));
        }
        let usage: Vec<(&'static str, Value)> = [(attr::TOTAL_TOKENS, int("tokens")), (attr::COST, p["cost"].as_f64().map(Value::from)), (attr::DURATION_MS, int("durationMs"))].into_iter().filter_map(|(name, value)| Some((name, value?))).collect();
        match job.usage {
            None if !usage.is_empty() => job.usage = Some(w.insert(job.node, K::Usage, usage.clone(), "")?),
            Some(node) => for (name, value) in usage.iter().filter(|a| !job.usage_shown.contains(a)) { w.set(node, name, value.clone())?; },
            None => {}
        }
        for (name, value) in usage {
            job.usage_shown.retain(|(n, _)| *n != name);
            job.usage_shown.push((name, value));
        }
        Ok(())
    }

    fn update_todos(&mut self, w: &DomWriter, todos: &[TodoItem]) -> Result<()> {
        for (index, todo) in todos.iter().enumerate() {
            let key = index.to_string();
            let state = match todo.status {
                TodoStatus::Pending => TodoState::Pending,
                TodoStatus::InProgress => TodoState::InProgress,
                TodoStatus::Completed => TodoState::Done,
                TodoStatus::Abandoned => TodoState::Cancelled,
            };
            match self.todos.get(&key) {
                Some(id) => {
                    w.set(*id, attr::STATE, state)?;
                    w.set(*id, TEXT, todo.content.as_str())?;
                }
                None => {
                    let node = w.insert(self.session(), K::Todo, [(attr::ID, key.as_str()), (attr::STATE, state.as_str())], todo.content.as_str())?;
                    self.todos.insert(key, node);
                }
            }
        }
        let gone: Vec<NodeId> = self.todos.iter().filter(|(key, _)| key.parse::<usize>().is_ok_and(|i| i >= todos.len())).map(|(_, node)| *node).collect();
        gone.into_iter().try_for_each(|node| w.set(node, attr::STATE, TodoState::Cancelled))
    }

    fn ui(&mut self, w: &DomWriter, request: &UiRequest) -> Result<()> {
        if !request.is_dialog() {
            return match request {
                UiRequest::Cancel { target_id, .. } => match self.open.decisions.get(target_id).copied() {
                    Some(id) => {
                        self.open.requests.remove(&id);
                        self.ledger.answered(id);
                        w.set(id, attr::STATUS, DecisionStatus::Cancelled)
                    }
                    None => Ok(()),
                },
                UiRequest::Notify { message, notify_type, .. } => self.ext(w, "notice", &json!({"level":notify_type,"message":message,"source":"extension"})),
                UiRequest::SetStatus { status_key, status_text, .. } => {
                    let key = format!("s:{status_key}");
                    match status_text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(text) => { self.status_items.insert(key, text.to_owned()); }
                        None => { self.status_items.remove(&key); }
                    }
                    self.sync_status(w)
                }
                UiRequest::SetWidget { widget_key, widget_lines, .. } => {
                    let key = format!("w:{widget_key}");
                    let joined = widget_lines.as_deref().unwrap_or_default().iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                    if joined.is_empty() { self.status_items.remove(&key); } else { self.status_items.insert(key, joined); }
                    self.sync_status(w)
                }
                UiRequest::SetTitle { title, .. } => {
                    self.titled = true;
                    w.set(self.session(), attr::TITLE, title.as_str())
                }
                UiRequest::SetEditorText { text, .. } => w.insert(self.turn().unwrap_or(self.session()), K::Ext, [(attr::HARNESS, HARNESS), (attr::TYPE, "set_editor_text")], text.as_str()).map(drop),
                UiRequest::OpenUrl { url, launch_url, instructions, .. } => self.ext(w, "open_url", &json!({"url":url,"launchUrl":launch_url,"instructions":instructions})),
                _ => Ok(()),
            };
        }
        let turn = self.ensure_turn(w)?;
        let mut default_values: Vec<String> = Vec::new();
        let mut fields_schema: Option<String> = None;
        let (kind, title, body, options, multi, timeout) = match request {
            UiRequest::Select { title, options, option_details, initial_index, selection_marker, checked_indices, markable_count, timeout, .. } => match Approval::of(options) {
                Some(approval) => (DecisionKind::Approval, title.lines().next().unwrap_or_default().to_owned(), title.clone(), approval.answers(), false, *timeout),
                None => {
                    if let Some(opt) = initial_index.and_then(|i| options.get(i)) { default_values.push(opt.clone()); }
                    let mut extra: Vec<String> = options.iter().enumerate().filter_map(|(i, opt)| {
                        let desc = option_details.get(i)?.description.as_deref()?.trim();
                        (!desc.is_empty()).then(|| format!("{opt} — {desc}"))
                    }).collect();
                    if selection_marker.as_deref() == Some("checkbox") {
                        let limit = markable_count.unwrap_or(options.len()).min(options.len());
                        let checked: Vec<&str> = checked_indices.iter().copied().filter(|&i| i < limit).map(|i| options[i].as_str()).collect();
                        if !checked.is_empty() { extra.push(format!("Checked: {}", checked.join(", "))); }
                    }
                    let body = if extra.is_empty() { title.clone() } else { format!("{title}\n\n{}", extra.join("\n")) };
                    (DecisionKind::Question, title.clone(), body, options.clone(), false, *timeout)
                }
            },
            UiRequest::Confirm { title, message, timeout, .. } => (DecisionKind::Approval, title.clone(), message.clone(), vec!["yes".into(), "no".into()], false, *timeout),
            UiRequest::Input { title, timeout, .. } => (DecisionKind::Question, title.clone(), title.clone(), Vec::new(), false, *timeout),
            UiRequest::Editor { title, prefill, .. } => (DecisionKind::Plan, title.clone(), prefill.clone().unwrap_or_default(), Vec::new(), false, None),
            UiRequest::Ask { questions, timeout, .. } => match questions.as_slice() {
                [q] => (DecisionKind::Question, q.header.clone().unwrap_or_else(|| q.question.clone()), q.question.clone(), labels(q), q.multi, *timeout),
                _ => {
                    fields_schema = Some(form_fields(questions));
                    (DecisionKind::Form, "Questions".into(), questions.iter().map(|q| q.question.as_str()).collect::<Vec<_>>().join("\n"), Vec::new(), false, *timeout)
                }
            },
            UiRequest::Form { html, timeout, .. } => {
                let parsed = super::form::parse(html);
                fields_schema = Some(parsed.schema);
                let title = parsed.title.unwrap_or_else(|| "Form".into());
                (DecisionKind::Form, title, parsed.body, Vec::new(), false, *timeout)
            }
            _ => return Ok(()),
        };
        let mut attrs = vec![(attr::KIND, kind.into()), (attr::STATUS, DecisionStatus::Waiting.into()), (attr::REQUEST_ID, request.id().into()), (attr::TITLE, title.into()), (attr::OPTIONS, options.into()), (attr::MULTI, multi.into())];
        attrs.extend(timeout.map(|t| (attr::TIMEOUT_MS, Value::Int(t as i64))));
        if !default_values.is_empty() {
            attrs.push((attr::DEFAULT, default_values.into()));
        }
        if let Some(schema) = fields_schema {
            attrs.push((attr::FIELDS, schema.into()));
        }
        let node = w.insert(turn, K::Decision, attrs, body)?;
        self.open.decisions.insert(request.id().to_owned(), node);
        self.open.requests.insert(node, request.clone());
        self.ledger.wait(node);
        w.set(turn, attr::STATUS, TurnStatus::Waiting)
    }

    fn sync_status(&self, w: &DomWriter) -> Result<()> {
        let text = self.status_items.values().map(String::as_str).collect::<Vec<_>>().join(" · ");
        if text.is_empty() { w.clear(self.session(), attr::STATUS) } else { w.set(self.session(), attr::STATUS, text.as_str()) }
    }

    fn reply(&self, decision: NodeId, answer: &Answer) -> Result<Reply> {
        let unknown_decision = || Error::new(Errc::NotFound, format!("unknown decision {decision}"));
        let request = self.open.requests.get(&decision).ok_or_else(unknown_decision)?;
        let id = request.id().to_owned();
        let cancelled = |id: String| if answer.by == "timeout" { UiResponse::TimedOut { id } } else { UiResponse::Cancelled { id } };
        let first = answer.values.first().map(String::as_str);
        let unknown = || Error::new(Errc::InvalidArgument, format!("`{}` isn't an answer to this decision", first.unwrap_or_default()));
        let value = |id: String, value: &str| UiResponse::Value { id, value: value.to_owned() };
        let (response, approval) = match request {
            UiRequest::Select { options, .. } => match (Approval::of(options), first) {
                (_, None) => (cancelled(id), false),
                (None, _) if answer.by == "timeout" => (cancelled(id), false),
                (Some(approval), Some(v)) => (value(id, approval.label(v).ok_or_else(unknown)?), true),
                (None, Some(v)) if !options.iter().any(|o| o == v) && options.iter().any(|o| o == OTHER) => (value(id, OTHER), false),
                (None, Some(v)) => (value(id, v), false),
            },
            UiRequest::Input { .. } | UiRequest::Editor { .. } => (first.map_or_else(|| cancelled(id.clone()), |v| value(id.clone(), v)), false),
            UiRequest::Confirm { .. } => (UiResponse::Confirmed { id, confirmed: matches!(first, Some(answer::ALLOW_ONCE | answer::ALLOW_SESSION | answer::APPROVE | "yes" | "true")) }, true),
            UiRequest::Ask { questions, .. } => (ask_answers(questions, &answer.values).map_or_else(|| cancelled(id.clone()), |answers| UiResponse::Answers { id: id.clone(), answers }), false),
            UiRequest::Form { html, .. } => match super::form::parse(html).reply(&answer.values)? {
                Some(data) => (UiResponse::Data { id, data }, false),
                None => (cancelled(id), false),
            },
            _ => return Err(unknown_decision()),
        };
        let reason = answer.reason.as_deref().map(str::trim).filter(|reason| !reason.is_empty());
        let steer = reason.filter(|_| approval && first == Some(answer::DENY)).map(|reason| format!("I denied that tool call: {reason}"));
        Ok(Reply { response, steer })
    }
    fn answered(&mut self, w: &DomWriter, id: NodeId, answer: &Answer) -> Result<()> {
        w.answer(id, answer.values.clone(), &answer.by, answer.reason.as_deref())?;
        self.ledger.answered(id);
        self.turn().iter().try_for_each(|turn| w.set(*turn, attr::STATUS, TurnStatus::Running))?;
        if let Some(UiRequest::Select { options, .. }) = self.open.requests.remove(&id)
            && let Some(value) = answer.values.first()
            && Approval::of(&options).is_none()
            && !options.contains(value)
            && options.iter().any(|o| o == OTHER)
        {
            self.open.typed = Some(value.clone());
        }
        Ok(())
    }

    fn auto_reply(&mut self, request: &UiRequest) -> Option<UiResponse> {
        match (request, request.is_dialog().then(|| self.open.typed.take()).flatten()) {
            (UiRequest::Input { id, .. }, Some(value)) => Some(UiResponse::Value { id: id.clone(), value }),
            _ => None,
        }
    }

    fn prompt_result(&mut self, w: &DomWriter, id: Option<&str>, agent_invoked: bool, status: PromptStatus, error: Option<&PromptError>) -> Result<()> {
        let status = match status {
            PromptStatus::Completed => TurnStatus::Done,
            PromptStatus::Aborted => TurnStatus::Cancelled,
            PromptStatus::Error => TurnStatus::Error,
        };
        if let Some(index) = id.and_then(|id| self.queued.iter().position(|(queued, _)| queued == id)) {
            let (_, prompt) = self.queued.remove(index).expect("position is in the queue");
            let turn = w.insert(self.session(), K::Turn, [(attr::STATUS, status.as_str())], "")?;
            w.set(turn, attr::ENDED, w.now())?;
            self.turns.push(turn);
            w.commit(prompt.journal_message(turn, [(attr::ROLE, "user"), (attr::STATUS, MessageStatus::Done.as_str()), (attr::BY, prompt.by.as_str())])?)?;
        } else if id.is_none() || self.open.prompt.is_none() || self.open.prompt.as_deref() == id {
            let ran_prompt = self.open.prompt.is_some();
            self.finish(w, status)?;
            if ran_prompt && agent_invoked && status == TurnStatus::Done && self.rename == Rename::Idle {
                self.rename = Rename::Due;
            }
        }
        match error {
            Some(e) => self.ext(w, "prompt_error", &json!({"message":e.message,"provider":e.provider,"model":e.model,"code":e.code,"retryable":e.retryable})),
            None => Ok(()),
        }
    }

    /// The open turn and the newest send, so a cancel can tell whether anything started since.
    pub(super) fn mark(&self) -> (Option<NodeId>, Option<String>) { (self.turn(), self.queued.back().map(|(id, _)| id.clone())) }

    pub(super) fn cancel_turn(&mut self, w: &DomWriter, mark: &(Option<NodeId>, Option<String>)) -> Result<()> {
        if mark.0.is_none() || self.mark() != *mark { return Ok(()) }
        self.queued.clear();
        self.finish(w, TurnStatus::Cancelled)
    }

    fn finish(&mut self, w: &DomWriter, status: TurnStatus) -> Result<()> {
        let Some(turn) = self.turn() else { return Ok(()) };
        let message = match status {
            TurnStatus::Cancelled => MessageStatus::Cancelled,
            TurnStatus::Error => MessageStatus::Error,
            _ => MessageStatus::Done,
        };
        let open = take(&mut self.open);
        let still = |map: &HashMap<String, NodeId>| map.values().copied().filter(|id| !open.closed.contains(id)).collect::<Vec<_>>();
        still(&open.messages).into_iter().try_for_each(|id| w.set(id, attr::STATUS, message))?;
        if status == TurnStatus::Cancelled {
            still(&open.calls).into_iter().try_for_each(|id| w.set(id, attr::STATUS, CallStatus::Cancelled))?;
            still(&open.jobs).into_iter().try_for_each(|id| w.set(id, attr::STATUS, JobStatus::Cancelled))?;
        }
        open.requests.keys().try_for_each(|id| w.set(*id, attr::STATUS, DecisionStatus::Cancelled))?;
        self.retrying = None;
        w.close(turn, status)?;
        self.ledger = TurnLedger::new(self.session());
        Ok(())
    }

    fn ext(&self, w: &DomWriter, kind: &str, raw: &Json) -> Result<()> {
        let mut raw = raw.clone();
        raw.sort_all_objects();
        w.ext(self.turn().unwrap_or(self.session()), HARNESS, kind, raw).map(drop)
    }

    fn status(&self, w: &DomWriter, kind: Option<MessageKind>, status: MessageStatus, by: &str, text: impl Into<String>) -> Result<NodeId> {
        let mut attrs: Vec<(&str, Value)> = vec![(attr::ROLE, Role::System.into()), (attr::STATUS, status.into()), (attr::BY, by.into())];
        attrs.extend(kind.map(|k| (attr::KIND, k.into())));
        w.insert(self.turn().unwrap_or(self.session()), K::Message, attrs, text)
    }

    fn retry_row(&mut self, w: &DomWriter, status: MessageStatus, text: String, end: bool) -> Result<()> {
        if let Some(id) = if end { self.retrying.take() } else { self.retrying } {
            if end { w.set(id, attr::STATUS, status)?; }
            w.set_text(id, text)?;
        } else {
            let id = self.status(w, None, status, "retry", text)?;
            if !end { self.retrying = Some(id); }
        }
        Ok(())
    }

    fn compaction_start(&mut self, w: &DomWriter, reason: Option<&str>) -> Result<()> {
        let mut attrs = vec![(attr::STATUS, Value::from(JobStatus::Running))];
        attrs.extend(reason.filter(|r| !r.is_empty()).map(|r| (attr::REASON, Value::from(r))));
        self.compaction = Some(w.insert(self.session(), K::Compaction, attrs, "")?);
        Ok(())
    }

    fn compaction_end(&mut self, w: &DomWriter, result: Option<&CompactionResult>, aborted: bool, skipped: bool, error_message: Option<&str>) -> Result<()> {
        let id = match self.compaction.take() {
            Some(id) => id,
            None => w.insert(self.session(), K::Compaction, std::iter::empty::<(&str, Value)>(), "")?,
        };
        let status = if aborted { JobStatus::Cancelled } else if !skipped && result.is_none() && error_message.is_some() { JobStatus::Error } else { JobStatus::Done };
        w.set(id, attr::STATUS, status)?;
        if skipped { w.set(id, attr::REASON, "skipped")?; }
        if let Some(r) = result {
            w.set(id, attr::COVERS, Value::List(self.turns.iter().map(|t| Value::from(*t)).collect()))?;
            if let Some(t) = r.tokens_before { w.set(id, attr::TOKENS_BEFORE, t)?; }
        }
        if let Some(text) = result.map(|r| r.summary.as_str()).or(error_message) { w.set_text(id, text)?; }
        Ok(())
    }
}

fn with_detail(base: String, sep: &str, detail: Option<&str>, end: &str) -> String {
    match detail.filter(|s| !s.is_empty()) {
        Some(d) => format!("{base}{sep}{d}{end}"),
        None => base,
    }
}

fn labels(question: &AskQuestion) -> Vec<String> {
    question.options.iter().map(|o| o.label.clone()).collect()
}

fn form_fields(questions: &[AskQuestion]) -> String {
    let properties: serde_json::Map<String, Json> = questions
        .iter()
        .map(|q| {
            let labels = labels(q);
            let mut field = json!({"title": q.question});
            if let Some(header) = &q.header {
                field["description"] = header.as_str().into();
            }
            if q.multi {
                field["type"] = "array".into();
                field["items"] = json!({"type": "string", "enum": labels});
            } else {
                field["type"] = "string".into();
                if let Some(default) = q.recommended.and_then(|index| labels.get(index as usize)) {
                    field["default"] = default.as_str().into();
                }
                if !labels.is_empty() {
                    field["enum"] = labels.into();
                }
            }
            (q.id.clone(), field)
        })
        .collect();
    let required: Vec<&str> = questions.iter().map(|q| q.id.as_str()).collect();
    let mut schema = json!({"type": "object", "properties": properties, "required": required});
    schema.sort_all_objects();
    schema.to_string()
}

fn ask_answers(questions: &[AskQuestion], values: &[String]) -> Option<Vec<AskAnswer>> {
    let answer = |q: &AskQuestion, selected_options: Vec<String>, custom_input: Option<String>| AskAnswer { id: q.id.clone(), selected_options, custom_input };
    if let [q] = questions {
        if values.is_empty() {
            return None;
        }
        let labels = labels(q);
        let picked = values.iter().all(|v| labels.contains(v));
        return Some(vec![if picked { answer(q, values.to_vec(), None) } else { answer(q, Vec::new(), Some(values.join("\n"))) }]);
    }
    let [object] = values else { return None };
    let Ok(Json::Object(fields)) = serde_json::from_str::<Json>(object) else { return None };
    let pick = |q: &AskQuestion| match fields.get(&q.id) {
        Some(Json::String(text)) if q.options.iter().any(|o| o.label == *text) => answer(q, vec![text.clone()], None),
        Some(Json::String(text)) => answer(q, Vec::new(), Some(text.clone())),
        Some(Json::Array(items)) => answer(q, items.iter().filter_map(|item| item.as_str().map(str::to_owned)).collect(), None),
        _ => answer(q, Vec::new(), None),
    };
    Some(questions.iter().map(pick).collect())
}

struct Approval<'a> {
    once: &'a str,
    session: Option<&'a str>,
    deny: &'a str,
    options: &'a [String],
}

impl<'a> Approval<'a> {
    fn of(options: &'a [String]) -> Option<Self> {
        let (deny, rest) = options.split_last()?;
        if deny != "Deny" {
            return None;
        }
        let once = rest.iter().find(|o| *o == "Approve Once").or_else(|| rest.iter().find(|o| *o == "Approve"))?;
        let session = rest.iter().find(|o| o.starts_with("Approve ") && o.ends_with(" for this session"));
        Some(Self { once, session: session.map(String::as_str), deny, options })
    }

    fn answers(&self) -> Vec<String> {
        let session = self.session.map(|_| answer::ALLOW_SESSION);
        [Some(answer::ALLOW_ONCE), session, Some(answer::DENY)].into_iter().flatten().map(str::to_owned).collect()
    }

    fn label(&self, answer: &str) -> Option<&'a str> {
        match answer {
            answer::ALLOW_ONCE => Some(self.once),
            answer::ALLOW_SESSION => self.session,
            answer::DENY => Some(self.deny),
            other => self.options.iter().find(|o| *o == other).map(String::as_str),
        }
    }
}

fn json_text(value: &Json) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

fn tool_text(value: &Json) -> String {
    value.get("content").map_or_else(|| json_text(value), |content| super::native::content_text(Some(content)))
}

pub(crate) fn message_model(message: &Json) -> Option<String> {
    match (message["provider"].as_str(), message["model"].as_str()) {
        (Some(provider), Some(model)) => Some(format!("{provider}/{model}")),
        (provider, model) => model.or(provider).map(str::to_owned),
    }
}

pub(crate) fn usage(message: &Json) -> Option<Vec<(&'static str, Value)>> {
    let usage = message.get("usage")?.as_object()?;
    let counts = [(attr::INPUT_TOKENS, "input"), (attr::OUTPUT_TOKENS, "output"), (attr::CACHE_READ_TOKENS, "cacheRead"), (attr::CACHE_WRITE_TOKENS, "cacheWrite")];
    let mut attrs: Vec<(&str, Value)> = counts.into_iter().filter_map(|(name, key)| Some((name, usage.get(key)?.as_i64()?.into()))).collect();
    attrs.extend(usage.get("cost").and_then(|cost| cost.get("total")).and_then(Json::as_f64).map(|cost| (attr::COST, cost.into())));
    attrs.extend(message_model(message).map(|model| (attr::MODEL, model.into())));
    Some(attrs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{Draft, MemorySink, PatchSink};

    fn setup() -> (MemorySink, Mapper) {
        let sink = MemorySink::new();
        let attrs: Vec<(&str, Value)> = vec![(attr::ID, "s1".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "n1".into()), (attr::CREATED, 1_i64.into())];
        let session = sink.commit(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, "")).unwrap().node;
        (sink, Mapper::new(session))
    }

    #[test]
    fn shell_job_references_its_tool_call() {
        let (sink, mut mapper) = setup();
        let w = DomWriter::new(&sink);
        mapper.tool_start(&w, "run", "bash", None, None).unwrap();
        let dom = sink.dom();
        let call = dom.iter().find(|node| node.kind == K::Call).unwrap();
        let job = dom.iter().find(|node| node.kind == K::Job).unwrap();
        assert_eq!(job.attr(attr::CALL), Some(&Value::from(call.id)));
    }

    #[test]
    fn a_dropped_goal_clears_the_projection() {
        let (sink, mut mapper) = setup();
        let w = DomWriter::new(&sink);
        for event in [
            json!({"type": "goal_updated", "goal": {"id": "g1", "objective": "ship it", "status": "active", "tokensUsed": 12, "tokenBudget": 100}}),
            json!({"type": "goal_updated", "goal": {"id": "g1", "objective": "ship it", "status": "dropped", "tokensUsed": 12, "tokenBudget": 100}}),
        ] {
            mapper.apply(Input::Frame(Incoming::from_json(event)), &w).unwrap();
        }
        let dom = sink.dom();
        let root = dom.root().unwrap();
        assert_eq!(root.str_attr(native_attr::OMP_GOAL_OBJECTIVE), Some(""));
        assert_eq!(root.str_attr(native_attr::OMP_GOAL_STATUS), Some("dropped"));
        assert_eq!(root.int_attr(native_attr::OMP_GOAL_TOKENS), Some(0));
    }

    #[test]
    fn form_and_status_requests() {
        let (sink, mut mapper) = setup();
        let w = DomWriter::new(&sink);
        let html = r#"<form><legend>Setup</legend><p>Pick a database.</p><label><input type="radio" name="db" value="pg" checked> PG</label><label><input type="radio" name="db" value="sqlite"> SQLite</label><label><input type="checkbox" name="agree" value="yes"> Agree</label></form>"#;
        mapper.apply(Input::Frame(Incoming::from_json(json!({"type": "extension_ui_request", "id": "f1", "method": "form", "html": html}))), &w).unwrap();
        let node = sink.dom().iter().find(|n| n.kind == K::Decision).unwrap().id;
        let ok = Answer { values: vec![json!({"db__other": "mysql", "agree": true}).to_string()], by: "user".into(), reason: None };
        match mapper.reply(node, &ok).unwrap().response {
            UiResponse::Data { id, data } => assert_eq!((id.as_str(), data["db"].as_str(), data["agree"].as_str()), ("f1", Some("mysql"), Some("yes"))),
            other => panic!("expected Data, got {other:?}"),
        }
        assert_eq!(mapper.reply(node, &Answer { values: vec![], by: "user".into(), reason: None }).unwrap().response, UiResponse::Cancelled { id: "f1".into() });
        assert_eq!(mapper.reply(node, &Answer { values: vec![], by: "timeout".into(), reason: None }).unwrap().response, UiResponse::TimedOut { id: "f1".into() });

        for f in [
            json!({"type": "extension_ui_request", "id": "p1", "method": "setStatus", "statusKey": "k1", "statusText": "Indexing"}),
            json!({"type": "extension_ui_request", "id": "p2", "method": "setWidget", "widgetKey": "w1", "widgetLines": ["L1", "L2"]}),
        ] { mapper.apply(Input::Frame(Incoming::from_json(f)), &w).unwrap(); }
        assert_eq!(sink.dom().root().unwrap().str_attr(attr::STATUS), Some("Indexing · L1 · L2"));
        for f in [
            json!({"type": "extension_ui_request", "id": "p4", "method": "setStatus", "statusKey": "k1"}),
            json!({"type": "extension_ui_request", "id": "p5", "method": "setWidget", "widgetKey": "w1"}),
        ] { mapper.apply(Input::Frame(Incoming::from_json(f)), &w).unwrap(); }
        assert_eq!(sink.dom().root().unwrap().str_attr(attr::STATUS), None);
    }
}
