use crate::claude::mapper::{Mapper, Output, UUID_ATTR, control_response};
use crate::claude::{HARNESS, native::ClaudeNative};
use crate::kit::rpc::Writer;
use crate::kit::{Framing, Inbound, Incoming, NativeCodec, RpcError, StdioRpc};
use async_trait::async_trait;
use omgui_contracts::harness::{
    Adapter, Answer, Attachment, Availability, Capabilities, ContextDelivery, Feature, HarnessModel, HarnessSession, McpTransport, ModelSelection,
    ModelSwitch, Prompt, SessionConfig, SessionState,
};
use omgui_contracts::tools::{self, CallCtx, ToolSpec};
use omgui_core::{DecisionKind, Dom, ElementKind, NodeId, PatchSink, SCHEMA_VERSION, SessionMode, attr};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

const STALL_LIMIT: Duration = Duration::from_secs(5 * 60);
const STALL_INTERRUPT_GRACE: Duration = Duration::from_secs(5);
const EXIT_GRACE: Duration = Duration::from_secs(10);
pub const HOST_SERVER: &str = "omgui-host";
const MCP_VERSION: &str = "2025-06-18";

#[derive(Clone, Debug)]
pub struct ClaudeAdapter {
    executable: PathBuf,
}

impl ClaudeAdapter {
    pub fn with_executable(executable: impl Into<PathBuf>) -> Self {
        Self { executable: executable.into() }
    }

    async fn launch(&self, config: SessionConfig, mapper: Mapper, resume: &[String]) -> Result<Box<dyn HarnessSession>> {
        let mut command = crate::kit::proc::session_command(&config, &self.executable);
        command.args(command_args(&config, resume));
        command.env_remove("CLAUDECODE");
        let shared = Shared::new(config, mapper, STALL_LIMIT);
        let rpc = Arc::new(StdioRpc::spawn(command, ClaudeControl, shared.clone())?);
        let _ = shared.writer.set(rpc.writer());
        let mut session = ClaudeSession { shared, rpc, models: None };
        let init = session.control("initialize", json!({"hooks": null})).await?;
        session.models = init["models"].as_array().map(|models| models.iter().filter_map(model).collect());
        tokio::spawn(watch_stall(session.shared.deadline.subscribe(), Arc::downgrade(&session.shared), Arc::downgrade(&session.rpc)));
        Ok(Box::new(session))
    }
}

fn command_args(config: &SessionConfig, resume: &[String]) -> Vec<String> {
    let fixed = ["--print", "--output-format", "stream-json", "--verbose", "--input-format", "stream-json", "--forward-subagent-text"];
    let mut args: Vec<String> = fixed.into_iter().chain(["--include-partial-messages", "--permission-prompt-tool", "stdio"]).map(str::to_owned).collect();
    let mut flag = |name: &str, value: &str| args.extend([name.to_owned(), value.to_owned()]);
    let plan = (config.mode == Some(SessionMode::Plan)).then_some("plan");
    let context = config.context.as_deref().filter(|c| !c.is_empty());
    let disabled = (!config.disabled_tools.is_empty()).then(|| config.disabled_tools.join(","));
    let optional = [("--model", config.model.as_deref()), ("--effort", config.effort.as_deref()), ("--permission-mode", plan), ("--append-system-prompt", context)];
    for (name, value) in optional.into_iter().chain([("--disallowedTools", disabled.as_deref())]) {
        if let Some(value) = value {
            flag(name, value);
        }
    }
    let mut servers = Map::new();
    for server in &config.mcp_servers {
        let entry = match &server.transport {
            McpTransport::Stdio { command, args, env } => json!({"type": "stdio", "command": command, "args": args, "env": env}),
            McpTransport::Http { url, headers } => json!({"type": "http", "url": url, "headers": headers}),
        };
        servers.insert(server.name.clone(), entry);
    }
    if !config.host_tools.is_empty() {
        servers.insert(HOST_SERVER.to_owned(), json!({"type": "sdk", "name": HOST_SERVER}));
    }
    if !servers.is_empty() {
        flag("--mcp-config", &json!({ "mcpServers": servers }).to_string());
    }
    args.extend(resume.iter().cloned());
    args
}

