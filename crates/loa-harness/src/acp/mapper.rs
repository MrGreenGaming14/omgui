//! ACP traffic as DOM writes: chunks become messages, tool calls `<call>`s, plans `<todo>`s, permission
//! requests approval `<decision>`s; anything else is kept as `<ext harness="acp">`.

use super::HARNESS;
use crate::kit::TurnLedger;
use loa_contracts::harness::{Answer, HarnessModel, Prompt, SessionState};
use loa_core::schema::TEXT;
use loa_core::{
    CallStatus, DecisionKind, DecisionStatus, Dom, DomWriter, ElementKind as E, MessageKind, MessageStatus, NodeId, Role,
    SessionMode, TodoState, TurnStatus, Value, answer, attr,
};
use loa_util::error::{Errc, Error, Result};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use std::collections::HashMap;

const X_MODE: &str = "x-acp-mode";
/// Session attribute naming the agent program (`agentInfo`).
pub(crate) const X_AGENT: &str = "x-acp-agent";
const X_OPTION_IDS: &str = "x-acp-option-ids";
const X_OPTION_KINDS: &str = "x-acp-option-kinds";
const X_OPTION: &str = "x-acp-option";
const X_STOP_REASON: &str = "x-acp-stop-reason";
const X_PRIORITY: &str = "x-acp-priority";

loa_util::str_enum! { StopReason { EndTurn => "end_turn", MaxTokens => "max_tokens", MaxTurnRequests => "max_turn_requests", Refusal => "refusal", Cancelled => "cancelled" } }
loa_util::str_enum! { ToolCallStatus { Pending => "pending", InProgress => "in_progress", Completed => "completed", Failed => "failed" } }
loa_util::str_enum! { PlanStatus { Pending => "pending", InProgress => "in_progress", Completed => "completed" } }
loa_util::str_enum! { OptionKind { AllowOnce => "allow_once", AllowAlways => "allow_always", RejectOnce => "reject_once", RejectAlways => "reject_always" } }

/// The fields of `tool_call` and `tool_call_update`; an update carries only what changed.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolCall {
    tool_call_id: String,
    title: Option<String>,
    name: Option<String>,
    kind: Option<String>,
    status: Option<ToolCallStatus>,
    /// Replaces the whole content collection when present.
    content: Option<Vec<Json>>,
    raw_input: Option<Json>,
    raw_output: Option<Json>,
}

