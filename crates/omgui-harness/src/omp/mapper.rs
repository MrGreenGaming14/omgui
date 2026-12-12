use super::HARNESS;
use super::rpc::{AskAnswer, AskQuestion, AssistantEvent, CompactionResult, Event, Incoming, PromptError, PromptStatus, SubagentLifecycle, SubagentProgress, SubagentStatus, TaskRunResult, UiRequest, UiResponse, task_run_results};
use super::todo::{self, CurrentTodos};
use crate::kit::TurnLedger;
use omgui_contracts_base::agent_run::RunDetails;
use omgui_contracts_base::session_activity::omp_bash_spill;
use omgui_contracts_harness::{Answer, Prompt, SessionState};
use omgui_core::schema::{TEXT, native_attr};
use omgui_core::{CallStatus, DecisionKind, DecisionStatus, Dom, DomWriter, Draft, ElementKind as K, IntoAttrs, JobStatus, MessageKind, MessageStatus, NodeId, Role, TurnStatus, Value, answer, attr};
use omgui_util::error::{Errc, Error, Result};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::mem::take;

pub const COMMANDS: &str = "available_commands_update";
pub const COMMANDS_SINCE: &str = "x-omgui-host-omp-commands-since";
pub(super) const X_API: &str = "x-omgui-host-omp-api";
const COMMAND_OUTPUT: &str = "command_output";
/// The native task tool whose structured feed carries run results; other tools'
/// outputs are never parsed as run envelopes.
const TASK_TOOL: &str = "task";
pub const RENAME: &str = "/rename";
const RENAMED: &str = "Session renamed to ";
const OTHER: &str = "Other (type your own)";
/// Why an approval still waiting when omp stops is settled, so its card explains the exit.
const STOPPED: &str = "omp stopped before this was answered";

fn commands_key(raw: &Json) -> &'static str {
    if raw.get("commands").is_some() { "commands" } else { "availableCommands" }
}

/// Read only the newest advertisement. An empty, malformed or foreign update
/// invalidates older capabilities rather than falling back to them.
pub fn latest_commands(dom: &Dom, since: NodeId) -> Option<Vec<Json>> {
    let listed = dom.iter().filter(|node| node.id >= since && node.kind == K::Ext
        && node.str_attr(attr::TYPE) == Some(COMMANDS)).max_by_key(|node| node.id)?;
    if listed.str_attr(attr::HARNESS) != Some(HARNESS) { return None; }
    let mut raw: Json = serde_json::from_str(&listed.text).ok()?;
    let key = commands_key(&raw);
    match raw.get_mut(key)?.take() {
        Json::Array(commands) => Some(commands),
        _ => None,
    }
}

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
    primary: Option<String>,
    children: u32,
    echo: bool,
    calls: HashMap<String, NodeId>,
    /// Tool name recorded per live call id, so end/update events can tell the
    /// native task tool's structured feed apart from unrelated tool results.
    tools: HashMap<String, String>,
    pending_calls: HashSet<NodeId>,
    messages: HashMap<String, NodeId>,
    jobs: HashMap<String, NodeId>,
    decisions: HashMap<String, NodeId>,
    requests: HashMap<NodeId, UiRequest>,
    blocks: HashMap<u32, String>,
    tool_blocks: HashMap<u32, String>,
    text: HashMap<String, String>,
    inputs: HashMap<String, ToolInput>,
    closed: HashSet<NodeId>,
    typed: Option<String>,
}

impl Open {
    fn insert(&mut self, w: &DomWriter, turn: Option<NodeId>, draft: Draft) -> Result<NodeId> {
        let direct = matches!(&draft, Draft::Insert { parent, .. } if Some(*parent) == turn);
        let node = w.commit(draft)?;
        if direct {
            self.children += 1;
        }
        Ok(node)
    }
}

#[derive(Debug)]
struct ToolInput {
    node: NodeId,
    // Absent while the model is still emitting wire fragments. Execution and
    // toolcall_end provide complete snapshots, not fragments to append.
    snapshot: Option<String>,
    raw: bool,
}

