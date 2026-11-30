//! Generic Agent Client Protocol adapter (protocol version 1, JSON-RPC 2.0 over stdio); each session runs its
//! own agent process, whose `fs/*` and `terminal/*` requests are served inside the session cwd.

mod host;
mod mapper;

use crate::kit::rpc::Writer;
use crate::kit::{Framing, Inbound, JsonRpc2, RpcError, StdioRpc, insert_root};
use async_trait::async_trait;
use host::Host;
use loa_contracts::harness::{
    Adapter, Answer, Availability, AvailabilityStatus, Capabilities, ContextDelivery, Feature, HarnessModel, HarnessSession,
    McpTransport, ModelSelection, ModelSwitch, Prompt, SessionConfig, SessionState, unsupported,
};
use loa_core::{DecisionKind, Dom, DomWriter, MemorySink, NodeId, PatchSink, SCHEMA_VERSION, SessionMode, attr};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::exec::NoWindow;
use mapper::{AcpMapper, X_AGENT};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::process::Command;
use tokio::sync::{Notify, watch};

pub const HARNESS: &str = "acp";
/// The only ACP major version spoken.
const PROTOCOL_VERSION: u64 = 1;
const FRAMING: JsonRpc2 = JsonRpc2 { header: true };

/// What the last session setup taught about the agent.
#[derive(Clone, Copy, Default)]
struct Learned {
    plan_mode: bool,
    models: bool,
}

/// The ACP adapter for one agent command line.
pub struct AcpAdapter {
    program: PathBuf,
    args: Vec<String>,
    learned: Mutex<Learned>,
    /// What availability says when the program is missing.
    missing: Option<String>,
}

impl AcpAdapter {
    /// An adapter that runs `program args…` for every session.
    pub fn new(program: impl Into<PathBuf>, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { program: program.into(), args: args.into_iter().map(Into::into).collect(), learned: Mutex::default(), missing: None }
    }

    /// Says `hint` instead of "not found" when the program is missing.
    pub fn with_missing_hint(mut self, hint: impl Into<String>) -> Self {
        self.missing = Some(hint.into());
        self
    }

    /// Spawns the agent; `root` is the `<session>` the mapper writes under.
    fn connect(&self, config: &SessionConfig, sink: Arc<dyn PatchSink>, root: NodeId, model: Option<String>) -> Result<AcpSession> {
        if !config.host_tools.is_empty() {
            return Err(unsupported(HARNESS, "host tools"));
        }
        let shared = Arc::new(Shared {
            mapper: Mutex::new(AcpMapper::new(root, model)),
            sink,
            host: Arc::new(Host::new(&config.cwd)?),
            writer: OnceLock::new(),
            writer_ready: Notify::new(),
            state: watch::Sender::new(SessionState::Idle),
            shutting_down: AtomicBool::new(false),
        });
        let mut command = Command::new(loa_util::exec::resolve(config.executable.as_ref().unwrap_or(&self.program)));
        command.no_window();
        command.args(&self.args).current_dir(&config.cwd).envs(&config.env);
        let rpc = StdioRpc::spawn(command, FRAMING, shared.clone())?;
        let _ = shared.writer.set(rpc.writer());
        shared.writer_ready.notify_one();
        Ok(AcpSession { shared, rpc })
    }