#[derive(Deserialize)]
struct PlanEntry {
    content: String,
    priority: Option<String>,
    status: PlanStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PermissionOption {
    option_id: String,
    name: String,
    kind: OptionKind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PermissionRequest {
    tool_call: ToolCall,
    options: Vec<PermissionOption>,
}

/// One `session/update`, by its `sessionUpdate` tag.
#[derive(Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
enum Update {
    AgentMessageChunk {
        #[serde(default)]
        content: Json,
        #[serde(rename = "messageId")]
        message_id: Option<String>,
    },
    AgentThoughtChunk {
        #[serde(default)]
        content: Json,
        #[serde(rename = "messageId")]
        message_id: Option<String>,
    },
    ToolCall(ToolCall),
    ToolCallUpdate(ToolCall),
    Plan {
        #[serde(default)]
        entries: Vec<PlanEntry>,
    },
    #[serde(rename_all = "camelCase")]
    CurrentModeUpdate { current_mode_id: String },
    SessionInfoUpdate { title: Option<String> },
    #[serde(other)]
    Other,
}

/// How a turn ended.
enum TurnEnd {
    Stop(StopReason),
    /// `session/prompt` failed with this message.
    Failed(String),
    Closed { shutdown: bool },
}

#[derive(Default)]
struct Turn {
    message: Option<(NodeId, MessageKind, Option<String>)>,
    calls: HashMap<String, Call>,
    /// The `session/prompt` request whose response ends the turn.
    prompt: Option<String>,
    interrupted: bool,
}

struct Call {
    node: NodeId,
    input: Option<NodeId>,
    status: CallStatus,
    content: Vec<Json>,
    raw_output: Option<Json>,
}

struct Todo {
    node: NodeId,
    text: String,
    state: TodoState,
    priority: Option<String>,
}

/// A JSON-RPC 2.0 result frame.
fn respond(id: Json, result: Json) -> Json {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn cancelled(id: Json) -> Json {
    respond(id, json!({ "outcome": { "outcome": "cancelled" } }))
}

/// The DOM side of one ACP session; methods return the frames to send to the agent.
pub struct AcpMapper {
    ledger: TurnLedger<String>,
    turn: Turn,
    /// Assistant messages are attributed to it.
    model: Option<String>,
    /// The agent's session id; updates for other sessions are ignored.
    native: Option<String>,
    mode_id: Option<String>,
    /// Mode ids the agent offers, and the one it started in.
    pub(crate) modes: Vec<String>,
    pub(crate) initial_mode: Option<String>,
    /// The models the agent offers; `None` when it can't switch.
    pub(crate) models: Option<Vec<HarnessModel>>,
    todos: Vec<Todo>,
    /// Waiting decisions: the request id and the offered options.
    decisions: HashMap<NodeId, (Json, Vec<PermissionOption>)>,
    /// A running `session/load`, whose replayed history is skipped.
    replay: Option<String>,
}

impl AcpMapper {
    /// Writes under the `<session>` `root`; assistant messages carry `model`.
    pub fn new(root: NodeId, model: Option<String>) -> Self {
        let (ledger, turn, decisions) = (TurnLedger::new(root), Turn::default(), HashMap::new());
        Self { ledger, turn, model, native: None, mode_id: None, modes: Vec::new(), initial_mode: None, models: None, todos: Vec::new(), decisions, replay: None }
    }

    /// Takes over the todos and mode a resumed session already has.
    pub(crate) fn adopt(&mut self, dom: &Dom) {
        let root = self.root();
        self.todos = dom
            .children_of_kind(root, E::Todo)
            .map(|todo| Todo {
                node: todo.id,
                text: todo.text.clone(),
                state: todo.str_attr(attr::STATE).and_then(TodoState::parse).unwrap_or(TodoState::Pending),
                priority: todo.str_attr(X_PRIORITY).map(str::to_owned),
            })
            .collect();
        self.mode_id = dom.get(root).and_then(|r| r.str_attr(X_MODE)).map(str::to_owned);
    }

    pub(crate) fn root(&self) -> NodeId {
        self.ledger.session
    }

    pub(crate) fn state(&self) -> SessionState {
        self.ledger.state()
    }

    pub(crate) fn native(&self) -> &str {
        self.native.as_deref().unwrap_or_default()
    }

    /// The agent's session id is `id`.
    pub(crate) fn set_native(&mut self, w: &DomWriter, id: &str) -> Result<()> {
        self.native = Some(id.to_owned());
        w.set(self.root(), attr::NATIVE_ID, id)
    }

    /// `session/load` request `request` of session `native` replays history the DOM already has.
    pub(crate) fn load(&mut self, request: String, native: &str) {
        self.native = Some(native.to_owned());
        self.replay = Some(request);
    }

    /// The agent switched to `model`: later assistant messages carry it.
    pub(crate) fn model_changed(&mut self, w: &DomWriter, model: &str) -> Result<()> {
        if self.model.as_deref() == Some(model) {
            return Ok(());
        }
        self.model = Some(model.to_owned());
        w.set(self.root(), attr::MODEL, model)
    }

    pub(crate) fn mode_id(&self) -> Option<&str> {
        self.mode_id.as_deref()
    }

    /// Records the agent's current mode on the session.
    pub(crate) fn mode_changed(&mut self, w: &DomWriter, mode_id: &str) -> Result<()> {
        if self.mode_id.as_deref() == Some(mode_id) {
            return Ok(());
        }
        self.mode_id = Some(mode_id.to_owned());
        w.set(self.root(), X_MODE, mode_id)?;
        w.set(self.root(), attr::MODE, if mode_id == "plan" { SessionMode::Plan } else { SessionMode::Normal })
    }

    /// The agent's mode id for `mode`, among those it offers.
    pub(crate) fn native_mode(&self, mode: SessionMode) -> Option<String> {
        let has = |id: &str| self.modes.iter().any(|m| m == id);
        let not_plan = |m: &&String| m.as_str() != "plan";
        match mode {
            SessionMode::Plan => has("plan").then(|| "plan".to_owned()),
            SessionMode::Normal if has("default") => Some("default".to_owned()),
            SessionMode::Normal => self.initial_mode.as_ref().filter(not_plan).or_else(|| self.modes.iter().find(not_plan)).cloned(),
        }
    }

    /// The user's prompt, sent as `session/prompt` request `id`, opens a turn.
    pub fn prompt(&mut self, w: &DomWriter, id: String, prompt: &Prompt) -> Result<()> {
        let turn = self.ledger.begin(w, prompt)?;
        w.set(turn, attr::STARTED, w.now())?;
        self.turn = Turn { prompt: Some(id), ..Turn::default() };
        Ok(())
    }

    /// The agent's response to request `id`; `Err` holds the failure.
    pub(crate) fn response(&mut self, w: &DomWriter, id: &str, result: std::result::Result<Json, String>) -> Result<Vec<Json>> {
        if self.replay.as_deref() == Some(id) {
            self.replay = None;
        }
        if self.turn.prompt.as_deref() != Some(id) || self.ledger.turn().is_none() {
            return Ok(Vec::new());
        }
        let end = match result.map(|r| StopReason::deserialize(&r["stopReason"])) {
            Ok(Ok(reason)) => TurnEnd::Stop(reason),
            Ok(Err(e)) => TurnEnd::Failed(format!("malformed session/prompt response: {e}")),
            Err(message) => TurnEnd::Failed(message),
        };
        self.end_turn(w, end)
    }

    /// Cancels the running turn's decisions and asks the agent to stop.
    pub(crate) fn interrupt(&mut self, w: &DomWriter) -> Result<Vec<Json>> {
        if self.ledger.turn().is_none() {
            return Ok(Vec::new());
        }
        self.turn.interrupted = true;
        let mut frames = self.cancel_decisions(w)?;
        frames.push(json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": self.native() } }));
        Ok(frames)
    }

    /// The agent is gone; `shutdown` when the app closed it.
    pub(crate) fn closed(&mut self, w: &DomWriter, shutdown: bool) -> Result<Vec<Json>> {
        let frames = self.end_turn(w, TurnEnd::Closed { shutdown })?;
        self.ledger.close();
        Ok(frames)
    }

    /// The params of a `session/update`.
    pub(crate) fn session_update(&mut self, w: &DomWriter, mut params: Json) -> Result<()> {
        let ours = match (&self.native, params["sessionId"].as_str()) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => true,
        };
        match params.get_mut("update") {
            Some(update) if ours && self.replay.is_none() => self.update(w, update.take()),
            _ => Ok(()),
        }
    }

    /// Records the answer to a waiting decision; returns the response to its permission request.
    pub fn answer(&mut self, decision: NodeId, answer: &Answer, w: &DomWriter) -> Result<Json> {
        let (rpc_id, options) = self.decisions.get(&decision).ok_or_else(|| Error::new(Errc::NotFound, format!("unknown decision {decision}")))?;
        let value = answer.values.first().ok_or_else(|| Error::new(Errc::Protocol, "the answer is empty"))?;
        let option = pick_option(options, value).ok_or_else(|| Error::new(Errc::Protocol, format!("`{value}` matches none of the offered options")))?;
        let (rpc_id, option_id, canonical) = (rpc_id.clone(), option.option_id.clone(), canonical(option.kind));
        self.decisions.remove(&decision);
        w.set(decision, attr::ANSWER, Value::List(vec![canonical.into()]))?;
        w.set(decision, X_OPTION, option_id.as_str())?;
        if !answer.by.is_empty() {
            w.set(decision, attr::BY, answer.by.as_str())?;
        }
        if let Some(reason) = &answer.reason {
            w.set(decision, attr::REASON, reason.as_str())?;
        }
        w.close(decision, DecisionStatus::Answered)?;
        self.ledger.answered(decision);
        if let Some(turn) = self.ledger.turn().filter(|_| self.decisions.is_empty()) {
            w.set(turn.node, attr::STATUS, TurnStatus::Running)?;
        }
        Ok(respond(rpc_id, json!({ "outcome": { "optionId": option_id, "outcome": "selected" } })))
    }

    fn turn_node(&self) -> Option<NodeId> {
        self.ledger.turn().map(|t| t.node)
    }

    /// Closes the running turn; the waiting permission requests are answered cancelled.
    fn end_turn(&mut self, w: &DomWriter, end: TurnEnd) -> Result<Vec<Json>> {
        let Some(node) = self.turn_node() else { return Ok(Vec::new()) };
        let turn = std::mem::take(&mut self.turn);
        let cancelled = turn.interrupted || matches!(end, TurnEnd::Stop(StopReason::Cancelled) | TurnEnd::Closed { shutdown: true });
        let (turn_status, message_status) = match &end {
            _ if cancelled => (TurnStatus::Cancelled, MessageStatus::Cancelled),
            TurnEnd::Stop(StopReason::EndTurn) => (TurnStatus::Done, MessageStatus::Done),
            // Truncated output is still a complete message; the turn records why it stopped.
            TurnEnd::Stop(_) => (TurnStatus::Error, MessageStatus::Done),
            TurnEnd::Failed(_) | TurnEnd::Closed { .. } => (TurnStatus::Error, MessageStatus::Error),
        };
        if let Some((message, ..)) = turn.message {
            w.set(message, attr::STATUS, message_status)?;
        }
        for call in turn.calls.values().filter(|c| matches!(c.status, CallStatus::Pending | CallStatus::Running)) {
            w.close(call.node, CallStatus::Cancelled)?;
        }
        let frames = self.cancel_decisions(w)?;
        match end {
            TurnEnd::Stop(StopReason::EndTurn) | TurnEnd::Closed { shutdown: true } => {}
            TurnEnd::Stop(reason) => w.set(node, X_STOP_REASON, reason.as_str())?,
            TurnEnd::Failed(message) => w.ext(node, HARNESS, "error", message).map(drop)?,
            TurnEnd::Closed { shutdown: false } => w.ext(node, HARNESS, "error", "the agent exited").map(drop)?,
        }
        self.ledger.end_turn(w, turn_status, |_| {})?;
        Ok(frames)
    }

    /// Cancels every waiting decision and answers their requests cancelled.
    fn cancel_decisions(&mut self, w: &DomWriter) -> Result<Vec<Json>> {
        let mut frames = Vec::with_capacity(self.decisions.len());
        for (node, (rpc_id, _)) in self.decisions.drain() {
            w.close(node, DecisionStatus::Cancelled)?;
            self.ledger.answered(node);
            frames.push(cancelled(rpc_id));
        }
        if let Some(turn) = self.ledger.turn().filter(|_| !frames.is_empty()) {
            w.set(turn.node, attr::STATUS, TurnStatus::Running)?;
        }
        Ok(frames)
    }

    fn update(&mut self, w: &DomWriter, mut update: Json) -> Result<()> {
        let kind = update["sessionUpdate"].as_str().unwrap_or("malformed").to_owned();
        let parsed = match Update::deserialize(&update) {
            Ok(parsed) => parsed,
            Err(e) => return self.ext_here(w, &kind, &format!("{e}: {update}")),
        };
        match parsed {
            Update::AgentMessageChunk { content, message_id } => self.chunk(w, MessageKind::Text, &content, message_id, &update),
            Update::AgentThoughtChunk { content, message_id } => self.chunk(w, MessageKind::Thinking, &content, message_id, &update),
            Update::ToolCall(call) | Update::ToolCallUpdate(call) if self.turn_node().is_some() => self.tool_call(w, call).map(drop),
            Update::Plan { entries } => self.plan(w, entries),
            Update::CurrentModeUpdate { current_mode_id } => self.mode_changed(w, &current_mode_id),
            Update::SessionInfoUpdate { title: Some(title) } => w.set(self.root(), attr::TITLE, title),
            Update::Other => {
                update.as_object_mut().map(|o| o.remove("sessionUpdate"));
                self.ext_here(w, &kind, &update)
            }
            // Outside any turn, or with nothing to record: keep it raw.
            _ => self.ext_here(w, &kind, &update),
        }
    }

    fn chunk(&mut self, w: &DomWriter, kind: MessageKind, content: &Json, message_id: Option<String>, update: &Json) -> Result<()> {
        let update_kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let Some(text) = content["text"].as_str().filter(|_| content["type"] == "text") else { return self.ext_here(w, update_kind, update) };
        let Some(turn) = self.turn_node() else { return w.ext(self.root(), HARNESS, update_kind, text).map(drop) };
        let open = self.turn.message.as_ref().filter(|(_, k, id)| *k == kind && (message_id.is_none() || id.is_none() || *id == message_id));
        if let Some((node, ..)) = open {
            return w.append(*node, text);
        }
        if let Some((previous, ..)) = self.turn.message.take() {
            w.set(previous, attr::STATUS, MessageStatus::Done)?;
        }
        let mut attrs = vec![(attr::ROLE, Value::from(Role::Assistant)), (attr::STATUS, MessageStatus::Streaming.into())];
        attrs.extend((kind == MessageKind::Thinking).then(|| (attr::KIND, kind.into())));
        attrs.extend(self.model.as_deref().map(|m| (attr::MODEL, m.into())));
        attrs.extend(message_id.as_deref().map(|id| (attr::ID, id.into())));
        let node = w.insert(turn, E::Message, attrs, text)?;
        self.turn.message = Some((node, kind, message_id));
        Ok(())
    }

    /// Inserts or updates the `<call>` of a `tool_call` or `tool_call_update` inside the running turn.
    fn tool_call(&mut self, w: &DomWriter, fields: ToolCall) -> Result<Option<NodeId>> {
        let Some(turn) = self.turn_node() else { return Ok(None) };
        let id = fields.tool_call_id;
        let tool = fields.name.as_deref().or(fields.kind.as_deref());
        let node = match self.turn.calls.get(&id) {
            Some(call) => {
                if let Some(title) = &fields.title {
                    w.set(call.node, attr::TITLE, title.as_str())?;
                }
                if let Some(tool) = tool {
                    w.set(call.node, attr::TOOL, tool)?;
                }
                call.node
            }
            None => {
                if let Some((message, ..)) = self.turn.message.take() {
                    w.set(message, attr::STATUS, MessageStatus::Done)?;
                }
                let title = fields.title.as_deref().unwrap_or(&id);
                let attrs = [(attr::TOOL, Value::from(tool.unwrap_or("other"))), (attr::CALL_ID, id.as_str().into()), (attr::TITLE, title.into()), (attr::STATUS, CallStatus::Pending.into()), (attr::STARTED, w.now().into())];
                let node = w.insert(turn, E::Call, attrs, "")?;
                self.turn.calls.insert(id.clone(), Call { node, input: None, status: CallStatus::Pending, content: Vec::new(), raw_output: None });
                node
            }
        };
        let Some(call) = self.turn.calls.get_mut(&id) else { return Ok(Some(node)) };
        if let Some(input) = fields.raw_input.filter(|v| !v.is_null()) {
            match call.input {
                Some(existing) => w.set(existing, TEXT, input.to_string())?,
                None => call.input = Some(w.insert(node, E::Input, [(attr::FORMAT, "json")], input.to_string())?),
            }
        }
        if let Some(content) = fields.content {
            call.content = content;
        }
        if let Some(output) = fields.raw_output.filter(|v| !v.is_null()) {
            call.raw_output = Some(output);
        }
        let status = match fields.status {
            None | Some(ToolCallStatus::Pending) => return Ok(Some(node)),
            Some(ToolCallStatus::InProgress) => CallStatus::Running,
            Some(ToolCallStatus::Completed) => CallStatus::Done,
            Some(ToolCallStatus::Failed) => CallStatus::Error,
        };
        if call.status == status || matches!(call.status, CallStatus::Done | CallStatus::Error) {
            return Ok(Some(node));
        }
        call.status = status;
        if status == CallStatus::Running {
            w.set(node, attr::STATUS, status)?;
        } else {
            finish_call(w, node, status, std::mem::take(&mut call.content), call.raw_output.take())?;
        }
        Ok(Some(node))
    }

    /// Rewrites the `<todo>` list to match the agent's full plan.
    fn plan(&mut self, w: &DomWriter, entries: Vec<PlanEntry>) -> Result<()> {
        let kept = entries.len();
        for (index, entry) in entries.into_iter().enumerate() {
            let state = match entry.status {
                PlanStatus::Pending => TodoState::Pending,
                PlanStatus::InProgress => TodoState::InProgress,
                PlanStatus::Completed => TodoState::Done,
            };
            let Some(todo) = self.todos.get_mut(index) else {
                let mut attrs = vec![(attr::STATE, Value::from(state))];
                attrs.extend(entry.priority.as_deref().map(|p| (X_PRIORITY, p.into())));
                let node = w.insert(self.root(), E::Todo, attrs, entry.content.as_str())?;
                self.todos.push(Todo { node, text: entry.content, state, priority: entry.priority });
                continue;
            };
            if todo.text != entry.content {
                w.set(todo.node, TEXT, entry.content.as_str())?;
            }
            if todo.state != state {
                w.set(todo.node, attr::STATE, state)?;
            }
            if todo.priority != entry.priority {
                match &entry.priority {
                    Some(priority) => w.set(todo.node, X_PRIORITY, priority.as_str())?,
                    None => w.clear(todo.node, X_PRIORITY)?,
                }
            }
            *todo = Todo { node: todo.node, text: entry.content, state, priority: entry.priority };
        }
        for gone in self.todos.split_off(kept.min(self.todos.len())) {
            w.remove(gone.node)?;
        }
        Ok(())
    }

    /// Inserts the approval `<decision>` of `session/request_permission` request `rpc_id`.
    pub fn permission(&mut self, w: &DomWriter, rpc_id: Json, params: Json) -> Result<Vec<Json>> {
        let request: PermissionRequest = match serde_json::from_value(params) {
            Ok(request) => request,
            Err(e) => return Ok(vec![json!({ "jsonrpc": "2.0", "id": rpc_id, "error": { "code": -32602, "message": e.to_string() } })]),
        };
        let title = request.tool_call.title.clone();
        let input = request.tool_call.raw_input.as_ref().filter(|v| !v.is_null()).map(Json::to_string);
        let content = request.tool_call.content.clone().unwrap_or_default();
        // The request's tool call doubles as an update: it may be the first the client hears of it.
        let call = match self.turn.calls.get(&request.tool_call.tool_call_id) {
            Some(call) => Some(call.node),
            None => self.tool_call(w, request.tool_call)?,
        };
        let parent = call.or(self.turn_node()).unwrap_or(self.root());
        let options = &request.options;
        let list = |f: fn(&PermissionOption) -> String| Value::from(options.iter().map(f).collect::<Vec<_>>());
        let request_id = rpc_id.as_str().map_or_else(|| rpc_id.to_string(), str::to_owned);
        let offered = |a: &&str| options.iter().any(|o| canonical(o.kind) == *a);
        let canonical = [answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY].into_iter().filter(offered).map(Value::from).collect();
        let mut attrs = vec![(attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Waiting.into())];
        attrs.extend([(attr::OPTIONS, Value::List(canonical)), (X_OPTION_IDS, list(|o| o.option_id.clone())), (X_OPTION_KINDS, list(|o| o.kind.as_str().to_owned()))]);
        attrs.extend([(attr::REQUEST_ID, request_id.into()), (attr::CREATED, w.now().into())]);
        attrs.extend(call.map(|call| (attr::CALL, Value::from(call))));
        attrs.extend(title.map(|title| (attr::TITLE, title.into())));
        let node = w.insert(parent, E::Decision, attrs, input.unwrap_or_default())?;
        for mut item in content {
            item.sort_all_objects();
            w.ext(node, HARNESS, "tool_call_content", item)?;
        }
        if let Some(turn) = self.turn_node() {
            w.set(turn, attr::STATUS, TurnStatus::Waiting)?;
        }
        self.ledger.wait(node);
        self.decisions.insert(node, (rpc_id, request.options));
        Ok(Vec::new())
    }

    fn ext_here(&self, w: &DomWriter, kind: &str, raw: &(impl std::fmt::Display + ?Sized)) -> Result<()> {
        w.ext(self.turn_node().unwrap_or(self.root()), HARNESS, kind, raw).map(drop)
    }
}

/// Writes the `<result>` of a finished call; content without a text form (diffs, terminals, resources) goes to `<ext>` children.
fn finish_call(w: &DomWriter, node: NodeId, status: CallStatus, content: Vec<Json>, raw_output: Option<Json>) -> Result<()> {
    let is_text = |item: &Json| item["type"] == "content" && item.pointer("/content/text").is_some_and(Json::is_string);
    let (texts, other): (Vec<Json>, Vec<Json>) = content.into_iter().partition(is_text);
    let mut text = texts.iter().filter_map(|item| item.pointer("/content/text").and_then(Json::as_str)).collect::<Vec<_>>().join("\n");
    let mut attrs = vec![(attr::IS_ERROR, Value::Bool(status == CallStatus::Error))];
    match raw_output.filter(|_| text.is_empty()) {
        Some(Json::String(output)) => text = output,
        Some(output) => {
            attrs.push((attr::FORMAT, "json".into()));
            text = output.to_string();
        }
        None => {}
    }
    w.insert(node, E::Result, attrs, text)?;
    for mut item in other {
        item.sort_all_objects();
        w.ext(node, HARNESS, "tool_call_content", item)?;
    }
    w.close(node, status)
}

/// The [`loa_core::answer`] constant an option kind stands for.
fn canonical(kind: OptionKind) -> &'static str {
    match kind {
        OptionKind::AllowOnce => answer::ALLOW_ONCE,
        OptionKind::AllowAlways => answer::ALLOW_SESSION,
        OptionKind::RejectOnce | OptionKind::RejectAlways => answer::DENY,
    }
}

/// The offered option `value` names: its id, its label, or a [`loa_core::answer`] constant matched by option kind.
fn pick_option<'a>(options: &'a [PermissionOption], value: &str) -> Option<&'a PermissionOption> {
    let kinds: &[OptionKind] = match value {
        answer::ALLOW_ONCE => &[OptionKind::AllowOnce],
        answer::ALLOW_SESSION => &[OptionKind::AllowAlways],
        answer::DENY => &[OptionKind::RejectOnce, OptionKind::RejectAlways],
        _ => &[],
    };
    let named = options.iter().find(|o| o.option_id == value).or_else(|| options.iter().find(|o| o.name == value));
    named.or_else(|| kinds.iter().find_map(|kind| options.iter().find(|o| o.kind == *kind)))
}
