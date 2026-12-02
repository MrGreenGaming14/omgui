use crate::claude::mapper::{Mapper, Output, UUID_ATTR, control_response};
use crate::claude::{HARNESS, activity::{Activity, Deadline}, attachments, native::ClaudeNative};
use crate::kit::rpc::Writer;
use crate::kit::{Framing, Inbound, Incoming, NativeCodec, RpcError, StdioRpc};
use async_trait::async_trait;
use omgui_contracts::harness::{
    Adapter, Answer, Availability, Capabilities, ContextDelivery, Feature, HarnessModel, HarnessSession, McpAuthChallenge, McpAuthStatus,
    McpTransport, ModelSelection, ModelSwitch, Prompt, SessionConfig, SessionEvent, SessionState,
};
use omgui_contracts::tools::{self, CallCtx, ToolSpec};
use omgui_core::{DecisionKind, Dom, ElementKind, NodeId, PatchSink, SCHEMA_VERSION, SessionMode, attr};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

const INTERRUPT_GRACE: Duration = Duration::from_secs(5);
const EXIT_GRACE: Duration = Duration::from_secs(10);
pub const HOST_SERVER: &str = "omgui-host";
const MCP_VERSION: &str = "2025-06-18";
const PRIVATE_REQUEST: &str = "omgui_mcp_";
const MCP_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);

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
        let shared = Shared::new(config, mapper);
        let rpc = Arc::new(StdioRpc::spawn(command, ClaudeControl::default(), shared.clone())?);
        let _ = shared.writer.set(rpc.writer());
        let mut session = ClaudeSession { shared, rpc, models: None };
        let init = session.control("initialize", json!({"hooks": null})).await?;
        session.models = init["models"].as_array().map(|models| models.iter().filter_map(model).collect());
        tokio::spawn(watch_activity(session.shared.deadline.subscribe(), Arc::downgrade(&session.shared), Arc::downgrade(&session.rpc)));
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
        let caps = caps.features(&[Feature::Fork, Feature::Compaction, Feature::Subagents, Feature::PlanMode, Feature::McpAuth]);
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

#[derive(Default)]
struct ClaudeControl {
    auth_started: AtomicBool,
}