    /// Runs `initialize`, checks the protocol version and records the agent's name; returns its capabilities.
    async fn initialize(&self, session: &AcpSession) -> Result<Json> {
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": { "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": true },
            "clientInfo": { "name": "loa", "version": env!("CARGO_PKG_VERSION") },
        });
        let mut init: Json = session.rpc.request("initialize", params).await?;
        let version = &init["protocolVersion"];
        if version.as_u64() != Some(PROTOCOL_VERSION) {
            return fail(Errc::Unsupported, format!("the agent speaks ACP version {version}, this client speaks {PROTOCOL_VERSION}"));
        }
        if let Some(name) = init["agentInfo"]["name"].as_str() {
            let name = init["agentInfo"]["version"].as_str().map_or_else(|| name.to_owned(), |version| format!("{name} {version}"));
            session.shared.with(|m, w| w.set(m.root(), X_AGENT, name))?;
        }
        Ok(init["agentCapabilities"].take())
    }

    /// `initialize` then `session/new`.
    async fn create(&self, config: &SessionConfig, session: &AcpSession) -> Result<()> {
        let agent = self.initialize(session).await?;
        let params = json!({ "cwd": session.shared.host.root().to_string_lossy(), "mcpServers": mcp_servers(config, &agent)? });
        let created: Json = session.rpc.request("session/new", params).await?;
        let id = created["sessionId"].as_str().ok_or_else(|| Error::new(Errc::Protocol, "session/new returned no sessionId"))?;
        session.shared.with(|m, w| m.set_native(w, id))?;
        self.adopt(config, session, &created).await
    }

    /// `initialize` then `session/load` of `native`, skipping the history it replays.
    async fn load(&self, config: &SessionConfig, session: &AcpSession, native: &str) -> Result<()> {
        let agent = self.initialize(session).await?;
        if agent["loadSession"] != true {
            return Err(unsupported(HARNESS, "resume"));
        }
        let params = json!({ "sessionId": native, "cwd": session.shared.host.root().to_string_lossy(), "mcpServers": mcp_servers(config, &agent)? });
        let id = session.rpc.next_id();
        // The ordered response hook clears the replay before later notifications.
        session.shared.with(|m, _| {
            m.load(id.to_string(), native);
            Ok(())
        })?;
        let loaded = session.rpc.request_as(json!(id), "session/load", params).await?;
        self.adopt(config, session, &loaded).await
    }

    /// Records the models and modes (unstable `session/set_model` support) the agent offers and switches to the
    /// configured ones.
    async fn adopt(&self, config: &SessionConfig, session: &AcpSession, offered: &Json) -> Result<()> {
        let (models, modes) = (&offered["models"], &offered["modes"]);
        let (current_model, current_mode) = (models["currentModelId"].as_str(), modes["currentModeId"].as_str());
        let available_modes: Vec<String> = modes["availableModes"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(str::to_owned)).collect();
        let plan_mode = current_mode.is_some() && available_modes.iter().any(|m| m == "plan");
        *self.learned.locked() = Learned { plan_mode, models: current_model.is_some() };
        if let Some(current) = current_model {
            let model = |m: &Json| {
                let id = m["modelId"].as_str()?;
                let name = m["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(id);
                Some(HarnessModel { name: name.to_owned(), id: id.to_owned(), provider: HARNESS.to_owned(), efforts: Vec::new() })
            };
            let list: Vec<HarnessModel> = models["availableModels"].as_array().into_iter().flatten().filter_map(model).collect();
            let wanted = config.model.as_deref().filter(|wanted| *wanted != current);
            let known = wanted.is_some_and(|wanted| list.iter().any(|m| m.id == wanted));
            session.shared.with(|m, w| {
                m.models = Some(list);
                if wanted.is_none() { m.model_changed(w, current) } else { Ok(()) }
            })?;
            match wanted {
                Some(model) if known => session.switch_model(model).await?,
                Some(model) => return fail(Errc::Protocol, format!("the agent doesn't offer model {model}")),
                None => {}
            }
        }
        let Some(current) = current_mode else { return Ok(()) };
        let target = session.shared.with(|m, w| {
            m.modes = available_modes;
            m.initial_mode = Some(current.to_owned());
            m.mode_changed(w, current)?;
            Ok(config.mode.map(|mode| m.native_mode(mode)))
        })?;
        match target {
            Some(None) => Err(unsupported(HARNESS, "the configured mode")),
            Some(Some(target)) if target != current => session.switch_mode(&target).await,
            _ => Ok(()),
        }
    }
}