fn resume_args(dom: &Dom, fork: bool) -> Result<Vec<String>> {
    let Some(id) = dom.root().and_then(|root| root.str_attr(attr::NATIVE_ID)) else {
        return fail(Errc::Parse, "the session has no Claude Code session id");
    };
    let mut args = vec![format!("--resume={id}")];
    if fork {
        fn uuid(n: &omgui_core::Node) -> Option<&str> {
            match n.kind {
                ElementKind::Message => n.str_attr(attr::ID),
                ElementKind::Call | ElementKind::Result => n.str_attr(UUID_ATTR),
                _ => None,
            }
        }
        let at = dom.iter().filter_map(|n| Some((n.id, uuid(n)?))).max_by_key(|(id, _)| *id);
        args.push("--fork-session".to_owned());
        args.extend(at.map(|(_, at)| format!("--resume-session-at={at}")));
    }
    Ok(args)
}

#[async_trait]
impl Adapter for ClaudeAdapter {
    fn harness(&self) -> &'static str {
        HARNESS
    }

    async fn availability(&self) -> Availability {
        Availability::probe(&self.executable, &["--version"]).await
    }

    fn capabilities(&self) -> Capabilities {
        let caps = Capabilities::builder().schema(SCHEMA_VERSION).model_switch(ModelSwitch::PerTurn);
        let caps = caps.features(&[Feature::Fork, Feature::Compaction, Feature::Subagents, Feature::PlanMode]);
        let caps = caps.decisions(&[DecisionKind::Approval, DecisionKind::Question, DecisionKind::Plan]).context(&[ContextDelivery::SystemPrompt]);
        caps.host_tools().mcp_servers().effort().import().export().build()
    }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let mapper = Mapper::create(sink, &config)?;
        self.launch(config, mapper, &[]).await
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let resume = resume_args(dom, false)?;
        self.launch(config, Mapper::attach(sink, dom)?, &resume).await
    }

    async fn fork(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let resume = resume_args(dom, true)?;
        self.launch(config, Mapper::attach(sink, dom)?, &resume).await
    }

    fn import(&self, path: &Path, sink: &dyn PatchSink) -> Result<()> {
        ClaudeNative::import(path, sink)
    }

    fn export(&self, dom: &Dom, out: &Path) -> Result<()> {
        ClaudeNative::export(dom, out)
    }
}

struct ClaudeControl;

impl Framing for ClaudeControl {
    fn request(&self, id: &Value, method: &str, mut params: Value) -> Value {
        params["subtype"] = method.into();
        json!({"type": "control_request", "request_id": id, "request": params})
    }

    fn notification(&self, method: &str, mut params: Value) -> Value {
        params["type"] = method.into();
        params
    }

    fn response(&self, id: Value, _method: &str, result: std::result::Result<Value, RpcError>) -> Value {
        let result = result.map_err(|err| match err {
            RpcError::Command { message, .. } => message,
            err => err.to_string(),
        });
        control_response(id.as_str().unwrap_or_default(), result)
    }

    fn classify(&self, mut msg: Value) -> Option<Incoming> {
        if msg["type"] != "control_response" {
            let method = msg["type"].as_str().unwrap_or_default().to_owned();
            return Some(Incoming::Notification { method, params: msg });
        }
        let mut response = msg["response"].take();
        let id = response["request_id"].as_str().unwrap_or_default().to_owned();
        let result = match response["subtype"].as_str() {
            Some("error") => {
                let message = response["error"].as_str().unwrap_or("control request failed").to_owned();
                Err(RpcError::Command { command: "control".to_owned(), message, code: None })
            }
            _ => Ok(response["response"].take()),
        };
        Some(Incoming::Response { id, result })
    }
}

