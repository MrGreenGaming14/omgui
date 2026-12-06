pub(super) mod tasks;
use tasks::{TaskLists, TaskProjection};

use crate::claude::apps::{self, Candidate};
use crate::claude::{HARNESS, USAGE, call_title, task_output, workflow::{self, Workflow}};
use super::permission::{self, LaunchPermission};
use crate::kit::{EndEvent, TurnLedger, insert_root};
use omgui_contracts::harness::{Answer, Prompt, SessionConfig, SessionState};
use omgui_core::{
    CallStatus, DecisionKind, DecisionStatus, Dom, DomWriter, Draft, ElementKind as E, JobKind, JobStatus, MessageKind, MessageStatus, Node, NodeId,
    PatchSink, Role, SessionMode, TodoState, TurnStatus, Value as V, answer, attr,
};
use omgui_util::time::now_ms;
use omgui_util::error::{Errc, Error, Result, fail};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

#[derive(Debug, PartialEq)]
pub enum Output {
    Write(Value),
    Apps(Vec<Candidate>),
    Mcp { request_id: String, server: String, message: Value },
}

pub use omgui_core::schema::native_attr::CLAUDE_UUID as UUID_ATTR;
pub(super) use omgui_core::schema::native_attr::CLAUDE_RESUME_AT as RESUME_AT_ATTR;
const EFFORT_PREFERENCE: &str = "x-omgui-host-claude-effort-preference";
const CURSOR_ORDER: &str = "x-omgui-host-claude-cursor-order";

// Older journals have no marker and retain their original checkpoint semantics.
const OPENING_UNCONFIRMED: &str = "x-omgui-host-claude-opening-unconfirmed";

fn result_prompts(raw: &Value) -> impl Iterator<Item = &str> + Clone {
    raw["user_message_uuid"].as_str().into_iter()
        .chain(raw["user_message_uuids"].as_array().into_iter().flatten().filter_map(Value::as_str))
}

pub(super) fn acknowledged_prompt(kind: &str, msg: &Value, uuid: &str) -> bool {
    if !msg["parent_tool_use_id"].is_null() { return false; }
    match kind {
        "user" => msg["isReplay"] == true && msg["uuid"] == uuid && msg["message"]["role"] == "user",
        "command_lifecycle" => msg["command_uuid"] == uuid && matches!(msg["state"].as_str(), Some("started" | "completed")),
        "result" => result_prompts(msg).any(|id| id == uuid),
        _ => false,
    }
}

pub(super) fn confirmed_message(node: &Node) -> bool {
    !node.is_user_message() || (node.bool_attr(OPENING_UNCONFIRMED) != Some(true)
        && matches!(node.str_attr(attr::STATUS), None | Some("done")))
}

pub(super) fn cursor_order(node: &Node) -> u64 {
    node.int_attr(CURSOR_ORDER).and_then(|order| order.try_into().ok()).unwrap_or(node.id.0)
}

const AGENT_RUN_ID: &str = "x-omgui-host-claude-agent-run-id";
const AGENT_TOOL_ID: &str = "x-omgui-host-claude-agent-tool-id";

const SUBAGENT_TOOLS: [&str; 2] = ["Task", "Agent"];

fn proxy_cooldown(message: &str) -> Option<i64> {
    let (_, suffix) = message.split_once("reset after ")?;
    let mut text = suffix.trim_start();
    let mut seconds = None;
    let mut previous = i64::MAX;
    loop {
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 { return None; }
        let amount = text[..digits].parse::<i64>().ok()?;
        let tail = &text[digits..];
        let unit = match tail.as_bytes().first() {
            Some(b'h') => 3600,
            Some(b'm') => 60,
            Some(b's') => 1,
            _ => return None,
        };
        if unit >= previous { return None; }
        seconds = Some(seconds.unwrap_or(0_i64).checked_add(amount.checked_mul(unit)?)?);
        previous = unit;
        let rest = &tail[1..];
        text = rest.trim_start();
        if text.is_empty() || matches!(text.as_bytes(), [b'.' | b',' | b';' | b')' | b'!'] | [b'.' | b',' | b';' | b')' | b'!', b' ' | b'\n', ..]) {
            return seconds;
        }
    }
}

fn rate_failure(message: &str) -> Option<(&'static str, Option<i64>)> {
    static STATUS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?:^\s*|\b(?:http(?:/\d+(?:\.\d+)?)?|status(?: code)?|error(?: code)?)\s*[:=]?\s*)([45]\d{2})\b")
            .expect("Claude HTTP failure status")
    });
    let lower = message.to_ascii_lowercase();
    let cooldown = proxy_cooldown(&lower);
    let status = STATUS.captures(&lower);
    let failure = match status.as_ref().map(|matched| &matched[1]) {
        Some("429") => "rate_limited",
        Some("529") => "overloaded",
        Some(_) => return None,
        None if lower.contains("overloaded") => "overloaded",
        None if lower.contains("rate limit") || cooldown.is_some() => "rate_limited",
        None => return None,
    };
    Some((failure, cooldown))
}

fn token_window(value: &str) -> Option<i64> {
    let value = value.trim();
    let (number, scale) = match value.as_bytes().last() {
        Some(b'k' | b'K') => (&value[..value.len() - 1], 1_000),
        Some(b'm' | b'M') => (&value[..value.len() - 1], 1_000_000),
        _ => (value, 1),
    };
    number.parse::<i64>().ok()?.checked_mul(scale).filter(|window| *window >= 100_000)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Message(NodeId),
    Call(String),
}

#[derive(Clone, Copy)]
struct StreamBlock {
    kind: &'static str,
    node: NodeId,
    target: NodeId,
    streamed: bool,
}

struct Streaming {
    message_id: String,
    model: Option<String>,
    blocks: Vec<Option<StreamBlock>>,
    finalized: usize,
}

struct Call {
    node: NodeId,
    tool: String,
    input: Value,
    job: Option<NodeId>,
    task: Option<TaskProjection>,
}

struct Pending {
    request_id: String,
    kind: DecisionKind,
    tool: String,
    input: Value,
    suggestions: Option<Value>,
    decisions: Vec<(NodeId, Option<Answer>)>,
}

#[derive(Clone, Copy)]
enum StopPhase {
    AwaitingAck,
    AwaitingResult,
    Result(TurnStatus),
}

struct PendingStop {
    turn: NodeId,
    phase: StopPhase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OpeningEvidence {
    Ordinary,
    Recovered,
    Uncertain,
}

struct Opening {
    uuid: String,
    cursor: Cursor,
    evidence: OpeningEvidence,
}

fn unconsumed_status(status: TurnStatus) -> MessageStatus {
    if status == TurnStatus::Error { MessageStatus::Error } else { MessageStatus::Cancelled }
}

struct Steer {
    interrupt_disposition: Option<MessageStatus>,
    node: NodeId,
    turn: NodeId,
    prompt: Prompt,
}

#[derive(Clone, Copy)]
pub(super) enum StartupRetry {
    FreshSession,
    LegacyMcp,
}

// The desktop session survives either retry. Native history belongs to one Claude conversation.
#[derive(Clone, Default)]
struct SessionProjection {
    effort_preference: Option<String>,
    effort: Option<String>,
    model: Option<String>,
    mode: Option<SessionMode>,
    title: Option<String>,
    permission_mode: Option<String>,
    launch_permission: Option<LaunchPermission>,
    // The journal still holds this cursor until the fresh process confirms its native ID.
    resume_at: Option<String>,
    preserve_native_id: bool,
    pending_fork: Option<uuid::Uuid>,
}

#[derive(Clone, Copy)]
struct Cursor {
    turn: NodeId,
    node: NodeId,
    order: u64,
}

#[derive(Clone, Default)]
struct NativeHistory {
    lists: TaskLists,
    native_id: Option<String>,
    uncompacted: Vec<NodeId>,
    fork_source: Option<String>,
    cursors: HashMap<String, Cursor>,
    assistant_cursors: HashMap<String, Cursor>,
    last_order: u64,
    agent_tools: HashMap<String, Vec<AgentExecution>>,
    workflow_members: HashMap<String, (NodeId, workflow::Snapshot)>,
}

pub struct Mapper {
    session: SessionProjection,
    native: NativeHistory,
    sink: Arc<dyn PatchSink>,
    ledger: TurnLedger<Key>,
    title_revision: u64,
    permission_revision: u64,
    confirmed_init: bool,
    confirmed_permission: bool,
    launch_preference: Option<(String, String)>,
    stream: Option<Streaming>,
    calls: HashMap<String, Call>,
    jobs: HashMap<String, NodeId>,
    pending: Vec<Pending>,
    steers: HashMap<String, Steer>,
    foreground_agents: HashMap<String, String>,
    open_compaction: Option<NodeId>,
    context: Option<NodeId>,
    context_usage: Value,
    context_window: Option<(String, i64)>,
    compact_window: Option<i64>,
    compact_percent: Option<i64>,
    subagents: HashMap<String, Vec<AgentExecution>>,
    discarded_agents: HashMap<String, Vec<AgentExecution>>,
    terminal_tasks: HashMap<String, TerminalTask>,
    workflows: HashMap<String, Workflow>,
    shell_tasks: HashMap<String, ShellTask>,
    pending_opening: Option<Opening>,
    restore_plan: bool,
    active_prompts: BTreeSet<String>,
    queued_opening_order: Option<u64>,
    retry: Option<NodeId>,
    stopping: Option<PendingStop>,
    mcp_auth_required: BTreeSet<String>,
    mcp_announced: BTreeSet<String>,
    app_capabilities: apps::Capabilities,
    endpoint: Option<String>,
    version_warning: bool,
}

#[derive(Clone)]
struct AgentExecution {
    job: NodeId,
    terminal: Option<TerminalTask>,
    tool: Option<String>,
    run: Option<String>,
}

impl AgentExecution {
    fn shares_identity(&self, tool: Option<&str>, run: Option<&str>) -> bool {
        tool.is_some_and(|id| self.tool.as_deref() == Some(id)) || run.is_some_and(|id| self.run.as_deref() == Some(id))
    }
}

#[derive(Clone, Copy)]
struct TerminalTask {
    status: JobStatus,
    received_summary: bool,
    needs_newline: bool,
}

impl TerminalTask {
    fn new(status: JobStatus) -> Self {
        Self { status, received_summary: false, needs_newline: false }
    }
}

struct ShellTask {
    cursor: Option<task_output::Cursor>,
    node: NodeId,
    text: String,
    ended: bool,
    summary: Option<String>,
}

pub(super) struct ShellPoll {
    pub cursor: Option<task_output::Cursor>,
    pub task: String,
    pub final_read: bool,
    node: NodeId,
}

fn foreground_response(kind: &str, raw: &Value) -> bool {
    if !raw["parent_tool_use_id"].is_null() || !raw["error"].is_null() {
        return false;
    }
    match kind {
        "assistant" => raw["message"]["content"].is_array() && raw["message"]["model"] != "<synthetic>",
        "stream_event" => matches!(raw["event"]["type"].as_str(), Some(
            "message_start" | "message_delta" | "message_stop" | "content_block_start" | "content_block_delta" | "content_block_stop"
        )),
        _ => false,
    }
}

fn user_attrs(uuid: &str, by: &str, status: MessageStatus) -> [(&'static str, V); 4] {
    [(attr::ROLE, Role::User.into()), (attr::STATUS, status.into()), (attr::ID, uuid.into()), (attr::BY, by.into())]
}

fn block_kind(block: &Value) -> &'static str {
    match block["type"].as_str() {
        Some("text") => "text",
        Some("thinking") => "thinking",
        Some("tool_use" | "server_tool_use" | "mcp_tool_use") => "tool_use",
        _ => "",
    }
}

fn content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => blocks.iter().map(|b| (b["type"] == "text").then(|| b["text"].as_str().unwrap_or_default())).collect::<Option<Vec<_>>>().map(|t| t.join("\n")),
        _ => None,
    }
}

pub(crate) fn control_response(request_id: &str, outcome: std::result::Result<Value, String>) -> Value {
    let mut response = match outcome {
        Ok(response) => json!({"subtype": "success", "response": response}),
        Err(error) => json!({"subtype": "error", "error": error}),
    };
    response["request_id"] = request_id.into();
    let mut line = json!({"type": "control_response", "response": response});
    line.sort_all_objects();
    line
}

fn job_status(status: Option<&str>) -> Option<JobStatus> {
    match status? {
        "completed" => Some(JobStatus::Done),
        "failed" => Some(JobStatus::Error),
        "killed" | "stopped" => Some(JobStatus::Cancelled),
        _ => None,
    }
}

impl Mapper {
    pub fn create(sink: Arc<dyn PatchSink>, config: &SessionConfig) -> Result<Self> {
        let writer = DomWriter::new(&*sink);
        let session = insert_root(&writer, HARNESS, config)?;
        writer.set(session, super::FORK_OWNER_ATTR, config.session_id.as_str())?;
        let mut mapper = Self::new(sink, session, None, config.model.clone(), config.mode);
        mapper.session.effort = config.effort.clone();
        Ok(mapper)
    }