/// Hands out `session` once `setup` succeeded, and shuts the agent down otherwise.
async fn finish(session: AcpSession, setup: Result<()>) -> Result<Box<dyn HarnessSession>> {
    if let Err(error) = setup {
        let _ = session.shutdown().await;
        return Err(error);
    }
    Ok(Box::new(session))
}

#[async_trait]
impl Adapter for AcpAdapter {
    fn harness(&self) -> &'static str {
        HARNESS
    }

    /// Starts the agent and runs `initialize`: ready when it speaks this ACP version, the agent's name as the detail.
    async fn availability(&self) -> Availability {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let config = SessionConfig { cwd, session_id: "availability-probe".into(), ..SessionConfig::default() };
        let sink = Arc::new(MemorySink::new());
        let probe = async {
            let root = insert_root(&DomWriter::new(&*sink), HARNESS, &config)?;
            let session = self.connect(&config, sink.clone(), root, None)?;
            let initialized = self.initialize(&session).await;
            let _ = session.shutdown().await;
            initialized.map(drop)
        };
        match tokio::time::timeout(Availability::PROBE_TIMEOUT, probe).await {
            Ok(Ok(())) => {
                let agent = sink.with_dom(|dom| dom.root().and_then(|root| root.str_attr(X_AGENT)).map(str::to_owned));
                Availability { detail: agent.or_else(|| Some("ACP agent".to_owned())), ..Availability::ready(None, None) }
            }
            Ok(Err(error)) if error.code == Errc::NotFound => {
                Availability::unavailable(AvailabilityStatus::NotInstalled, self.missing.clone().unwrap_or(error.msg))
            }
            Ok(Err(error)) if error.code == Errc::Unsupported => Availability::unavailable(AvailabilityStatus::Incompatible, error.msg),
            Ok(Err(error)) => Availability::unavailable(AvailabilityStatus::Failed, error.to_string()),
            Err(_) => Availability::unavailable(AvailabilityStatus::Failed, "the agent didn't answer `initialize`"),
        }
    }

    /// Every agent takes stdio MCP servers, so project context goes as an MCP resource; the rest is learned.
    fn capabilities(&self) -> Capabilities {
        let learned = *self.learned.locked();
        let builder = Capabilities::builder().schema(SCHEMA_VERSION).decisions(&[DecisionKind::Approval]);
        let mut capabilities = builder.context(&[ContextDelivery::McpResource]).mcp_servers().build();
        if learned.plan_mode {
            capabilities.features.push(Feature::PlanMode);
        }
        if learned.models {
            capabilities.model_switch = ModelSwitch::PerTurn;
        }
        capabilities
    }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        // The root goes in first so updates right after `session/new` have a home.
        let root = insert_root(&DomWriter::new(&*sink), HARNESS, &config)?;
        let session = self.connect(&config, sink, root, config.model.clone())?;
        let setup = self.create(&config, &session).await;
        finish(session, setup).await
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "the session DOM is empty"))?;
        let native = root.str_attr(attr::NATIVE_ID).ok_or_else(|| Error::new(Errc::Parse, "the session has no native_id"))?;
        let model = config.model.clone().or_else(|| root.str_attr(attr::MODEL).map(str::to_owned));
        let session = self.connect(&config, sink, root.id, model)?;
        session.shared.mapper.locked().adopt(dom);
        let setup = self.load(&config, &session, native).await;
        finish(session, setup).await
    }
}

/// The config's MCP servers in ACP's `McpServer` shape; HTTP servers need the agent's `mcpCapabilities.http`.
fn mcp_servers(config: &SessionConfig, agent: &Json) -> Result<Vec<Json>> {
    let pairs = |map: &BTreeMap<String, String>| map.iter().map(|(name, value)| json!({ "name": name, "value": value })).collect::<Vec<_>>();
    let server = |server: &loa_contracts::harness::McpServerSpec| match &server.transport {
        McpTransport::Stdio { command, args, env } => Ok(json!({ "name": server.name, "command": command, "args": args, "env": pairs(env) })),
        McpTransport::Http { url, headers } if agent["mcpCapabilities"]["http"] == true => {
            Ok(json!({ "type": "http", "name": server.name, "url": url, "headers": pairs(headers) }))
        }
        McpTransport::Http { .. } => Err(unsupported(HARNESS, "HTTP MCP servers")),
    };
    config.mcp_servers.iter().map(server).collect()
}