async fn serve_mcp(tools: &[ToolSpec], session_id: &str, message: &Value) -> Value {
    let method = message["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => {
            let version = message["params"]["protocolVersion"].as_str().unwrap_or(MCP_VERSION);
            let server = json!({"name": HOST_SERVER, "version": env!("CARGO_PKG_VERSION")});
            json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": false}}, "serverInfo": server})
        }
        "tools/list" => {
            let schema = |t: &ToolSpec| if t.input_schema.is_object() { t.input_schema.clone() } else { json!({"type": "object"}) };
            let list: Vec<Value> = tools.iter().map(|t| json!({"name": t.name, "description": t.description, "inputSchema": schema(t)})).collect();
            json!({ "tools": list })
        }
        "tools/call" => {
            let (name, ctx) = (message["params"]["name"].as_str().unwrap_or_default(), CallCtx { session_id: session_id.to_owned() });
            let args = message["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (text, is_error) = match tools::call(tools, ctx, name, args).await {
                Ok(out) => (out.joined_text(), out.is_error),
                Err(err) => (err.msg, true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": is_error})
        }
        _ if method == "ping" || method.starts_with("notifications/") => json!({}),
        _ => return mcp_error(message, format!("method `{method}` not found")),
    };
    json!({"jsonrpc": "2.0", "id": message.get("id").unwrap_or(&Value::Null), "result": result})
}

fn mcp_error(message: &Value, text: String) -> Value {
    json!({"jsonrpc": "2.0", "id": message.get("id").unwrap_or(&Value::Null), "error": {"code": crate::kit::jsonrpc::METHOD_NOT_FOUND, "message": text}})
}

struct Shared {
    me: Weak<Shared>,
    mapper: Mutex<Mapper>,
    state: watch::Sender<SessionState>,
    writer: OnceLock<Writer<ClaudeControl>>,
    config: SessionConfig,
    deadline: watch::Sender<Option<Instant>>,
    stall_limit: Duration,
}

impl Shared {
    fn new(config: SessionConfig, mapper: Mapper, stall_limit: Duration) -> Arc<Self> {
        let state = watch::Sender::new(mapper.state());
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            mapper: Mutex::new(mapper),
            state,
            writer: OnceLock::new(),
            config,
            deadline: watch::Sender::new(None),
            stall_limit,
        })
    }

    fn mapped<T>(&self, f: impl FnOnce(&mut Mapper) -> T) -> T {
        self.map_progress(|mapper| (f(mapper), false))
    }

    fn map_progress<T>(&self, f: impl FnOnce(&mut Mapper) -> (T, bool)) -> T {
        let mut mapper = self.mapper.locked();
        let before = mapper.state();
        let (out, progress) = f(&mut mapper);
        let after = mapper.state();
        if before != after || (progress && after == SessionState::Running) {
            let deadline = (after == SessionState::Running).then(|| Instant::now() + self.stall_limit);
            self.deadline.send_replace(deadline);
        }
        self.state.send_replace(after);
        out
    }

    fn expire_stall(&self, deadline: Instant) -> bool {
        self.mapped(|mapper| {
            if mapper.state() != SessionState::Running || *self.deadline.borrow() != Some(deadline) || Instant::now() < deadline {
                return false;
            }
            if let Err(err) = mapper.fail_stalled(self.stall_limit) {
                tracing::warn!(%err, "could not record a stalled Claude turn");
            }
            true
        })
    }

    fn write(&self, line: &Value) -> Result<()> {
        Ok(self.writer.get().ok_or_else(|| Error::new(Errc::Closed, "the session is closed"))?.send(line)?)
    }
}

#[async_trait]
impl Inbound for Shared {
    async fn on_request(&self, method: &str, _params: Value) -> std::result::Result<Value, RpcError> {
        Err(RpcError::Protocol(format!("unsupported control request `{method}`")))
    }