impl Framing for ClaudeControl {
    fn request(&self, id: &Value, method: &str, mut params: Value) -> Value {
        if matches!(method, "mcp_authenticate" | "mcp_oauth_callback_url") {
            self.auth_started.store(true, Ordering::Relaxed);
        }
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

    fn trace_frame(&self, frame: &Value) -> bool {
        ![&frame["request_id"], &frame["response"]["request_id"]].into_iter()
            .any(|id| id.as_str().is_some_and(|id| id.starts_with(PRIVATE_REQUEST)))
    }

    fn exit_stderr(&self, stderr: String) -> String {
        if stderr.is_empty() || !self.auth_started.load(Ordering::Relaxed) {
            return stderr;
        }
        // Claude can write auth data asynchronously. Once auth starts, only emit
        // fixed diagnostic text selected from known error codes, never raw lines.
        stderr.lines().rev()
            .filter_map(|line| line.trim_start().strip_prefix("Error: ")?.split_once(':').map(|(code, _)| code))
            .find_map(|code| match code {
                "EACCES" | "EPERM" => Some("Claude encountered a filesystem permission error"),
                "ENOENT" => Some("Claude could not find a required path"),
                "ENOSPC" => Some("Claude ran out of filesystem space"),
                "EMFILE" => Some("Claude exhausted its open file limit"),
                _ => None,
            })
            .unwrap_or("Claude stderr was withheld because this process handled MCP authentication")
            .into()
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
            let (name, ctx) = (message["params"]["name"].as_str().unwrap_or_default(), CallCtx { session_id: session_id.to_owned(), ..Default::default() });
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
    pdf_bytes: Mutex<usize>,
    activity: Mutex<Activity>,
    deadline: watch::Sender<Option<Deadline>>,
}

impl Shared {
    fn new(config: SessionConfig, mapper: Mapper) -> Arc<Self> {
        let state = watch::Sender::new(mapper.state());
        Arc::new_cyclic(|me| Self {
            me: me.clone(), mapper: Mutex::new(mapper), state, writer: OnceLock::new(), config,
            pdf_bytes: Mutex::default(), activity: Mutex::default(), deadline: watch::Sender::new(None),
        })
    }

    fn mapped<T>(&self, f: impl FnOnce(&mut Mapper) -> T) -> T {
        self.map_progress(|mapper| (f(mapper), false))
    }

    fn map_progress<T>(&self, f: impl FnOnce(&mut Mapper) -> (T, bool)) -> T {
        let mut mapper = self.mapper.locked();
        let (out, progress) = f(&mut mapper);
        let state = mapper.state();
        let deadline = self.activity.locked().observe(mapper.turn(), mapper.retry(), state, mapper.stopping(), progress);
        self.deadline.send_if_modified(|current| {
            if *current == deadline { return false }
            *current = deadline;
            true
        });
        self.state.send_replace(state);
        out
    }

    fn expire(&self, deadline: Deadline) -> bool {
        self.mapped(|mapper| {
            if mapper.turn() != Some(deadline.turn) || mapper.stopping() || mapper.state() != SessionState::Running
                || *self.deadline.borrow() != Some(deadline) || Instant::now() < deadline.at
            {
                return false;
            }
            if let Err(error) = mapper.timeout(deadline.failure.notice()) {
                tracing::warn!(%error, "recording the Claude timeout failed");
            }
            true
        })
    }

    async fn wait_for_stop(&self, turn: NodeId) {
        let mut changes = self.state.subscribe();
        while self.mapper.locked().stop_pending(turn) {
            if changes.changed().await.is_err() {
                return;
            }
        }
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
        let auth_changed = kind == "system" && msg["subtype"] == "init" && msg["mcp_servers"].is_array();
        match self.map_progress(|mapper| {
            let progress = mapper.is_turn_progress(kind, &msg);
            let result = mapper.handle(msg);
            let progress = progress && result.is_ok();
            (result, progress)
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
            Ok(None) => {
                if auth_changed && let Some(events) = &self.config.session_events {
                    let _ = events.send(SessionEvent::McpAuthChanged);
                }
            }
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

async fn watch_activity(
    mut deadline: watch::Receiver<Option<Deadline>>,
    shared: Weak<Shared>,
    rpc: Weak<StdioRpc<ClaudeControl>>,
) {
    loop {
        let current = *deadline.borrow_and_update();
        let Some(current) = current else {
            if deadline.changed().await.is_err() { return }
            continue;
        };
        tokio::select! {
            _ = tokio::time::sleep_until(current.at) => {
                let (Some(shared), Some(rpc)) = (shared.upgrade(), rpc.upgrade()) else { return };
                if shared.expire(current) {
                    let id = Value::from(format!("omgui_{}", rpc.next_id()));
                    let _ = tokio::time::timeout(INTERRUPT_GRACE, rpc.request_as(id, "interrupt", json!({}))).await;
                    rpc.kill();
                    return;
                }
            }
            changed = deadline.changed() => if changed.is_err() { return },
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

    async fn mcp_control(&self, subtype: &str, request: Value, error: &str) -> Result<Value> {
        let id = Value::from(format!("{PRIVATE_REQUEST}{}", self.rpc.next_id()));
        tokio::time::timeout(MCP_CONTROL_TIMEOUT, self.rpc.request_as(id, subtype, request)).await
            .map_err(|_| Error::new(Errc::Timeout, format!("{error}: the request timed out")))?
            .map_err(|err| Error::new(Error::from(err).code, error))
    }

    async fn mcp_status(&self) -> Result<Value> {
        const ERROR: &str = "Claude could not report MCP server status";
        let mut response = self.mcp_control("mcp_status", json!({"liveReply": true}), ERROR).await?;
        if !response["mcpServers"].is_array() {
            return fail(Errc::Protocol, ERROR);
        }
        let servers = response["mcpServers"].take();
        self.shared.mapped(|m| m.record_mcp_status(&servers))?;
        Ok(servers)
    }
}

fn web_url(text: &str) -> Option<url::Url> {
    if !omgui_util::text::is_http_url(text) {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    (url.host().is_some() && url.username().is_empty() && url.password().is_none()).then_some(url)
}

fn model(model: &Value) -> Option<HarnessModel> {
    let id = model["value"].as_str()?.to_owned();
    let efforts = model["supportedEffortLevels"].as_array().into_iter().flatten().filter_map(|level| level.as_str().map(str::to_owned)).collect();
    let name = model["displayName"].as_str().map_or_else(|| id.clone(), str::to_owned);
    Some(HarnessModel { name, id, provider: "anthropic".to_owned(), efforts })
}

#[async_trait]
impl HarnessSession for ClaudeSession {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        if self.state() == SessionState::Closed {
            return fail(Errc::Closed, "the session is closed");
        }
        let mut pdf_bytes = *self.shared.pdf_bytes.locked();
        let previous_bytes = pdf_bytes;
        let mut content = Value::String(prompt.text.clone());
        if !prompt.attachments.is_empty() {
            let mut blocks = vec![json!({"type": "text", "text": prompt.text})];
            blocks.extend(attachments::blocks(&prompt.attachments, &mut pdf_bytes).await?);
            content = Value::Array(blocks);
        }
        let uuid = uuid::Uuid::new_v4().to_string();
        let session_id = self.shared.mapper.locked().native_id().unwrap_or("default").to_owned();
        let message = json!({"role": "user", "content": content});
        let line = json!({"type": "user", "message": message, "parent_tool_use_id": null, "session_id": session_id, "uuid": uuid});
        let mut sent = self.shared.pdf_bytes.locked();
        let added = pdf_bytes - previous_bytes;
        if *sent + added > attachments::PDF_SESSION_LIMIT {
            return fail(Errc::Parse, "Claude PDF attachments are limited to 28 MB per session");
        }
        self.shared.mapped(|m| {
            m.open_turn(&prompt.text, &prompt.by, &uuid)?;
            if let Err(error) = self.shared.write(&line) {
                m.exited()?;
                return Err(error);
            }
            Ok(())
        })?;
        *sent += added;
        Ok(())
    }

    async fn interrupt(&self) -> Result<()> {
        let Some(turn) = self.shared.mapped(Mapper::begin_stop) else { return Ok(()) };
        let shared = self.shared.clone();
        let rpc = self.rpc.clone();
        // Continue processing an issued Stop even if the UI drops its reply task.
        tokio::spawn(async move {
            let id = Value::from(format!("omgui_{}", rpc.next_id()));
            let until = Instant::now() + INTERRUPT_GRACE;
            let reason = match tokio::time::timeout_at(until, rpc.request_as(id, "interrupt", json!({}))).await {
                Ok(Ok(_)) => {
                    // Wait for both frames before exposing Idle, regardless of their order.
                    shared.mapped(|mapper| mapper.acknowledge_stop(turn))?;
                    if tokio::time::timeout_at(until, shared.wait_for_stop(turn)).await.is_ok() {
                        return Ok(());
                    }
                    "Claude acknowledged the interrupt but did not finish the turn"
                }
                Ok(Err(error)) => {
                    if !shared.mapped(|mapper| mapper.reject_stop(turn))? {
                        return Ok(());
                    }
                    return match error {
                        RpcError::Command { message, .. } => fail(Errc::Protocol, message),
                        other => Err(other.into()),
                    };
                }
                Err(_) => "Claude did not acknowledge the interrupt",
            };
            match shared.mapped(|mapper| mapper.expire_stop(turn, reason)) {
                Ok(false) => return Ok(()),
                Ok(true) => {}
                Err(error) => tracing::warn!(%error, "recording the Claude Stop timeout failed"),
            }
            rpc.kill();
            fail(Errc::Timeout, reason)
        }).await.map_err(|error| Error::new(Errc::Internal, error.to_string()))?
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        match self.shared.mapped(|m| m.answer(decision, answer))? {
            Some(line) => self.shared.write(&line),
            None => Ok(()),
        }
    }

    async fn mcp_auth_status(&self) -> Result<McpAuthStatus> {
        let servers = self.mcp_status().await?;
        Ok(McpAuthStatus {
            required: super::servers_with_status(&servers, "needs-auth").into_iter().collect(),
            connected: super::servers_with_status(&servers, "connected").into_iter().collect(),
        })
    }

    async fn start_mcp_auth(&self, server: &str) -> Result<Option<McpAuthChallenge>> {
        let status = self.mcp_auth_status().await?;
        if !status.required.iter().any(|name| name == server) {
            return fail(Errc::Rejected, "This MCP server is no longer reporting that it needs sign-in");
        }
        let result = self.mcp_control("mcp_authenticate", json!({"serverName": server, "liveReply": true}), "Claude could not start MCP sign-in").await?;
        match result["authUrl"].as_str() {
            Some(url) if web_url(url).is_some() => Ok(Some(McpAuthChallenge {
                url: url.to_owned(),
                callback_expected: result["callbackExpected"].as_bool().unwrap_or(true),
            })),
            None if result["requiresUserAction"] == false => Ok(None),
            _ => fail(Errc::Protocol, "Claude did not provide a valid MCP sign-in URL"),
        }
    }

    async fn finish_mcp_auth(&self, server: &str, callback: &str) -> Result<()> {
        let has_result = web_url(callback).is_some_and(|url| url.query_pairs().any(|(name, value)| matches!(name.as_ref(), "code" | "error") && !value.is_empty()));
        if !has_result {
            return fail(Errc::Parse, "Paste the full redirect URL from the browser");
        }
        self.mcp_control("mcp_oauth_callback_url", json!({"serverName": server, "callbackUrl": callback}),
            "Claude could not complete MCP sign-in. Paste the redirect URL from this attempt or start again").await?;
        Ok(())
    }

    async fn reconnect_mcp(&self, server: &str) -> Result<()> {
        const ERROR: &str = "Claude could not reconnect the MCP server";
        self.mcp_control("mcp_reconnect", json!({"serverName": server}), ERROR).await?;
        let status = self.mcp_auth_status().await?;
        if status.connected.iter().any(|name| name == server) {
            Ok(())
        } else {
            fail(Errc::Rejected, ERROR)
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
        let settled = self.shared.mapped(Mapper::close_cancelled);
        self.rpc.shutdown(EXIT_GRACE).await;
        settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::activity::Failure;
    use omgui_core::{MemorySink, answer};

    fn fixture() -> (Arc<Shared>, Arc<MemorySink>) {
        let config = SessionConfig { session_id: "activity".into(), ..Default::default() };
        let sink = Arc::new(MemorySink::new());
        let mapper = Mapper::create(sink.clone(), &config).unwrap();
        (Shared::new(config, mapper), sink)
    }

    async fn retry(shared: &Shared) {
        shared.on_notification("system", json!({
            "type": "system", "subtype": "api_retry", "attempt": 1, "maxAttempts": 4, "retryDelayMs": 500
        })).await;
    }

    #[tokio::test(start_paused = true)]
    async fn claude_deadlines_pause_for_user_decisions_and_exclude_background_frames() {
        let (shared, sink) = fixture();
        shared.mapped(|m| m.open_turn("first", "user", "one")).unwrap();
        let original = (*shared.deadline.borrow()).unwrap();
        assert_eq!(original.failure, Failure::Stalled);
        tokio::time::advance(Duration::from_secs(30)).await;
        shared.on_notification("assistant", json!({
            "type": "assistant", "parent_tool_use_id": "background",
            "message": {"content": []}
        })).await;
        assert_eq!(*shared.deadline.borrow(), Some(original));

        shared.on_notification("control_request", json!({
            "type": "control_request", "request_id": "approval",
            "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "fixture"}}
        })).await;
        assert_eq!(*shared.state.borrow(), SessionState::Waiting);
        assert_eq!(*shared.deadline.borrow(), None);
        tokio::time::advance(Duration::from_secs(360)).await;
        assert!(!shared.expire(original));
        let decision = sink.with_dom(|dom| dom.iter().find(|n| n.kind == ElementKind::Decision).unwrap().id);
        shared.mapped(|m| m.answer(decision, Answer {
            values: vec![answer::ALLOW_ONCE.into()], by: "user".into(), ..Default::default()
        })).unwrap();
        let resumed = (*shared.deadline.borrow()).unwrap();
        assert_eq!(resumed.turn, original.turn);
        assert!(resumed.at > original.at);
    }

    #[tokio::test(start_paused = true)]
    async fn claude_retry_reuses_the_active_deadline_and_old_stop_does_not_cancel_a_new_turn() {
        let (shared, sink) = fixture();
        let first = shared.mapped(|m| m.open_turn("first", "user", "one")).unwrap();
        retry(&shared).await;
        let retry_deadline = (*shared.deadline.borrow()).unwrap();
        assert_eq!(retry_deadline.failure, Failure::RetryExpired);
        tokio::time::advance(Duration::from_secs(30)).await;
        retry(&shared).await;
        assert_eq!(*shared.deadline.borrow(), Some(retry_deadline));

        assert_eq!(shared.mapped(Mapper::begin_stop), Some(first));
        assert_eq!(*shared.deadline.borrow(), None);
        shared.on_notification("result", json!({"type": "result", "subtype": "success"})).await;
        assert_eq!(*shared.state.borrow(), SessionState::Running);
        assert_eq!(shared.mapped(|m| m.open_turn("early", "user", "early")).unwrap_err().code, Errc::Busy);
        shared.mapped(|m| m.acknowledge_stop(first)).unwrap();

        let next = shared.mapped(|m| m.open_turn("second", "user", "two")).unwrap();
        assert!(!shared.mapped(|m| m.reject_stop(first)).unwrap());
        assert_eq!(*shared.state.borrow(), SessionState::Running);
        assert!(!shared.expire(retry_deadline));
        retry(&shared).await;
        let current = (*shared.deadline.borrow()).unwrap();
        assert_eq!(current.turn, next);

        tokio::time::advance(Duration::from_secs(120)).await;
        assert!(shared.expire(current));
        assert!(!shared.expire(current));
        shared.on_notification("result", json!({"type": "result", "subtype": "success"})).await;
        assert_eq!(*shared.state.borrow(), SessionState::Closed);
        sink.with_dom(|dom| {
            let first_turn = dom.get(first).unwrap();
            let second_turn = dom.get(next).unwrap();
            assert_eq!(first_turn.str_attr(attr::STATUS), Some("done"));
            assert_eq!(second_turn.str_attr(attr::STATUS), Some("error"));
            assert_eq!(dom.iter().filter(|node| node.text == Failure::RetryExpired.notice()).count(), 1);
        });
    }

    #[test]
    fn claude_mcp_auth_stderr_retains_only_fixed_diagnostics() {
        let control = ClaudeControl::default();
        assert_eq!(control.exit_stderr("pre-auth diagnostic".into()), "pre-auth diagnostic");
        control.request(&json!("omgui_mcp_fixture"), "mcp_oauth_callback_url", json!({}));
        let stderr = "https://example.test/?code=oauth-secret\nError: ENOSPC: /private/file";
        assert_eq!(control.exit_stderr(stderr.into()), "Claude ran out of filesystem space");
        assert_eq!(
            control.exit_stderr("late callback containing oauth-secret".into()),
            "Claude stderr was withheld because this process handled MCP authentication",
        );
    }
}