/// The [`Inbound`] side of a session: the mapper, the host serving the agent's requests, the state.
struct Shared {
    mapper: Mutex<AcpMapper>,
    sink: Arc<dyn PatchSink>,
    host: Arc<Host>,
    writer: OnceLock<Writer<JsonRpc2>>,
    writer_ready: Notify,
    state: watch::Sender<SessionState>,
    shutting_down: AtomicBool,
}

impl Shared {
    /// Runs `f` on the mapper, then publishes the session state.
    fn with<T>(&self, f: impl FnOnce(&mut AcpMapper, &DomWriter) -> Result<T>) -> Result<T> {
        let mut mapper = self.mapper.locked();
        let out = f(&mut mapper, &DomWriter::new(&*self.sink));
        self.state.send_replace(mapper.state());
        out
    }

    /// Runs `f` on the mapper and sends the frames it returns.
    fn feed(&self, f: impl FnOnce(&mut AcpMapper, &DomWriter) -> Result<Vec<Json>>) -> Result<()> {
        let frames = self.with(f)?;
        frames.iter().try_for_each(|frame| Ok(self.writer.get().ok_or_else(|| Error::new(Errc::Closed, "the session is closed"))?.send(frame)?))
    }
}

fn report(result: Result<()>) {
    if let Err(error) = result {
        tracing::error!(%error, "ACP event handling failed");
    }
}

#[async_trait]
impl Inbound for Shared {
    async fn on_request(&self, method: &str, params: Json) -> std::result::Result<Json, RpcError> {
        self.host.serve(method, params).await
    }

    fn defers_requests(&self) -> bool {
        true
    }

    async fn on_deferred(&self, id: Json, method: &str, params: Json) {
        if self.writer.get().is_none() {
            self.writer_ready.notified().await;
        }
        if method == "session/request_permission" {
            return report(self.feed(|m, w| m.permission(w, id, params)));
        }
        let (host, writer, method) = (self.host.clone(), self.writer.get().cloned(), method.to_owned());
        tokio::spawn(async move {
            let frame = FRAMING.response(id, &method, host.serve(&method, params).await);
            if let Some(Err(error)) = writer.map(|writer| writer.send(&frame)) {
                tracing::warn!(%error, "couldn't answer ACP request");
            }
        });
    }

    async fn on_notification(&self, method: &str, params: Json) {
        if method == "session/update" {
            report(self.feed(|m, w| m.session_update(w, params).map(|()| Vec::new())));
        }
    }

    async fn on_response(&self, id: &str, result: &std::result::Result<Json, RpcError>) {
        let result = result.as_ref().map(Json::clone).map_err(ToString::to_string);
        report(self.feed(|m, w| m.response(w, id, result)));
    }

    async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {
        let shutdown = self.shutting_down.load(Ordering::Relaxed);
        report(self.feed(|m, w| m.closed(w, shutdown)));
        self.host.release_all();
    }
}

/// A running agent process.
struct AcpSession {
    shared: Arc<Shared>,
    rpc: StdioRpc<JsonRpc2>,
}

impl AcpSession {
    fn native(&self) -> String {
        self.shared.mapper.locked().native().to_owned()
    }

    async fn switch_mode(&self, mode: &str) -> Result<()> {
        self.rpc.request::<Json>("session/set_mode", json!({ "sessionId": self.native(), "modeId": mode })).await?;
        self.shared.with(|m, w| m.mode_changed(w, mode))
    }