    async fn on_notification(&self, kind: &str, msg: Value) {
        match self.map_progress(|mapper| {
            let progress = mapper.is_turn_progress(kind, &msg);
            let handled = mapper.handle(msg);
            let progress = progress && handled.is_ok();
            (handled, progress)
        }) {
            Ok(Some(Output::Write(line))) => {
                if let Err(err) = self.write(&line) {
                    tracing::warn!(%err, "writing to claude failed");
                }
            }
            Ok(Some(Output::Mcp { request_id, server, message })) => {
                let Some(shared) = self.me.upgrade() else { return };
                tokio::spawn(async move {
                    let reply = match server == HOST_SERVER {
                        true => serve_mcp(&shared.config.host_tools, &shared.config.session_id, &message).await,
                        false => mcp_error(&message, format!("server `{server}` not found")),
                    };
                    if let Err(err) = shared.write(&control_response(&request_id, Ok(json!({ "mcp_response": reply })))) {
                        tracing::warn!(%err, "answering an MCP message failed");
                    }
                });
            }
            Ok(None) => {}
            Err(err) => tracing::warn!(%err, "mapping a claude event failed"),
        }
    }

    async fn on_closed(&self, _status: Option<ExitStatus>, stderr: &str) {
        if !stderr.is_empty() {
            tracing::debug!(target: "claude", "{stderr}");
        }
        if let Err(err) = self.mapped(Mapper::exited) {
            tracing::warn!(%err, "recording the claude exit failed");
        }
    }
}

struct ClaudeSession {
    shared: Arc<Shared>,
    rpc: Arc<StdioRpc<ClaudeControl>>,
    models: Option<Vec<HarnessModel>>,
}

async fn watch_stall(
    mut deadline: watch::Receiver<Option<Instant>>,
    shared: Weak<Shared>,
    rpc: Weak<StdioRpc<ClaudeControl>>,
) {
    loop {
        let current = *deadline.borrow_and_update();
        if let Some(at) = current {
            tokio::select! {
                _ = tokio::time::sleep_until(at) => {
                    let (Some(shared), Some(rpc)) = (shared.upgrade(), rpc.upgrade()) else { return };
                    if shared.expire_stall(at) {
                        let id = Value::from(format!("omgui_{}", rpc.next_id()));
                        let _ = tokio::time::timeout(STALL_INTERRUPT_GRACE, rpc.request_as(id, "interrupt", json!({}))).await;
                        rpc.kill();
                        return;
                    }
                    continue;
                }
                changed = deadline.changed() => if changed.is_err() { return },
            }
        } else if deadline.changed().await.is_err() {
            return;
        }
    }
}

impl ClaudeSession {
    async fn control(&self, subtype: &str, request: Value) -> Result<Value> {
        let id = Value::from(format!("omgui_{}", self.rpc.next_id()));
        self.rpc.request_as(id, subtype, request).await.map_err(|err| match err {
            RpcError::Command { message, .. } => Error::new(Errc::Protocol, message),
            other => other.into(),
        })
    }
}

fn model(model: &Value) -> Option<HarnessModel> {
    let id = model["value"].as_str()?.to_owned();
    let efforts = model["supportedEffortLevels"].as_array().into_iter().flatten().filter_map(|level| level.as_str().map(str::to_owned)).collect();
    let name = model["displayName"].as_str().map_or_else(|| id.clone(), str::to_owned);
    Some(HarnessModel { name, id, provider: "anthropic".to_owned(), efforts })
}

async fn attachment_block(attachment: &Attachment) -> Result<Value> {
    match crate::kit::image_base64(attachment).await? {
        Some((media_type, data)) => Ok(json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}})),
        None => Ok(json!({"type": "text", "text": format!("Attached file: {}", attachment.path.display())})),
    }
}

