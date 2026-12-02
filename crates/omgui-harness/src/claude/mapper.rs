use crate::claude::{HARNESS, USAGE, call_title};
use crate::kit::{EndEvent, TurnLedger, insert_root};
use omgui_contracts::harness::{Answer, SessionConfig, SessionState};
use omgui_core::{
    CallStatus, DecisionKind, DecisionStatus, Dom, DomWriter, ElementKind as E, JobKind, JobStatus, MessageKind, MessageStatus, NodeId,
    PatchSink, Role, SessionMode, TurnStatus, Value as V, answer, attr,
};
use omgui_util::time::now_ms;
use omgui_util::error::{Errc, Error, Result, fail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, PartialEq)]
pub enum Output {
    Write(Value),
    Mcp { request_id: String, server: String, message: Value },
}

pub const UUID_ATTR: &str = "x-claude-uuid";
const SUBAGENT_TOOLS: [&str; 2] = ["Task", "Agent"];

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

#[derive(Clone, Copy)]
struct Call {
    node: NodeId,
    job: Option<NodeId>,
}

struct Pending {
    request_id: String,
    kind: DecisionKind,
    tool: String,
    input: Value,
    suggestions: Option<Value>,
    decisions: Vec<(NodeId, Option<Answer>)>,
}

struct Steer {
    node: NodeId,
    turn: NodeId,
    text: String,
    by: String,
    queued: bool,
}

