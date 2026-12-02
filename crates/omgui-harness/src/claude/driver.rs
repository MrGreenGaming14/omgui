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

const BOOT_LIMIT: Duration = Duration::from_secs(5 * 60);
const MCP_BOOT_LIMIT: Duration = Duration::from_secs(90);
const EXIT_GRACE: Duration = Duration::from_secs(10);
pub const HOST_SERVER: &str = "omgui-host";
const MCP_VERSION: &str = "2025-06-18";

#[derive(Clone, Debug)]
pub struct ClaudeAdapter {
    executable: PathBuf,
    boot_limit: Duration,
    mcp_limit: Duration,
}

enum StartupRetry {
    Fresh(Mapper),
    Legacy(Mapper),
}

impl ClaudeAdapter {
    pub fn with_executable(executable: impl Into<PathBuf>) -> Self {
        Self { executable: executable.into(), boot_limit: BOOT_LIMIT, mcp_limit: MCP_BOOT_LIMIT }
    }

    async fn launch(&self, config: SessionConfig, mapper: Mapper, resume: &[String]) -> Result<Box<dyn HarnessSession>> {
        let retry_config = (!config.mcp_servers.is_empty()).then(|| config.clone());
        let (error, retry) = match self.launch_once(config, mapper, resume, false).await {
            Ok(session) => return Ok(session),
            Err(error) => error,
        };
        let Some(config) = retry_config else { return Err(error) };
        let (mapper, resume, legacy) = match retry {
            Some(StartupRetry::Fresh(mapper)) => (mapper, &[][..], false),
            Some(StartupRetry::Legacy(mapper)) => (mapper, resume, true),
            None => return Err(error),
        };
        self.launch_once(config, mapper, resume, legacy).await.map_err(|(error, _)| error)
    }

    async fn launch_once(&self, config: SessionConfig, mapper: Mapper, resume: &[String], legacy: bool)
        -> std::result::Result<Box<dyn HarnessSession>, (Error, Option<StartupRetry>)>
    {
        let servers = mcp_servers(&config);
        let mut launch_servers = if legacy { servers.clone() } else { Map::new() };
        if !config.host_tools.is_empty() {
            launch_servers.insert(HOST_SERVER.to_owned(), json!({"type": "sdk", "name": HOST_SERVER}));
        }
        let mut command = crate::kit::proc::session_command(&config, &self.executable);
        command.args(command_args(&config, resume, &launch_servers));
        command.env_remove("CLAUDECODE");
        let state = watch::Sender::new(mapper.state());
        let shared = Arc::new_cyclic(|me| Shared { me: me.clone(), mapper: Mutex::new(mapper), state, writer: OnceLock::new(), config });
        let rpc = StdioRpc::spawn(command, ClaudeControl, shared.clone())
            .map_err(|error| (startup_error(error, !resume.is_empty()), None))?;
        let _ = shared.writer.set(rpc.writer());
        let mut session = ClaudeSession { shared, rpc, models: None };
        let init = match tokio::time::timeout(self.boot_limit, session.request("initialize", json!({"hooks": null}))).await {
            Ok(Ok(init)) => init,
            Ok(Err(error)) => return Err((startup_error(error, !resume.is_empty()), None)),
            Err(_) => {
                session.abort_startup().await;
                let error = Error::new(Errc::Timeout, "Claude did not start within five minutes. Check the executable and run claude doctor.");
                return Err((error, None));
            }
        };
        if !legacy && !servers.is_empty() {
            match tokio::time::timeout(self.mcp_limit, session.request("mcp_set_servers", json!({"servers": servers}))).await {
                Ok(Ok(reply)) => {
                    if let Some(errors) = reply["errors"].as_object().filter(|errors| !errors.is_empty()) {
                        tracing::warn!(failed = errors.len(), "Claude could not start some configured MCP servers");
                    }
                }
                Ok(Err(RpcError::Command { message, .. })) if message.trim().eq_ignore_ascii_case("unsupported control request subtype: mcp_set_servers") => {
                    let next = session.shared.mapper.locked().retry_start(false);
                    session.abort_startup().await;
                    let error = Error::new(Errc::Unsupported, "Claude Code requires MCP configuration at launch.");
                    return Err((error, Some(StartupRetry::Legacy(next))));
                }
                Ok(Err(error)) => {
                    let error = startup_error(error, !resume.is_empty());
                    return Err((Error::new(error.code, format!("Could not register Claude MCP servers. {error}")), None));
                }
                Err(_) => {
                    let next = session.shared.mapper.locked().retry_start(true);
                    session.abort_startup().await;
                    let error = Error::new(Errc::Timeout, "Claude did not finish MCP registration within 90 seconds. Check the configured MCP server commands and endpoints.");
                    return Err((error, Some(StartupRetry::Fresh(next))));
                }
            }
        }
        session.models = init["models"].as_array().map(|models| models.iter().filter_map(model).collect());
        Ok(Box::new(session))
    }
}