#[async_trait]
impl HarnessSession for ClaudeSession {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        if self.state() == SessionState::Closed {
            return fail(Errc::Closed, "the session is closed");
        }
        let mut content = Value::String(prompt.text.clone());
        if !prompt.attachments.is_empty() {
            let mut blocks = vec![json!({"type": "text", "text": prompt.text})];
            for attachment in &prompt.attachments {
                blocks.push(attachment_block(attachment).await?);
            }
            content = Value::Array(blocks);
        }
        let uuid = uuid::Uuid::new_v4().to_string();
        let session_id = self.shared.mapper.locked().native_id().unwrap_or("default").to_owned();
        let message = json!({"role": "user", "content": content});
        let line = json!({"type": "user", "message": message, "parent_tool_use_id": null, "session_id": session_id, "uuid": uuid});
        self.shared.mapped(|m| m.open_turn(&prompt.text, &prompt.by, &uuid))?;
        self.shared.write(&line)
    }

    async fn interrupt(&self) -> Result<()> {
        if !self.shared.mapper.locked().turn_open() {
            return Ok(());
        }
        self.control("interrupt", json!({})).await?;
        self.shared.mapped(Mapper::interrupt)
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        match self.shared.mapped(|m| m.answer(decision, answer))? {
            Some(line) => self.shared.write(&line),
            None => Ok(()),
        }
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        if selection.role.is_some() {
            return fail(Errc::Unsupported, "claude-code doesn't support model roles");
        }
        self.control("set_model", json!({"model": selection.model})).await?;
        self.shared.mapper.locked().record_model(&selection.model)
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        self.control("set_permission_mode", json!({"mode": if mode == SessionMode::Plan { "plan" } else { "default" }})).await?;
        self.shared.mapper.locked().record_mode(mode)
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        self.models.clone().ok_or_else(|| Error::new(Errc::Unsupported, "claude-code doesn't support listing models with this claude version"))
    }

    async fn compact(&self, instructions: Option<String>) -> Result<()> {
        let text = instructions.map_or_else(|| "/compact".to_owned(), |i| format!("/compact {i}"));
        self.send(Prompt { text, attachments: Vec::new(), by: String::new() }).await
    }

    fn harness(&self) -> &'static str {
        HARNESS
    }

    fn state(&self) -> SessionState {
        *self.shared.state.borrow()
    }

    async fn wait_idle(&self) -> Result<()> {
        let _ = self.shared.state.subscribe().wait_for(|s| matches!(s, SessionState::Idle | SessionState::Closed)).await;
        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        self.shared.mapped(Mapper::interrupt)?;
        self.rpc.shutdown(EXIT_GRACE).await;
        self.shared.mapped(Mapper::exited)
    }
}

#[cfg(test)]
mod watchdog_tests {
    use super::*;
    use omgui_core::{MemorySink, answer};

    fn fixture(config: SessionConfig, limit: Duration) -> (Arc<Shared>, Arc<MemorySink>) {
        let sink = Arc::<MemorySink>::default();
        let mapper = Mapper::create(sink.clone(), &config).unwrap();
        (Shared::new(config, mapper, limit), sink)
    }

