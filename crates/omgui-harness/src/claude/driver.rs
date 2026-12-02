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

const EXIT_GRACE: Duration = Duration::from_secs(10);
pub const HOST_SERVER: &str = "omgui-host";
const MCP_VERSION: &str = "2025-06-18";
const SETTINGS_REQUEST_PREFIX: &str = "omgui_settings_";

#[derive(Clone, Debug)]
pub struct ClaudeAdapter {
    executable: PathBuf,
}

impl ClaudeAdapter {
    pub fn with_executable(executable: impl Into<PathBuf>) -> Self {
        Self { executable: executable.into() }
    }

    async fn launch(&self, config: SessionConfig, mapper: Mapper, resume: &[String]) -> Result<Box<dyn HarnessSession>> {
        let requested = requested_mode(&config).map(str::to_owned);
        let mut command = crate::kit::proc::session_command(&config, &self.executable);
        command.args(command_args(&config, resume, requested.as_deref()));
        command.env_remove("CLAUDECODE");
        let state = watch::Sender::new(mapper.state());
        let shared = Arc::new_cyclic(|me| Shared { me: me.clone(), mapper: Mutex::new(mapper), state, writer: OnceLock::new(), mode_switch: tokio::sync::Mutex::new(()), config });
        let rpc = StdioRpc::spawn(command, ClaudeControl, shared.clone())?;
        let _ = shared.writer.set(rpc.writer());
        let mut session = ClaudeSession { shared, rpc, models: None };
        let init = session.control("initialize", json!({"hooks": null})).await?;
        if let Some(effective) = native_mode(&init["current_permission_mode"]) {
            session.shared.mapped(|mapper| mapper.record_permission_mode(effective))?;
            if let Some(requested) = requested.as_deref().filter(|requested| *requested != effective) {
                session.notify_permission_fallback(requested, effective, None).await?;
            }
        }
        session.models = init["models"].as_array().map(|models| models.iter().filter_map(model).collect());
        Ok(Box::new(session))
    }
}

fn requested_mode(config: &SessionConfig) -> Option<&str> {
    if config.mode == Some(SessionMode::Plan) {
        Some("plan")
    } else {
        config.approval_mode.as_deref().filter(|mode| super::PERMISSION_MODES.contains(mode))
    }
}

fn native_mode(value: &Value) -> Option<&str> {
    value.as_str().filter(|mode| super::PERMISSION_MODES.contains(mode))
}

fn mode_name(mode: &str) -> &str {
    match mode {
        "default" => "Default",
        "plan" => "Plan",
        "dontAsk" => "Approved tools only",
        "acceptEdits" => "Accept edits",
        "bypassPermissions" => "Bypass permissions",
        "auto" => "Automatic",
        _ => mode,
    }
}

fn policy_source(reply: &Value, mode: &str) -> Option<&'static str> {
    let disables = |settings: &Value| match mode {
        "bypassPermissions" => settings.pointer("/permissions/disableBypassPermissionsMode").is_some_and(|value| value == "disable"),
        "auto" => settings["disableAutoMode"] == "disable" || settings["permissions"]["disableAutoMode"] == "disable",
        _ => false,
    };
    if !disables(&reply["effective"]) {
        return None;
    }
    let sources = reply["sources"].as_array()?;
    [
        ("policySettings", "Managed Claude settings"),
        ("userSettings", "Your Claude settings"),
        ("localSettings", "Your local project settings"),
        ("projectSettings", "This project's Claude settings"),
    ].into_iter().find_map(|(key, label)| {
        sources.iter().any(|source| source["source"] == key && disables(&source["settings"])).then_some(label)
    })
}

fn permission_unavailable(code: Option<&str>) -> Option<&'static str> {
    match code? {
        "auto_mode_settings" | "bypass_disabled" => Some("Claude settings disable this mode."),
        "bypass_restricted" => Some("This Claude session restricts permission bypass."),
        "bypass_not_launched" => Some("This Claude session did not start with permission bypass available."),
        "auto_mode_fast_mode" => Some("Automatic mode is unavailable in Fast mode."),
        "auto_mode_model" => Some("The current model does not support Automatic mode."),
        "auto_mode_circuit_breaker" | "auto_mode_unavailable" => Some("Claude reports that Automatic mode is unavailable."),
        _ => None,
    }
}