fn startup_error(error: RpcError, resumed: bool) -> Error {
    let diagnostic = match &error {
        RpcError::Exited { stderr, .. } => stderr.as_str(),
        RpcError::Command { message, .. } | RpcError::Protocol(message) => message.as_str(),
        _ => "",
    }.to_ascii_lowercase();
    if diagnostic.contains("root") && (diagnostic.contains("bypass") || diagnostic.contains("dangerously-skip-permissions")) {
        return Error::new(Errc::PermissionDenied, "Claude Code refuses bypass permissions as root. Run the app as a regular user or select default Claude permissions.");
    }
    if resumed && (diagnostic.contains("no conversation found") || diagnostic.contains("session not found")) {
        return Error::new(Errc::NotFound, "The Claude conversation was not found. Check the project and Claude configuration directories, or start a new session.");
    }
    if diagnostic.contains("not logged in") || diagnostic.contains("run /login") {
        return Error::new(Errc::Auth, "Claude Code requires sign-in. Sign in under Settings → Harnesses or run claude auth login.");
    }
    let hint = "Run claude doctor in the project directory and verify the account and executable settings.";
    match error {
        RpcError::NotFound(_) => Error::new(Errc::NotFound, "Claude Code's executable was not found. Install Claude Code or select its executable in Harness settings."),
        RpcError::Exited { status, .. } => {
            let exit = status.map_or_else(|| "unknown exit status".to_owned(), |status| status.to_string());
            Error::new(Errc::Closed, format!("Claude Code exited during startup ({exit}). {hint}"))
        }
        RpcError::Io(error) if error.kind() == std::io::ErrorKind::PermissionDenied =>
            Error::new(Errc::PermissionDenied, "Claude Code could not start because access was denied. Verify the executable and project directory permissions."),
        other => Error::new(Error::from(other).code, format!("Claude Code did not complete startup. {hint}")),
    }
}

fn command_args(config: &SessionConfig, resume: &[String], launch_servers: &Map<String, Value>) -> Vec<String> {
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
    if !launch_servers.is_empty() {
        flag("--mcp-config", &json!({ "mcpServers": launch_servers }).to_string());
    }
    args.extend(resume.iter().cloned());
    args
}

fn mcp_servers(config: &SessionConfig) -> Map<String, Value> {
    config.mcp_servers.iter().filter(|server| config.host_tools.is_empty() || server.name != HOST_SERVER).map(|server| {
        let entry = match &server.transport {
            McpTransport::Stdio { command, args, env } => json!({"type": "stdio", "command": command, "args": args, "env": env}),
            McpTransport::Http { url, headers } => json!({"type": "http", "url": url, "headers": headers}),
        };
        (server.name.clone(), entry)
    }).collect()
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

    async fn on_closed(&self, status: Option<ExitStatus>, _stderr: &str) {
        tracing::debug!(target: "claude", ?status, "Claude Code exited");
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
    async fn request(&self, subtype: &str, request: Value) -> std::result::Result<Value, RpcError> {
        let id = Value::from(format!("omgui_{}", self.rpc.next_id()));
        self.rpc.request_as(id, subtype, request).await
    }

    async fn control(&self, subtype: &str, request: Value) -> Result<Value> {
        self.request(subtype, request).await.map_err(|err| match err {
            RpcError::Command { message, .. } => Error::new(Errc::Protocol, message),
            other => other.into(),
        })
    }

    async fn abort_startup(&self) {
        self.rpc.kill();
        self.rpc.shutdown(EXIT_GRACE).await;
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
mod startup_tests {
    use super::*;
    use omgui_contracts::harness::McpServerSpec;
    use omgui_core::MemorySink;

    #[tokio::test]
    async fn boot_and_mcp_timeouts_distinguish_stages_and_retry_only_registration() {
        for (kind, attempts, message) in [
            ("boot-timeout", 1, Some("did not start within five minutes")),
            ("mcp-timeout", 2, None),
            ("mcp-repeat", 2, Some("MCP registration within 90 seconds")),
            ("mcp-legacy", 2, None),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("fixture");
            omgui_util::exec::write_executable(&path, include_str!("../../fixtures/claude/fake-cli.sh")).unwrap();
            let adapter = ClaudeAdapter {
                executable: path,
                boot_limit: Duration::from_millis(500),
                mcp_limit: Duration::from_millis(300),
            };
            let path = |name| directory.path().join(name);
            let env = [
                ("ARGS_FILE", path("argv").display().to_string()),
                ("LOG_FILE", path("requests").display().to_string()),
                ("STARTUP_ATTEMPTS", path("attempts").display().to_string()),
                ("STARTUP_KIND", kind.to_owned()),
            ].into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
            let config = SessionConfig {
                session_id: "startup-fixture".into(),
                node: "fixture-node".into(),
                cwd: directory.path().into(),
                env,
                mcp_servers: vec![McpServerSpec {
                    name: "fixture-mcp".into(),
                    transport: McpTransport::Http { url: "http://127.0.0.1:9/mcp".into(), headers: Default::default() },
                }],
                ..SessionConfig::default()
            };
            let mapper = Mapper::create(Arc::new(MemorySink::new()), &config).unwrap();
            let result = adapter.launch(config, mapper, &["--resume=native-fixture".to_owned()]).await;
            if let Some(message) = message {
                let error = result.err().expect("startup should time out");
                assert_eq!(error.code, Errc::Timeout);
                assert!(error.msg.contains(message), "{error}");
            } else {
                result.expect("MCP retry should succeed").shutdown().await.unwrap();
            }
            let launches = std::fs::read_to_string(path("attempts")).unwrap();
            let launches: Vec<_> = launches.lines().collect();
            assert_eq!(launches.len(), attempts, "{kind}");
            assert!(launches[0].contains("--resume=native-fixture"));
            if kind == "mcp-legacy" {
                assert!(launches[1].contains("--resume=native-fixture"));
                assert!(launches[1].contains("--mcp-config") && launches[1].contains("fixture-mcp"));
            } else {
                assert!(launches.iter().skip(1).all(|argv| !argv.contains("--resume=")));
            }
        }
    }
}