    async fn switch_model(&self, model: &str) -> Result<()> {
        self.rpc.request::<Json>("session/set_model", json!({ "sessionId": self.native(), "modelId": model })).await?;
        self.shared.with(|m, w| m.model_changed(w, model))
    }
}

/// `path` as a `file://` URI, percent-encoding all but unreserved bytes and `/`.
fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(char::from(byte)),
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

/// The prompt text, then each attachment as a `resource_link`.
fn prompt_blocks(prompt: &Prompt) -> Vec<Json> {
    let mut blocks = vec![json!({ "type": "text", "text": prompt.text })];
    for attachment in &prompt.attachments {
        let name = attachment.path.file_name().unwrap_or(attachment.path.as_os_str()).to_string_lossy();
        let mut block = json!({ "type": "resource_link", "name": name, "uri": file_uri(&attachment.path) });
        if let Some(mime) = &attachment.mime {
            block["mimeType"] = json!(mime);
        }
        blocks.push(block);
    }
    blocks
}

#[async_trait]
impl HarnessSession for AcpSession {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        let id = self.rpc.next_id();
        let frame = FRAMING.request(&json!(id), "session/prompt", json!({ "sessionId": self.native(), "prompt": prompt_blocks(&prompt) }));
        // Sent under the mapper lock, so the response can't arrive before the turn opened.
        let sent = self.shared.with(|m, w| {
            match m.state() {
                SessionState::Closed => return fail(Errc::Closed, "the session is closed"),
                SessionState::Idle => {}
                _ => return fail(Errc::Busy, "a turn is already running"),
            }
            m.prompt(w, id.to_string(), &prompt)?;
            Ok(self.rpc.send(&frame))
        })?;
        if let Err(error) = sent {
            self.shared.feed(|m, w| m.response(w, &id.to_string(), Err(error.to_string())))?;
            return Err(error.into());
        }
        Ok(())
    }

    async fn interrupt(&self) -> Result<()> {
        self.shared.feed(|m, w| m.interrupt(w))
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        self.shared.feed(|m, w| Ok(vec![m.answer(decision, &answer, w)?]))
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        let (target, current) = {
            let mapper = self.shared.mapper.locked();
            (mapper.native_mode(mode), mapper.mode_id().map(str::to_owned))
        };
        let target = target.ok_or_else(|| unsupported(HARNESS, "set_mode"))?;
        if current.as_deref() == Some(target.as_str()) {
            return Ok(());
        }
        self.switch_mode(&target).await
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        self.shared.mapper.locked().models.clone().ok_or_else(|| unsupported(HARNESS, "listing models"))
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        let offered = self.shared.mapper.locked().models.as_ref().map(|models| models.iter().any(|m| m.id == selection.model));
        match (offered, &selection.role) {
            (None, _) => Err(unsupported(HARNESS, "set_model")),
            (_, Some(_)) => Err(unsupported(HARNESS, "model roles")),
            (Some(false), None) => fail(Errc::Protocol, format!("the agent doesn't offer model {}", selection.model)),
            (Some(true), None) => self.switch_model(&selection.model).await,
        }
    }

    fn harness(&self) -> &'static str {
        HARNESS
    }

    fn state(&self) -> SessionState {
        *self.shared.state.borrow()
    }

    async fn wait_idle(&self) -> Result<()> {
        let mut state = self.shared.state.subscribe();
        state.wait_for(|s| matches!(s, SessionState::Idle | SessionState::Closed)).await.map_err(|_| Error::new(Errc::Closed, "the session is closed"))?;
        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        self.shared.shutting_down.store(true, Ordering::Relaxed);
        self.rpc.kill();
        self.rpc.closed().await;
        self.shared.host.release_all();
        if self.state() != SessionState::Closed {
            self.shared.feed(|m, w| m.closed(w, true))?;
        }
        Ok(())
    }
}

impl Drop for AcpSession {
    fn drop(&mut self) {
        self.shared.shutting_down.store(true, Ordering::Relaxed);
        self.rpc.kill();
    }
}