#[derive(Debug)]
struct SubagentJob {
    node: NodeId,
    status: JobStatus,
    /// Stable owner: the parent tool-call id when the run has one, else the subagent id.
    owner: String,
    /// Generation: the turn this run was spawned in, so restarted ids stay distinct.
    turn: Option<NodeId>,
    /// Resolved DOM call node when the parent tool call is linkable (never the opaque owner id).
    call: Option<NodeId>,
    /// Host-only transcript path when learned (never serialized into the snapshot).
    session: Option<String>,
    details: RunDetails,
    /// Last encoded RUN_DETAILS written, so identical ticks journal nothing.
    last_encoded: Option<String>,
    /// Last progress values written to the job attrs, so ticks only patch changes;
    /// `None` marks a cleared attribute (no sentinel values).
    shown: Vec<(&'static str, Option<Value>)>,
    usage: Option<NodeId>,
    usage_shown: Vec<(&'static str, Value)>,
    delegates: HashMap<String, NodeId>,
}

#[derive(Debug)]
struct PendingPrompt {
    id: String,
    prompt: Prompt,
    first_target: Option<PromptTarget>,
    later_targets: VecDeque<PromptTarget>,
}

impl PendingPrompt {
    fn observe_primary(&mut self, target: PromptTarget) {
        match self.first_target {
            None => self.first_target = Some(target),
            // An observed steer stays with its original turn.
            Some(PromptTarget::Steer { .. }) => {}
            Some(_) => self.later_targets.push_back(target),
        }
    }

    fn latest_target_mut(&mut self) -> Option<&mut PromptTarget> {
        self.later_targets.back_mut().or(self.first_target.as_mut())
    }

    fn target_for(&self, agent_invoked: bool) -> Option<PromptTarget> {
        self.first_target.into_iter().chain(self.later_targets.iter().copied())
            .find(|target| target.invokes_agent() == agent_invoked)
    }

    fn disprove_primary(&mut self) -> Option<NodeId> {
        let target = self.first_target.filter(|target| !matches!(target, PromptTarget::Steer { .. }))?;
        self.first_target = self.later_targets.pop_front();
        Some(target.delivery().turn())
    }
}

#[derive(Debug)]
struct QueuedPrompt {
    id: String,
    prompt: Prompt,
    // An ACK without agentInvoked confirms delivery, not whether this output
    // was the whole result. Only this request's named terminal can claim it.
    local_output: Option<NodeId>,
}

/// A wire event can suggest a turn but cannot confirm the prompt's delivery.
#[derive(Clone, Copy, Debug)]
enum PromptTarget {
    Start { turn: NodeId, echoed: bool },
    Steer { turn: NodeId, index: u32 },
    LocalOutput(NodeId),
}

impl PromptTarget {
    fn delivery(self) -> DeliveredPrompt {
        match self {
            Self::Start { turn, .. } | Self::LocalOutput(turn) => DeliveredPrompt::Primary(turn),
            Self::Steer { turn, .. } => DeliveredPrompt::Steer(turn),
        }
    }

    fn index(self) -> u32 {
        match self {
            Self::Steer { index, .. } => index,
            _ => 0,
        }
    }

    fn invokes_agent(self) -> bool { !matches!(self, Self::LocalOutput(_)) }
}

#[derive(Clone, Copy, Debug)]
enum DeliveredPrompt {
    Primary(NodeId),
    Steer(NodeId),
}

impl DeliveredPrompt {
    fn turn(self) -> NodeId {
        match self {
            Self::Primary(turn) | Self::Steer(turn) => turn,
        }
    }
}

#[derive(Debug)]
pub struct Mapper {
    ledger: TurnLedger<String>,
    open: Open,
    subagents: HashMap<String, Vec<SubagentJob>>,
    queued: VecDeque<QueuedPrompt>,
    pending: Option<PendingPrompt>,
    // Journaled requests outside the live primary slot: steers and already closed primaries.
    delivered: HashMap<String, DeliveredPrompt>,
    turns: Vec<NodeId>,
    pub(super) todos: CurrentTodos,
    status_items: BTreeMap<String, String>,
    current_message: Option<String>,
    commands: Option<Json>,
    pub(super) native_output_scope: String,
    titled: bool,
    rename: Rename,
    retrying: Option<NodeId>,
    compaction: Option<NodeId>,
}

impl Mapper {
    pub fn new(session: NodeId) -> Self {
        let ledger = TurnLedger::new(session);
        Self { ledger, open: Open::default(), subagents: HashMap::new(), queued: VecDeque::new(), pending: None, delivered: HashMap::new(), turns: Vec::new(), todos: CurrentTodos::default(), status_items: BTreeMap::new(), current_message: None, commands: None, native_output_scope: String::new(), titled: false, rename: Rename::Idle, retrying: None, compaction: None }
    }

    pub fn apply(&mut self, input: Input, w: &DomWriter) -> Result<Vec<Reply>> {
        let reply = match input {
            Input::Sent { id, prompt } => {
                self.pending = Some(PendingPrompt { id, prompt, first_target: None, later_targets: VecDeque::new() });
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

    pub(super) fn settle(&mut self, w: &DomWriter) -> Result<()> {
        self.pending = None;
        self.queued.clear();
        // The turn end below cancels these without a reason; a card must still say why it can no
        // longer be answered. Answered and interrupted requests are no longer open here.
        for decision in self.open.requests.keys().copied().collect::<Vec<_>>() {
            w.set(decision, attr::REASON, STOPPED)?;
        }
        let turn = self.finish(w, TurnStatus::Cancelled);
        self.delivered.clear();
        turn.and(self.cancel_subagents(w))
    }

    fn cancel_subagents(&mut self, w: &DomWriter) -> Result<()> {
        for job in self.subagents.values_mut().flat_map(|v| v.iter_mut()).filter(|job| job.status == JobStatus::Running) {
            job.status = JobStatus::Cancelled;
            set_job_attr(w, job, attr::STATUS, Some(JobStatus::Cancelled.into()))?;
            set_job_attr(w, job, attr::ENDED, Some(w.now().into()))?;
            merge_details(job, RunDetails::default(), true, |_| {});
            persist_details(w, job)?;
            sync_current_tool(w, job)?;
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

    pub(super) fn turn(&self) -> Option<NodeId> {
        self.ledger.turn().map(|t| t.node)
    }

    pub fn state(&self) -> SessionState {
        match self.ledger.state() {
            SessionState::Idle if self.pending.is_some() || !self.queued.is_empty() => SessionState::Running,
            state => state,
        }
    }

    pub fn withdraw(&mut self, w: &DomWriter, id: &str) -> Result<()> {
        if let Some(PromptTarget::LocalOutput(turn)) = self.take_pending(id).and_then(|mut pending| pending.latest_target_mut().copied())
            && self.turn() == Some(turn)
        {
            // Keep real command output, but don't leave its synthetic turn running.
            self.finish(w, TurnStatus::Done)?;
        }
        Ok(())
    }

    fn take_pending(&mut self, id: &str) -> Option<PendingPrompt> {
        self.pending.take_if(|pending| pending.id == id)
    }

    fn pop_queued_prompt(&mut self) -> Option<QueuedPrompt> {
        let index = self.queued.iter().position(|queued| queued.local_output.is_none())?;
        self.queued.remove(index)
    }

    fn expects_command_output(&self) -> bool {
        let mut queued = self.queued.iter().filter(|queued| queued.local_output.is_none());
        match (queued.next(), self.pending.as_ref()) {
            (None, Some(pending)) => pending.prompt.text.starts_with('/'),
            (Some(prompt), None) => prompt.prompt.text.starts_with('/') && queued.next().is_none(),
            _ => false,
        }
    }

    pub fn reset_after_rewind(&mut self) {
        self.open = Open::default();
        self.subagents.clear();
        self.pending = None;
        self.queued.clear();
        self.delivered.clear();
        self.ledger = TurnLedger::new(self.session());
        self.turns.clear();
        self.current_message = None;
    }

    fn close(&mut self, w: &DomWriter, node: NodeId, status: impl Into<Value>) -> Result<()> {
        self.open.closed.insert(node);
        w.set(node, attr::STATUS, status)
    }

    fn open_turn(&mut self, w: &DomWriter, local_output: bool) -> Result<NodeId> {
        self.finish(w, TurnStatus::Done)?;
        let turn = self.ledger.begin_with(w, None)?;
        if let Some(QueuedPrompt { id, prompt, .. }) = self.pop_queued_prompt() {
            self.journal_prompt(w, turn, &prompt, None)?;
            self.open.echo = true;
            self.open.primary = Some(id);
        } else if let Some(pending) = &mut self.pending {
            pending.observe_primary(if local_output {
                PromptTarget::LocalOutput(turn)
            } else {
                PromptTarget::Start { turn, echoed: false }
            });
        }
        w.set(turn, attr::STARTED, w.now())?;
        self.turns.push(turn);
        Ok(turn)
    }

    fn ensure_turn(&mut self, w: &DomWriter) -> Result<NodeId> {
        if let Some(turn) = self.turn() {
            if let Some(pending) = &mut self.pending
                && let Some(target @ PromptTarget::LocalOutput(_)) = pending.latest_target_mut()
                && matches!(*target, PromptTarget::LocalOutput(node) if node == turn)
            {
                *target = PromptTarget::Start { turn, echoed: false };
            }
            Ok(turn)
        } else {
            self.open_turn(w, false)
        }
    }

    fn event(&mut self, w: &DomWriter, event: &Event) -> Result<()> {
        let command_output = matches!(event, Event::Unknown(raw) if raw["type"] == COMMAND_OUTPUT);
        if self.rename == Rename::Sent && command_output && matches!(event, Event::Unknown(raw) if raw["text"].as_str().is_some_and(|t| t.starts_with(RENAMED))) {
            self.rename = Rename::Done;
            return Ok(());
        }
        // Tool end/update operate on a call/job that already owns its turn; only start
        // (and ordinary message events) may need to open one. Late structured results
        // must never synthesize a blank turn.
        let needs_turn = matches!(event, Event::MessageStart { .. } | Event::MessageUpdate { .. } | Event::MessageEnd { .. } | Event::ToolExecutionStart { .. });
        // Unidentified command output must not consume a previously queued steer.
        if needs_turn {
            self.ensure_turn(w)?;
        } else if command_output && self.turn().is_none() && self.expects_command_output() {
            self.open_turn(w, true)?;
        }
        let session = self.session();
        match event {
            Event::AgentStart | Event::TurnStart => self.ensure_turn(w).map(drop),
            Event::SessionSettled => {
                tracing::info!("omp session settled");
                // Settling the transcript is not a request terminal; the primary's ID
                // and any unconfirmed prompt target remain available for later frames.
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
            Event::ToolStreamUpdate { tool_call_id, update } => self.tool_stream_update(w, tool_call_id, update.as_ref()),
            Event::ToolExecutionEnd { tool_call_id, result, is_error } => self.tool_end(w, tool_call_id, result.as_ref(), *is_error),
            // Reminders contain only incomplete tasks; auto-clear is HUD visibility.
            Event::TodoReminder | Event::TodoAutoClear => Ok(()),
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
        } else if let Some(turn) = self.turn() {
            if let Some(QueuedPrompt { id, prompt, .. }) = self.pop_queued_prompt() {
                self.journal_prompt(w, turn, &prompt, None)?;
                self.delivered.insert(id, DeliveredPrompt::Steer(turn));
            } else if let Some(pending) = &mut self.pending {
                match pending.latest_target_mut() {
                    Some(PromptTarget::Start { turn: started, echoed }) if *started == turn => *echoed = true,
                    None => pending.first_target = Some(PromptTarget::Steer { turn, index: self.open.children }),
                    _ => {}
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
                self.insert(w, target, K::Usage, attrs, "")?;
            }
        }
        Ok(())
    }

    fn tool_start(&mut self, w: &DomWriter, id: &str, tool: &str, args: Option<&Json>, intent: Option<&str>) -> Result<()> {
        let turn = self.ensure_turn(w)?;
        let started = w.now();
        let existing = self.open.calls.get(id).copied();
        let call = if let Some(call) = existing {
            if !self.open.pending_calls.remove(&call) { return Ok(()) }
            if self.open.tools[id] != tool {
                w.set(call, attr::TOOL, tool)?;
                self.open.tools.insert(id.to_owned(), tool.to_owned());
            }
            if let Some(intent) = intent { w.set(call, attr::TITLE, intent)?; }
            w.set(call, attr::STARTED, started)?;
            call
        } else {
            let mut attrs = vec![(attr::TOOL, tool.into()), (attr::CALL_ID, id.into()), (attr::STATUS, CallStatus::Running.into()), (attr::STARTED, started.into())];
            attrs.extend(intent.map(|i| (attr::TITLE, Value::from(i))));
            let call = self.insert(w, turn, K::Call, attrs, "")?;
            self.open.calls.insert(id.to_owned(), call);
            self.open.tools.insert(id.to_owned(), tool.to_owned());
            call
        };
        // A run may first be seen via lifecycle/progress before its parent call starts;
        // bind it to the resolved call node now, unless its generation contradicts the
        // call's turn (a rerun of an older id must keep its own link).
        for jobs in self.subagents.values_mut() {
            for job in jobs.iter_mut().filter(|job| job.owner == id && job.call.is_none() && job.turn.is_none_or(|t| t == turn)) {
                job.call = Some(call);
                w.set(job.node, attr::CALL, call)?;
            }
        }
        if shell_tool(tool) {
            let mut attrs = vec![(attr::KIND, Value::from("shell")), (attr::STATUS, JobStatus::Running.into()), (attr::ID, id.into()), (attr::CALL, call.into()), (attr::STARTED, started.into())];
            let command = args.and_then(|v| v.get("command").or_else(|| v.get("cmd"))).and_then(Json::as_str);
            attrs.extend(command.map(|c| (attr::COMMAND, Value::from(c))));
            let node = self.insert(w, turn, K::Job, attrs, "")?;
            self.open.jobs.insert(id.to_owned(), node);
        }
        if let Some(args) = args { self.tool_input(w, id, call, args)?; }
        if existing.is_some() { w.set(call, attr::STATUS, CallStatus::Running)?; }
        Ok(())
    }

    fn tool_input(&mut self, w: &DomWriter, id: &str, call: NodeId, args: &Json) -> Result<()> {
        let text = args.to_string();
        if let Some(input) = self.open.inputs.get_mut(id) {
            if input.raw {
                w.set(input.node, attr::FORMAT, "json")?;
                input.raw = false;
            }
            if input.snapshot.as_ref() != Some(&text) {
                w.set_text(input.node, text.as_str())?;
                input.snapshot = Some(text);
            }
        } else {
            let node = w.insert(call, K::Input, [(attr::FORMAT, "json")], text.as_str())?;
            self.open.inputs.insert(id.to_owned(), ToolInput { node, snapshot: Some(text), raw: false });
        }
        Ok(())
    }

    fn tool_update(&mut self, w: &DomWriter, id: &str, args: Option<&Json>, partial: Option<&Json>) -> Result<()> {
        if let Some(call) = self.open.calls.get(id).copied().filter(|call| !self.open.closed.contains(call)) {
            if let Some(args) = args { self.tool_input(w, id, call, args)?; }
            if let Some(result) = partial {
                if let Some(job) = self.open.jobs.get(id) {
                    if let Some(text) = partial_tool_text(result) { w.set_text(*job, text)?; }
                } else if let Some(tool) = self.open.tools.get(id).filter(|tool| file_preview_tool(tool)) {
                    if let Some(text) = edit_diff(tool, result).map(str::to_owned).or_else(|| partial_tool_text(result)) {
                        w.set_text(call, text)?;
                    }
                }
            }
        }
        // Only the native task tool streams structured run feeds; unrelated tools (shell,
        // file edits, …) must not be parsed as run results, and a ghost call id has no
        // registered tool name at all. Consume only finalized runs so live progress and
        // transcript text are left alone.
        if self.open.tools.get(id).map(String::as_str) == Some(TASK_TOOL) {
            if let Some(partial) = partial {
                for run in task_run_results(partial).into_iter().filter(|run| run.update.status.is_some_and(|s| s != JobStatus::Running) || run.update.details.result.is_some()) {
                    self.apply_run_result(w, &run, Some(id))?;
                }
            }
        }
        Ok(())
    }

    fn tool_stream_update(&self, w: &DomWriter, id: &str, update: Option<&Json>) -> Result<()> {
        let Some(call) = self.open.calls.get(id).copied().filter(|call| !self.open.closed.contains(call)) else { return Ok(()) };
        if self.open.tools[id] != "edit" { return Ok(()) }
        let Some(files) = update.and_then(|update| update["files"].as_array()) else { return Ok(()) };
        let mut text = String::new();
        for file in files {
            if let Some(part) = ["diff", "error", "notice"].into_iter().find_map(|key| file[key].as_str().filter(|part| !part.is_empty())) {
                if !text.is_empty() { text.push('\n'); }
                text.push_str(part);
            }
        }
        w.set_text(call, text)
    }

    fn tool_end(&mut self, w: &DomWriter, id: &str, result: Option<&Json>, is_error: bool) -> Result<()> {
        let ended = w.now();
        for node in [self.open.calls.get(id), self.open.jobs.get(id)].into_iter().flatten().filter(|node| !self.open.closed.contains(*node)) {
            w.set(*node, attr::ENDED, ended)?;
        }
        if let Some(call) = self.open.calls.get(id).copied().filter(|call| !self.open.closed.contains(call)) {
            let mut attrs = vec![(attr::IS_ERROR, Value::from(is_error))];
            if let Some(diff) = result.and_then(|result| edit_diff(&self.open.tools[id], result)).filter(|_| !is_error) {
                attrs.push((native_attr::OMP_EDIT_DIFF, diff.into()));
            }
            if let Some(result) = result {
                if self.open.tools[id] == "bash" && let Some(spill) = omp_bash_spill(result) {
                    let marker = if spill.is_empty() || self.native_output_scope.is_empty() {
                        String::new()
                    } else {
                        format!("{}:{spill}", self.native_output_scope)
                    };
                    attrs.push((native_attr::OMP_FULL_OUTPUT, marker.into()));
                }
                w.insert(call, K::Result, attrs, tool_text(result))?;
            }
            self.open.pending_calls.remove(&call);
            self.close(w, call, if is_error { CallStatus::Error } else { CallStatus::Done })?;
        }
        if let Some(job) = self.open.jobs.get(id).copied().filter(|job| !self.open.closed.contains(job)) {
            self.close(w, job, if is_error { JobStatus::Error } else { JobStatus::Done })?;
        }
        // Structured results belong to the native task tool only; anything else is an
        // unrelated tool payload and must not enrich runs.
        if self.open.tools.get(id).map(String::as_str) == Some(TASK_TOOL) {
            if let Some(result) = result {
                for run in task_run_results(result) {
                    self.apply_run_result(w, &run, Some(id))?;
                }
            }
        }
        if self.open.tools.get(id).map(String::as_str) == Some("todo")
            && let Some(todos) = result.and_then(|result| todo::tool_snapshot(result, is_error))
        {
            let root = self.session();
            self.todos.replace(w, root, todos)?;
        }
        Ok(())
    }

    fn unknown(&mut self, w: &DomWriter, raw: &Json) -> Result<()> {
        if raw["type"] == COMMANDS {
            let commands = raw.get(commands_key(raw)).unwrap_or(&Json::Null);
            if self.commands.as_ref() != Some(commands) {
                let mut raw = raw.clone();
                raw.sort_all_objects();
                w.ext(self.session(), HARNESS, COMMANDS, raw)?;
                self.commands = Some(commands.clone());
            }
        } else if raw["type"] == COMMAND_OUTPUT {
            let text = raw["text"].as_str().unwrap_or_default();
            match self.turn().or_else(|| self.turns.last().copied()) {
                Some(turn) => {
                    self.insert(w, turn, K::Message, [(attr::ROLE, "assistant"), (attr::KIND, MessageKind::Text.as_str()), (attr::STATUS, MessageStatus::Done.as_str())], text)?;
                }
                None => self.ext(w, COMMAND_OUTPUT, raw)?,
            }
        } else if raw["type"] == "subagent_event" {
            self.worker_delegate(w, &raw["payload"])?;
        } else {
            tracing::debug!(kind = %raw["type"], "omp event without an element, ignored");
        }
        Ok(())
    }

    fn worker_delegate(&mut self, w: &DomWriter, payload: &Json) -> Result<()> {
        let event = &payload["event"];
        let Some(call_id) = event["toolCallId"].as_str() else { return Ok(()) };
        let active = self.turn();
        let Some(runs) = payload["id"].as_str().and_then(|id| self.subagents.get_mut(id)) else { return Ok(()) };
        let mut running = runs.iter_mut().filter(|job| job.status == JobStatus::Running);
        let Some(job) = running.next().filter(|_| running.next().is_none()) else { return Ok(()) };
        match event["type"].as_str() {
            Some("tool_execution_start") if !job.delegates.contains_key(call_id) => {
                let Some(tool) = event["toolName"].as_str().filter(|name| name.starts_with("mcp__")
                    && omgui_contracts_base::tools::interop_tool(name) == Some("delegate")) else { return Ok(()) };
                let (Some(turn), Some(args)) = (job.turn.or_else(|| self.turns.last().copied()), event.get("args")) else { return Ok(()) };
                // Project the real worker call; the spawning task or eval may have already ended.
                let call = self.open.insert(w, active, Draft::insert(turn, K::Call, [(attr::TOOL, Value::from(tool)), (attr::CALL_ID, call_id.into()),
                    (attr::STATUS, CallStatus::Running.into()), (native_attr::OMP_WORKER, job.node.into()), (attr::STARTED, w.now().into())], ""))?;
                w.insert(call, K::Input, [(attr::FORMAT, "json")], json_text(args))?;
                job.delegates.insert(call_id.to_owned(), call);
            }
            Some("tool_execution_end") => if let Some(call) = job.delegates.remove(call_id) {
                let failed = event["isError"].as_bool().unwrap_or_default();
                w.close(call, if failed { CallStatus::Error } else { CallStatus::Done })?;
            },
            _ => {}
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
                let node = self.insert(w, turn, K::Message, attrs, "")?;
                self.open.messages.insert(key, node);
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
                let block = block.as_ref().or_else(|| partial.as_ref().and_then(|p| p["content"].get(*content_index as usize)));
                let Some((id, tool)) = block.and_then(|b| Some((b["id"].as_str()?, b["name"].as_str()?))) else { return Ok(()) };
                if !(shell_tool(tool) || file_preview_tool(tool)) || self.open.calls.contains_key(id) { return Ok(()) }
                let turn = self.ensure_turn(w)?;
                let mut attrs = vec![(attr::TOOL, tool.into()), (attr::CALL_ID, id.into()), (attr::STATUS, CallStatus::Pending.into())];
                attrs.extend(block.and_then(|b| b["intent"].as_str()).map(|intent| (attr::TITLE, Value::from(intent))));
                let call = self.insert(w, turn, K::Call, attrs, "")?;
                // The wire delta is literal for custom-format tools, JSON text otherwise.
                let raw = block.is_some_and(|b| b["customWireName"].is_string());
                let node = w.insert(call, K::Input, [(attr::FORMAT, if raw { "text" } else { "json" })], "")?;
                self.open.calls.insert(id.to_owned(), call);
                self.open.tools.insert(id.to_owned(), tool.to_owned());
                self.open.pending_calls.insert(call);
                self.open.inputs.insert(id.to_owned(), ToolInput { node, snapshot: None, raw });
                self.open.tool_blocks.insert(*content_index, id.to_owned());
            }
            AssistantEvent::ToolcallDelta { content_index, delta } => {
                if !delta.is_empty()
                    && let Some(input) = self.open.tool_blocks.get(content_index).and_then(|id| self.open.inputs.get(id))
                    && input.snapshot.is_none()
                {
                    w.append(input.node, delta.as_str())?;
                }
            }
            AssistantEvent::ToolcallEnd { content_index, tool_call } => {
                self.open.tool_blocks.remove(content_index);
                if let Some(id) = tool_call["id"].as_str()
                    && let Some(call) = self.open.calls.get(id).copied()
                    && self.open.pending_calls.contains(&call)
                    && let Some(args) = tool_call.get("arguments")
                {
                    self.tool_input(w, id, call, args)?;
                }
            }
            AssistantEvent::Done | AssistantEvent::Error => {
                let status = if matches!(event, AssistantEvent::Error) { MessageStatus::Error } else { MessageStatus::Done };
                self.open.blocks.clear();
                self.open.tool_blocks.clear();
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
        let owner = l.parent_tool_call_id.clone().unwrap_or_else(|| l.id.clone());
        enum Action { Ignore, Close(usize), Create }
        let action = {
            let jobs = self.subagents.get(&l.id);
            match jobs {
                None => Action::Create,
                Some(jobs) if status == JobStatus::Running => {
                    // An explicit start after settlement opens a new card; a start that
                    // matches a live run of the same owner is a duplicate of that run.
                    if jobs.iter().any(|j| j.status == JobStatus::Running && j.owner == owner) { Action::Ignore } else { Action::Create }
                }
                Some(jobs) => {
                    // Terminal lifecycle: close only an unambiguous current run. The report's
                    // call/owner/transcript/batch evidence must point at it; a foreign parent
                    // call, a report whose transcript matches no running run, or several tied
                    // candidates are ignored (prefer safety over guessing).
                    if let Some(c) = l.parent_tool_call_id.as_deref() {
                        if self.open.calls.get(c).is_none() && !jobs.iter().any(|j| j.owner == c) {
                            return Ok(());
                        }
                    }
                    let call = l.parent_tool_call_id.as_deref().and_then(|c| self.open.calls.get(c).copied());
                    let call_id = l.parent_tool_call_id.as_deref();
                    let transcript = l.session_file.as_deref().filter(|s| !s.trim().is_empty());
                    let transcript_matches = transcript.is_none_or(|file| jobs.iter().any(|j| j.status == JobStatus::Running && j.session.as_deref() == Some(file)));
                    let call_matches = call.is_none_or(|c| jobs.iter().any(|j| j.status == JobStatus::Running && (j.call == Some(c) || call_id == Some(j.owner.as_str()))));
                    if !transcript_matches || !call_matches { return Ok(()); }
                    let mut best: Vec<usize> = Vec::new();
                    let mut best_score = 0i32;
                    for (i, j) in jobs.iter().enumerate() {
                        if j.status != JobStatus::Running { continue; }
                        let mut score = 0i32;
                        if let Some(c) = call { if j.call == Some(c) { score += 2; } }
                        if let Some(c) = call_id { if j.owner == c { score += 2; } }
                        if let Some(file) = transcript { if j.session.as_deref() == Some(file) { score += 1; } }
                        if let Some(k) = l.index { if j.details.index == Some(k) { score += 1; } }
                        match score.cmp(&best_score) {
                            std::cmp::Ordering::Greater => { best.clear(); best.push(i); best_score = score; }
                            std::cmp::Ordering::Equal => best.push(i),
                            std::cmp::Ordering::Less => {}
                        }
                    }
                    let has_evidence = call_id.is_some() || transcript.is_some() || l.index.is_some();
                    if best.len() == 1 && (best_score > 0 || !has_evidence) { Action::Close(best[0]) } else { Action::Ignore }
                }
            }
        };
        match action {
            Action::Ignore => Ok(()),
            Action::Close(i) => {
                let job = &mut self.subagents.get_mut(&l.id).expect("selected job")[i];
                job.status = status;
                set_job_attr(w, job, attr::STATUS, Some(status.into()))?;
                set_job_attr(w, job, attr::ENDED, Some(w.now().into()))?;
                merge_details(job, l.snapshot().details, true, |_| {});
                persist_details(w, job)?;
                sync_current_tool(w, job)
            }
            Action::Create => {
                // A start can be the first frame of a turn on older omp versions.
                if status == JobStatus::Running { self.ensure_turn(w)?; }
                let mut details = l.snapshot().details;
                details.pending = None;
                self.create_subagent_job(w, &l.id, &l.agent, status, owner, l.parent_tool_call_id.as_deref(), l.session_file.as_deref(), details)
            }
        }
    }

    fn subagent_progress(&mut self, w: &DomWriter, update: &SubagentProgress) -> Result<()> {
        let Some(id) = update.id() else { return Ok(()) };
        let owner = update.parent_tool_call_id.clone().unwrap_or_else(|| id.to_owned());
        let live = update.progress["status"].as_str().is_none_or(|s| matches!(s, "pending" | "running"));
        let mut idx = self.select_job(id, update.parent_tool_call_id.as_deref(), update.index, update.session_file.as_deref(), true, live);
        if idx.is_none() && !self.subagents.contains_key(id) && let Some(agent) = update.agent.as_deref() {
            // A run first seen via progress (e.g. workpool) opens from envelope identity.
            // Never open a second row for an id that is already known, even when the
            // report's owner does not match any existing run.
            let snap = update.snapshot();
            let status = snap.status.unwrap_or(JobStatus::Running);
            let mut details = snap.details;
            details.pending = None;
            self.create_subagent_job(w, id, agent, status, owner, update.parent_tool_call_id.as_deref(), update.session_file.as_deref(), details)?;
            idx = self.select_job(id, update.parent_tool_call_id.as_deref(), update.index, update.session_file.as_deref(), true, live);
        }
        let Some(idx) = idx else { return Ok(()) };
        let call = update.parent_tool_call_id.as_deref().and_then(|c| self.open.calls.get(c).copied());
        let session = update.session_file.as_deref().filter(|s| !s.trim().is_empty());
        let job = &mut self.subagents.get_mut(id).expect("selected job")[idx];
        // A conflicting batch index means this report belongs to a different instance of
        // the id; never let it rewrite an established position.
        if let (Some(reported), Some(stored)) = (update.index, job.details.index) {
            if reported != stored { return Ok(()); }
        }
        // Persist links learned later: the resolved DOM call node and the host-only
        // transcript path, so future reports match on them.
        if let Some(call) = call {
            if job.call != Some(call) {
                job.call = Some(call);
                w.set(job.node, attr::CALL, call)?;
            }
        }
        if let Some(file) = session {
            if job.session.as_deref() != Some(file) {
                job.session = Some(file.to_owned());
                w.set(job.node, native_attr::OMP_SESSION_FILE, file)?;
            }
        }
        let snap = update.snapshot();
        if job.status != JobStatus::Running {
            // Late terminal progress may carry final totals, but only when it matches the
            // settled status; it never revives the card or re-introduces live fields.
            match snap.status {
                Some(status) if status == job.status => {}
                _ => return Ok(()),
            }
        } else if let Some(status) = snap.status {
            if status != job.status {
                job.status = status;
                set_job_attr(w, job, attr::STATUS, Some(status.into()))?;
                if status != JobStatus::Running {
                    set_job_attr(w, job, attr::ENDED, Some(w.now().into()))?;
                }
            }
        }
        let mut details = snap.details;
        // Explicit JSON arrays replace recent activity even when emptied; omitted arrays keep
        // the last known history (empty vectors in the normalizer are not "reported").
        let explicit_output = update.progress.get("recentOutput").and_then(Json::as_array).map(|_| take(&mut details.recent_output));
        let explicit_tools = update.progress.get("recentTools").and_then(Json::as_array).map(|_| take(&mut details.recent_tools));
        let changed = merge_details(job, details, true, |merged| {
            if let Some(output) = explicit_output { merged.recent_output = output; }
            if let Some(tools) = explicit_tools { merged.recent_tools = tools; }
        });
        if let Some(model) = &snap.model {
            set_job_attr(w, job, attr::MODEL, Some(model.clone().into()))?;
        }
        if let Some(tokens) = snap.context_tokens {
            set_job_attr(w, job, attr::CONTEXT_TOKENS, Some(tokens.into()))?;
        }
        if let Some(window) = snap.context_window {
            set_job_attr(w, job, attr::CONTEXT_WINDOW, Some(window.into()))?;
        }
        sync_current_tool(w, job)?;
        let mut usage = snap.usage;
        if let Some(duration) = snap.duration_ms {
            usage.push((attr::DURATION_MS, duration.into()));
        }
        let usage_changed = patch_usage(w, job, usage, job.status != JobStatus::Running)?;
        if changed || usage_changed { persist_details(w, job)?; }
        Ok(())
    }

    /// Create the DOM card for a run. The job sits in the open turn when there is one, else
    /// directly under the session, so late events never synthesize an unrelated empty turn.
    fn create_subagent_job(&mut self, w: &DomWriter, id: &str, agent: &str, status: JobStatus, owner: String, call_id: Option<&str>, session_file: Option<&str>, details: RunDetails) -> Result<()> {
        let mut attrs = vec![(attr::KIND, Value::from("subagent")), (attr::STATUS, status.into()), (attr::ID, id.into()), (attr::AGENT, agent.into()), (attr::STARTED, w.now().into())];
        attrs.extend((status != JobStatus::Running).then(|| (attr::ENDED, w.now().into())));
        attrs.extend(details.description.as_deref().filter(|t| !t.trim().is_empty()).map(|t| (attr::TITLE, t.into())));
        let session = session_file.filter(|s| !s.trim().is_empty()).map(str::to_owned);
        attrs.extend(session.as_deref().map(|s| (native_attr::OMP_SESSION_FILE, s.into())));
        let call = call_id.and_then(|c| self.open.calls.get(c).copied());
        attrs.extend(call.map(|c| (attr::CALL, c.into())));
        let parent = self.turn().unwrap_or_else(|| self.session());
        let node = self.insert(w, parent, K::Job, attrs, details.description.as_deref().unwrap_or(""))?;
        let encoded = details.encode();
        w.set(node, attr::RUN_DETAILS, encoded.as_str())?;
        let turn = self.turn();
        self.subagents.entry(id.to_owned()).or_default().push(SubagentJob { node, status, owner, turn, call, session, details, last_encoded: Some(encoded), shown: Vec::new(), usage: None, usage_shown: Vec::new(), delegates: HashMap::new() });
        Ok(())
    }

    /// Match a report to its run. Candidates score on the borrowed owner evidence: the
    /// resolved DOM call, the stable owner (call id), the host-only transcript path, and
    /// the batch position. Exact disambiguators outrank unknown evidence; a report whose
    /// parent call never started here and matches no owner is foreign and is dropped.
    /// Settled runs match only when unique, so reused ids never claim another run's update.
    fn select_job(&self, id: &str, call_id: Option<&str>, index: Option<i64>, session_file: Option<&str>, allow_terminal: bool, live: bool) -> Option<usize> {
        let jobs = self.subagents.get(id)?;
        if let Some(c) = call_id {
            if self.open.calls.get(c).is_none() && !jobs.iter().any(|j| j.owner == c) {
                return None;
            }
        }
        let call = call_id.and_then(|c| self.open.calls.get(c).copied());
        let transcript = session_file.filter(|s| !s.trim().is_empty());
        let evidence = call.is_some() || call_id.is_some() || transcript.is_some() || index.is_some();
        let scored: Vec<(usize, i32)> = jobs.iter().enumerate().map(|(i, j)| {
            let mut score = 0i32;
            if let Some(c) = call { if j.call == Some(c) { score += 2; } }
            if let Some(c) = call_id { if j.owner == c { score += 2; } }
            if let Some(file) = transcript { if j.session.as_deref() == Some(file) { score += 1; } }
            if let Some(k) = index { if j.details.index == Some(k) { score += 1; } }
            (i, score)
        }).collect();
        let best = scored.iter().map(|(_, score)| *score).max().unwrap_or(0);
        let candidates: Vec<usize> = scored.iter().filter(|(_, score)| *score == best).map(|(i, _)| *i).collect();
        self.pick(jobs, &candidates, allow_terminal, evidence, live)
    }

    fn pick(&self, jobs: &[SubagentJob], candidates: &[usize], allow_terminal: bool, evidence: bool, live: bool) -> Option<usize> {
        let running: Vec<usize> = candidates.iter().copied().filter(|&i| jobs[i].status == JobStatus::Running).collect();
        if !running.is_empty() {
            if running.len() == 1 { return Some(running[0]); }
            let in_turn: Vec<usize> = self.turn().map(|turn| running.iter().copied().filter(|&i| jobs[i].turn == Some(turn)).collect()).unwrap_or_default();
            if in_turn.len() == 1 { return Some(in_turn[0]); }
            // Indistinguishable resumed ids (e.g. workpool reuse): prefer the most recent
            // active run, but only on positive live progress with actual owner evidence;
            // ambiguous closed reports are dropped instead of guessing.
            let pool = if in_turn.len() > 1 { &in_turn } else { &running };
            if live && evidence { return most_recent(jobs, pool); }
            return None;
        }
        (allow_terminal && candidates.len() == 1).then(|| candidates[0])
    }

    /// Apply a structured task result (real eval/workpool feed) to its run. Matched results may
    /// enrich a settled card without changing its terminal lifecycle; a live run is closed only
    /// when the update itself reports a terminal status.
    fn apply_run_result(&mut self, w: &DomWriter, run: &TaskRunResult, call_id: Option<&str>) -> Result<()> {
        let update = &run.update;
        let terminal = update.status.is_some_and(|s| s != JobStatus::Running);
        let Some(idx) = self.select_job(&run.id, call_id, run.index, None, true, !terminal) else { return Ok(()) };
        let call = call_id.and_then(|c| self.open.calls.get(c).copied());
        let job = &mut self.subagents.get_mut(&run.id).expect("selected job")[idx];
        // A conflicting batch index means this result targets a different instance of the id.
        if let (Some(reported), Some(stored)) = (run.index, job.details.index) {
            if reported != stored { return Ok(()); }
        }
        if let Some(call) = call {
            if job.call != Some(call) {
                job.call = Some(call);
                w.set(job.node, attr::CALL, call)?;
            }
        }
        if terminal && job.status == JobStatus::Running {
            job.status = update.status.expect("terminal status");
            set_job_attr(w, job, attr::STATUS, Some(job.status.into()))?;
            set_job_attr(w, job, attr::ENDED, Some(w.now().into()))?;
        }
        if let Some(model) = &update.model {
            set_job_attr(w, job, attr::MODEL, Some(model.clone().into()))?;
        }
        if let Some(tokens) = update.context_tokens {
            set_job_attr(w, job, attr::CONTEXT_TOKENS, Some(tokens.into()))?;
        }
        if let Some(window) = update.context_window {
            set_job_attr(w, job, attr::CONTEXT_WINDOW, Some(window.into()))?;
        }
        if let Some(code) = update.exit_code {
            set_job_attr(w, job, attr::EXIT_CODE, Some(code.into()))?;
        }
        // Metadata-only results must leave live activity intact on a running job.
        let settled = job.status != JobStatus::Running;
        let changed = merge_details(job, update.details.clone(), settled, |_| {});
        sync_current_tool(w, job)?;
        let mut usage = update.usage.clone();
        if let Some(duration) = update.duration_ms {
            usage.push((attr::DURATION_MS, duration.into()));
        }
        let usage_changed = patch_usage(w, job, usage, true)?;
        if changed || usage_changed { persist_details(w, job)?; }
        Ok(())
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
                UiRequest::SetEditorText { text, .. } => self.insert(w, self.turn().unwrap_or(self.session()), K::Ext, [(attr::HARNESS, HARNESS), (attr::TYPE, "set_editor_text")], text.as_str()).map(drop),
                UiRequest::OpenUrl { url, launch_url, instructions, .. } => self.ext(w, "open_url", &json!({"url":url,"launchUrl":launch_url,"instructions":instructions})),
                _ => Ok(()),
            };
        }
        let turn = self.ensure_turn(w)?;
        let mut default_values: Vec<String> = Vec::new();
        let mut fields_schema: Option<String> = None;
        let mut session_scope: Option<String> = None;
        let (kind, title, body, options, multi, timeout) = match request {
            UiRequest::Select { title, options, option_details, initial_index, selection_marker, checked_indices, markable_count, timeout, .. } => match Approval::of(options) {
                Some(approval) => {
                    session_scope = approval.scope.as_ref().map(SessionScope::journal);
                    (DecisionKind::Approval, title.lines().next().unwrap_or_default().to_owned(), title.clone(), approval.answers(), false, *timeout)
                }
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
        // RPC omits the call id from its approval Select. Only the generated header and a
        // unique, still-running call in this turn can identify the tool.
        let call = if kind == DecisionKind::Approval && matches!(request, UiRequest::Select { .. }) {
            self.approval_call(&title)
        } else { None };
        let mut attrs = vec![(attr::KIND, kind.into()), (attr::STATUS, DecisionStatus::Waiting.into()), (attr::REQUEST_ID, request.id().into()), (attr::TITLE, title.into()), (attr::OPTIONS, options.into()), (attr::MULTI, multi.into())];
        attrs.extend(call.map(|call| (attr::CALL, call.into())));
        attrs.extend(session_scope.map(|scope| (attr::SESSION_SCOPE, Value::from(scope))));
        attrs.extend(timeout.map(|t| (attr::TIMEOUT_MS, Value::Int(t as i64))));
        if !default_values.is_empty() {
            attrs.push((attr::DEFAULT, default_values.into()));
        }
        if let Some(schema) = fields_schema {
            attrs.push((attr::FIELDS, schema.into()));
        }
        let node = self.insert(w, turn, K::Decision, attrs, body)?;
        self.open.decisions.insert(request.id().to_owned(), node);
        self.open.requests.insert(node, request.clone());
        self.ledger.wait(node);
        w.set(turn, attr::STATUS, TurnStatus::Waiting)
    }

    fn approval_call(&self, title: &str) -> Option<NodeId> {
        let tool = title.strip_prefix("Allow tool: ")?;
        let mut matching = self.open.calls.iter().filter_map(|(id, call)| {
            (!self.open.closed.contains(call) && !self.open.pending_calls.contains(call)
                && self.open.tools.get(id).is_some_and(|name| name == tool)).then_some(*call)
        });
        let call = matching.next()?;
        matching.next().is_none().then_some(call)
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

    pub fn acknowledge_prompt(&mut self, w: &DomWriter, id: &str, agent_invoked: Option<bool>) -> Result<()> {
        if agent_invoked == Some(false) {
            return self.prompt_result(w, Some(id), false, PromptStatus::Completed, None);
        }
        let Some(pending) = self.take_pending(id) else { return Ok(()) };
        let target = if agent_invoked == Some(true) { pending.target_for(true) } else { pending.first_target };
        let PendingPrompt { id, prompt, .. } = pending;
        if let Some(target @ (PromptTarget::Start { .. } | PromptTarget::Steer { .. })) = target {
            let delivery = target.delivery();
            let turn = delivery.turn();
            self.journal_prompt(w, turn, &prompt, Some(target.index()))?;
            if let PromptTarget::Start { echoed, .. } = target && self.turn() == Some(turn) {
                self.open.primary = Some(id);
                self.open.echo = !echoed;
            } else {
                self.delivered.insert(id, delivery);
            }
        } else {
            let local_output = match target {
                Some(PromptTarget::LocalOutput(turn)) => Some(turn),
                _ => None,
            };
            self.queued.push_back(QueuedPrompt { id, prompt, local_output });
        }
        Ok(())
    }

    fn take_delivered(&mut self, id: &str) -> Option<DeliveredPrompt> {
        if self.open.primary.as_deref() == Some(id) && let Some(turn) = self.turn() {
            self.open.primary = None;
            Some(DeliveredPrompt::Primary(turn))
        } else {
            self.delivered.remove(id)
        }
    }

    fn take_legacy_primary(&mut self) -> Option<NodeId> {
        if let Some(turn) = self.turn() {
            return self.open.primary.take().map(|_| turn);
        }
        // A legacy anonymous terminal can identify a closed primary only when
        // it is the sole unresolved primary and belongs to the last turn.
        if self.pending.is_some() || !self.queued.is_empty() {
            return None;
        }
        let mut primaries = self.delivered.values().filter_map(|delivery| match delivery {
            DeliveredPrompt::Primary(turn) => Some(*turn),
            DeliveredPrompt::Steer(_) => None,
        });
        let turn = primaries.next()?;
        if primaries.next().is_some() || self.turns.last() != Some(&turn) {
            return None;
        }
        self.delivered.retain(|_, delivery| !matches!(delivery, DeliveredPrompt::Primary(_)));
        Some(turn)
    }

    fn take_unjournaled(&mut self, id: &str, agent_invoked: bool) -> Option<(Prompt, Option<PromptTarget>)> {
        if let Some(pending) = self.take_pending(id) {
            let target = pending.target_for(agent_invoked);
            return Some((pending.prompt, target));
        }
        let index = self.queued.iter().position(|queued| queued.id == id)?;
        let queued = self.queued.remove(index)?;
        let target = if agent_invoked { None } else { queued.local_output.map(PromptTarget::LocalOutput) };
        Some((queued.prompt, target))
    }

    fn unknown_prompt_turn(&mut self, agent_invoked: bool) -> Option<NodeId> {
        if !agent_invoked {
            return None;
        }
        // Disprove only the oldest candidate, even if settlement already closed
        // it. A steer shares its turn with the primary and survives its result.
        if let Some(turn) = self.pending.as_mut().and_then(PendingPrompt::disprove_primary) {
            return Some(turn);
        }
        if self.open.primary.is_none() { self.turn() } else { None }
    }

    fn prompt_result(&mut self, w: &DomWriter, id: Option<&str>, agent_invoked: bool, status: PromptStatus, error: Option<&PromptError>) -> Result<()> {
        let status = match status {
            PromptStatus::Completed => TurnStatus::Done,
            PromptStatus::Aborted => TurnStatus::Cancelled,
            PromptStatus::Error => TurnStatus::Error,
        };
        let delivery = if let Some(id) = id {
            if let Some(delivery) = self.take_delivered(id) {
                delivery
            } else if let Some((prompt, target)) = self.take_unjournaled(id, agent_invoked) {
                if let Some(target) = target {
                    let delivery = target.delivery();
                    self.journal_prompt(w, delivery.turn(), &prompt, Some(target.index()))?;
                    delivery
                } else {
                    let turn = w.insert(self.session(), K::Turn, [(attr::STATUS, status.as_str())], "")?;
                    w.set(turn, attr::ENDED, w.now())?;
                    self.turns.push(turn);
                    self.journal_prompt(w, turn, &prompt, None)?;
                    return self.prompt_error(w, Some(turn), error);
                }
            } else {
                let turn = self.unknown_prompt_turn(agent_invoked);
                if turn.is_some() && turn == self.turn() {
                    self.finish(w, status)?;
                }
                return self.prompt_error(w, turn, error);
            }
        } else if let Some(turn) = self.take_legacy_primary() {
            DeliveredPrompt::Primary(turn)
        } else {
            let turn = self.turn();
            self.finish(w, status)?;
            return self.prompt_error(w, turn, error);
        };
        let turn = delivery.turn();
        if let DeliveredPrompt::Primary(_) = delivery {
            if self.turn() == Some(turn) {
                self.finish(w, status)?;
            } else {
                // The anonymous settlement already stamped ENDED.
                w.set(turn, attr::STATUS, status)?;
            }
            if agent_invoked && status == TurnStatus::Done && self.rename == Rename::Idle {
                self.rename = Rename::Due;
            }
        }
        self.prompt_error(w, Some(turn), error)
    }

    fn prompt_error(&mut self, w: &DomWriter, turn: Option<NodeId>, error: Option<&PromptError>) -> Result<()> {
        if let Some(e) = error {
            self.ext_at(w, turn.or(self.turn()).unwrap_or(self.session()), "prompt_error", &json!({"message":e.message,"provider":e.provider,"model":e.model,"code":e.code,"retryable":e.retryable}))?;
        }
        Ok(())
    }

    /// The open turn and the newest send, so a cancel can tell whether anything started since.
    pub(super) fn mark(&self) -> (Option<NodeId>, Option<String>) {
        let id = self.pending.as_ref().map(|pending| &pending.id).or_else(|| self.queued.back().map(|queued| &queued.id));
        (self.turn(), id.cloned())
    }

    pub(super) fn cancel_turn(&mut self, w: &DomWriter, mark: &(Option<NodeId>, Option<String>)) -> Result<()> {
        if mark.0.is_none() || self.mark() != *mark { return Ok(()) }
        self.queued.clear();
        self.finish(w, TurnStatus::Cancelled)
    }

    fn finish(&mut self, w: &DomWriter, status: TurnStatus) -> Result<()> {
        if let Some(retry) = self.retrying.take() {
            w.set(retry, attr::STATUS, MessageStatus::Cancelled)?;
        }
        let Some(turn) = self.turn() else { return Ok(()) };
        let message = match status {
            TurnStatus::Cancelled => MessageStatus::Cancelled,
            TurnStatus::Error => MessageStatus::Error,
            _ => MessageStatus::Done,
        };
        let mut open = take(&mut self.open);
        if let Some(id) = open.primary.take() {
            self.delivered.insert(id, DeliveredPrompt::Primary(turn));
        }
        let still = |map: &HashMap<String, NodeId>| map.values().copied().filter(|id| !open.closed.contains(id)).collect::<Vec<_>>();
        still(&open.messages).into_iter().try_for_each(|id| w.set(id, attr::STATUS, message))?;
        let (call_status, job_status) = if status == TurnStatus::Error {
            (CallStatus::Error, JobStatus::Error)
        } else {
            (CallStatus::Cancelled, JobStatus::Cancelled)
        };
        still(&open.calls).into_iter().try_for_each(|id| w.close(id, call_status))?;
        still(&open.jobs).into_iter().try_for_each(|id| w.close(id, job_status))?;
        open.requests.keys().try_for_each(|id| w.set(*id, attr::STATUS, DecisionStatus::Cancelled))?;
        w.close(turn, status)?;
        self.ledger = TurnLedger::new(self.session());
        Ok(())
    }

    fn insert(&mut self, w: &DomWriter, parent: NodeId, kind: K, attrs: impl IntoAttrs, text: impl Into<String>) -> Result<NodeId> {
        let turn = self.turn();
        self.open.insert(w, turn, Draft::insert(parent, kind, attrs, text))
    }

    fn journal_prompt(&mut self, w: &DomWriter, parent: NodeId, prompt: &Prompt, position: Option<u32>) -> Result<()> {
        let mut draft = prompt.journal_message(parent, [(attr::ROLE, "user"), (attr::STATUS, MessageStatus::Done.as_str()), (attr::BY, prompt.by.as_str())])?;
        if let Draft::Insert { index, .. } = &mut draft {
            *index = position;
        }
        let turn = self.turn();
        self.open.insert(w, turn, draft).map(drop)
    }

    fn ext(&mut self, w: &DomWriter, kind: &str, raw: &Json) -> Result<()> {
        self.ext_at(w, self.turn().unwrap_or(self.session()), kind, raw)
    }

    fn ext_at(&mut self, w: &DomWriter, parent: NodeId, kind: &str, raw: &Json) -> Result<()> {
        let mut raw = raw.clone();
        raw.sort_all_objects();
        self.insert(w, parent, K::Ext, [(attr::HARNESS, HARNESS), (attr::TYPE, kind)], raw.to_string()).map(drop)
    }

    fn status(&mut self, w: &DomWriter, kind: Option<MessageKind>, status: MessageStatus, by: &str, text: impl Into<String>) -> Result<NodeId> {
        let mut attrs: Vec<(&str, Value)> = vec![(attr::ROLE, Role::System.into()), (attr::STATUS, status.into()), (attr::BY, by.into())];
        attrs.extend(kind.map(|k| (attr::KIND, k.into())));
        self.insert(w, self.turn().unwrap_or(self.session()), K::Message, attrs, text)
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

fn set_job_attr(w: &DomWriter, job: &mut SubagentJob, name: &'static str, value: Option<Value>) -> Result<()> {
    match value {
        None => {
            // `None` in shown marks the attribute as cleared; no sentinel values needed.
            if job.shown.iter().any(|(n, v)| *n == name && v.is_none()) { return Ok(()); }
            job.shown.retain(|(n, _)| *n != name);
            job.shown.push((name, None));
            w.clear(job.node, name)
        }
        Some(value) => {
            if job.shown.iter().any(|(n, v)| *n == name && v.as_ref() == Some(&value)) { return Ok(()); }
            w.set(job.node, name, value.clone())?;
            job.shown.retain(|(n, _)| *n != name);
            job.shown.push((name, Some(value)));
            Ok(())
        }
    }
}

/// Sync the job's CURRENT_TOOL attribute with its typed current tool, clearing it when
/// details settled or a terminal transition removed the live field.
fn sync_current_tool(w: &DomWriter, job: &mut SubagentJob) -> Result<()> {
    set_job_attr(w, job, attr::CURRENT_TOOL, job.details.current_tool.as_ref().map(|t| t.name.clone().into()))
}

/// Persist a single encoded snapshot when the effective details changed.
fn persist_details(w: &DomWriter, job: &mut SubagentJob) -> Result<()> {
    if job.status != JobStatus::Running {
        for (_, call) in job.delegates.drain() { w.close(call, CallStatus::Cancelled)?; }
    }
    job.details.last_update_ms = Some(w.now());
    let encoded = job.details.encode();
    if job.last_encoded.as_deref() != Some(encoded.as_str()) {
        w.set(job.node, attr::RUN_DETAILS, encoded.as_str())?;
        job.last_encoded = Some(encoded);
    }
    Ok(())
}

/// Write fresh usage attrs. Returns whether material (non-duration) usage was published;
/// noninitial duration-only ticks are ignored so heartbeats journal nothing.
fn patch_usage(w: &DomWriter, job: &mut SubagentJob, usage: Vec<(&'static str, Value)>, force: bool) -> Result<bool> {
    if usage.is_empty() { return Ok(false); }
    let fresh: Vec<(&'static str, Value)> = usage.iter().cloned().filter(|(n, v)| !job.usage_shown.contains(&(*n, v.clone()))).collect();
    if fresh.is_empty() { return Ok(false); }
    if !force && fresh.iter().all(|(n, _)| *n == attr::DURATION_MS) { return Ok(false); }
    match job.usage {
        None => job.usage = Some(w.insert(job.node, K::Usage, usage.clone(), "")?),
        Some(node) => {
            for (name, value) in &fresh {
                w.set(node, name, value.clone())?;
            }
        }
    }
    for (name, value) in usage {
        job.usage_shown.retain(|(n, _)| *n != name);
        job.usage_shown.push((name, value));
    }
    Ok(true)
}

/// Compare once after replacing live fields on progress or settlement. Publish after
/// usage also merges, so one frame updates the snapshot at most once.
fn merge_details(job: &mut SubagentJob, incoming: RunDetails, replace_live: bool, extra: impl FnOnce(&mut RunDetails)) -> bool {
    let before = job.details.clone();
    if replace_live {
        job.details.activity = None;
        job.details.current_tool = None;
        job.details.retry = None;
        job.details.pending = None;
    }
    job.details.merge(incoming);
    extra(&mut job.details);
    before != job.details
}

/// Most recently active candidate (by last_update_ms), or `None` when tied/unknown so an
/// ambiguous pair is dropped instead of guessed.
fn most_recent(jobs: &[SubagentJob], candidates: &[usize]) -> Option<usize> {
    let mut best: Option<(usize, i64)> = None;
    let mut tied = false;
    for &i in candidates {
        let t = jobs[i].details.last_update_ms.unwrap_or(0);
        match best {
            None => best = Some((i, t)),
            Some((_, bt)) if t > bt => { best = Some((i, t)); tied = false; }
            Some((_, bt)) if t == bt => tied = true,
            Some(_) => {}
        }
    }
    best.filter(|_| !tied).map(|(i, _)| i)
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
    scope: Option<SessionScope<'a>>,
    deny: &'a str,
    options: &'a [String],
}

/// What omp's cached-mode session grant covers: the file, the exact target, its folder, or the
/// tool itself.
enum SessionScope<'a> {
    File,
    Target,
    Directory(&'a str),
    Tool,
}

impl SessionScope<'_> {
    fn journal(&self) -> String {
        match self {
            SessionScope::File => "file".to_owned(),
            SessionScope::Target => "target".to_owned(),
            SessionScope::Directory(label) => format!("directory: {label}"),
            SessionScope::Tool => "tool".to_owned(),
        }
    }
}

impl<'a> Approval<'a> {
    fn of(options: &'a [String]) -> Option<Self> {
        let (deny, rest) = options.split_last()?;
        if deny != "Deny" {
            return None;
        }
        let approve_once = rest.iter().find(|o| *o == "Approve Once");
        let bare = rest.iter().find(|o| *o == "Approve");
        // omp uses `Approve Once` for the one-shot answer whenever it offers any grant. Then a bare
        // `Approve` is the session-scoped target grant (targets that aren't all plain files), never
        // the one-shot; with no `Approve Once`, the bare label is the one-shot answer itself.
        let once = approve_once.or(bare)?;
        let target = if approve_once.is_some() { bare } else { None };
        // Only the labels omp actually offers are mapped, narrowest first: a file, its exact target
        // set, a folder, then the session-wide `Approve … for this session`. `Always …` covers every
        // session, so it is never answered as "for this session"; unknown variants stay unmapped.
        let file = rest.iter().find(|o| o.as_str() == "Approve File");
        let directory = rest.iter().find_map(|o| o.as_str().strip_prefix("Approve Directory: ").map(|label| (o, label)));
        let tool = rest.iter().find(|o| o.starts_with("Approve ") && o.ends_with(" for this session"));
        let (session, scope) = match (file, target, directory, tool) {
            (Some(file), ..) => (Some(file.as_str()), Some(SessionScope::File)),
            (None, Some(target), _, _) => (Some(target.as_str()), Some(SessionScope::Target)),
            (None, None, Some((directory, label)), _) => (Some(directory.as_str()), Some(SessionScope::Directory(label))),
            (None, None, None, Some(tool)) => (Some(tool.as_str()), Some(SessionScope::Tool)),
            (None, None, None, None) => (None, None),
        };
        Some(Self { once, session, scope, deny, options })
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

fn shell_tool(tool: &str) -> bool {
    matches!(tool, "bash" | "shell" | "exec" | "remote_bash")
}

fn file_preview_tool(tool: &str) -> bool {
    matches!(tool, "edit" | "write" | "apply_patch" | "ast_edit")
}

fn partial_tool_text(result: &Json) -> Option<String> {
    if let Some(text) = result.as_str() {
        Some(text.to_owned())
    } else {
        result.get("content").map(|content| super::native::content_text(Some(content)))
    }
}

fn edit_diff<'a>(tool: &str, result: &'a Json) -> Option<&'a str> {
    let key = match tool {
        "edit" | "apply_patch" => "diff",
        "ast_edit" => "displayContent",
        _ => return None,
    };
    result["details"][key].as_str().filter(|diff| !diff.is_empty())
}

pub(crate) fn message_model(message: &Json) -> Option<String> {
    match (message["provider"].as_str(), message["model"].as_str()) {
        (Some(provider), Some(model)) => Some(format!("{provider}/{model}")),
        (provider, model) => model.or(provider).map(str::to_owned),
    }
}

pub(crate) fn usage(message: &Json) -> Option<Vec<(&'static str, Value)>> {
    let usage = message.get("usage")?.as_object()?;
    let counts = [(attr::INPUT_TOKENS, "input"), (attr::OUTPUT_TOKENS, "output"), (attr::CACHE_READ_TOKENS, "cacheRead"),
        (attr::CACHE_WRITE_TOKENS, "cacheWrite"), (attr::TOTAL_TOKENS, "totalTokens")];
    let mut attrs: Vec<(&str, Value)> = counts.into_iter().filter_map(|(name, key)| Some((name, usage.get(key)?.as_i64()?.into()))).collect();
    attrs.extend(usage.get("cost").and_then(|cost| cost.get("total")).and_then(Json::as_f64).map(|cost| (attr::COST, cost.into())));
    attrs.extend(message_model(message).map(|model| (attr::MODEL, model.into())));
    attrs.extend(message["api"].as_str().map(|api| (X_API, api.into())));
    Some(attrs)
}

#[cfg(test)]
#[path = "mapper_tests.rs"]
mod tests;