fn command_args(config: &SessionConfig, resume: &[String], permission: Option<&str>) -> Vec<String> {
    let fixed = ["--print", "--output-format", "stream-json", "--verbose", "--input-format", "stream-json", "--forward-subagent-text"];
    let mut args: Vec<String> = fixed.into_iter().chain(["--include-partial-messages", "--permission-prompt-tool", "stdio"]).map(str::to_owned).collect();
    let mut flag = |name: &str, value: &str| args.extend([name.to_owned(), value.to_owned()]);

    let context = config.context.as_deref().filter(|c| !c.is_empty());
    let mut disabled = config.disabled_tools.clone();
    if permission == Some("bypassPermissions") || config.approval_mode.as_deref() == Some("bypassPermissions") {
        disabled.extend(["Bash(rm -rf /)", "Bash(rm -fr /)", "Bash(rm -rf /*)", "Bash(rm -fr /*)"].map(str::to_owned));
    }
    let disabled = (!disabled.is_empty()).then(|| disabled.join(","));
    let optional = [("--model", config.model.as_deref()), ("--effort", config.effort.as_deref()), ("--permission-mode", permission), ("--append-system-prompt", context)];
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
    if permission == Some("plan") && config.approval_mode.as_deref() == Some("bypassPermissions") {
        args.push("--allow-dangerously-skip-permissions".to_owned());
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

    fn sensitive(&self, frame: &Value) -> bool {
        frame["request_id"].as_str().or_else(|| frame["response"]["request_id"].as_str())
            .is_some_and(|id| id.starts_with(SETTINGS_REQUEST_PREFIX))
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
                let code = response["error_code"].as_str().map(str::to_owned);
                Err(RpcError::Command { command: "control".to_owned(), message, code })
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
    mode_switch: tokio::sync::Mutex<()>,
    config: SessionConfig,
}

impl Shared {
    fn mapped<T>(&self, f: impl FnOnce(&mut Mapper) -> T) -> T {
        let mut mapper = self.mapper.locked();
        let out = f(&mut mapper);
        self.state.send_replace(mapper.state());
        out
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

    async fn on_notification(&self, _kind: &str, msg: Value) {
        match self.mapped(|m| m.handle(msg)) {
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
    rpc: StdioRpc<ClaudeControl>,
    models: Option<Vec<HarnessModel>>,
}

impl ClaudeSession {
    async fn request_control(&self, subtype: &str, request: Value) -> std::result::Result<Value, RpcError> {
        let prefix = if subtype == "get_settings" { SETTINGS_REQUEST_PREFIX } else { "omgui_" };
        let id = Value::from(format!("{prefix}{}", self.rpc.next_id()));
        self.rpc.request_as(id, subtype, request).await
    }

    async fn control(&self, subtype: &str, request: Value) -> Result<Value> {
        self.request_control(subtype, request).await.map_err(control_error)
    }

    async fn notify_permission_fallback(&self, requested: &str, effective: &str, code: Option<&str>) -> Result<()> {
        let source = if matches!(requested, "auto" | "bypassPermissions")
            && matches!(code, None | Some("auto_mode_settings" | "bypass_disabled"))
        {
            tokio::time::timeout(Duration::from_secs(1), self.request_control("get_settings", json!({})))
                .await.ok().and_then(|result| result.ok()).and_then(|settings| policy_source(&settings, requested))
        } else {
            None
        };
        let reason = source.map(|source| format!("{source} disable {} mode.", mode_name(requested)))
            .or_else(|| permission_unavailable(code).map(str::to_owned))
            .unwrap_or_else(|| format!("Claude reports that {} mode is unavailable.", mode_name(requested)));
        let notice = format!("Using {} mode. {reason}", mode_name(effective));
        self.shared.mapped(|mapper| mapper.permission_notice(&notice))
    }

    async fn switch_permission_mode(&self, requested: &str) -> Result<()> {
        let _switch = self.shared.mode_switch.lock().await;
        let response = self.request_control("set_permission_mode", json!({ "mode": requested })).await;
        let (applied, rejected) = match response {
            Ok(response) => (native_mode(&response["mode"]).unwrap_or(requested).to_owned(), None),
            Err(RpcError::Command { code, .. }) if permission_unavailable(code.as_deref()).is_some() => {
                let response = self.control("set_permission_mode", json!({ "mode": "default" })).await?;
                (native_mode(&response["mode"]).unwrap_or("default").to_owned(), code)
            }
            Err(error) => return Err(control_error(error)),
        };
        self.shared.mapped(|mapper| mapper.record_permission_mode(&applied))?;
        if applied != requested {
            self.notify_permission_fallback(requested, &applied, rejected.as_deref()).await?;
        }
        Ok(())
    }
}

fn control_error(err: RpcError) -> Error {
    match err {
        RpcError::Command { message, .. } => Error::new(Errc::Protocol, message),
        other => other.into(),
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
        let (line, restore) = self.shared.mapped(|mapper| {
            let line = mapper.answer(decision, answer)?;
            Ok::<_, Error>((line, mapper.take_plan_restore()))
        })?;
        if let Some(line) = line {
            self.shared.write(&line)?;
        }
        if restore {
            self.set_mode(SessionMode::Plan).await?;
        }
        Ok(())
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        if selection.role.is_some() {
            return fail(Errc::Unsupported, "claude-code doesn't support model roles");
        }
        self.control("set_model", json!({"model": selection.model})).await?;
        self.shared.mapper.locked().record_model(&selection.model)
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        let requested = if mode == SessionMode::Plan { "plan" } else {
            self.shared.config.approval_mode.as_deref().filter(|mode| *mode != "plan" && super::PERMISSION_MODES.contains(mode)).unwrap_or("default")
        };
        self.switch_permission_mode(requested).await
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