    fn config() -> SessionConfig {
        SessionConfig { session_id: "watchdog".into(), node: "fixture".into(), cwd: ".".into(), ..SessionConfig::default() }
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_ignores_background_frames_and_pauses_while_waiting_for_a_person() {
        let (shared, sink) = fixture(config(), STALL_LIMIT);
        tokio::time::advance(STALL_LIMIT).await;
        assert!(shared.deadline.borrow().is_none());
        assert_eq!(*shared.state.borrow(), SessionState::Idle);

        shared.mapped(|mapper| mapper.open_turn("wait for an approval", "alice", "user")).unwrap();
        let original = shared.deadline.borrow().unwrap();
        tokio::time::advance(Duration::from_secs(60)).await;
        for msg in [
            json!({"type":"keep_alive"}),
            json!({"type":"system","subtype":"status","permissionMode":"default"}),
            json!({"type":"tool_progress","tool_use_id":"expired-call"}),
            json!({"type":"user","isReplay":true,"message":{"content":"older prompt"}}),
        ] {
            let kind = msg["type"].as_str().unwrap().to_owned();
            shared.on_notification(&kind, msg).await;
            assert_eq!(*shared.deadline.borrow(), Some(original));
        }

        let request = json!({"type":"control_request","request_id":"approval","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"fixture"}}});
        shared.on_notification("control_request", request).await;
        assert_eq!(*shared.state.borrow(), SessionState::Waiting);
        assert!(shared.deadline.borrow().is_none());
        tokio::time::advance(STALL_LIMIT).await;
        assert!(!shared.expire_stall(original));
        let decision = sink.with_dom(|dom| dom.iter().find(|node| node.kind == ElementKind::Decision).unwrap().id);
        let approval = Answer { values: vec![answer::ALLOW_ONCE.into()], reason: None, by: "alice".into() };
        shared.mapped(|mapper| mapper.answer(decision, approval)).unwrap();
        assert_eq!(*shared.state.borrow(), SessionState::Running);
        let restarted = Instant::now() + STALL_LIMIT;
        assert_eq!(*shared.deadline.borrow(), Some(restarted));
        assert!(!shared.expire_stall(restarted));
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_resets_for_stream_progress_and_closes_the_stalled_turn_once() {
        let (shared, sink) = fixture(config(), STALL_LIMIT);
        shared.mapped(|mapper| mapper.open_turn("wait for output", "alice", "user")).unwrap();
        let original = shared.deadline.borrow().unwrap();
        tokio::time::advance(STALL_LIMIT - Duration::from_secs(1)).await;
        let event = json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"model-message","model":"fixture"}}});
        shared.on_notification("stream_event", event).await;
        let reset = Instant::now() + STALL_LIMIT;
        assert_eq!(*shared.deadline.borrow(), Some(reset));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!shared.expire_stall(original));
        tokio::time::advance(STALL_LIMIT - Duration::from_secs(1)).await;
        assert!(shared.expire_stall(reset));
        assert!(!shared.expire_stall(reset));
        assert_eq!(*shared.state.borrow(), SessionState::Closed);
        assert!(shared.deadline.borrow().is_none());

        let late = json!({"type":"assistant","message":{"id":"late","content":[{"type":"text","text":"late reply"}]}});
        shared.on_notification("assistant", late).await;
        sink.with_dom(|dom| {
            let turns = dom.iter().filter(|node| node.kind == ElementKind::Turn).collect::<Vec<_>>();
            assert_eq!(turns.len(), 1);
            assert_eq!(turns[0].str_attr(attr::STATUS), Some("error"));
            assert_eq!(dom.iter().filter(|node| node.text == "Claude sent nothing for 5 minutes").count(), 1);
            assert!(dom.iter().all(|node| node.text != "late reply"));
        });
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn watchdog_interrupts_and_closes_an_isolated_silent_cli() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("claude");
        omgui_util::exec::write_executable(&executable, include_str!("../../fixtures/claude/fake-cli.sh")).unwrap();
        let log = dir.path().join("stdin");
        let mut config = config();
        config.cwd = dir.path().to_owned();
        config.env.insert("ARGS_FILE".into(), dir.path().join("args").display().to_string());
        config.env.insert("LOG_FILE".into(), log.display().to_string());
        let command = crate::kit::proc::session_command(&config, &executable);
        let (shared, _) = fixture(config, Duration::from_millis(200));
        let rpc = Arc::new(StdioRpc::spawn(command, ClaudeControl, shared.clone()).unwrap());
        assert!(shared.writer.set(rpc.writer()).is_ok());
        let session = ClaudeSession { shared, rpc, models: None };
        session.control("initialize", json!({})).await.unwrap();
        let watchdog = tokio::spawn(watch_stall(session.shared.deadline.subscribe(), Arc::downgrade(&session.shared), Arc::downgrade(&session.rpc)));

        session.send(Prompt { text: "hang silently".into(), attachments: Vec::new(), by: "alice".into() }).await.unwrap();
        tokio::time::timeout(Duration::from_secs(4), session.rpc.closed()).await.unwrap();
        watchdog.await.unwrap();
        assert_eq!(session.state(), SessionState::Closed);
        let log = tokio::fs::read_to_string(log).await.unwrap();
        let frames: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(frames[0]["request"]["subtype"], "initialize");
        assert_eq!(frames[1]["type"], "user");
        assert_eq!(frames[2]["request"]["subtype"], "interrupt");
    }
}