    pub fn attach(sink: Arc<dyn PatchSink>, dom: &Dom) -> Result<Self> {
        let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "the session DOM has no root"))?;
        let text = |name| root.str_attr(name).map(str::to_owned);
        let mut mapper = Self::new(sink, root.id, text(attr::NATIVE_ID), text(attr::MODEL), root.str_attr(attr::MODE).and_then(SessionMode::parse));
        mapper.session.resume_at = text(RESUME_AT_ATTR).filter(|cursor| uuid::Uuid::parse_str(cursor).is_ok());
        mapper.session.title = text(attr::TITLE);
        mapper.session.effort = text(attr::EFFORT);
        mapper.session.effort_preference = text(EFFORT_PREFERENCE);
        mapper.session.launch_permission = LaunchPermission::read(dom);
        mapper.native.lists.todos.extend(tasks::root_todos(dom, root.id));
        for child in dom.children(root.id) {
            match child.kind {
                E::Turn => {
                    mapper.native.uncompacted.push(child.id);
                    for node in dom.children(child.id) {
                        let cursor = Cursor { turn: child.id, node: node.id, order: cursor_order(node) };
                        if !confirmed_message(node) { continue }
                        let (map, id) = match node.kind {
                            E::Message if node.is_user_message() => (&mut mapper.native.cursors, node.str_attr(attr::ID)),
                            E::Message if node.str_attr(attr::ROLE) == Some(Role::Assistant.as_str()) => (&mut mapper.native.assistant_cursors, node.str_attr(attr::ID)),
                            E::Call => (&mut mapper.native.assistant_cursors, node.str_attr(UUID_ATTR)),
                            E::Todo => {
                                if let (Some(id), Some(state)) = (node.str_attr(attr::ID), node.str_attr(attr::STATE).and_then(TodoState::parse)) {
                                    mapper.native.lists.tasks.entry(id.to_owned()).or_default().push(tasks::TaskRow {
                                        turn: child.id, node: node.id, subject: node.text.clone(), state,
                                        series: node.str_attr(attr::TODO_SERIES).map(str::to_owned),
                                    });
                                }
                                continue;
                            }
                            _ => continue,
                        };
                        if let Some(id) = id { map.insert(id.to_owned(), cursor); }
                    }
                }
                E::Compaction => mapper.native.uncompacted.clear(),
                _ => {}
            }
        }
        for node in dom.iter() {
            mapper.native.last_order = mapper.native.last_order.max(cursor_order(node));
            if node.kind == E::Job && node.str_attr(attr::KIND) == Some(JobKind::Subagent.as_str())
                && let Some(id) = node.str_attr(attr::ID)
                && let Some(tool) = node.str_attr(AGENT_TOOL_ID).or_else(|| dom.get(node.parent)
                    .filter(|call| call.kind == E::Call).and_then(|call| call.str_attr(attr::CALL_ID)))
            {
                mapper.native.agent_tools.entry(id.to_owned()).or_default().push(AgentExecution {
                    job: node.id, tool: Some(tool.to_owned()), run: node.str_attr(AGENT_RUN_ID).map(str::to_owned), terminal: None,
                });
            }
            if let Some((id, member)) = workflow::Snapshot::from_job(node) {
                mapper.native.workflow_members.insert(id.to_owned(), (node.id, member));
            }
        }
        for runs in mapper.native.agent_tools.values_mut() { runs.sort_by_key(|run| run.job); }
        crate::kit::ledger::cancel_stale(dom, &mapper.w())?;
        Ok(mapper)
    }

    pub fn expect_fork_init(mut self, source: &str) -> Self {
        self.native.native_id = None;
        self.native.fork_source = Some(source.to_owned());
        self
    }

    pub(super) fn use_fork_todos(&mut self, todos: Vec<NodeId>) {
        self.native.lists.todos = todos;
    }

    fn new(sink: Arc<dyn PatchSink>, session: NodeId, native_id: Option<String>, model: Option<String>, mode: Option<SessionMode>) -> Self {
        let session_state = SessionProjection { model, mode, ..Default::default() };
        let native = NativeHistory { native_id, ..Default::default() };
        Self::new_attempt(sink, session, session_state, native)
    }

    // Every other field is process-local and starts empty on each attempt.
    fn new_attempt(sink: Arc<dyn PatchSink>, root: NodeId, session: SessionProjection, native: NativeHistory) -> Self {
        let (ledger, calls, jobs) = (TurnLedger::new(root), HashMap::new(), HashMap::new());
        Self { sink, ledger, session, native, title_revision: 0, permission_revision: 0, confirmed_init: false, confirmed_permission: false, launch_preference: None, stream: None, calls, jobs, pending: Vec::new(), steers: HashMap::new(), foreground_agents: HashMap::new(), shell_tasks: HashMap::new(), subagents: HashMap::new(), discarded_agents: HashMap::new(), terminal_tasks: HashMap::new(), workflows: HashMap::new(), open_compaction: None, pending_opening: None, active_prompts: BTreeSet::new(), queued_opening_order: None, retry: None, stopping: None,
            mcp_auth_required: BTreeSet::new(), mcp_announced: BTreeSet::new(), app_capabilities: Default::default(), restore_plan: false, endpoint: None, version_warning: false, context: None, context_usage: Value::Null, context_window: None, compact_window: None, compact_percent: None }
    }

    pub(super) async fn with_endpoint(mut self, config: &SessionConfig) -> Self {
        self.endpoint = super::version::custom_endpoint(config).await;
        self
    }

    pub(super) fn preserve_native_id(mut self) -> Self {
        self.session.preserve_native_id = true;
        self
    }

    pub(super) fn expect_fork(mut self, destination: uuid::Uuid) -> Self {
        self.session.pending_fork = Some(destination);
        self.preserve_native_id()
    }

    pub(super) fn fork_pending(&self) -> bool {
        self.session.pending_fork.is_some()
    }

    pub(super) fn input_session_id(&self) -> String {
        match self.session.pending_fork {
            Some(destination) => destination.to_string(),
            None => self.native_id().unwrap_or("default").to_owned(),
        }
    }

    pub(super) fn endpoint(&self) -> Option<&str> {
        self.endpoint.as_deref()
    }

    pub(super) fn version_guidance(&self, error: &str) -> Option<String> {
        super::version::guidance(Some(self.endpoint()?), error)
    }

    fn w(&self) -> DomWriter<'_> {
        DomWriter::new(&*self.sink)
    }

    pub(super) fn for_retry(&self, reason: StartupRetry) -> Self {
        let native = match reason {
            StartupRetry::FreshSession => NativeHistory {
                lists: TaskLists { todos: self.native.lists.todos.clone(), ..Default::default() },
                ..Default::default()
            },
            StartupRetry::LegacyMcp => self.native.clone(),
        };
        Self::new_attempt(self.sink.clone(), self.ledger.session, self.session.clone(), native)
    }

    pub fn resume_notice(&self, message: &str) -> Result<()> {
        self.w().insert(self.ledger.session, E::Ext, [(attr::HARNESS, HARNESS), (attr::TYPE, "Resume")], message)?;
        Ok(())
    }

    pub fn native_id(&self) -> Option<&str> {
        self.native.native_id.as_deref()
    }

    pub fn state(&self) -> SessionState {
        match self.ledger.state() {
            SessionState::Idle if self.has_pending_steers() || self.stopping() => SessionState::Running,
            state => state,
        }
    }

    pub fn turn_open(&self) -> bool {
        self.ledger.turn().is_some()
    }

    pub(super) fn turn(&self) -> Option<NodeId> {
        self.ledger.turn().map(|t| t.node)
    }

    pub(super) fn activity_node(&self) -> Option<NodeId> {
        self.turn().or_else(|| self.steers.values().map(|steer| steer.node).min())
    }

    // A streamed message or queued steer can be confirmed after newer journal nodes.
    fn allocate_cursor(&mut self, turn: NodeId, node: NodeId) -> Result<Cursor> {
        let order = node.0.max(self.native.last_order.saturating_add(1));
        self.native.last_order = order;
        self.cursor_at_order(turn, node, order)
    }

    fn cursor_at_order(&self, turn: NodeId, node: NodeId, order: u64) -> Result<Cursor> {
        if order != node.0 {
            let value = i64::try_from(order).map_err(|_| Error::new(Errc::Protocol, "Claude cursor order overflow"))?;
            self.w().set(node, CURSOR_ORDER, value)?;
        }
        Ok(Cursor { turn, node, order })
    }

    #[cfg(test)]
    pub(super) fn open_turn(&mut self, prompt: &Prompt, uuid: &str) -> Result<NodeId> {
        self.submit_opening_prompt(prompt, uuid, OpeningEvidence::Ordinary, || Ok(()))
    }

    pub(super) fn submit_opening_prompt(&mut self, prompt: &Prompt, uuid: &str, evidence: OpeningEvidence, write: impl FnOnce() -> Result<()>) -> Result<NodeId> {
        if self.state() == SessionState::Closed {
            return fail(Errc::Closed, "the session is closed");
        }
        if self.turn_open() || self.has_pending_steers() || self.stopping() {
            return fail(Errc::Busy, "a turn is already running");
        }
        let turn = self.begin_turn(uuid)?;
        let attrs = user_attrs(uuid, &prompt.by, MessageStatus::Streaming).into_iter().chain([(OPENING_UNCONFIRMED, true.into())]);
        let user = self.w().commit(prompt.journal_message(turn, attrs)?)?;
        self.announce_mcp_auth()?;
        if let Err(error) = write() {
            self.w().set(user, attr::STATUS, MessageStatus::Error).and(self.exited())?;
            return Err(error);
        }
        // A result may confirm this UUID after the assistant or a steer. Keep
        // its original place in the turn without granting checkpoint eligibility.
        self.pending_opening = Some(Opening { uuid: uuid.to_owned(), cursor: self.allocate_cursor(turn, user)?, evidence });
        Ok(turn)
    }

    pub(super) fn prompt_confirmed(&self, uuid: &str) -> bool {
        self.native.cursors.contains_key(uuid)
    }

    pub(super) fn abandon_receipt(&mut self, id: &str) {
        if let Some(opening) = self.pending_opening.as_mut().filter(|opening| opening.uuid == id) {
            opening.evidence = OpeningEvidence::Uncertain;
        }
    }

    fn observe_opening(&mut self, kind: &str, raw: &Value) -> Result<()> {
        let Some(Opening { uuid, cursor, evidence }) = &self.pending_opening else { return Ok(()) };
        match evidence {
            OpeningEvidence::Uncertain => return Ok(()),
            OpeningEvidence::Recovered if !self.native_id().is_some_and(|id| raw["session_id"] == id) => return Ok(()),
            _ => {}
        }
        if acknowledged_prompt(kind, raw, uuid) {
            self.w().set(cursor.node, attr::STATUS, MessageStatus::Done)?;
            self.w().clear(cursor.node, OPENING_UNCONFIRMED)?;
            self.native.cursors.insert(uuid.clone(), *cursor);
            self.pending_opening = None;
        }
        Ok(())
    }

    pub fn steer(&mut self, prompt: Prompt, uuid: &str) -> Result<()> {
        // During a queue drain the previous turn has ended. Keep new submissions
        // provisional until the CLI identifies the next command it consumed.
        let active = self.turn();
        let turn = active.or_else(|| self.steers.values().map(|steer| steer.turn).max())
            .ok_or_else(|| Error::new(Errc::Busy, "no turn is running"))?;
        let node = self.w().commit(prompt.journal_message(turn, user_attrs(uuid, &prompt.by, MessageStatus::Streaming))?)?;
        self.steers.insert(uuid.to_owned(), Steer { node, turn, prompt, interrupt_disposition: None });
        Ok(())
    }

    pub(super) fn has_pending_steers(&self) -> bool {
        !self.steers.is_empty()
    }

    pub fn finish_steer(&mut self, uuid: &str, status: MessageStatus) -> Result<()> {
        let Some(steer) = self.steers.remove(uuid) else { return Ok(()) };
        let (turn, user, opening_order) = if status == MessageStatus::Done && self.turn() != Some(steer.turn) {
            // The CLI can drain a queued steer as its next turn after the old result has arrived.
            let turn = match self.turn() {
                Some(turn) => turn,
                None => self.begin_turn(uuid)?,
            };
            let opening_order = self.queued_opening_order.take();
            let mut message = steer.prompt.journal_message(turn, user_attrs(uuid, &steer.prompt.by, status))?;
            if opening_order.is_some() && let Draft::Insert { index, .. } = &mut message {
                *index = Some(0);
            }
            let user = self.w().commit(message)?;
            self.w().remove(steer.node)?;
            (turn, user, opening_order)
        } else {
            self.w().set(steer.node, attr::STATUS, status)?;
            (steer.turn, steer.node, None)
        };
        if status == MessageStatus::Done {
            let cursor = if let Some(order) = opening_order {
                self.w().set(turn, attr::ID, uuid)?;
                self.cursor_at_order(turn, user, order)?
            } else {
                self.allocate_cursor(turn, user)?
            };
            self.native.cursors.insert(uuid.to_owned(), cursor);
            self.active_prompts.insert(uuid.to_owned());
            if self.session.resume_at.is_some() && uuid::Uuid::parse_str(uuid).is_ok()
                && cursor.order == self.native.last_order
            {
                self.record_resume_at(Some(uuid))?;
            }
        }
        Ok(())
    }

    fn command_lifecycle(&mut self, raw: &Value) -> Result<()> {
        let Some(uuid) = raw["command_uuid"].as_str() else { return Ok(()) };
        match raw["state"].as_str() {
            Some(_) if acknowledged_prompt("command_lifecycle", raw, uuid) => self.finish_steer(uuid, MessageStatus::Done),
            Some("cancelled" | "discarded" | "refused") => self.finish_steer(uuid, MessageStatus::Cancelled),
            _ => Ok(()),
        }
    }

    pub fn foreground_agents(&self) -> Vec<String> {
        self.foreground_agents.values().filter(|tool| self.calls.contains_key(tool.as_str())).cloned().collect()
    }

    pub fn agent_backgrounded(&mut self, tool: &str) {
        self.foreground_agents.retain(|_, id| id != tool);
        if let Some(call) = self.calls.get_mut(tool) { call.job = None; }
    }

    fn begin_turn(&mut self, id: &str) -> Result<NodeId> {
        let node = self.ledger.begin_with(&DomWriter::new(&*self.sink), None)?;
        self.w().set(node, attr::STARTED, now_ms())?;
        if !id.is_empty() {
            self.w().set(node, attr::ID, id)?;
        }
        // Foreground output may identify a new turn before its queued opening
        // command is named. Reserve the opening's native position before output.
        self.queued_opening_order = (id.is_empty() && self.has_pending_steers()).then(|| {
            self.native.last_order = node.0.max(self.native.last_order.saturating_add(1));
            self.native.last_order
        });
        self.active_prompts.clear();
        if !id.is_empty() { self.active_prompts.insert(id.to_owned()); }
        self.native.uncompacted.push(node);
        self.mcp_announced.clear();
        self.version_warning = false;
        self.clear_turn_reporting();
        Ok(node)
    }

    pub fn record_mcp_status(&mut self, servers: &Value) -> Result<()> {
        if servers.is_array() {
            self.mcp_auth_required = super::servers_with_status(servers, "needs-auth");
            self.announce_mcp_auth()?;
        }
        Ok(())
    }

    fn announce_mcp_auth(&mut self) -> Result<()> {
        let Some(turn) = self.turn() else { return Ok(()) };
        let pending: Vec<_> = self.mcp_auth_required.difference(&self.mcp_announced).cloned().collect();
        for server in pending {
            let attrs = [(attr::ROLE, V::from(Role::System)), (attr::KIND, MessageKind::Warning.into()), (attr::STATUS, MessageStatus::Done.into())];
            self.w().insert(turn, E::Message, attrs, format!("MCP server {server} needs sign-in"))?;
            self.mcp_announced.insert(server);
        }
        Ok(())
    }

    fn current_turn(&mut self) -> Result<NodeId> {
        match self.turn() {
            Some(turn) => Ok(turn),
            None => self.begin_turn(""),
        }
    }

    fn end_turn(&mut self, status: TurnStatus, retain_steers: bool) -> Result<()> {
        if let Some(Opening { cursor, .. }) = &self.pending_opening {
            // An uncorrelated terminal frame closes the visible turn, but cannot
            // establish that its opening UUID exists in the native transcript.
            self.w().set(cursor.node, attr::STATUS, status.as_str())?;
            self.pending_opening = None;
        }
        if status == TurnStatus::Done {
            let open = self.ledger.turn().into_iter().flat_map(|turn| turn.open.iter());
            let messages: Vec<_> = open.filter_map(|(key, node)| matches!(key, Key::Message(_)).then_some(*node)).collect();
            for node in messages {
                self.finish_message(node)?;
            }
        }
        let mut calls = Vec::new();
        self.ledger.end_turn(&DomWriter::new(&*self.sink), status, |ev| {
            if let EndEvent::Child { key: Key::Call(id), node } = ev {
                calls.push((id.clone(), node));
            }
        })?;
        for (id, node) in calls {
            self.calls.remove(&id);
            self.w().set(node, attr::ENDED, now_ms())?;
        }
        self.active_prompts.clear();
        self.queued_opening_order = None;
        self.finish_retry(if status == TurnStatus::Done { "completed" } else { status.as_str() })?;
        // A result can already be in stdout when we write the next command to stdin.
        // Only an interrupt, shutdown or explicit command disposition settles that command.
        self.settle_steers((!retain_steers).then(|| unconsumed_status(status)))?;
        self.pending.clear();
        self.stream = None;
        Ok(())
    }

    fn settle_steers(&mut self, fallback: Option<MessageStatus>) -> Result<()> {
        let settled: Vec<_> = self.steers.iter().filter_map(|(id, steer)| {
            Some((id.clone(), steer.interrupt_disposition.or(fallback)?))
        }).collect();
        for (id, status) in settled {
            self.finish_steer(&id, status)?;
        }
        Ok(())
    }

    pub fn before_rewind(&self, entry: &str) -> Option<String> {
        let at = self.native.cursors.get(entry)?;
        self.native.cursors.iter().filter(|(uuid, cursor)| cursor.turn < at.turn && uuid::Uuid::parse_str(uuid).is_ok())
            .max_by_key(|(_, cursor)| (cursor.order, cursor.node)).map(|(uuid, _)| uuid.clone())
    }

    fn record_resume_at(&mut self, cursor: Option<&str>) -> Result<()> {
        if self.session.resume_at.as_deref() == cursor {
            return Ok(());
        }
        self.w().set(self.ledger.session, RESUME_AT_ATTR, cursor.unwrap_or_default())?;
        self.session.resume_at = cursor.map(str::to_owned);
        Ok(())
    }

    pub(super) fn rewind_cursor(&self, turn: NodeId, earlier_user: &str, preceding_assistant: Option<&str>) -> String {
        // Claude can report an earlier assistant even when it retained a later user message.
        preceding_assistant.filter(|uuid| uuid::Uuid::parse_str(uuid).is_ok()
            && self.native.assistant_cursors.get(*uuid).is_some_and(|assistant| assistant.turn < turn
                && self.native.cursors.get(earlier_user).is_some_and(|user| assistant.order > user.order)))
            .unwrap_or(earlier_user).to_owned()
    }

    pub(super) fn rewind_target(&self, entry: &str, target: NodeId, user_index: usize) -> Option<NodeId> {
        if self.native.fork_source.is_some() { return None }
        let user = self.native.cursors.get(entry)?;
        let matches_target = target == user.turn || target == user.node;
        let mut earlier = self.native.cursors.values().filter(|cursor| cursor.order < user.order);
        let starts_a_turn = !earlier.clone().any(|cursor| cursor.turn == user.turn);
        let is_first = earlier.next().is_none();
        (matches_target && starts_a_turn && is_first == (user_index == 0)).then_some(user.turn)
    }

    pub(super) fn after_rewind(&mut self, turn: NodeId, cursor: String) {
        self.session.resume_at = Some(cursor);
        self.native.cursors.retain(|_, cursor| cursor.turn < turn);
        self.native.assistant_cursors.retain(|_, cursor| cursor.turn < turn);
        self.native.uncompacted.retain(|node| *node < turn);
        self.native.lists.tasks.retain(|_, versions| {
            versions.retain(|row| row.turn < turn);
            !versions.is_empty()
        });
        self.jobs.retain(|_, node| *node < turn);
        for id in self.subagents.keys().chain(self.shell_tasks.keys()).filter(|id| !self.jobs.contains_key(*id)) {
            self.terminal_tasks.entry(id.clone()).or_insert_with(|| TerminalTask::new(JobStatus::Cancelled));
        }
        for history in [&mut self.subagents, &mut self.native.agent_tools] {
            history.retain(|id, runs| {
                runs.retain(|run| {
                    if run.job < turn { return true; }
                    self.discarded_agents.entry(id.clone()).or_default().push(run.clone());
                    false
                });
                !runs.is_empty()
            });
        }
        for (id, runs) in &self.subagents {
            if let Some(current) = runs.last() {
                if self.jobs.insert(id.clone(), current.job) == Some(current.job) { continue; }
                if let Some(terminal) = current.terminal {
                    self.terminal_tasks.insert(id.clone(), terminal);
                } else {
                    self.terminal_tasks.remove(id);
                }
            }
        }
        self.shell_tasks.retain(|id, _| self.jobs.contains_key(id));
        self.native.workflow_members.retain(|_, (node, _)| *node < turn);
        self.workflows.retain(|id, _| self.jobs.contains_key(id));
        self.foreground_agents.clear();
        self.calls.clear();
        self.open_compaction = None;
        self.clear_turn_reporting();
    }

    pub(super) fn after_reset(&mut self, id: String) {
        self.confirmed_init = true;
        self.native = NativeHistory {
            native_id: Some(id),
            lists: TaskLists { todos: std::mem::take(&mut self.native.lists.todos), ..Default::default() },
            ..Default::default()
        };
        self.jobs.clear();
        self.subagents.clear();
        self.discarded_agents.clear();
        self.shell_tasks.clear();
        self.workflows.clear();
        self.terminal_tasks.clear();
        self.foreground_agents.clear();
        self.steers.clear();
        self.calls.clear();
        self.pending.clear();
        self.stream = None;
        self.open_compaction = None;
        self.clear_turn_reporting();
        self.context_window = None;
        self.session.resume_at = None;
    }

    pub(super) fn restore_effort(&self, config: &mut SessionConfig) {
        // A pending model switch may select a model with different supported efforts.
        if config.effort.is_none() && (config.model.is_none() || config.model == self.session.model) {
            config.effort = self.effort_preference().map(str::to_owned);
        }
    }

    pub(super) fn effort_preference(&self) -> Option<&str> {
        self.session.effort_preference.as_deref()
    }

    pub(super) fn record_effort(&mut self, preference: Option<&str>, effort: Option<&str>) -> Result<()> {
        if preference != self.session.effort_preference.as_deref() {
            if let Some(preference) = preference {
                self.w().set(self.ledger.session, EFFORT_PREFERENCE, preference)?;
            } else {
                self.w().clear(self.ledger.session, EFFORT_PREFERENCE)?;
            }
            self.session.effort_preference = preference.map(str::to_owned);
        }
        if effort != self.session.effort.as_deref() {
            if let Some(effort) = effort {
                self.w().set(self.ledger.session, attr::EFFORT, effort)?;
            } else {
                self.w().clear(self.ledger.session, attr::EFFORT)?;
            }
            self.session.effort = effort.map(str::to_owned);
        }
        Ok(())
    }

    pub fn title_revision(&self) -> u64 { self.title_revision }

    pub(super) fn requested_permission<'a>(&self, config: &'a SessionConfig) -> Option<&'a str> {
        permission::requested(config, self.session.launch_permission.as_ref())
    }

    pub(super) fn finish_permission_startup(&mut self, config: &SessionConfig, requested: Option<&str>) -> Result<()> {
        self.launch_preference = Some((config.approval_selection.clone().unwrap_or_default(), config.approval_mode.clone().unwrap_or_default()));
        if let Some(mode) = self.effective_approval_mode() {
            self.save_permission(&mode)?;
        } else if let Some(mode) = requested {
            // Older CLIs can accept the launch flag without reporting the effective mode.
            self.record_mode(if mode == "plan" { SessionMode::Plan } else { SessionMode::Normal })?;
            self.save_permission(mode)?;
        }
        Ok(())
    }

    fn save_permission(&mut self, mode: &str) -> Result<()> {
        let Some((selection, configured)) = self.launch_preference.as_ref() else { return Ok(()) };
        if self.session.launch_permission.as_ref().is_none_or(|p| !p.persisted || &p.selection != selection || &p.configured != configured || p.mode != mode) {
            self.w().set(self.ledger.session, permission::LAUNCH_PERMISSION, V::List(vec![selection.as_str().into(), configured.as_str().into(), mode.into()]))?;
            self.session.launch_permission = Some(LaunchPermission { selection: selection.clone(), configured: configured.clone(), mode: mode.into(), persisted: true });
        }
        Ok(())
    }

    pub(super) fn effective_approval_mode(&self) -> Option<String> { self.session.permission_mode.clone().filter(|_| self.confirmed_permission) }

    /// A control reply identifies only its request. Bind recovered controls to the
    /// confirmed foreground session and close the binding on a later identity change.
    pub(super) fn bind_recovered_control(&mut self) -> Result<String> {
        if self.state() != SessionState::Idle {
            return fail(Errc::Busy, "Wait for the current turn before renaming the recovered session");
        }
        let id = self.confirmed_destination().ok_or_else(|| Error::new(Errc::Busy,
            "Claude has not confirmed the destination for this recovered rename"))?.to_owned();
        self.session.preserve_native_id = true;
        Ok(id)
    }

    pub(super) fn confirmed_destination(&self) -> Option<&str> {
        if self.confirmed_init && self.native.fork_source.is_none() && !self.fork_pending() && self.state() != SessionState::Closed {
            self.native_id()
        } else {
            None
        }
    }

    pub fn permission_revision(&self) -> u64 { self.permission_revision }

    pub fn acknowledge_title(&mut self, revision: u64, title: &str) -> Result<()> {
        if self.title_revision == revision {
            self.record_title(title)?;
            self.title_revision += 1;
        }
        Ok(())
    }

    fn record_title(&mut self, title: &str) -> Result<()> {
        let title = title.trim();
        if title.is_empty() || self.session.title.as_deref() == Some(title) {
            return Ok(());
        }
        self.w().set(self.ledger.session, attr::TITLE, title)?;
        self.session.title = Some(title.to_owned());
        Ok(())
    }

    pub fn record_model(&mut self, model: &str) -> Result<()> {
        if self.session.model.as_deref() == Some(model) {
            return Ok(());
        }
        self.session.model = Some(model.to_owned());
        self.context_window = None;
        self.w().set(self.ledger.session, attr::MODEL, model)
    }

    pub fn permission_notice(&self, mode: &str, text: &str) -> Result<()> {
        if self.session.permission_mode.as_deref() == Some(mode) {
            self.w().insert(self.ledger.session, E::Ext, [(attr::HARNESS, HARNESS), (attr::TYPE, "Permission mode")], text)?;
        }
        Ok(())
    }

    pub fn take_plan_restore(&mut self) -> bool {
        std::mem::take(&mut self.restore_plan)
    }

    pub fn acknowledge_permission(&mut self, revision: u64, mode: &str) -> Result<bool> {
        if self.permission_revision == revision {
            self.record_permission_mode(mode)?;
        }
        Ok(self.session.permission_mode.as_deref() == Some(mode))
    }

    fn record_permission_mode(&mut self, mode: &str) -> Result<()> {
        if self.session.permission_mode.as_deref() != Some(mode) {
            self.w().set(self.ledger.session, "x-claude-permission-mode", mode)?;
            self.session.permission_mode = Some(mode.to_owned());
        }
        self.record_mode(if mode == "plan" { SessionMode::Plan } else { SessionMode::Normal })?;
        self.confirmed_permission = true;
        self.save_permission(mode)
    }

    pub fn record_mode(&mut self, mode: SessionMode) -> Result<()> {
        if self.session.mode == Some(mode) {
            return Ok(());
        }
        self.session.mode = Some(mode);
        self.w().set(self.ledger.session, attr::MODE, mode)
    }

    pub(super) fn close_cancelled(&mut self) -> Result<()> {
        self.close(TurnStatus::Cancelled)
    }

    pub(super) fn stopping(&self) -> bool { self.stopping.is_some() }

    pub(super) fn begin_stop(&mut self) -> Option<NodeId> {
        let turn = self.turn().filter(|_| !self.stopping())?;
        self.stopping = Some(PendingStop { turn, phase: StopPhase::AwaitingAck });
        Some(turn)
    }

    pub(super) fn stop_pending(&self, turn: NodeId) -> bool {
        self.stopping.as_ref().is_some_and(|stop| stop.turn == turn)
    }

    pub(super) fn acknowledge_stop(&mut self, turn: NodeId) -> Result<()> {
        let Some(stop) = self.stopping.as_mut().filter(|stop| stop.turn == turn) else { return Ok(()) };
        match stop.phase {
            StopPhase::Result(status) => {
                self.stopping = None;
                let disposition = unconsumed_status(status);
                if self.turn_open() {
                    // The successor can emit foreground output before naming the
                    // queued commands it consumed. Resolve these candidates at
                    // that turn's boundary, after applying its positive receipts.
                    for steer in self.steers.values_mut() {
                        steer.interrupt_disposition = Some(disposition);
                    }
                    Ok(())
                } else {
                    self.settle_steers(Some(disposition))
                }
            }
            _ => {
                stop.phase = StopPhase::AwaitingResult;
                Ok(())
            }
        }
    }

    pub(super) fn reject_stop(&mut self, turn: NodeId) -> Result<bool> {
        let Some(stop) = self.stopping.take_if(|stop| stop.turn == turn) else { return Ok(false) };
        Ok(!matches!(stop.phase, StopPhase::Result(_)))
    }

    pub(super) fn expire_stop(&mut self, turn: NodeId, message: &str) -> Result<bool> {
        if !self.stop_pending(turn) {
            return Ok(false);
        }
        self.timeout(message)?;
        Ok(true)
    }

    pub(super) fn retry(&self) -> Option<NodeId> { self.retry }

    pub(super) fn timeout(&mut self, message: &str) -> Result<()> {
        let note = self.turn().or_else(|| self.steers.values().map(|s| s.turn).max()).map_or(Ok(()), |turn| self.w().ext(turn, HARNESS, "error", message).map(drop));
        note.and(self.exited())
    }

    pub fn exited(&mut self) -> Result<()> {
        self.close(TurnStatus::Error)
    }

    fn settle_jobs(&mut self) -> Result<()> {
        let live: Vec<_> = self.subagents.keys().chain(self.shell_tasks.keys())
            .filter(|id| !self.terminal_tasks.contains_key(*id)).cloned().collect();
        for id in live {
            self.end_task(Some(&id), JobStatus::Cancelled, None)?;
        }
        Ok(())
    }

    fn close(&mut self, fallback: TurnStatus) -> Result<()> {
        self.stopping = None;
        let result = self.settle_jobs().and(self.end_turn(fallback, false));
        self.ledger.close();
        result
    }

    pub(super) fn is_turn_progress(&self, kind: &str, raw: &Value) -> bool {
        let active_call = |id: &Value| id.as_str().is_some_and(|id| self.ledger.get(&Key::Call(id.to_owned())).is_some());
        match kind {
            "assistant" | "stream_event" => foreground_response(kind, raw),
            "user" => raw["parent_tool_use_id"].is_null() && raw["isReplay"] != true
                && (raw["message"]["content"].is_array() || raw["message"]["content"].is_string()),
            "tool_progress" => active_call(&raw["tool_use_id"]) || active_call(&raw["parent_tool_use_id"]),
            "system" => match raw["subtype"].as_str() {
                Some("init") => self.native.native_id.is_none() && raw["session_id"].is_string(),
                Some("api_retry" | "compact_boundary") => true,
                Some("task_started" | "task_progress" | "task_updated" | "task_notification") => active_call(&raw["tool_use_id"]),
                _ => false,
            },
            "control_request" => raw["request"]["subtype"] == "mcp_message"
                && raw["request"]["message"]["method"] == "tools/call",
            _ => false,
        }
    }

    pub(super) fn accepts_frame(&self, kind: &str, raw: &Value) -> bool {
        if self.native.fork_source.as_deref().is_some_and(|source| raw["session_id"] == source) { return false }
        match kind {
            "control_request" | "control_cancel_request" => raw["session_id"].is_null()
                || self.confirmed_destination().is_some_and(|id| raw["session_id"] == id),
            "result" if result_prompts(raw).any(|id| self.native.cursors.get(id).is_some_and(|cursor| Some(cursor.turn) != self.turn())) => false,
            "user" | "result" | "command_lifecycle" if !raw["parent_tool_use_id"].is_null() => false,
            "user" | "result" | "command_lifecycle" | "assistant" | "stream_event" =>
                raw["session_id"].is_null() || self.native_id().is_none_or(|id| raw["session_id"] == id),
            _ => true,
        }
    }

    pub fn handle(&mut self, mut raw: Value) -> Result<Option<Output>> {
        if self.state() == SessionState::Closed {
            return Ok(None);
        }
        if !self.accepts_frame(raw["type"].as_str().unwrap_or_default(), &raw) { return Ok(None); }
        if self.fork_pending() {
            match raw["type"].as_str() {
                Some("system") if raw["subtype"] == "init" => {}
                Some("result") if raw["parent_tool_use_id"].is_null() => return self.reject_fork().map(|()| None),
                Some("control_request" | "control_cancel_request") => {}
                _ => return Ok(None),
            }
        }
        self.observe_opening(raw["type"].as_str().unwrap_or_default(), &raw)?;
        if foreground_response(raw["type"].as_str().unwrap_or_default(), &raw) {
            self.finish_retry("completed")?;
        }
        raw.sort_all_objects();
        let kind = raw["type"].as_str().unwrap_or_default();
        match kind {
            "system" => self.on_system(&raw),
            "stream_event" if raw["parent_tool_use_id"].is_null() => self.on_stream(&raw["event"]),
            "assistant" => self.on_assistant(&raw),
            "user" => return self.on_user(&raw),
            "result" => self.on_result(&raw),
            "rate_limit_event" => self.record_rate_limit(&raw["rate_limit_info"], None),
            "command_lifecycle" => self.command_lifecycle(&raw),
            "control_request" => return self.on_control(&raw),
            "control_cancel_request" => raw["request_id"].as_str().map_or(Ok(()), |id| self.on_cancel(id)),
            "stream_event" | "keep_alive" | "tool_progress" => Ok(()),
            _ => self.ext(kind, &raw),
        }
        .map(|()| None)
    }

    fn reject_fork(&mut self) -> Result<()> {
        let message = "Claude did not confirm the recovery fork's destination session";
        self.timeout(message)?;
        fail(Errc::Protocol, message)
    }

    fn on_system(&mut self, raw: &Value) -> Result<()> {
        let subtype = raw["subtype"].as_str().unwrap_or_default();
        let id = raw["session_id"].as_str();
        let foreground = raw["parent_tool_use_id"].is_null();
        let different_session = self.native.native_id.as_deref().zip(id).is_some_and(|(active, id)| active != id);
        if self.native.fork_source.is_some()
            && matches!(subtype, "init" | "status" | "session_title_changed")
            && !(foreground && subtype == "init" && id.is_some_and(|id| !id.is_empty()))
        {
            return Ok(());
        }
        if foreground && subtype == "init"
            && let Some(destination) = self.session.pending_fork
            && id.and_then(|id| uuid::Uuid::parse_str(id).ok()) != Some(destination)
        {
            return self.reject_fork();
        }
        if foreground && subtype == "init" && different_session && self.session.preserve_native_id {
            return self.exited();
        }
        if matches!(subtype, "init" | "status" | "session_title_changed")
            && (!foreground || different_session)
        {
            return Ok(());
        }
        if matches!(subtype, "init" | "status")
            && let Some(mode) = raw["permissionMode"].as_str().filter(|mode| super::PERMISSION_MODES.contains(mode))
        {
            self.record_permission_mode(mode)?;
            self.permission_revision += 1;
        }
        let task = raw["task_id"].as_str();
        if matches!(subtype, "task_updated" | "task_notification" | "task_progress")
            && let Some(task) = task
            && !self.current_task_frame(task, raw) {
            return Ok(());
        }
        match subtype {
            "init" => {
                if let Some(destination) = self.session.pending_fork {
                    let id = destination.to_string();
                    if let Err(error) = self.w().set(self.ledger.session, attr::NATIVE_ID, id.clone()) {
                        let _ = self.exited();
                        return Err(error);
                    }
                    self.native.native_id = Some(id);
                    self.session.pending_fork = None;
                } else if let Some(id) = id {
                    if self.native.native_id.as_deref() != Some(id) {
                        self.w().set(self.ledger.session, attr::NATIVE_ID, id)?;
                        self.native.native_id = Some(id.to_owned());
                        self.record_resume_at(None)?;
                        self.native.fork_source = None;
                    }
                }
                self.confirmed_init |= id.is_some();
                if let Some(model) = raw["model"].as_str() {
                    self.record_model(model)?;
                }
                self.app_capabilities.add(&raw["capabilities"]);
                self.record_mcp_status(&raw["mcp_servers"])?;
                Ok(())
            }
            "session_title_changed" => {
                if let Some(title) = raw["title"].as_str().map(str::trim).filter(|title| !title.is_empty()) {
                    self.record_title(title)?;
                    self.title_revision += 1;
                }
                Ok(())
            }
            "status" => Ok(()),
            "compact_boundary" => {
                let open = self.turn();
                let covers = self.native.uncompacted.iter().filter(|t| Some(**t) != open).map(|t| V::from(*t)).collect();
                let mut attrs = vec![(attr::COVERS, V::List(covers)), (attr::CREATED, V::Int(now_ms()))];
                attrs.extend(raw["compact_metadata"]["pre_tokens"].as_i64().map(|t| (attr::TOKENS_BEFORE, V::Int(t))));
                self.open_compaction = Some(self.w().insert(self.ledger.session, E::Compaction, attrs, "")?);
                self.native.uncompacted.retain(|t| Some(*t) == open);
                Ok(())
            }
            "task_started" if task.is_some() => self.on_task_started(task.unwrap_or_default(), raw),
            "task_notification" => {
                if let Some(task) = task { self.on_workflow_progress(task, raw)?; }
                match job_status(raw["status"].as_str()) {
                    Some(status) => self.end_task(task, status, raw["summary"].as_str()),
                    None => Ok(()),
                }
            }
            "task_updated" => {
                let patch = &raw["patch"];
                if patch["is_backgrounded"] == true
                    && let Some(tool) = task.and_then(|task| self.foreground_agents.remove(task))
                {
                    self.agent_backgrounded(&tool);
                }
                match job_status(patch["status"].as_str()) {
                    Some(status) => self.end_task(task, status, None),
                    None => Ok(()),
                }
            }
            "api_retry" => self.on_retry(raw),
            "task_progress" => task.map_or(Ok(()), |task| self.on_workflow_progress(task, raw)),
            _ => self.ext("system", raw),
        }
    }

    fn on_retry(&mut self, raw: &Value) -> Result<()> {
        let Some(turn) = self.turn() else { return Ok(()) };
        let attempt = raw["attempt"].as_u64().unwrap_or_default();
        let max = raw["maxAttempts"].as_u64().unwrap_or_default();
        let delay = raw["retryDelayMs"].as_u64().unwrap_or_default();
        let text = format!("Claude API retry {attempt}/{max}, waiting {} seconds", delay as f64 / 1000.0);
        if let Some(retry) = self.retry {
            return self.w().set_text(retry, text);
        }
        self.retry = Some(self.w().insert(turn, E::Ext, [
            (attr::HARNESS, HARNESS), (attr::TYPE, "API retry"), (attr::STATUS, "running"),
        ], text)?);
        Ok(())
    }

    fn finish_retry(&mut self, status: &str) -> Result<()> {
        if let Some(retry) = self.retry.take() {
            self.w().set(retry, attr::STATUS, status)?;
        }
        Ok(())
    }

    fn current_task_frame(&self, task: &str, raw: &Value) -> bool {
        let Some((current, prior)) = self.subagents.get(task).and_then(|runs| runs.split_last()) else { return true };
        let tool = raw["tool_use_id"].as_str();
        let run = raw["run_id"].as_str();
        if tool.zip(current.tool.as_deref()).is_some_and(|(a, b)| a != b)
            || run.zip(current.run.as_deref()).is_some_and(|(a, b)| a != b) {
            return false;
        }
        // Older CLIs can omit both fields. A bare task ID identifies only its first execution.
        let mut older = prior.iter().chain(self.native.agent_tools.get(task).into_iter().flatten())
            .chain(self.discarded_agents.get(task).into_iter().flatten()).peekable();
        older.peek().is_none() || (current.shares_identity(tool, run) && !older.any(|old| old.shares_identity(tool, run)))
    }

    fn on_task_started(&mut self, task: &str, raw: &Value) -> Result<()> {
        let tool_use_id = raw["tool_use_id"].as_str();
        let run_id = raw["run_id"].as_str();
        if self.native.agent_tools.get(task).into_iter().flatten().chain(self.discarded_agents.get(task).into_iter().flatten())
            .any(|old| old.shares_identity(tool_use_id, run_id)) {
            return Ok(());
        }
        if self.terminal_tasks.contains_key(task) {
            // Claude resumes a local agent under its original task ID with a new tool call.
            if raw["task_type"] != "local_agent" || tool_use_id.is_none()
                || (!self.native.agent_tools.contains_key(task) && !self.subagents.contains_key(task))
                || self.subagents.get(task).into_iter().flatten().any(|old| old.shares_identity(tool_use_id, run_id)) {
                return Ok(());
            }
            let terminal = self.terminal_tasks.remove(task);
            if let Some(current) = self.subagents.get_mut(task).and_then(|runs| runs.last_mut()) {
                current.terminal = terminal;
            }
        } else if self.subagents.contains_key(task) || self.shell_tasks.contains_key(task) {
            return Ok(());
        }
        if raw["task_type"] == "local_agent" && raw["parent_task_id"].is_null() && raw["owned_by_subagent"] != true
            && let Some(tool) = tool_use_id
        {
            match raw["is_backgrounded"].as_bool() {
                Some(false) => { self.foreground_agents.insert(task.to_owned(), tool.to_owned()); }
                Some(true) => self.agent_backgrounded(tool),
                None => {}
            }
        }
        let scope = tool_use_id.and_then(|id| self.calls.get(id)).map(|call| call.node).or(self.turn()).unwrap_or(self.ledger.session);
        if raw["task_type"] == workflow::TASK_TYPE && workflow::safe_id(task) {
            self.workflows.entry(task.to_owned()).or_insert_with(|| Workflow::new(scope, raw));
        }
        let kind = match raw["task_type"].as_str() {
            Some(t) if t.contains("bash") || t.contains("shell") => JobKind::Shell,
            _ => JobKind::Subagent,
        };
        let call = tool_use_id.and_then(|id| self.calls.get(id)).map(|c| c.node);
        let mut attrs = vec![(attr::KIND, V::from(kind)), (attr::STATUS, JobStatus::Running.into()), (attr::ID, task.into()), (attr::STARTED, V::Int(now_ms()))];
        attrs.extend(raw["description"].as_str().map(|d| (attr::TITLE, d.into())));
        attrs.extend(call.map(|call| (attr::CALL, V::from(call))));
        if kind == JobKind::Subagent { attrs.extend(tool_use_id.map(|tool| (AGENT_TOOL_ID, tool.into()))); }
        if kind == JobKind::Shell {
            attrs.push((attr::CANCELLABLE, false.into()));
        }
        let job = if kind == JobKind::Subagent && let Some(job) = tool_use_id.and_then(|id| self.jobs.get(id)).copied() {
            self.w().set(job, attr::ID, task)?;
            if let Some(tool) = tool_use_id { self.w().set(job, AGENT_TOOL_ID, tool)?; }
            job
        } else {
            self.w().insert(scope, E::Job, attrs, "")?
        };
        if kind == JobKind::Subagent {
            if let Some(run) = run_id { self.w().set(job, AGENT_RUN_ID, run)?; }
            self.subagents.entry(task.to_owned()).or_default().push(AgentExecution {
                job, terminal: None, tool: tool_use_id.map(str::to_owned), run: run_id.map(str::to_owned),
            });
        }
        self.jobs.insert(task.to_owned(), job);
        if kind == JobKind::Shell {
            self.shell_tasks.insert(task.to_owned(), ShellTask { cursor: None, node: job, text: String::new(), ended: false, summary: None });
        }
        if let Some(id) = tool_use_id {
            self.jobs.insert(id.to_owned(), job);
        }
        Ok(())
    }

    pub(super) fn shell_tasks(&self, force_final: bool) -> Vec<ShellPoll> {
        self.shell_tasks.iter().map(|(task, shell)| ShellPoll { cursor: shell.cursor.clone(), task: task.clone(), node: shell.node, final_read: force_final || shell.ended }).collect()
    }

    pub(super) fn shell_output(&mut self, poll: ShellPoll, text: Option<String>) -> Result<()> {
        let Some(shell) = self.shell_tasks.get_mut(&poll.task).filter(|shell| shell.node == poll.node) else { return Ok(()) };
        let writer = DomWriter::new(&*self.sink);
        if poll.final_read {
            let mut text = text.unwrap_or_else(|| shell.text.clone());
            if let Some(summary) = &shell.summary {
                if !text.is_empty() && !text.ends_with('\n') { text.push('\n'); }
                text.push_str(summary);
            }
            let needs_newline = !text.is_empty() && !text.ends_with('\n');
            if text != shell.text { writer.set_text(shell.node, text)?; }
            if !shell.ended { writer.close(shell.node, JobStatus::Cancelled)?; }
            self.terminal_tasks.entry(poll.task.clone()).or_insert_with(|| TerminalTask::new(JobStatus::Cancelled)).needs_newline = needs_newline;
            self.shell_tasks.remove(&poll.task);
        }
        Ok(())
    }

    pub(super) fn shell_live_output(&mut self, poll: ShellPoll, chunk: task_output::Chunk) -> Result<()> {
        let Some(shell) = self.shell_tasks.get_mut(&poll.task) else { return Ok(()) };
        if shell.ended || shell.node != poll.node || shell.cursor != poll.cursor { return Ok(()) }
        let writer = DomWriter::new(&*self.sink);
        if chunk.append && shell.text.len() + chunk.text.len() <= task_output::LIMIT {
            if !chunk.text.is_empty() {
                writer.append(shell.node, &chunk.text)?;
                shell.text.push_str(&chunk.text);
            }
        } else {
            // Leave headroom after compaction so each small append stays a small journal record.
            let text = if chunk.append {
                let joined = format!("{}{}", shell.text, chunk.text);
                task_output::suffix(&joined, task_output::LIMIT / 2).to_owned()
            } else {
                chunk.text
            };
            if text != shell.text {
                writer.set_text(shell.node, &text)?;
                shell.text = text;
            }
        }
        shell.cursor = Some(chunk.cursor);
        Ok(())
    }

    pub fn subagent_status(&self, id: &str) -> Option<JobStatus> {
        self.subagents.contains_key(id).then(|| self.terminal_tasks.get(id).map_or(JobStatus::Running, |terminal| terminal.status))
    }

    pub fn workflow_member(&self, id: &str) -> Option<workflow::Snapshot> {
        let (task, index) = id.split_once('#')?;
        self.workflows.get(task).and_then(|workflow| workflow.member(index.parse().ok()?))
            .or_else(|| self.native.workflow_members.get(id).map(|(_, member)| member.clone()))
    }

    fn on_workflow_progress(&mut self, task: &str, raw: &Value) -> Result<()> {
        if let Some(workflow) = self.workflows.get_mut(task) {
            workflow.progress(&DomWriter::new(&*self.sink), task, raw)?;
        }
        Ok(())
    }

    fn workflow_launch(&mut self, raw: &Value, blocks: &[Value]) -> Result<()> {
        let output = &raw["tool_use_result"];
        if output["taskType"] != workflow::TASK_TYPE { return Ok(()) }
        let (Some(task), Some(run)) = (output["taskId"].as_str(), output["runId"].as_str().filter(|run| workflow::safe_id(run))) else { return Ok(()) };
        let Some(workflow) = self.workflows.get_mut(task) else { return Ok(()) };
        if let Some(tool) = workflow.tool.as_deref() && blocks.iter().any(|block| {
            block["type"] == "tool_result" && block["tool_use_id"] == tool && block["is_error"] != true
        }) {
            workflow.set_run(&DomWriter::new(&*self.sink), run)?;
        }
        Ok(())
    }

    pub fn transcript_tool(&self, id: &str) -> Option<&str> {
        match self.subagents.get(id) {
            Some(runs) => runs.last()?.tool.as_deref(),
            None => self.native.agent_tools.get(id)?.last()?.tool.as_deref(),
        }
    }

    pub fn subagent_tool(&self, id: &str) -> Option<&str> {
        self.subagents.get(id)?.last()?.tool.as_deref()
    }

    fn end_task(&mut self, task: Option<&str>, status: JobStatus, summary: Option<&str>) -> Result<()> {
        let Some(task) = task else { return Ok(()) };
        let Some(job) = self.jobs.get(task).copied() else { return Ok(()) };
        if let Some(tool) = self.foreground_agents.remove(task) && let Some(call) = self.calls.get_mut(&tool) {
            call.job = None;
        }
        let first_terminal = !self.terminal_tasks.contains_key(task);
        if first_terminal {
            if let Some(workflow) = self.workflows.get_mut(task) {
                workflow.close(&DomWriter::new(&*self.sink), status)?;
            }
            self.w().close(job, status)?;
            self.terminal_tasks.insert(task.to_owned(), TerminalTask::new(status));
        }
        let terminal = self.terminal_tasks.get_mut(task).expect("terminal task recorded above");
        let summary = summary.filter(|s| !s.is_empty() && !terminal.received_summary);
        if let Some(shell) = self.shell_tasks.get_mut(task) {
            shell.ended = true;
            if let Some(summary) = summary { shell.summary = Some(summary.to_owned()); }
        } else if let Some(summary) = summary {
            let writer = DomWriter::new(&*self.sink);
            if terminal.needs_newline {
                writer.append(job, format!("\n{summary}"))?;
            } else {
                writer.append(job, summary)?;
            }
        }
        terminal.received_summary |= summary.is_some();
        Ok(())
    }

    fn on_stream(&mut self, event: &Value) -> Result<()> {
        let index = event["index"].as_u64().and_then(|i| usize::try_from(i).ok());
        match (event["type"].as_str().unwrap_or_default(), index) {
            ("message_start", _) => {
                self.current_turn()?;
                let (message_id, model) = (event["message"]["id"].as_str().unwrap_or_default().to_owned(), event["message"]["model"].as_str().map(str::to_owned));
                self.context_usage = Value::Null;
                self.merge_context_usage(&event["message"]["usage"]);
                self.stream = Some(Streaming { message_id, model, blocks: Vec::new(), finalized: 0 });
                self.publish_context()?;
            }
            ("message_delta", _) if self.stream.is_some() && event["usage"].is_object() => {
                self.merge_context_usage(&event["usage"]);
                self.publish_context()?;
            }
            ("content_block_start", Some(index)) if event.get("content_block").is_some() => {
                let (Some(turn), Some(stream)) = (self.turn(), &self.stream) else { return Ok(()) };
                let (block, model) = (&event["content_block"], stream.model.clone());
                let block = match block_kind(block) {
                    "" => None,
                    "tool_use" => Some(self.open_call(turn, block["id"].as_str().unwrap_or_default(), block["name"].as_str().unwrap_or_default(), "")?),
                    kind => Some(self.open_message(turn, kind, model, block[kind].as_str().unwrap_or_default())?),
                };
                if let Some(stream) = &mut self.stream {
                    stream.blocks.resize(stream.blocks.len().max(index), None);
                    stream.blocks.push(block);
                }
            }
            ("content_block_delta", Some(index)) => {
                let Some(Some(block)) = self.stream.as_mut().and_then(|s| s.blocks.get_mut(index)) else { return Ok(()) };
                let delta = &event["delta"];
                let field = match (delta["type"].as_str(), block.kind) {
                    (Some("text_delta"), "text") => "text",
                    (Some("thinking_delta"), "thinking") => "thinking",
                    (Some("input_json_delta"), "tool_use") => "partial_json",
                    _ => return Ok(()),
                };
                let text = delta[field].as_str().unwrap_or_default();
                if !text.is_empty() {
                    block.streamed = true;
                    let target = block.target;
                    self.w().append(target, text)?;
                }
            }
            ("content_block_stop", Some(index)) => {
                let block = self.stream.as_ref().and_then(|s| s.blocks.get(index)).copied().flatten();
                if let Some(block) = block.filter(|b| b.kind != "tool_use") {
                    self.finish_message(block.node)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn open_message(&mut self, turn: NodeId, kind: &'static str, model: Option<String>, text: &str) -> Result<StreamBlock> {
        let mut attrs = vec![(attr::ROLE, V::from(Role::Assistant)), (attr::STATUS, MessageStatus::Streaming.into())];
        attrs.extend((kind == "thinking").then(|| (attr::KIND, MessageKind::Thinking.into())));
        attrs.extend(model.map(|m| (attr::MODEL, m.into())));
        let node = self.w().insert(turn, E::Message, attrs, text)?;
        self.ledger.open(Key::Message(node), node);
        Ok(StreamBlock { kind, node, target: node, streamed: false })
    }

    fn finish_message(&mut self, node: NodeId) -> Result<()> {
        match self.ledger.take(&Key::Message(node)) {
            Some(_) => self.w().set(node, attr::STATUS, MessageStatus::Done),
            None => Ok(()),
        }
    }

    fn open_call(&mut self, turn: NodeId, id: &str, tool: &str, input: &str) -> Result<StreamBlock> {
        let attrs = [(attr::TOOL, V::from(tool)), (attr::CALL_ID, id.into()), (attr::STATUS, CallStatus::Running.into()), (attr::STARTED, V::Int(now_ms()))];
        let call = self.w().insert(turn, E::Call, attrs, "")?;
        let input = self.w().insert(call, E::Input, [(attr::FORMAT, "json")], input)?;
        self.ledger.open(Key::Call(id.to_owned()), call);
        self.calls.insert(id.to_owned(), Call { node: call, tool: tool.into(), input: Value::Null, job: None, task: None });
        Ok(StreamBlock { kind: "tool_use", node: call, target: input, streamed: false })
    }

    fn complete_call(&mut self, call: NodeId, block: &Value, uuid: Option<&str>) -> Result<()> {
        let (id, tool, input) = (block["id"].as_str().unwrap_or_default(), block["name"].as_str().unwrap_or_default(), &block["input"]);
        if let Some(uuid) = uuid {
            self.w().set(call, UUID_ATTR, uuid)?;
        }
        if self.app_capabilities.capture && tool.starts_with("mcp__") && let Some(entry) = self.calls.get_mut(id) {
            entry.input = input.clone();
        }
        if let Some(title) = call_title(input) {
            self.w().set(call, attr::TITLE, title)?;
        }
        if let Some(entry) = self.calls.get_mut(id) {
            entry.task = TaskProjection::from_call(tool, input);
        }
        if !SUBAGENT_TOOLS.contains(&tool) || self.jobs.contains_key(id) {
            return Ok(());
        }
        let mut attrs = vec![(attr::KIND, V::from(JobKind::Subagent)), (attr::STATUS, JobStatus::Running.into()), (attr::CALL, call.into()), (attr::STARTED, V::Int(now_ms()))];
        attrs.extend(input["subagent_type"].as_str().map(|a| (attr::AGENT, a.into())));
        attrs.extend(input["description"].as_str().map(|d| (attr::TITLE, d.into())));
        let job = self.w().insert(call, E::Job, attrs, "")?;
        self.jobs.insert(id.to_owned(), job);
        if input["run_in_background"] != true
            && let Some(entry) = self.calls.get_mut(id)
        {
            entry.job = Some(job);
        }
        Ok(())
    }

    fn on_assistant(&mut self, raw: &Value) -> Result<()> {
        let body = &raw["message"];
        let blocks = body["content"].as_array().map_or(&[][..], Vec::as_slice);
        if let Some(parent) = raw["parent_tool_use_id"].as_str() {
            let Some(job) = self.jobs.get(parent).copied() else { return Ok(()) };
            for text in blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).filter(|t| !t.is_empty()) {
                self.w().append(job, format!("{text}\n"))?;
            }
            return Ok(());
        }
        let turn = self.current_turn()?;
        if !body.is_object() {
            return Ok(());
        }
        let (message_id, uuid) = (body["id"].as_str().unwrap_or_default(), raw["uuid"].as_str());
        for block in blocks {
            let kind = block_kind(block);
            if kind.is_empty() {
                self.w().ext(turn, HARNESS, &format!("block:{}", block["type"].as_str().unwrap_or_default()), block)?;
                continue;
            }
            let text = if kind == "tool_use" { block["input"].to_string() } else { block[kind].as_str().unwrap_or_default().to_owned() };
            let guidance = (kind == "text" && (raw["error"].is_string() || body["model"] == "<synthetic>"))
                .then(|| self.version_guidance(&text))
                .flatten();
            let rewritten = guidance.is_some();
            let text = guidance.unwrap_or(text);
            self.version_warning |= rewritten;
            let node = match self.next_streamed(message_id, kind) {
                Some(streamed) => {
                    if rewritten || (!streamed.streamed && !text.is_empty()) {
                        self.w().set_text(streamed.target, text)?;
                    }
                    streamed.node
                }
                None if kind == "tool_use" => self.open_call(turn, block["id"].as_str().unwrap_or_default(), block["name"].as_str().unwrap_or_default(), &text)?.node,
                None => self.open_message(turn, kind, body["model"].as_str().map(str::to_owned), &text)?.node,
            };
            if let Some(uuid) = uuid {
                let cursor = self.allocate_cursor(turn, node)?;
                self.native.assistant_cursors.insert(uuid.to_owned(), cursor);
            }
            if kind == "tool_use" {
                self.complete_call(node, block, uuid)?;
            } else {
                if let Some(uuid) = uuid {
                    self.w().set(node, attr::ID, uuid)?;
                }
                self.finish_message(node)?;
            }
        }
        if self.session.resume_at.is_some() && let Some(uuid) = uuid.filter(|uuid| uuid::Uuid::parse_str(uuid).is_ok()) {
            self.record_resume_at(Some(uuid))?;
        }
        Ok(())
    }

    fn next_streamed(&mut self, message_id: &str, kind: &str) -> Option<StreamBlock> {
        let stream = self.stream.as_mut().filter(|s| s.message_id == message_id)?;
        while stream.blocks.get(stream.finalized).is_some_and(Option::is_none) {
            stream.finalized += 1;
        }
        let block = stream.blocks.get(stream.finalized).copied().flatten().filter(|b| b.kind == kind)?;
        stream.finalized += 1;
        Some(block)
    }

    fn on_user(&mut self, raw: &Value) -> Result<Option<Output>> {
        if raw["parent_tool_use_id"].is_null()
            && let Some(uuid) = raw["uuid"].as_str().filter(|uuid| self.steers.contains_key(*uuid) && acknowledged_prompt("user", raw, uuid))
        {
            return self.finish_steer(uuid, MessageStatus::Done).map(|()| None);
        }
        let content = &raw["message"]["content"];
        if !raw["parent_tool_use_id"].is_null() || raw["isReplay"] == true || content.is_null() {
            return Ok(None);
        }
        if let Some(compaction) = self.open_compaction.filter(|_| raw["isCompactSummary"] == true) {
            self.open_compaction = None;
            self.w().set_text(compaction, content_text(content).unwrap_or_else(|| content.to_string()))?;
            return Ok(None);
        }
        let Some(blocks) = content.as_array() else { return self.ext("user", raw).map(|()| None) };
        // The structured output belongs to a single tool call. Batched results carry their own text.
        let single_result = blocks.iter().filter(|block| block["type"] == "tool_result").count() == 1;
        let structured = if single_result { &raw["tool_use_result"] } else { &Value::Null };
        let mut rest = Vec::new();
        let mut candidates = Vec::new();
        self.workflow_launch(raw, blocks)?;
        for block in blocks {
            if block["type"] == "tool_result" {
                if blocks.len() == 1 && raw["tool_use_result"]["status"] == "async_launched" && raw["tool_use_result"]["isAsync"] == true
                    && let Some(tool) = block["tool_use_id"].as_str()
                    && self.foreground_agents.values().any(|id| id == tool)
                {
                    self.agent_backgrounded(tool);
                }
                if let Some(candidate) = self.on_tool_result(block, structured, raw["uuid"].as_str())? { candidates.push(candidate); }
            } else {
                rest.push(block.clone());
            }
        }
        if !rest.is_empty() {
            let mut raw = raw.clone();
            raw["message"]["content"] = Value::Array(rest);
            if let Some(output) = raw.get_mut("tool_use_result") { apps::strip_reference(output); }
            self.ext("user", &raw)?;
        }
        Ok((!candidates.is_empty()).then_some(Output::Apps(candidates)))
    }

    fn on_tool_result(&mut self, block: &Value, structured: &Value, uuid: Option<&str>) -> Result<Option<Candidate>> {
        let mut block = block.clone();
        apps::strip_reference(&mut block);
        let id = block["tool_use_id"].as_str().unwrap_or_default();
        let Some(call) = self.calls.get_mut(id) else { return self.ext("tool_result", &block).map(|()| None) };
        let candidate = (self.app_capabilities.capture && call.tool.starts_with("mcp__")).then(|| (call.tool.clone(), std::mem::take(&mut call.input)));
        let (node, job, task) = (call.node, call.job, call.task.take());
        let content = &block["content"];
        let (text, json) = match content_text(content) {
            _ if content.is_null() => (String::new(), false),
            Some(text) => (text, false),
            None => (content.to_string(), true),
        };
        let mut attrs = Vec::new();
        let w = DomWriter::new(&*self.sink);
        let mut is_error = block["is_error"] == true;
        if task.is_some() && !structured.is_null() {
            attrs.push((tasks::STRUCTURED_RESULT, structured.to_string().into()));
        }
        if !is_error && let (Some(turn), Some(task)) = (self.turn(), task) {
            is_error = match block.get("is_error") {
                None | Some(Value::Bool(false)) => {
                    self.native.lists.apply(&w, self.ledger.session, turn, task, structured, &text)?.record(&mut attrs)
                }
                _ => true,
            };
        }
        attrs.push((attr::IS_ERROR, V::Bool(is_error)));
        attrs.extend(uuid.map(|uuid| (UUID_ATTR, uuid.into())));
        attrs.extend(json.then(|| (attr::FORMAT, "json".into())));
        let result = w.insert(node, E::Result, attrs, text)?;
        if uuid.is_some() && let Some(turn) = self.turn() { self.allocate_cursor(turn, result)?; }
        self.w().close(node, if is_error { CallStatus::Error } else { CallStatus::Done })?;
        self.ledger.take(&Key::Call(id.to_owned()));
        let status = if is_error { JobStatus::Error } else { JobStatus::Done };
        if let Some(task) = self.foreground_agents.iter().find_map(|(task, tool)| (tool == id).then(|| task.clone())) {
            self.end_task(Some(&task), status, None)?;
        } else if let Some(job) = job { self.w().close(job, status)?; }
        Ok(candidate.filter(|_| !is_error).map(|(tool, input)| Candidate {
            server_tools: self.app_capabilities.direct_call,
            result, tool, input, output: apps::tool_output(if structured.is_null() { content } else { structured }),
        }))
    }

    pub fn app_capabilities(&self) -> apps::Capabilities { self.app_capabilities }

    pub fn seed_app_capabilities(&mut self, capabilities: &Value) { self.app_capabilities.add(capabilities); }

    pub fn in_plan(&self) -> bool { self.session.mode == Some(SessionMode::Plan) }

    fn record_rate_limit(&self, info: &Value, detail: Option<&str>) -> Result<()> {
        let overage_allowed = matches!(info["overageStatus"].as_str(), Some("allowed" | "allowed_warning"))
            || info["isUsingOverage"] == true || info["overageInUse"] == true;
        if detail.is_none() && (info["status"] != "rejected" || overage_allowed) {
            return Ok(());
        }
        let window = match info["rateLimitType"].as_str() {
            Some("five_hour") => "5-hour",
            Some("seven_day") => "7-day",
            Some("seven_day_opus") => "7-day Opus",
            Some("seven_day_sonnet") => "7-day Sonnet",
            Some("overage") => "overage",
            Some(other) => other,
            None => "API",
        };
        let status = info["status"].as_str().unwrap_or("rejected");
        let failure = detail.and_then(rate_failure);
        let relative_reset = failure.and_then(|(_, delay)| delay).and_then(|delay| now_ms().div_euclid(1_000).checked_add(delay));
        let reset = ["resetsAt", "overageResetsAt"].iter().filter_map(|key| info[*key].as_i64()).chain(relative_reset).max();
        let mut attrs = vec![(attr::HARNESS, V::from(HARNESS)), (attr::TYPE, "rate_limit".into()),
            ("window", window.into()), ("status", status.into())];
        attrs.extend(reset.map(|time| ("reset_at", time.into())));
        attrs.extend(failure.map(|(kind, _)| ("failure", kind.into())));
        let mut text = match failure {
            Some(("overloaded", _)) => "Claude API is overloaded (529)".to_owned(),
            Some(("rate_limited", _)) => format!("Claude {window} rate limit reached"),
            _ => format!("Claude {window} limit: {}", status.replace('_', " ")),
        };
        if let Some(time) = reset {
            text.push_str(&format!(" (resets at Unix time {time})"));
        }
        if let Some(detail) = detail {
            text.push_str(&format!(" — {detail}"));
        }
        let parent = self.turn().unwrap_or(self.ledger.session);
        self.w().insert(parent, E::Ext, attrs, text)?;
        Ok(())
    }

    pub fn configure_context(&mut self, config: &SessionConfig) {
        let variable = |name: &str| config.env.get(name).cloned().or_else(|| std::env::var(name).ok());
        self.compact_window = variable("CLAUDE_CODE_AUTO_COMPACT_WINDOW").as_deref().and_then(token_window);
        self.compact_percent = variable("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE")
            .and_then(|value| value.parse::<i64>().ok()).filter(|value| (1..=100).contains(value));
    }

    fn context_model(&self) -> Option<&str> {
        self.stream.as_ref().and_then(|stream| stream.model.as_deref()).or(self.session.model.as_deref())
    }

    fn result_context_window(&mut self, models: &Value) {
        let Some(models) = models.as_object() else { return };
        let measured = self.context_model();
        let window = measured.and_then(|model| Some((model, models.get(model)?)))
            .or_else(|| {
                let streamed_model = self.stream.as_ref().and_then(|stream| stream.model.as_deref());
                if streamed_model.is_some() || models.len() != 1 { return None }
                let (key, usage) = models.iter().next()?;
                Some((measured.unwrap_or(key), usage))
            });
        if let Some((model, usage)) = window
            && let Some(value) = usage["contextWindow"].as_i64().filter(|&value| value > 0)
        {
            self.context_window = Some((model.to_owned(), value));
        }
    }

    fn clear_turn_reporting(&mut self) {
        self.context = None;
        self.context_usage = Value::Null;
    }

    fn merge_context_usage(&mut self, usage: &Value) {
        fn merge_counts(current: &mut Value, sample: &Value) {
            for (_, key) in USAGE {
                if let Some(tokens) = sample[key].as_i64().filter(|n| *n >= 0) {
                    current[key] = tokens.into();
                }
            }
        }
        merge_counts(&mut self.context_usage, usage);
        if let Some(iterations) = usage["iterations"].as_array() {
            let latest = iterations.iter().enumerate().rev().find(|(_, sample)| sample["type"] == "message");
            if let Some((index, sample)) = latest {
                if self.context_usage["iteration_index"].as_u64() != Some(index as u64) {
                    self.context_usage["iteration"] = Value::Null;
                    self.context_usage["iteration_index"] = index.into();
                }
                merge_counts(&mut self.context_usage["iteration"], sample);
            }
        }
        for key in ["ephemeral_5m_input_tokens", "ephemeral_1h_input_tokens"] {
            if let Some(tokens) = usage["cache_creation"][key].as_i64() {
                self.context_usage["cache_creation"][key] = tokens.into();
            }
        }
    }

    fn publish_context(&mut self) -> Result<()> {
        let Some(turn) = self.turn() else { return Ok(()) };
        let usage = &self.context_usage;
        let sample = if usage["iteration_index"].is_number() { &usage["iteration"] } else { usage };
        let Some(used) = USAGE.iter().filter_map(|(_, key)| sample[key].as_i64()).reduce(i64::saturating_add) else {
            if let Some(node) = self.context {
                self.w().remove(node)?;
                self.context = None;
            }
            return Ok(());
        };
        let model_window = self.context_window.as_ref()
            .filter(|(model, _)| self.context_model().is_none_or(|name| name == model))
            .map(|(_, window)| *window);
        let mut text = match model_window {
            Some(window) => format!("{used} / {window} context tokens"),
            None => format!("{used} context tokens"),
        };
        for (key, label) in [("ephemeral_5m_input_tokens", "5-minute"), ("ephemeral_1h_input_tokens", "1-hour")] {
            if let Some(tokens) = usage["cache_creation"][key].as_i64().filter(|&tokens| tokens > 0) {
                text.push_str(&format!(", {tokens} {label} cache tokens"));
            }
        }
        let window = match (model_window, self.compact_window) {
            (Some(model), Some(configured)) => Some(model.min(configured)),
            (model, configured) => model.or(configured),
        };
        if let Some((window, percentage)) = window.zip(self.compact_percent) {
            let target = window.saturating_mul(percentage) / 100;
            text.push_str(&format!(", configured auto-compact target {target} tokens"));
        } else if let Some(window) = window.filter(|_| self.compact_window.is_some()) {
            text.push_str(&format!(", auto-compact window {window} tokens"));
        }
        if let Some(node) = self.context {
            return self.w().set_text(node, text);
        }
        self.context = Some(self.w().insert(turn, E::Ext,
            [(attr::HARNESS, HARNESS), (attr::TYPE, "Context usage")], text)?);
        Ok(())
    }

    fn on_result(&mut self, raw: &Value) -> Result<()> {
        let echoed = result_prompts(raw);
        let matches_turn = |id: &str| self.active_prompts.contains(id) || self.steers.contains_key(id);
        if echoed.clone().next().is_some() && !echoed.clone().any(matches_turn) {
            // A new native-initiated turn may have no local opening prompt. Even
            // then an ID from a completed turn cannot complete this one.
            if !self.active_prompts.is_empty() || echoed.clone().any(|id| self.native.cursors.contains_key(id)) {
                return Ok(());
            }
        }
        // A result is a consumption receipt even while the interrupt is in flight.
        // Its acknowledgement only determines what happens to the unlisted queue.
        for uuid in echoed {
            self.finish_steer(uuid, MessageStatus::Done)?;
        }
        let Some(turn) = self.turn() else { return Ok(()) };
        let info = &raw["rate_limit_info"];
        let result_error = raw["is_error"] == true || raw["subtype"].as_str().is_some_and(|s| s.starts_with("error"));
        let errors = raw["errors"].as_array().into_iter().flatten().filter_map(Value::as_str)
            .chain(result_error.then(|| raw["result"].as_str()).flatten());
        let detail = errors.into_iter().find(|error| rate_failure(error).is_some());
        if info.is_object() || detail.is_some() {
            self.record_rate_limit(info, detail)?;
        }
        self.result_context_window(&raw["modelUsage"]);
        self.publish_context()?;
        let tokens = USAGE.iter().map(|&(name, key)| (name, raw["usage"][key].as_i64())).chain([(attr::DURATION_MS, raw["duration_ms"].as_i64())]);
        let mut attrs: Vec<(&str, V)> = tokens.filter_map(|(name, n)| Some((name, V::Int(n?)))).collect();
        attrs.extend(raw["total_cost_usd"].as_f64().map(|cost| (attr::COST, V::Float(cost))));
        attrs.extend(self.session.model.as_deref().map(|model| (attr::MODEL, model.into())));
        if !attrs.is_empty() {
            self.w().insert(turn, E::Usage, attrs, "")?;
        }
        let failed = raw["is_error"] == true || raw["subtype"].as_str().is_some_and(|s| s != "success");
        let status = if raw["terminal_reason"].as_str().is_some_and(|r| r.starts_with("aborted")) {
            TurnStatus::Cancelled
        } else {
            let mut version_warning = self.version_warning;
            if !version_warning && (failed || raw["terminal_reason"] == "api_error") {
                let errors = raw["errors"].as_array().into_iter().flatten();
                let guidance = std::iter::once(&raw["result"]).chain(errors).filter_map(Value::as_str).find_map(|error| self.version_guidance(error));
                if let Some(guidance) = guidance {
                    let attrs = [(attr::ROLE, V::from(Role::System)), (attr::KIND, MessageKind::Warning.into())];
                    self.w().insert(turn, E::Message, attrs, guidance)?;
                    version_warning = true;
                }
            }
            if failed || version_warning { TurnStatus::Error } else { TurnStatus::Done }
        };
        if self.session.resume_at.is_some() && !self.native.assistant_cursors.values().any(|cursor| cursor.turn == turn)
            && let Some(prompt) = self.native.cursors.iter().filter(|(id, cursor)| cursor.turn == turn && uuid::Uuid::parse_str(id).is_ok())
                .max_by_key(|(_, cursor)| (cursor.order, cursor.node)).map(|(id, _)| id.clone())
        {
            self.record_resume_at(Some(&prompt))?;
        }
        // Release the terminal turn immediately so queued native work owns a new
        // ledger turn. Keep the interrupt handshake bound to its original turn.
        if let Some(stop) = self.stopping.as_mut().filter(|stop| stop.turn == turn) {
            if matches!(stop.phase, StopPhase::AwaitingAck) {
                stop.phase = StopPhase::Result(status);
            } else {
                self.stopping = None;
                return self.end_turn(status, false);
            }
        }
        self.end_turn(status, true)
    }

    fn on_control(&mut self, raw: &Value) -> Result<Option<Output>> {
        let (request_id, request) = (raw["request_id"].as_str().unwrap_or_default(), &raw["request"]);
        let error = |e: String| Ok(Some(Output::Write(control_response(request_id, Err(e)))));
        match request["subtype"].as_str().unwrap_or_default() {
            _ if request.is_null() => error("missing request".to_owned()),
            "can_use_tool" => self.on_can_use_tool(request_id, request),
            "mcp_message" => {
                let server = request["server_name"].as_str().unwrap_or_default().to_owned();
                Ok(Some(Output::Mcp { request_id: request_id.to_owned(), server, message: request["message"].clone() }))
            }
            other => error(format!("unsupported control request `{other}`")),
        }
    }

    fn on_can_use_tool(&mut self, request_id: &str, request: &Value) -> Result<Option<Output>> {
        if self.turn().is_some_and(|turn| self.stop_pending(turn)) {
            let deny = json!({"behavior": "deny", "message": "The turn was interrupted."});
            return Ok(Some(Output::Write(control_response(request_id, Ok(deny)))));
        }
        let turn = self.current_turn()?;
        let (tool, input) = (request["tool_name"].as_str().unwrap_or_default(), &request["input"]);
        if tool == "Bash" && self.effective_approval_mode().as_deref() == Some("bypassPermissions")
            && let Some(reason) = removal_safety_reason(request)
        {
            let deny = json!({"behavior": "deny", "message": format!("The desktop declined this request in Bypass permissions mode. Claude reported: {reason}")});
            return Ok(Some(Output::Write(control_response(request_id, Ok(deny)))));
        }
        let call = request["tool_use_id"].as_str().and_then(|id| self.calls.get(id)).map(|c| c.node);
        let kind = match tool {
            "AskUserQuestion" => DecisionKind::Question,
            "ExitPlanMode" => DecisionKind::Plan,
            _ => DecisionKind::Approval,
        };
        let now = V::Int(now_ms());
        let base = |title: Option<String>| {
            let mut attrs = vec![(attr::KIND, V::from(kind)), (attr::STATUS, DecisionStatus::Waiting.into()), (attr::REQUEST_ID, request_id.into()), (attr::CREATED, now.clone())];
            attrs.extend(call.map(|call| (attr::CALL, V::from(call))));
            attrs.extend(title.map(|t| (attr::TITLE, t.into())));
            attrs
        };
        let asks: Vec<_> = match kind {
            DecisionKind::Question => input["questions"].as_array().into_iter().flatten().map(|q| {
                let mut attrs = base(q["header"].as_str().map(str::to_owned));
                let options = q["options"].as_array().into_iter().flatten();
                attrs.push((attr::OPTIONS, V::List(options.filter_map(|o| o["label"].as_str()).map(V::from).collect())));
                attrs.push((attr::MULTI, V::Bool(q["multiSelect"] == true)));
                (attrs, q["question"].as_str().unwrap_or_default().to_owned())
            }).collect(),
            DecisionKind::Plan => vec![(base(Some("Plan".to_owned())), input["plan"].as_str().unwrap_or_default().to_owned())],
            _ => {
                let mut attrs = base(Some(request["title"].as_str().map_or_else(|| format!("Allow {tool}?"), str::to_owned)));
                attrs.push((attr::OPTIONS, V::List(vec![answer::ALLOW_ONCE.into(), answer::ALLOW_SESSION.into(), answer::DENY.into()])));
                attrs.extend(request["decision_reason"].as_str().map(|r| ("x-claude-decision-reason", r.into())));
                attrs.extend(request["blocked_path"].as_str().map(|p| ("x-claude-blocked-path", p.into())));
                let text = request["description"].as_str().map_or_else(|| serde_json::to_string_pretty(input).unwrap_or_default(), str::to_owned);
                vec![(attrs, text)]
            }
        };
        let mut decisions = Vec::with_capacity(asks.len());
        for (attrs, text) in asks {
            let decision = self.w().insert(call.unwrap_or(turn), E::Decision, attrs, text)?;
            self.ledger.wait(decision);
            decisions.push((decision, None));
        }
        let suggestions = request.get("permission_suggestions").filter(|s| !s.is_null()).cloned();
        let pending = Pending { request_id: request_id.to_owned(), kind, tool: tool.to_owned(), input: input.clone(), suggestions, decisions };
        if pending.decisions.is_empty() {
            return Ok(Some(Output::Write(control_response(request_id, Ok(permission_response(&pending))))));
        }
        self.pending.push(pending);
        self.w().set(turn, attr::STATUS, TurnStatus::Waiting)?;
        Ok(None)
    }

    fn on_cancel(&mut self, request_id: &str) -> Result<()> {
        let Some(at) = self.pending.iter().position(|p| p.request_id == request_id) else { return Ok(()) };
        for (decision, _) in self.pending.remove(at).decisions.into_iter().filter(|(_, answered)| answered.is_none()) {
            self.w().close(decision, DecisionStatus::Cancelled)?;
            self.ledger.answered(decision);
        }
        self.resume_turn()
    }

    fn resume_turn(&mut self) -> Result<()> {
        match self.turn() {
            Some(turn) if self.pending.is_empty() => self.w().set(turn, attr::STATUS, TurnStatus::Running),
            _ => Ok(()),
        }
    }

    pub fn answer(&mut self, decision: NodeId, answer: Answer) -> Result<Option<Value>> {
        let slot = |(at, p): (usize, &Pending)| p.decisions.iter().position(|(d, a)| *d == decision && a.is_none()).map(|slot| (at, slot));
        let (at, slot) = self.pending.iter().enumerate().find_map(slot).ok_or_else(|| Error::new(Errc::NotFound, format!("unknown decision {decision}")))?;
        let allowed: &[&str] = match self.pending[at].kind {
            DecisionKind::Approval => &[answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY],
            DecisionKind::Plan => &[answer::APPROVE, answer::EDIT, answer::REJECT],
            _ => &[],
        };
        if !allowed.is_empty() && !answer.values.first().is_some_and(|v| allowed.contains(&v.as_str())) {
            return fail(Errc::Protocol, format!("the answer must be one of {allowed:?}, got {:?}", answer.values));
        }
        let w = self.w();
        w.answer(decision, answer.values.clone(), &answer.by, answer.reason.as_deref())?;
        self.ledger.answered(decision);
        self.pending[at].decisions[slot].1 = Some(answer);
        if self.pending[at].decisions.iter().any(|(_, a)| a.is_none()) {
            return Ok(None);
        }
        let pending = self.pending.remove(at);
        let response = permission_response(&pending);
        if pending.kind == DecisionKind::Plan {
            if response["behavior"] == "allow" {
                // Claude can report the mode it restored before the user answers.
                if self.effective_approval_mode().is_none_or(|mode| mode == "plan") {
                    self.record_permission_mode("default")?;
                }
            } else {
                self.restore_plan = true;
            }
        }
        self.resume_turn()?;
        Ok(Some(control_response(&pending.request_id, Ok(response))))
    }

    fn ext(&mut self, kind: &str, raw: &Value) -> Result<()> {
        self.w().ext(self.turn().unwrap_or(self.ledger.session), HARNESS, kind, raw).map(drop)
    }
}

// Claude's wire format identifies safety checks but has no removal-specific code.
fn removal_safety_reason(request: &Value) -> Option<&str> {
    match request.get("decision_reason_type") {
        None => {} // Older CLI frames only carry the human-readable reason.
        Some(kind) if kind == "safetyCheck" || kind == "subcommandResults" => {}
        _ => return None,
    }
    if request.get("decision_reason_code").is_some() || request["classifier_approvable"] == true {
        return None;
    }
    request["decision_reason"].as_str().filter(|reason| {
        reason.starts_with("Dangerous rm operation ") || reason.starts_with("Dangerous rmdir operation ")
            || *reason == "This shell -c script runs rm and could not be checked"
            || *reason == "A permission rule denies a command in this shell -c script"
    })
}

fn permission_response(pending: &Pending) -> Value {
    let first = pending.decisions.first().and_then(|(_, a)| a.as_ref());
    let value = first.and_then(|a| a.values.first()).map_or("", String::as_str);
    let reason = first.and_then(|a| a.reason.as_deref());
    let mut input = pending.input.clone();
    match (pending.kind, value) {
        (DecisionKind::Approval, answer::ALLOW_SESSION) => {
            let mut rules = pending.suggestions.clone().unwrap_or_else(|| json!([{"type": "addRules", "rules": [{"toolName": pending.tool}], "behavior": "allow"}]));
            rules.as_array_mut().into_iter().flatten().filter_map(serde_json::Value::as_object_mut).for_each(|rule| drop(rule.insert("destination".into(), "session".into())));
            return json!({"behavior": "allow", "updatedInput": input, "updatedPermissions": rules});
        }
        (DecisionKind::Approval, answer::ALLOW_ONCE) | (DecisionKind::Plan, answer::APPROVE) => {}
        (DecisionKind::Approval, _) => return json!({"behavior": "deny", "message": reason.unwrap_or("The user denied this tool call.")}),
        (DecisionKind::Plan, answer::EDIT) => {
            if let (Some(plan), Some(object)) = (reason, input.as_object_mut()) {
                object.insert("plan".into(), plan.into());
            }
        }
        (DecisionKind::Plan, _) => return json!({"behavior": "deny", "message": reason.unwrap_or("The user rejected the plan.")}),
        _ => {
            let questions = pending.input["questions"].as_array();
            let mut answers = serde_json::Map::new();
            for (at, (_, answer)) in pending.decisions.iter().enumerate() {
                if let (Some(question), Some(answer)) = (questions.and_then(|q| q.get(at)?["question"].as_str()), answer) {
                    answers.insert(question.to_owned(), answer.values.join(", ").into());
                }
            }
            if let Some(object) = input.as_object_mut() {
                object.insert("answers".into(), Value::Object(answers));
            }
        }
    }
    json!({"behavior": "allow", "updatedInput": input})
}

#[cfg(test)]
mod tests {
    #[test]
    fn removal_warnings_respect_native_reason_metadata() {
        let reason = "Dangerous rmdir operation on system root";
        for kind in ["safetyCheck", "subcommandResults"] {
            assert_eq!(removal_safety_reason(&json!({"decision_reason_type":kind, "classifier_approvable":false, "decision_reason":reason})), Some(reason));
        }
        for frame in [
            json!({"decision_reason_type":"hook", "decision_reason":reason}),
            json!({"decision_reason_type":"rule", "decision_reason":reason}),
            json!({"decision_reason_type":"safetyCheck", "classifier_approvable":true, "decision_reason":reason}),
            json!({"decision_reason_code":"outside_reads_blocked", "decision_reason":reason}),
            json!({"decision_reason":"Rule text mentions Dangerous rm operation on system root"}),
        ] {
            assert_eq!(removal_safety_reason(&frame), None);
        }
    }

    fn owner_prompt(text: &str) -> Prompt {
        Prompt { text: text.into(), by: "owner".into(), ..Default::default() }
    }

    #[cfg(unix)]
    #[test]
    fn live_shell_journals_deltas_between_bounded_compactions() {
        use std::io::Write;
        use omgui_core::Op;

        let temp = tempfile::tempdir().unwrap();
        let config = SessionConfig {
            session_id: "shell-journal".into(),
            cwd: temp.path().to_owned(),
            env: [("CLAUDE_CODE_TMPDIR".into(), "logs".into())].into(),
            ..Default::default()
        };
        let directory = temp.path().join("logs").join(format!("claude-{}", unsafe { libc::getuid() })).join("project/s/tasks");
        std::fs::create_dir_all(&directory).unwrap();
        let mut file = std::fs::File::create(directory.join("job.output")).unwrap();
        let limit = task_output::LIMIT;
        file.write_all(&vec![b'x'; limit]).unwrap();
        let root = task_output::Root::discover(&config).unwrap();
        let sink = Arc::new(omgui_core::MemorySink::new());
        let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
        mapper.open_turn(&owner_prompt("shell"), "turn").unwrap();
        mapper.on_task_started("job", &json!({"task_type":"local_bash"})).unwrap();
        let poll_once = |mapper: &mut Mapper| {
            let poll = mapper.shell_tasks(false).pop().unwrap();
            let chunk = root.read("s", "job", false, poll.cursor.as_ref()).unwrap();
            mapper.shell_live_output(poll, chunk).unwrap();
            assert!(mapper.shell_tasks["job"].text.len() <= limit);
        };
        poll_once(&mut mapper);
        let before = sink.patches().len();
        let line = "y".repeat(128);
        for _ in 0..2049 {
            file.write_all(line.as_bytes()).unwrap();
            poll_once(&mut mapper);
        }
        poll_once(&mut mapper);
        let patches = sink.patches();
        let updates = &patches[before..];
        let mut appends = 0;
        let mut replacements = 0;
        let mut bytes = 0;
        for patch in updates {
            match &patch.op {
                Op::Append { text } => {
                    assert_eq!(text, &line);
                    appends += 1;
                    bytes += text.len();
                }
                Op::Set { name, value: Some(V::Str(text)) } if name == omgui_core::schema::TEXT => {
                    assert_eq!(text.len(), limit / 2);
                    replacements += 1;
                    bytes += text.len();
                }
                other => panic!("unexpected shell patch {other:?}"),
            }
        }
        assert_eq!((appends, replacements), (2047, 2));
        assert!(bytes <= 2 * 2049 * line.len());
    }

    #[test]
    fn rewinding_a_resumed_agent_restores_the_surviving_execution() {
        for reopen in [false, true] {
            let sink = Arc::new(omgui_core::MemorySink::new());
            let config = SessionConfig { session_id: "agent-rewind".into(), ..Default::default() };
            let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
            let start = |mapper: &mut Mapper, tool: &str, run: &str| {
                mapper.handle(json!({"type":"system","subtype":"task_started","task_type":"local_agent",
                    "task_id":"agent","tool_use_id":tool,"run_id":run})).unwrap();
            };
            let terminal = |mapper: &mut Mapper, tool: &str, run: &str, status: &str| {
                mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":"agent",
                    "tool_use_id":tool,"run_id":run,"status":status})).unwrap();
            };
            mapper.open_turn(&owner_prompt("first"), "A").unwrap();
            start(&mut mapper, "tool-a", "run-a");
            let first = mapper.jobs["agent"];
            terminal(&mut mapper, "tool-a", "run-a", "completed");
            let summary = |mapper: &mut Mapper, task: &str, tool: &str| {
                mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":task,
                    "tool_use_id":tool,"status":"completed","summary":"Finished"})).unwrap();
            };
            summary(&mut mapper, "agent", "tool-a");
            mapper.on_task_started("other", &json!({"task_type":"local_agent","tool_use_id":"tool-other"})).unwrap();
            let other = mapper.jobs["other"];
            summary(&mut mapper, "other", "tool-other");
            mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
            let removed = mapper.open_turn(&owner_prompt("resume"), "B").unwrap();
            start(&mut mapper, "tool-b", "run-b");
            terminal(&mut mapper, "tool-b", "run-b", "failed");
            mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

            if reopen { mapper = Mapper::attach(sink.clone(), &sink.dom()).unwrap(); }
            mapper.after_rewind(removed, "earlier".into());
            assert_eq!(mapper.transcript_tool("agent"), Some("tool-a"));
            if !reopen {
                assert_eq!(mapper.jobs["agent"], first);
                assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Done));
            }
            summary(&mut mapper, "agent", "tool-a");
            summary(&mut mapper, "other", "tool-other");
            assert_eq!(sink.dom().get(first).unwrap().text, "Finished");
            assert_eq!(sink.dom().get(other).unwrap().text, "Finished");
            mapper.open_turn(&owner_prompt("resume again"), "C").unwrap();
            start(&mut mapper, "tool-b", "run-b");
            start(&mut mapper, "tool-c", "run-c");
            let current = mapper.jobs["agent"];
            assert_ne!(current, first);
            assert_eq!(mapper.subagent_tool("agent"), Some("tool-c"));
            terminal(&mut mapper, "tool-b", "run-b", "stopped");
            mapper.handle(json!({"type":"system","subtype":"task_notification","task_id":"agent","status":"failed"})).unwrap();
            assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Running));
            terminal(&mut mapper, "tool-c", "run-c", "stopped");
            assert_eq!(mapper.subagent_status("agent"), Some(JobStatus::Cancelled));
            let dom = sink.dom();
            assert_eq!(dom.get(current).unwrap().str_attr(attr::STATUS), Some(JobStatus::Cancelled.as_str()));
            assert_eq!(dom.get(first).unwrap().str_attr(attr::STATUS), Some(JobStatus::Done.as_str()));
        }
    }

    #[test]
    fn fork_and_rewind_resumption_treat_the_source_identity_differently() {
        use super::*;
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig { session_id: "fork-lineage".into(), ..Default::default() };
        Mapper::create(sink.clone(), &config).unwrap();
        let root = sink.dom().root().unwrap().id;
        DomWriter::new(&*sink).set(root, attr::NATIVE_ID, "source").unwrap();
        let source = sink.dom();
        let init = |id, parent| json!({"type":"system", "subtype":"init", "session_id":id, "parent_tool_use_id":parent});
        let mut fork = Mapper::attach(sink.clone(), &source).unwrap().expect_fork_init("source");
        fork.handle(json!({"type":"system","subtype":"init","session_id":"source","permissionMode":"plan"})).unwrap();
        fork.handle(json!({"type":"system","subtype":"status","session_id":"source","permissionMode":"plan"})).unwrap();
        fork.handle(json!({"type":"system","subtype":"session_title_changed","session_id":"source","title":"source title"})).unwrap();
        assert_eq!((fork.title_revision(), fork.permission_revision()), (0, 0));
        assert!(fork.confirmed_destination().is_none());
        assert_eq!(fork.input_session_id(), "default");
        fork.handle(init("nested", json!("subagent"))).unwrap();
        assert_eq!(fork.input_session_id(), "default");
        fork.handle(init("fork", Value::Null)).unwrap();
        fork.handle(init("source", Value::Null)).unwrap();
        assert_eq!(fork.input_session_id(), "fork");
        assert_eq!(sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("fork"));

        let resume_sink = Arc::new(omgui_core::MemorySink::from_dom(source.clone()));
        let mut resumed = Mapper::attach(resume_sink.clone(), &source).unwrap().preserve_native_id();
        resumed.handle(init("different", Value::Null)).unwrap();
        assert_eq!(resumed.state(), SessionState::Closed);
        assert_eq!(resume_sink.dom().root().unwrap().str_attr(attr::NATIVE_ID), Some("source"));
    }

    #[test]
    fn scoped_controls_require_the_confirmed_fork_destination_across_reopen() {
        use super::*;
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig { session_id: "branch".into(), ..Default::default() };
        let mut fork = Mapper::create(sink.clone(), &config).unwrap().expect_fork_init("source");
        let request = |id: Option<&str>| {
            let mut frame = json!({"type":"control_request", "request_id":"request",
                "request":{"subtype":"mcp_message","server_name":"test","message":{"method":"tools/call"}}});
            if let Some(id) = id { frame["session_id"] = json!(id); }
            frame
        };
        let check = |mapper: &mut Mapper, confirmed: bool| {
            for (id, accepted) in [(None, true), (Some("source"), false), (Some("foreign"), false), (Some("destination"), confirmed)] {
                let frame = request(id);
                assert_eq!(mapper.handle(frame.clone()).unwrap().is_some(), accepted);
                assert_eq!(mapper.accepts_frame("control_cancel_request", &frame), accepted);
            }
        };
        let init = || json!({"type":"system","subtype":"init","session_id":"destination"});
        check(&mut fork, false);
        fork.handle(init()).unwrap();
        check(&mut fork, true);
        let mut reopened = Mapper::attach(sink.clone(), &sink.dom()).unwrap().preserve_native_id();
        check(&mut reopened, false);
        reopened.handle(init()).unwrap();
        check(&mut reopened, true);
    }

    #[test]
    fn startup_retries_preserve_session_state_and_scope_native_history() {
        use super::*;
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig { session_id: "retry-state".into(), model: Some("chosen".into()), ..Default::default() };
        let mut mapper = Mapper::create(sink, &config).unwrap();
        let root = mapper.ledger.session;
        mapper.native.native_id = Some("original".into());
        mapper.native.uncompacted.push(root);
        mapper.active_prompts.insert("failed-attempt".into());
        mapper.mcp_auth_required.insert("pending".into());
        for reason in [StartupRetry::FreshSession, StartupRetry::LegacyMcp] {
            let next = mapper.for_retry(reason);
            assert_eq!(next.ledger.session, root);
            assert!(Arc::ptr_eq(&next.sink, &mapper.sink));
            assert_eq!(next.session.model.as_deref(), Some("chosen"));
            assert!(next.active_prompts.is_empty());
            assert!(next.mcp_auth_required.is_empty());
            match reason {
                StartupRetry::FreshSession => {
                    assert!(next.native_id().is_none());
                    assert!(next.native.uncompacted.is_empty());
                }
                StartupRetry::LegacyMcp => {
                    assert_eq!(next.native_id(), Some("original"));
                    assert_eq!(next.native.uncompacted, [root]);
                }
            }
        }
    }


    #[test]
    fn claude_rate_failure_distinguishes_proxy_cooldown_and_overload() {
        use super::rate_failure;
        assert_eq!(rate_failure("429: reset after 2h 15m."), Some(("rate_limited", Some(8_100))));
        assert_eq!(rate_failure("Reset after 1h2m3s"), Some(("rate_limited", Some(3_723))));
        assert_eq!(rate_failure("429: reset after 529s"), Some(("rate_limited", Some(529))));
        assert_eq!(rate_failure("HTTP 529: reset after 429s"), Some(("overloaded", Some(429))));
        assert_eq!(rate_failure("API Error: 429, service overloaded"), Some(("rate_limited", None)));
        assert_eq!(rate_failure("request 529 timed out"), None);
        assert_eq!(rate_failure("529 overloaded"), Some(("overloaded", None)));
        assert_eq!(rate_failure("error reference 14290"), None);
        for duration in ["5m 2h", "500ms", "1h 500ms", "1m2", "1hour", "2m.5s", "3m2x"] {
            assert_eq!(rate_failure(&format!("429: reset after {duration}")), Some(("rate_limited", None)), "{duration}");
        }
    }

    use super::*;

    #[test]
    fn shell_summary_is_written_once_on_either_side_of_the_final_read() {
        for drain_first in [false, true] {
            let sink = Arc::new(omgui_core::MemorySink::new());
            let config = SessionConfig { session_id: "shell-summary".into(), ..Default::default() };
            let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
            mapper.handle(json!({"type":"system","subtype":"task_started","task_id":"shell","task_type":"local_bash"})).unwrap();
            mapper.handle(json!({"type":"system","subtype":"task_updated","task_id":"shell","patch":{"status":"completed"}})).unwrap();
            let poll = mapper.shell_tasks(false).pop().unwrap();
            assert!(poll.final_read);
            let notification = json!({"type":"system","subtype":"task_notification","task_id":"shell","status":"failed","summary":"Command finished"});
            if !drain_first {
                mapper.handle(notification.clone()).unwrap();
            }
            mapper.shell_output(poll, Some("last line".into())).unwrap();
            mapper.handle(notification.clone()).unwrap();
            mapper.handle(notification).unwrap();
            let dom = sink.dom();
            let job = dom.iter().find(|node| node.kind == E::Job).unwrap();
            assert_eq!(job.text, "last line\nCommand finished");
            assert_eq!(job.str_attr(attr::STATUS), Some("done"));
        }
    }

    #[test]
    fn claude_task_plan_updates_only_when_its_tool_succeeds() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig { session_id: "task-list-fixture".into(), ..Default::default() };
        let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
        mapper.open_turn(&owner_prompt("plan"), "turn").unwrap();
        let use_tool = |mapper: &mut Mapper, id, name, input: Value| {
            mapper.handle(json!({"type":"assistant","message":{"id":id,"content":[
                {"type":"tool_use","id":id,"name":name,"input":input}
            ]}})).unwrap();
        };
        let tool_result = |mapper: &mut Mapper, id, text, failed| {
            mapper.handle(json!({"type":"user","message":{"content":[
                {"type":"tool_result","tool_use_id":id,"content":text,"is_error":failed}
            ]}})).unwrap();
        };

        use_tool(&mut mapper, "create", "TaskCreate", json!({"subject":"Test the plan"}));
        tool_result(&mut mapper, "create", "Task #1 created successfully: Test the plan", false);
        use_tool(&mut mapper, "update-rejected", "TaskUpdate", json!({"taskId":"1","status":"completed"}));
        tool_result(&mut mapper, "update-rejected", "Denied", true);
        let state = || sink.dom().iter().find(|node| node.kind == E::Todo)
            .and_then(|node| node.str_attr(attr::STATE).map(str::to_owned)).unwrap();
        assert_eq!(state(), TodoState::Pending.as_str());

        use_tool(&mut mapper, "update-accepted", "TaskUpdate", json!({"taskId":"1","status":"completed"}));
        tool_result(&mut mapper, "update-accepted", "Task updated", false);
        assert_eq!(state(), TodoState::Done.as_str());
        mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"id":"usage","usage":{"input_tokens":17}}}})).unwrap();
        mapper.handle(json!({"type":"result","subtype":"error","is_error":true,
            "result":"429 rate limit","modelUsage":{"model":{"contextWindow":200_000}}})).unwrap();
        assert_eq!(state(), TodoState::Done.as_str());
        let dom = sink.dom();
        let usage = dom.iter().find(|node| node.str_attr(attr::TYPE) == Some("Context usage")).unwrap();
        assert_eq!(usage.text, "17 / 200000 context tokens");
        let notice = dom.iter().find(|node| node.str_attr(attr::TYPE) == Some("rate_limit")).unwrap();
        assert_eq!(notice.str_attr("failure"), Some("rate_limited"));
        assert_eq!(usage.parent, notice.parent);
    }

    #[test]
    fn claude_rate_notices_use_effective_overage_and_preserve_explicit_errors() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let mut mapper = Mapper::create(sink.clone(), &SessionConfig { session_id: "limits".into(), ..Default::default() }).unwrap();
        mapper.open_turn(&owner_prompt("work"), "turn").unwrap();
        for (key, value) in [("overageStatus", json!("allowed")), ("overageStatus", json!("allowed_warning")),
            ("isUsingOverage", json!(true)), ("overageInUse", json!(true))] {
            let info = json!({"status":"rejected", "rateLimitType":"five_hour", key:value});
            mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":info})).unwrap();
        }
        mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed"}})).unwrap();
        let notices = || sink.dom().iter().filter(|n| n.str_attr(attr::TYPE) == Some("rate_limit")).map(|n| n.text.clone()).collect::<Vec<_>>();
        assert!(notices().is_empty());
        mapper.handle(json!({"type":"rate_limit_event","rate_limit_info":{
            "status":"rejected","rateLimitType":"seven_day","overageStatus":"rejected"
        }})).unwrap();
        mapper.handle(json!({"type":"result","subtype":"error","result":"529 overloaded","rate_limit_info":{
            "status":"rejected","isUsingOverage":true
        }})).unwrap();
        assert_eq!(notices(), ["Claude 7-day limit: rejected", "Claude API is overloaded (529) — 529 overloaded"]);
    }

    #[test]
    fn claude_advisor_usage_separates_latest_message_context_from_billing() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let mut mapper = Mapper::create(sink.clone(), &SessionConfig { session_id: "advisor".into(), ..Default::default() }).unwrap();
        mapper.open_turn(&owner_prompt("work"), "turn").unwrap();
        let mut stream = |event| { mapper.handle(json!({"type":"stream_event","event":event})).unwrap(); };
        stream(json!({"type":"message_start","message":{"id":"one","usage":{
            "input_tokens":900, "iterations":[{"type":"message","input_tokens":90},{"type":"advisor","input_tokens":700},
                {"type":"message","input_tokens":100,"output_tokens":5,"cache_read_input_tokens":10},{"type":"advisor","input_tokens":80}],
            "cache_creation":{"ephemeral_1h_input_tokens":12}
        }}}));
        stream(json!({"type":"message_delta","usage":{"iterations":[{"type":"message"},{"type":"advisor"},
            {"type":"message","input_tokens":null,"cache_read_input_tokens":0,"output_tokens":9}]}}));
        stream(json!({"type":"message_delta","usage":{"output_tokens":800}}));
        for iterations in [json!([]), json!([{"type":"advisor","input_tokens":600}])] {
            stream(json!({"type":"message_delta","usage":{"output_tokens":800,"iterations":iterations}}));
        }
        let context = || sink.dom().iter().find(|n| n.str_attr(attr::TYPE) == Some("Context usage")).unwrap().text.clone();
        assert_eq!(context(), "109 context tokens, 12 1-hour cache tokens");
        stream(json!({"type":"message_delta","usage":{"iterations":[{"type":"message"},{"type":"advisor"},
            {"type":"message"},{"type":"advisor"},{"type":"message","input_tokens":88}]}}));
        assert_eq!(context(), "88 context tokens, 12 1-hour cache tokens");
        stream(json!({"type":"message_start","message":{"id":"two","usage":{"input_tokens":49}}}));
        mapper.handle(json!({"type":"result","subtype":"success","usage":{"input_tokens":900,"output_tokens":800}})).unwrap();
        let dom = sink.dom();
        assert_eq!(context(), "49 context tokens");
        let billed = dom.iter().find(|n| n.kind == E::Usage).unwrap();
        assert_eq!(billed.int_attr(attr::INPUT_TOKENS), Some(900));
        assert_eq!(billed.int_attr(attr::OUTPUT_TOKENS), Some(800));
    }

    #[test]
    fn claude_context_usage_honors_the_configured_target_and_clears_between_turns() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig {
            session_id: "context-fixture".into(),
            env: [("CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(), "120k".into()),
                ("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".into(), "50".into())].into_iter().collect(),
            ..Default::default()
        };
        let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
        mapper.configure_context(&config);
        mapper.open_turn(&owner_prompt("first"), "turn-one").unwrap();
        mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"id":"msg-one","usage":{"input_tokens":1_000,"cache_read_input_tokens":2_000}}}})).unwrap();
        mapper.handle(json!({"type":"result","subtype":"success","modelUsage":{"model":{"contextWindow":200_000}}})).unwrap();
        let dom = sink.dom();
        let usage = dom.iter().find(|node| node.str_attr(attr::TYPE) == Some("Context usage")).unwrap();
        assert_eq!(usage.text, "3000 / 200000 context tokens, configured auto-compact target 60000 tokens");

        mapper.open_turn(&owner_prompt("second"), "turn-two").unwrap();
        mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
        assert_eq!(sink.dom().iter().filter(|node| node.str_attr(attr::TYPE) == Some("Context usage")).count(), 1);
    }

    #[test]
    fn claude_stream_usage_keeps_known_counts_until_the_next_message() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let mut mapper = Mapper::create(sink.clone(), &SessionConfig { session_id: "partial-usage".into(), ..Default::default() }).unwrap();
        mapper.open_turn(&owner_prompt("first"), "turn").unwrap();
        let rows = || sink.dom().iter().filter(|node| node.str_attr(attr::TYPE) == Some("Context usage"))
            .map(|node| node.text.clone()).collect::<Vec<_>>();
        let mut stream = |event| { mapper.handle(json!({"type":"stream_event","event":event})).unwrap(); };
        stream(json!({"type":"message_start","message":{"id":"one","usage":{
            "input_tokens":100, "output_tokens":4, "cache_read_input_tokens":50, "cache_creation_input_tokens":20,
            "cache_creation":{"ephemeral_5m_input_tokens":15, "ephemeral_1h_input_tokens":5}
        }}}));
        stream(json!({"type":"message_delta","usage":{
            "input_tokens":null, "output_tokens":7, "cache_read_input_tokens":0, "cache_creation_input_tokens":null,
            "cache_creation":{"ephemeral_5m_input_tokens":null, "ephemeral_1h_input_tokens":0}
        }}));
        assert_eq!(rows(), ["127 context tokens, 15 5-minute cache tokens"]);
        stream(json!({"type":"message_start","message":{"id":"two"}}));
        assert!(rows().is_empty());
        stream(json!({"type":"message_delta","usage":{"input_tokens":null}}));
        stream(json!({"type":"message_stop"}));
        mapper.handle(json!({"type":"result","subtype":"success","usage":{"output_tokens":300}})).unwrap();
        assert!(rows().is_empty());
        assert_eq!(sink.dom().iter().filter(|node| node.kind == E::Usage).count(), 1);
    }

    #[test]
    fn claude_reporting_uses_the_current_stream_and_ignores_an_old_terminal_result() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let mut mapper = Mapper::create(sink.clone(), &SessionConfig {
            session_id: "replaced-stream".into(), model: Some("configured".into()), ..Default::default()
        }).unwrap();
        mapper.open_turn(&owner_prompt("first"), "turn-one").unwrap();
        mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"id":"first","model":"configured","usage":{"input_tokens":1_000}}}})).unwrap();
        mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":"turn-one",
            "modelUsage":{"configured":{"contextWindow":200_000}}})).unwrap();

        mapper.open_turn(&owner_prompt("second"), "turn-two").unwrap();
        mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"id":"tool-use","model":"configured","usage":{"input_tokens":21,
                "cache_creation":{"ephemeral_5m_input_tokens":10}}}}})).unwrap();
        mapper.handle(json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"id":"response","model":"actual"}}})).unwrap();
        mapper.handle(json!({"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":7}}})).unwrap();
        mapper.handle(json!({"type":"result","subtype":"error","user_message_uuid":"turn-one",
            "is_error":true,"result":"529 overloaded",
            "modelUsage":{"actual":{"contextWindow":100_000}}})).unwrap();

        let dom = sink.dom();
        let rows = |dom: &Dom| dom.iter().filter(|node| node.str_attr(attr::TYPE) == Some("Context usage"))
            .map(|node| node.text.clone()).collect::<Vec<_>>();
        assert_eq!(rows(&dom), ["1000 / 200000 context tokens", "7 context tokens"]);
        assert!(!dom.iter().any(|node| node.str_attr(attr::TYPE) == Some("rate_limit")));
        assert_eq!(mapper.state(), SessionState::Running);

        mapper.handle(json!({"type":"result","subtype":"error","user_message_uuid":"turn-two",
            "is_error":true,"result":"429 rate limit","modelUsage":{
                "configured":{"contextWindow":200_000}, "actual":{"contextWindow":1_000_000}
            }})).unwrap();
        let dom = sink.dom();
        assert_eq!(rows(&dom), ["1000 / 200000 context tokens", "7 / 1000000 context tokens"]);
        let notices: Vec<_> = dom.iter().filter(|node| node.str_attr(attr::TYPE) == Some("rate_limit")).collect();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].str_attr("failure"), Some("rate_limited"));
    }

    #[test]
    fn an_independent_native_abort_keeps_the_next_steer_until_its_own_result() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let mut mapper = Mapper::create(sink.clone(), &SessionConfig::default()).unwrap();
        let first = mapper.open_turn(&owner_prompt("opening prompt"), "opening").unwrap();
        mapper.steer(owner_prompt("next turn"), "next").unwrap();
        mapper.handle(json!({"type":"result","terminal_reason":"aborted_streaming","user_message_uuid":"opening"})).unwrap();
        mapper.handle(json!({"type":"result","subtype":"success","user_message_uuid":"next"})).unwrap();
        let dom = sink.dom();
        assert_eq!(dom.get(first).unwrap().str_attr(attr::STATUS), Some("cancelled"));
        let user = dom.iter().find(|node| node.is_user_message() && node.str_attr(attr::ID) == Some("next")).unwrap();
        let turn = dom.iter().find(|node| node.kind == E::Turn && node.str_attr(attr::ID) == Some("next")).unwrap();
        assert_eq!(user.parent, turn.id);
        assert_eq!(turn.str_attr(attr::STATUS), Some("done"));
        assert!(!mapper.has_pending_steers());
    }

    #[test]
    fn claude_steer_echoes_are_acknowledged_and_shutdown_cancels_unconsumed_steers() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig { session_id: "steer-fixture".into(), ..Default::default() };
        let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
        mapper.open_turn(&owner_prompt("initial prompt"), "initial").unwrap();
        mapper.steer(owner_prompt("accepted steer"), "steer-one").unwrap();
        mapper.steer(owner_prompt("unconsumed steer"), "steer-two").unwrap();

        mapper.handle(json!({
            "type": "user", "uuid": "steer-one", "isReplay": true,
            "message": { "role": "user", "content": "accepted steer" }
        })).unwrap();
        mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

        let dom = sink.dom();
        assert!(mapper.has_pending_steers());
        assert_eq!(dom.iter().find(|node| node.str_attr(attr::ID) == Some("steer-two")).unwrap().str_attr(attr::STATUS), Some("streaming"));
        mapper.close_cancelled().unwrap();
        let dom = sink.dom();
        let statuses = |id| dom.iter().filter(|node| {
            node.kind == E::Message && node.str_attr(attr::ID) == Some(id)
        }).map(|node| node.str_attr(attr::STATUS)).collect::<Vec<_>>();
        assert_eq!(statuses("steer-one"), [Some(MessageStatus::Done.as_str())]);
        assert_eq!(statuses("steer-two"), [Some(MessageStatus::Cancelled.as_str())]);
    }

    #[test]
    fn allow_session_rewrites_suggestion_destinations_to_session() {
        let pending = Pending {
            request_id: "req-1".into(),
            kind: DecisionKind::Approval,
            tool: "Bash".into(),
            input: json!({"command": "ls"}),
            suggestions: Some(json!([
                {"type": "addRules", "rules": [{"toolName": "Bash"}], "behavior": "allow", "destination": "localSettings"},
                {"type": "addRules", "rules": [{"toolName": "Read"}], "behavior": "allow", "destination": "userSettings"},
                {"type": "setMode", "mode": "acceptEdits", "destination": "projectSettings"}
            ])),
            decisions: vec![(NodeId(1), Some(Answer { values: vec![answer::ALLOW_SESSION.into()], reason: None, by: "u".into() }))],
        };
        let resp = permission_response(&pending);
        let perms = resp["updatedPermissions"].as_array().unwrap();
        assert_eq!(perms.len(), 3);
        assert!(perms.iter().all(|p| p["destination"] == "session"));
        assert_eq!(perms[0]["rules"][0]["toolName"], "Bash");
        assert_eq!(perms[2]["mode"], "acceptEdits");
    }
}