pub struct Mapper {
    sink: Arc<dyn PatchSink>,
    ledger: TurnLedger<Key>,
    native_id: Option<String>,
    model: Option<String>,
    mode: Option<SessionMode>,
    stream: Option<Streaming>,
    calls: HashMap<String, Call>,
    jobs: HashMap<String, NodeId>,
    pending: Vec<Pending>,
    steers: HashMap<String, Steer>,
    foreground_agents: HashMap<String, String>,
    uncompacted: Vec<NodeId>,
    open_compaction: Option<NodeId>,
    draining: u32,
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
        let session = insert_root(&DomWriter::new(&*sink), HARNESS, config)?;
        Ok(Self::new(sink, session, None, config.model.clone(), config.mode))
    }

    pub fn attach(sink: Arc<dyn PatchSink>, dom: &Dom) -> Result<Self> {
        let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "the session DOM has no root"))?;
        let text = |name| root.str_attr(name).map(str::to_owned);
        let mut mapper = Self::new(sink, root.id, text(attr::NATIVE_ID), text(attr::MODEL), root.str_attr(attr::MODE).and_then(SessionMode::parse));
        for child in dom.children(root.id) {
            match child.kind {
                E::Turn => mapper.uncompacted.push(child.id),
                E::Compaction => mapper.uncompacted.clear(),
                _ => {}
            }
        }
        crate::kit::ledger::cancel_stale(dom, &mapper.w())?;
        Ok(mapper)
    }

    fn new(sink: Arc<dyn PatchSink>, session: NodeId, native_id: Option<String>, model: Option<String>, mode: Option<SessionMode>) -> Self {
        let (ledger, calls, jobs) = (TurnLedger::new(session), HashMap::new(), HashMap::new());
        Self { sink, ledger, native_id, model, mode, stream: None, calls, jobs, pending: Vec::new(), steers: HashMap::new(), foreground_agents: HashMap::new(), uncompacted: Vec::new(), open_compaction: None, draining: 0 }
    }

    fn w(&self) -> DomWriter<'_> {
        DomWriter::new(&*self.sink)
    }

    pub fn native_id(&self) -> Option<&str> {
        self.native_id.as_deref()
    }

    pub fn state(&self) -> SessionState {
        self.ledger.state()
    }

    pub fn turn_open(&self) -> bool {
        self.ledger.turn().is_some()
    }

    fn turn(&self) -> Option<NodeId> {
        self.ledger.turn().map(|t| t.node)
    }

    pub fn open_turn(&mut self, text: &str, by: &str, uuid: &str) -> Result<NodeId> {
        if self.turn_open() {
            return fail(Errc::Busy, "a turn is already running");
        }
        let turn = self.begin_turn(uuid)?;
        self.w().insert(turn, E::Message, user_attrs(uuid, by, MessageStatus::Done), text)?;
        Ok(turn)
    }

    pub fn steer(&mut self, text: &str, by: &str, uuid: &str) -> Result<()> {
        let turn = self.turn().ok_or_else(|| Error::new(Errc::Busy, "no turn is running"))?;
        let node = self.w().insert(turn, E::Message, user_attrs(uuid, by, MessageStatus::Streaming), text)?;
        self.steers.insert(uuid.to_owned(), Steer { node, turn, text: text.to_owned(), by: by.to_owned(), queued: false });
        Ok(())
    }

    pub fn finish_steer(&mut self, uuid: &str, status: MessageStatus) -> Result<()> {
        let Some(steer) = self.steers.remove(uuid) else { return Ok(()) };
        if status == MessageStatus::Done && self.turn() != Some(steer.turn) {
            // The CLI can drain a queued steer as its next turn after the old result has arrived.
            let turn = match self.turn() {
                Some(turn) => turn,
                None => self.begin_turn(uuid)?,
            };
            self.w().insert(turn, E::Message, user_attrs(uuid, &steer.by, status), steer.text)?;
            self.w().remove(steer.node)?;
        } else {
            self.w().set(steer.node, attr::STATUS, status)?;
        }
        Ok(())
    }

    fn command_lifecycle(&mut self, raw: &Value) -> Result<()> {
        let Some(uuid) = raw["command_uuid"].as_str() else { return Ok(()) };
        match raw["state"].as_str() {
            Some("queued") => {
                if let Some(steer) = self.steers.get_mut(uuid) { steer.queued = true }
                Ok(())
            }
            Some("started" | "completed") => self.finish_steer(uuid, MessageStatus::Done),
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
        self.uncompacted.push(node);
        Ok(node)
    }

    fn current_turn(&mut self) -> Result<Option<NodeId>> {
        match self.turn() {
            _ if self.draining > 0 => Ok(None),
            Some(turn) => Ok(Some(turn)),
            None => self.begin_turn("").map(Some),
        }
    }

    fn end_turn(&mut self, status: TurnStatus, retain_queued: bool) -> Result<()> {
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
        for (id, steer) in std::mem::take(&mut self.steers) {
            if retain_queued && steer.queued {
                self.steers.insert(id, steer);
            } else {
                self.w().set(steer.node, attr::STATUS, MessageStatus::Cancelled)?;
            }
        }
        self.pending.clear();
        self.stream = None;
        Ok(())
    }

    pub fn record_model(&mut self, model: &str) -> Result<()> {
        if self.model.as_deref() == Some(model) {
            return Ok(());
        }
        self.model = Some(model.to_owned());
        self.w().set(self.ledger.session, attr::MODEL, model)
    }

    pub fn record_mode(&mut self, mode: SessionMode) -> Result<()> {
        if self.mode == Some(mode) {
            return Ok(());
        }
        self.mode = Some(mode);
        self.w().set(self.ledger.session, attr::MODE, mode)
    }

    pub fn interrupt(&mut self) -> Result<()> {
        if !self.turn_open() {
            return Ok(());
        }
        self.draining += 1;
        self.end_turn(TurnStatus::Cancelled, false)
    }

    pub fn exited(&mut self) -> Result<()> {
        self.draining = 0;
        self.end_turn(TurnStatus::Error, false)?;
        self.ledger.close();
        Ok(())
    }

    pub fn handle(&mut self, mut raw: Value) -> Result<Option<Output>> {
        raw.sort_all_objects();
        let kind = raw["type"].as_str().unwrap_or_default();
        match kind {
            "system" => self.on_system(&raw),
            "stream_event" if raw["parent_tool_use_id"].is_null() => self.on_stream(&raw["event"]),
            "assistant" => self.on_assistant(&raw),
            "user" => self.on_user(&raw),
            "result" => self.on_result(&raw),
            "command_lifecycle" => self.command_lifecycle(&raw),
            "control_request" => return self.on_control(&raw),
            "control_cancel_request" => raw["request_id"].as_str().map_or(Ok(()), |id| self.on_cancel(id)),
            "stream_event" | "keep_alive" | "tool_progress" => Ok(()),
            _ => self.ext(kind, &raw),
        }
        .map(|()| None)
    }

    fn on_system(&mut self, raw: &Value) -> Result<()> {
        let mode = raw["permissionMode"].as_str().map(|m| if m == "plan" { SessionMode::Plan } else { SessionMode::Normal });
        let task = raw["task_id"].as_str();
        match raw["subtype"].as_str().unwrap_or_default() {
            "init" => {
                if let Some(id) = raw["session_id"].as_str().filter(|id| self.native_id.as_deref() != Some(id)) {
                    self.native_id = Some(id.to_owned());
                    self.w().set(self.ledger.session, attr::NATIVE_ID, id)?;
                }
                if let Some(model) = raw["model"].as_str() {
                    self.record_model(model)?;
                }
                mode.map_or(Ok(()), |m| self.record_mode(m))
            }
            "status" => mode.map_or(Ok(()), |m| self.record_mode(m)),
            "compact_boundary" => {
                let open = self.turn();
                let covers = self.uncompacted.iter().filter(|t| Some(**t) != open).map(|t| V::from(*t)).collect();
                let mut attrs = vec![(attr::COVERS, V::List(covers)), (attr::CREATED, V::Int(now_ms()))];
                attrs.extend(raw["compact_metadata"]["pre_tokens"].as_i64().map(|t| (attr::TOKENS_BEFORE, V::Int(t))));
                self.open_compaction = Some(self.w().insert(self.ledger.session, E::Compaction, attrs, "")?);
                self.uncompacted.retain(|t| Some(*t) == open);
                Ok(())
            }
            "task_started" if task.is_some() => self.on_task_started(task.unwrap_or_default(), raw),
            "task_notification" => self.end_task(task, job_status(raw["status"].as_str()).unwrap_or(JobStatus::Cancelled), raw["summary"].as_str()),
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
            "task_progress" => Ok(()),
            _ => self.ext("system", raw),
        }
    }

    fn on_task_started(&mut self, task: &str, raw: &Value) -> Result<()> {
        let tool_use_id = raw["tool_use_id"].as_str();
        if raw["task_type"] == "local_agent" && raw["parent_task_id"].is_null() && raw["owned_by_subagent"] != true
            && let Some(tool) = tool_use_id
        {
            match raw["is_backgrounded"].as_bool() {
                Some(false) => { self.foreground_agents.insert(task.to_owned(), tool.to_owned()); }
                Some(true) => self.agent_backgrounded(tool),
                None => {}
            }
        }
        if let Some(job) = tool_use_id.and_then(|id| self.jobs.get(id)).copied() {
            self.jobs.insert(task.to_owned(), job);
            return Ok(());
        }
        let kind = match raw["task_type"].as_str() {
            Some(t) if t.contains("bash") || t.contains("shell") => JobKind::Shell,
            _ => JobKind::Subagent,
        };
        let call = tool_use_id.and_then(|id| self.calls.get(id)).map(|c| c.node);
        let mut attrs = vec![(attr::KIND, V::from(kind)), (attr::STATUS, JobStatus::Running.into()), (attr::ID, task.into()), (attr::STARTED, V::Int(now_ms()))];
        attrs.extend(raw["description"].as_str().map(|d| (attr::TITLE, d.into())));
        attrs.extend(call.map(|call| (attr::CALL, V::from(call))));
        let job = self.w().insert(call.or(self.turn()).unwrap_or(self.ledger.session), E::Job, attrs, "")?;
        self.jobs.insert(task.to_owned(), job);
        if let Some(id) = tool_use_id {
            self.jobs.insert(id.to_owned(), job);
        }
        Ok(())
    }

    fn end_task(&mut self, task: Option<&str>, status: JobStatus, summary: Option<&str>) -> Result<()> {
        if let Some(task) = task { self.foreground_agents.remove(task); }
        let Some(job) = task.and_then(|id| self.jobs.get(id)).copied() else { return Ok(()) };
        if let Some(summary) = summary.filter(|s| !s.is_empty()) {
            self.w().append(job, summary)?;
        }
        self.w().close(job, status)
    }

    fn on_stream(&mut self, event: &Value) -> Result<()> {
        let index = event["index"].as_u64().and_then(|i| usize::try_from(i).ok());
        match (event["type"].as_str().unwrap_or_default(), index) {
            ("message_start", _) if self.current_turn()?.is_some() => {
                let (message_id, model) = (event["message"]["id"].as_str().unwrap_or_default().to_owned(), event["message"]["model"].as_str().map(str::to_owned));
                self.stream = Some(Streaming { message_id, model, blocks: Vec::new(), finalized: 0 });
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
        self.calls.insert(id.to_owned(), Call { node: call, job: None });
        Ok(StreamBlock { kind: "tool_use", node: call, target: input, streamed: false })
    }

    fn complete_call(&mut self, call: NodeId, block: &Value, uuid: Option<&str>) -> Result<()> {
        let (id, tool, input) = (block["id"].as_str().unwrap_or_default(), block["name"].as_str().unwrap_or_default(), &block["input"]);
        if let Some(uuid) = uuid {
            self.w().set(call, UUID_ATTR, uuid)?;
        }
        if let Some(title) = call_title(input) {
            self.w().set(call, attr::TITLE, title)?;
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
        let Some(turn) = self.current_turn()? else { return Ok(()) };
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
            let node = match self.next_streamed(message_id, kind) {
                Some(streamed) => {
                    if !streamed.streamed && !text.is_empty() {
                        self.w().set_text(streamed.target, text)?;
                    }
                    streamed.node
                }
                None if kind == "tool_use" => self.open_call(turn, block["id"].as_str().unwrap_or_default(), block["name"].as_str().unwrap_or_default(), &text)?.node,
                None => self.open_message(turn, kind, body["model"].as_str().map(str::to_owned), &text)?.node,
            };
            if kind == "tool_use" {
                self.complete_call(node, block, uuid)?;
            } else {
                if let Some(uuid) = uuid {
                    self.w().set(node, attr::ID, uuid)?;
                }
                self.finish_message(node)?;
            }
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

    fn on_user(&mut self, raw: &Value) -> Result<()> {
        if raw["parent_tool_use_id"].is_null()
            && let Some(uuid) = raw["uuid"].as_str().filter(|uuid| self.steers.contains_key(*uuid))
        {
            return self.finish_steer(uuid, MessageStatus::Done);
        }
        let content = &raw["message"]["content"];
        if !raw["parent_tool_use_id"].is_null() || self.draining > 0 || raw["isReplay"] == true || content.is_null() {
            return Ok(());
        }
        if let Some(compaction) = self.open_compaction.filter(|_| raw["isCompactSummary"] == true) {
            self.open_compaction = None;
            return self.w().set_text(compaction, content_text(content).unwrap_or_else(|| content.to_string()));
        }
        let Some(blocks) = content.as_array() else { return self.ext("user", raw) };
        let mut rest = Vec::new();
        for block in blocks {
            if block["type"] == "tool_result" {
                if blocks.len() == 1 && raw["tool_use_result"]["status"] == "async_launched" && raw["tool_use_result"]["isAsync"] == true
                    && let Some(tool) = block["tool_use_id"].as_str()
                    && self.foreground_agents.values().any(|id| id == tool)
                {
                    self.agent_backgrounded(tool);
                }
                self.on_tool_result(block, raw["uuid"].as_str())?;
            } else {
                rest.push(block.clone());
            }
        }
        if rest.is_empty() {
            return Ok(());
        }
        let mut raw = raw.clone();
        raw["message"]["content"] = Value::Array(rest);
        self.ext("user", &raw)
    }

    fn on_tool_result(&mut self, block: &Value, uuid: Option<&str>) -> Result<()> {
        let id = block["tool_use_id"].as_str().unwrap_or_default();
        let Some(&Call { node, job }) = self.calls.get(id) else { return self.ext("tool_result", block) };
        let content = &block["content"];
        let (text, json) = match content_text(content) {
            _ if content.is_null() => (String::new(), false),
            Some(text) => (text, false),
            None => (content.to_string(), true),
        };
        let is_error = block["is_error"] == true;
        let mut attrs = vec![(attr::IS_ERROR, V::Bool(is_error))];
        attrs.extend(uuid.map(|uuid| (UUID_ATTR, uuid.into())));
        attrs.extend(json.then(|| (attr::FORMAT, "json".into())));
        self.w().insert(node, E::Result, attrs, text)?;
        self.w().close(node, if is_error { CallStatus::Error } else { CallStatus::Done })?;
        self.ledger.take(&Key::Call(id.to_owned()));
        self.foreground_agents.retain(|_, tool| tool != id);
        match job {
            Some(job) => self.w().close(job, if is_error { JobStatus::Error } else { JobStatus::Done }),
            None => Ok(()),
        }
    }

    fn on_result(&mut self, raw: &Value) -> Result<()> {
        if self.draining > 0 {
            self.draining -= 1;
            return Ok(());
        }
        let single = raw["user_message_uuid"].as_str();
        let group = raw["user_message_uuids"].as_array().into_iter().flatten().filter_map(Value::as_str);
        for uuid in single.into_iter().chain(group) { self.finish_steer(uuid, MessageStatus::Done)?; }
        let Some(turn) = self.turn() else { return Ok(()) };
        let tokens = USAGE.iter().map(|&(name, key)| (name, raw["usage"][key].as_i64())).chain([(attr::DURATION_MS, raw["duration_ms"].as_i64())]);
        let mut attrs: Vec<(&str, V)> = tokens.filter_map(|(name, n)| Some((name, V::Int(n?)))).collect();
        attrs.extend(raw["total_cost_usd"].as_f64().map(|cost| (attr::COST, V::Float(cost))));
        attrs.extend(self.model.as_deref().map(|model| (attr::MODEL, model.into())));
        if !attrs.is_empty() {
            self.w().insert(turn, E::Usage, attrs, "")?;
        }
        let status = if raw["terminal_reason"].as_str().is_some_and(|r| r.starts_with("aborted")) {
            TurnStatus::Cancelled
        } else if raw["is_error"] == true || raw["subtype"].as_str().is_some_and(|s| s != "success") {
            TurnStatus::Error
        } else {
            TurnStatus::Done
        };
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
        let Some(turn) = self.current_turn()? else {
            let deny = json!({"behavior": "deny", "message": "The turn was interrupted."});
            return Ok(Some(Output::Write(control_response(request_id, Ok(deny)))));
        };
        let (tool, input) = (request["tool_name"].as_str().unwrap_or_default(), &request["input"]);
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
        if pending.kind == DecisionKind::Plan && response["behavior"] == "allow" {
            self.record_mode(SessionMode::Normal)?;
        }
        self.resume_turn()?;
        Ok(Some(control_response(&pending.request_id, Ok(response))))
    }

    fn ext(&mut self, kind: &str, raw: &Value) -> Result<()> {
        self.w().ext(self.turn().unwrap_or(self.ledger.session), HARNESS, kind, raw).map(drop)
    }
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
    use super::*;

    #[test]
    fn claude_steer_echoes_are_acknowledged_and_unconsumed_steers_are_cancelled() {
        let sink = Arc::new(omgui_core::MemorySink::new());
        let config = SessionConfig { session_id: "steer-fixture".into(), ..Default::default() };
        let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
        mapper.open_turn("initial prompt", "owner", "initial").unwrap();
        mapper.steer("accepted steer", "owner", "steer-one").unwrap();
        mapper.steer("unconsumed steer", "owner", "steer-two").unwrap();

        mapper.handle(json!({
            "type": "user", "uuid": "steer-one", "isReplay": true,
            "message": { "role": "user", "content": "accepted steer" }
        })).unwrap();
        mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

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
