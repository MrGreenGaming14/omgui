//! Running registered servers: one supervisor task per server keeps its stdio child or HTTP session connected.

use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use loa_contracts::surface::SurfaceUri;
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::exec::StderrTail;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation, JsonObject, ReadResourceRequestParams, Resource,
    ResourceContents, Tool,
};
use rmcp::service::{NotificationContext, RunningService};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::{StreamableHttpClientTransport, TokioChildProcess};
use rmcp::{ClientHandler, Peer, RoleClient, ServiceExt};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::Filter;
use crate::spec::{ServerSpec, Transport};

/// How long a crashed child may keep stderr open (a grandchild can inherit it) before its last words are given up on.
const STDERR_DRAIN: Duration = Duration::from_secs(1);

/// Restart delay of a failing server: doubles per failure up to `max`; a connection that stayed up `max` resets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    pub initial: Duration,
    pub max: Duration,
}

impl Backoff {
    fn delay(&self, attempt: u32) -> Duration {
        self.initial.saturating_mul(1 << attempt.min(16)).min(self.max)
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub backoff: Backoff,
    /// Limit for spawning or reaching a server and finishing the handshake.
    pub connect_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        let backoff = Backoff { initial: Duration::from_millis(500), max: Duration::from_secs(30) };
        Self { backoff, connect_timeout: Duration::from_secs(30) }
    }
}

/// What the Tools panel shows next to a server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    Running,
    /// Disabled, stopped by the user, or shut down.
    Stopped,
    /// The last start failed or the server went away; a restart is pending unless stopped.
    Error(String),
}

/// Something the UI should redraw for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Status { server: String, status: Status },
    ToolsChanged { server: String },
    ResourcesChanged { server: String },
    Removed { server: String },
}

/// One server as the Tools panel lists it.
#[derive(Clone, Debug)]
pub struct ServerView {
    pub spec: ServerSpec,
    pub status: Status,
    pub tools: Vec<ToolView>,
}

#[derive(Clone, Debug)]
pub struct ToolView {
    pub tool: Tool,
    /// What the filter passed to [`Manager::view`] says.
    pub allowed: bool,
}

/// The `surface://` uri a resource declares, if it is a surface.
pub fn surface_uri(resource: &Resource) -> Option<SurfaceUri> {
    resource.uri.parse().ok()
}

fn unknown(name: &str) -> Error {
    Error::new(Errc::NotFound, format!("no server named `{name}`"))
}

fn taken(name: &str) -> Error {
    Error::new(Errc::AlreadyExists, format!("a server named `{name}` already exists"))
}

fn service_failed(server: &str) -> impl FnOnce(rmcp::ServiceError) -> Error {
    move |e| Error::new(Errc::Protocol, format!("server `{server}`: {e}"))
}

/// Runs the registered MCP servers. Cloning shares the same servers.
#[derive(Clone)]
pub struct Manager {
    inner: Arc<Inner>,
}

struct Inner {
    servers: Mutex<BTreeMap<String, Entry>>,
    events: broadcast::Sender<Event>,
    options: Options,
    http: reqwest::Client,
}

struct Entry {
    spec: ServerSpec,
    shared: Arc<Shared>,
    /// The supervisor task keeping the server connected.
    run: Option<(CancellationToken, JoinHandle<()>)>,
}

/// State a supervisor publishes and calls read.
struct Shared {
    name: String,
    status: watch::Sender<Status>,
    peer: Mutex<Option<Peer<RoleClient>>>,
    tools: Mutex<Arc<[Tool]>>,
    events: broadcast::Sender<Event>,
}

impl Shared {
    fn set_status(&self, status: Status) {
        self.status.send_replace(status.clone());
        let _ = self.events.send(Event::Status { server: self.name.clone(), status });
    }

    fn peer(&self) -> Result<Peer<RoleClient>> {
        self.peer.locked().clone().ok_or_else(|| Error::new(Errc::Closed, format!("server `{}` isn't running", self.name)))
    }
}

/// The client side handler of one connection: keeps the tool list fresh.
struct Client(Arc<Shared>);

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(ClientCapabilities::default(), Implementation::new("loa", env!("CARGO_PKG_VERSION")))
    }

    async fn on_tool_list_changed(&self, context: NotificationContext<RoleClient>) {
        match context.peer.list_all_tools().await {
            Ok(tools) => {
                *self.0.tools.locked() = tools.into();
                let _ = self.0.events.send(Event::ToolsChanged { server: self.0.name.clone() });
            }
            Err(e) => tracing::warn!(server = self.0.name, "relisting tools: {e}"),
        }
    }

    async fn on_resource_list_changed(&self, _context: NotificationContext<RoleClient>) {
        let _ = self.0.events.send(Event::ResourcesChanged { server: self.0.name.clone() });
    }
}

impl Manager {
    pub fn new(options: Options) -> Result<Self> {
        let (events, _) = broadcast::channel(256);
        Ok(Self { inner: Arc::new(Inner { servers: Mutex::default(), events, options, http: http_client()? }) })
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

    /// Registers a server and starts it when it is enabled.
    pub fn add(&self, spec: ServerSpec) -> Result<()> {
        spec.validate()?;
        let mut servers = self.inner.servers.locked();
        if servers.contains_key(&spec.name) {
            return Err(taken(&spec.name));
        }
        let shared = Arc::new(Shared {
            name: spec.name.clone(),
            status: watch::Sender::new(Status::Stopped),
            peer: Mutex::default(),
            tools: Mutex::new(Arc::new([])),
            events: self.inner.events.clone(),
        });
        let mut entry = Entry { spec, shared, run: None };
        if entry.spec.enabled {
            entry.run = Some(self.spawn(&entry));
        }
        servers.insert(entry.spec.name.clone(), entry);
        Ok(())
    }

    /// Stops a server and forgets it.
    pub async fn remove(&self, name: &str) -> Result<ServerSpec> {
        let entry = self.inner.servers.locked().remove(name).ok_or_else(|| unknown(name))?;
        finish(entry.run).await;
        let _ = self.inner.events.send(Event::Removed { server: name.to_owned() });
        Ok(entry.spec)
    }

    /// Swaps the server registered as `name` (or none) for `spec`, which may carry a new name.
    pub async fn replace(&self, name: &str, spec: ServerSpec) -> Result<()> {
        spec.validate()?;
        if spec.name != name && self.inner.servers.locked().contains_key(&spec.name) {
            return Err(taken(&spec.name));
        }
        match self.remove(name).await {
            Err(e) if e.code != Errc::NotFound => Err(e),
            _ => self.add(spec),
        }
    }

    /// Starts a stopped server (and marks it enabled in the running set).
    pub fn start(&self, name: &str) -> Result<()> {
        let mut servers = self.inner.servers.locked();
        let entry = servers.get_mut(name).ok_or_else(|| unknown(name))?;
        entry.spec.enabled = true;
        if entry.run.as_ref().is_none_or(|(_, task)| task.is_finished()) {
            entry.run = Some(self.spawn(entry));
        }
        Ok(())
    }

    /// Stops a server and waits until its child has exited.
    pub async fn stop(&self, name: &str) -> Result<()> {
        let run = {
            let mut servers = self.inner.servers.locked();
            let entry = servers.get_mut(name).ok_or_else(|| unknown(name))?;
            entry.spec.enabled = false;
            entry.run.take()
        };
        finish(run).await;
        Ok(())
    }

    /// Stops and starts a server now, skipping any pending backoff.
    pub async fn restart(&self, name: &str) -> Result<()> {
        self.stop(name).await?;
        self.start(name)
    }

    /// Stops every server and waits for their children to exit.
    pub async fn shutdown(&self) {
        let runs: Vec<_> = self.inner.servers.locked().values_mut().filter_map(|entry| entry.run.take()).collect();
        runs.iter().for_each(|(stop, _)| stop.cancel());
        for (_, task) in runs {
            let _ = task.await;
        }
    }

    /// The registered specs, sorted by name.
    pub fn specs(&self) -> Vec<ServerSpec> {
        self.inner.servers.locked().values().map(|entry| entry.spec.clone()).collect()
    }

    pub fn status(&self, name: &str) -> Option<Status> {
        self.shared(name).ok().map(|shared| shared.status.borrow().clone())
    }

    pub fn watch(&self, name: &str) -> Option<watch::Receiver<Status>> {
        self.shared(name).ok().map(|shared| shared.status.subscribe())
    }

    /// Every server with its status and tools, each marked with what `filter` allows.
    pub fn view(&self, filter: &Filter) -> Vec<ServerView> {
        let servers = self.inner.servers.locked();
        let view = |entry: &Entry| {
            let tools = entry.shared.tools.locked().clone();
            let tools = tools.iter().map(|tool| ToolView { allowed: filter(&entry.spec.name, &*tool.name), tool: tool.clone() });
            ServerView { spec: entry.spec.clone(), status: entry.shared.status.borrow().clone(), tools: tools.collect() }
        };
        servers.values().map(view).collect()
    }

    /// The tools of a running server that `filter` allows.
    pub fn tools(&self, server: &str, filter: &Filter) -> Result<Vec<Tool>> {
        let tools = self.shared(server)?.tools.locked().clone();
        Ok(tools.iter().filter(|tool| filter(server, &*tool.name)).cloned().collect())
    }

    /// Calls a tool; refused without contacting the server when `filter` doesn't allow it.
    pub async fn call_tool(&self, server: &str, tool: &str, arguments: Option<JsonObject>, filter: &Filter) -> Result<CallToolResult> {
        if !filter(server, tool) {
            return fail(Errc::PermissionDenied, format!("tool `{tool}` of server `{server}` isn't allowed here"));
        }
        let mut params = CallToolRequestParams::new(tool.to_owned());
        params.arguments = arguments;
        self.shared(server)?.peer()?.call_tool(params).await.map_err(service_failed(server))
    }

    /// The resources a running server declares; empty without the resources capability.
    pub async fn list_resources(&self, server: &str) -> Result<Vec<Resource>> {
        let peer = self.shared(server)?.peer()?;
        if peer.peer_info().is_some_and(|info| info.capabilities.resources.is_none()) {
            return Ok(Vec::new());
        }
        peer.list_all_resources().await.map_err(service_failed(server))
    }

    pub async fn read_resource(&self, server: &str, uri: &str) -> Result<Vec<ResourceContents>> {
        let read = self.shared(server)?.peer()?.read_resource(ReadResourceRequestParams::new(uri)).await;
        Ok(read.map_err(service_failed(server))?.contents)
    }

    /// The `surface://` resources a running server declares.
    pub async fn surfaces(&self, server: &str) -> Result<Vec<(SurfaceUri, Resource)>> {
        let resources = self.list_resources(server).await?;
        Ok(resources.into_iter().filter_map(|resource| Some((surface_uri(&resource)?, resource))).collect())
    }

    /// Connects to `spec` once and lists its tools: the check run before a server is saved.
    pub async fn probe(&self, spec: &ServerSpec) -> Result<Vec<Tool>> {
        spec.validate()?;
        let (mut service, _) = connect(spec, (), &self.inner.http, self.inner.options.connect_timeout).await?;
        let tools = service.list_all_tools().await;
        let _ = service.close().await;
        tools.map_err(service_failed(&spec.name))
    }

    fn shared(&self, server: &str) -> Result<Arc<Shared>> {
        self.inner.servers.locked().get(server).map(|entry| entry.shared.clone()).ok_or_else(|| unknown(server))
    }

    fn spawn(&self, entry: &Entry) -> (CancellationToken, JoinHandle<()>) {
        let stop = CancellationToken::new();
        let supervisor = Supervisor {
            spec: entry.spec.clone(),
            shared: entry.shared.clone(),
            http: self.inner.http.clone(),
            options: self.inner.options.clone(),
            stop: stop.clone(),
        };
        (stop, tokio::spawn(supervisor.run()))
    }
}

async fn finish(run: Option<(CancellationToken, JoinHandle<()>)>) {
    if let Some((stop, task)) = run {
        stop.cancel();
        let _ = task.await;
    }
}

impl Drop for Inner {
    /// Without [`Manager::shutdown`], supervisors still close their children, unawaited.
    fn drop(&mut self) {
        self.servers.locked().values().filter_map(|entry| entry.run.as_ref()).for_each(|(stop, _)| stop.cancel());
    }
}

/// Keeps one server connected until stopped.
struct Supervisor {
    spec: ServerSpec,
    shared: Arc<Shared>,
    http: reqwest::Client,
    options: Options,
    stop: CancellationToken,
}

impl Supervisor {
    async fn run(self) {
        let mut attempt = 0;
        loop {
            self.shared.set_status(Status::Starting);
            let connecting = connect(&self.spec, Client(self.shared.clone()), &self.http, self.options.connect_timeout);
            let connected = tokio::select! {
                () = self.stop.cancelled() => break,
                connected = connecting => connected,
            };
            let failure = match connected {
                Ok(connection) => {
                    let started = Instant::now();
                    let Some(message) = self.serve(connection).await else { break };
                    if started.elapsed() >= self.options.backoff.max {
                        attempt = 0;
                    }
                    message
                }
                Err(e) => e.msg,
            };
            self.shared.set_status(Status::Error(failure));
            let delay = self.options.backoff.delay(attempt);
            attempt = attempt.saturating_add(1);
            tracing::info!(server = self.spec.name, "restarting in {delay:?}");
            tokio::select! {
                () = self.stop.cancelled() => break,
                () = tokio::time::sleep(delay) => {}
            }
        }
        self.shared.set_status(Status::Stopped);
    }

    /// Runs one connection until it ends: `None` when stopped, else why it failed.
    async fn serve(&self, (mut service, stderr): Connection<Client>) -> Option<String> {
        let listed = tokio::select! {
            () = self.stop.cancelled() => {
                let _ = service.close().await;
                return None;
            }
            listed = service.list_all_tools() => listed,
        };
        let tools = match listed {
            Ok(tools) => tools,
            Err(e) => {
                let _ = service.close().await;
                return Some(format!("listing tools: {e}"));
            }
        };
        *self.shared.tools.locked() = tools.into();
        *self.shared.peer.locked() = Some(service.peer().clone());
        self.shared.set_status(Status::Running);

        let cancel = service.cancellation_token();
        let waiting = service.waiting();
        tokio::pin!(waiting);
        let stopped = tokio::select! {
            _ = &mut waiting => false,
            () = self.stop.cancelled() => {
                cancel.cancel();
                let _ = waiting.await;
                true
            }
        };
        *self.shared.peer.locked() = None;
        *self.shared.tools.locked() = Arc::new([]);
        if stopped {
            return None;
        }
        Some(match last_line(stderr).await {
            Some(line) => format!("the server exited: {line}"),
            None => "the server closed the connection".to_owned(),
        })
    }
}

/// A running client session and, for a stdio child, the tail of its stderr.
type Connection<H> = (RunningService<RoleClient, H>, Option<StderrTail>);

/// The last non empty line a child wrote to stderr, once the stream closed.
async fn last_line(stderr: Option<StderrTail>) -> Option<String> {
    let stderr = stderr?;
    let _ = tokio::time::timeout(STDERR_DRAIN, stderr.closed()).await;
    stderr.joined().lines().rev().find(|line| !line.trim().is_empty()).map(str::to_owned)
}

/// `stderr` passed through unchanged, each line also logged at debug level.
fn logged(server: &str, stderr: impl AsyncRead + Unpin + Send + 'static) -> impl AsyncRead + Unpin + Send + 'static {
    let (mut tx, rx) = tokio::io::duplex(8 << 10);
    let server = server.to_owned();
    tokio::spawn(async move {
        let (mut reader, mut line) = (BufReader::new(stderr), Vec::new());
        while reader.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
            tracing::debug!(server, "stderr: {}", String::from_utf8_lossy(&line).trim_end());
            if tx.write_all(&line).await.is_err() {
                break;
            }
            line.clear();
        }
    });
    rx
}

/// Starts the server (or opens the HTTP session) and runs the MCP handshake.
async fn connect<H: ClientHandler>(spec: &ServerSpec, handler: H, http: &reqwest::Client, timeout: Duration) -> Result<Connection<H>> {
    let failed = |message: String| Error::new(Errc::Io, format!("couldn't connect to `{}`: {message}", spec.name));
    let (serving, stderr) = match &spec.transport {
        Transport::Stdio(stdio) => {
            let path_var = stdio.env.iter().find(|(key, _)| loa_util::exec::is_path_var(key)).map(|(_, value)| std::ffi::OsStr::new(value));
            let mut command = tokio::process::Command::new(loa_util::exec::resolve_in(std::path::Path::new(&stdio.command), path_var));
            command.args(&stdio.args).envs(&stdio.env);
            if let Some(cwd) = &stdio.cwd {
                #[cfg(windows)]
                command.current_dir(loa_util::fs::simplify(cwd));
                #[cfg(not(windows))]
                command.current_dir(cwd);
            }
            #[cfg_attr(not(any(unix, windows)), expect(unused_mut))]
            let mut command = process_wrap::tokio::CommandWrap::from(command);
            // Its own process group (Windows: job object), so shutdown also reaches what the server spawned (`npx`
            // runs a grandchild).
            #[cfg(unix)]
            command.wrap(process_wrap::tokio::ProcessGroup::leader());
            #[cfg(windows)]
            command.wrap(process_wrap::tokio::KillOnDrop).wrap(process_wrap::tokio::JobObject).wrap(process_wrap::tokio::CreationFlags(
                // `JobObject` sets the creation flags itself; `CreationFlags` is how ours survive it.
                windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(loa_util::exec::CREATE_NO_WINDOW),
            ));
            let (transport, stderr) = TokioChildProcess::builder(command)
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| failed(format!("can't run `{}`: {e}", stdio.command)))?;
            let stderr = stderr.map(|s| StderrTail::spawn(logged(&spec.name, s), 20));
            (tokio::time::timeout(timeout, handler.serve(transport)).await, stderr)
        }
        Transport::Http(spec) => {
            let mut headers = HashMap::with_capacity(spec.headers.len());
            for (name, value) in &spec.headers {
                let bad = |e: &dyn std::fmt::Display| failed(format!("header `{name}`: {e}"));
                headers.insert(http::HeaderName::from_bytes(name.as_bytes()).map_err(|e| bad(&e))?, http::HeaderValue::from_str(value).map_err(|e| bad(&e))?);
            }
            let config = StreamableHttpClientTransportConfig::with_uri(spec.url.as_str()).custom_headers(headers);
            let transport = StreamableHttpClientTransport::with_client(http.clone(), config);
            (tokio::time::timeout(timeout, handler.serve(transport)).await, None)
        }
    };
    match serving {
        Ok(Ok(service)) => Ok((service, stderr)),
        Ok(Err(e)) => Err(failed(match last_line(stderr).await {
            Some(last) => format!("{e}: {last}"),
            None => e.to_string(),
        })),
        Err(_) => fail(Errc::Timeout, format!("couldn't connect to `{}`: no handshake within {timeout:?}", spec.name)),
    }
}

/// The client every streamable HTTP server shares: rustls on ring with the Mozilla roots, no redirects (one would
/// replay the configured headers).
fn http_client() -> Result<reqwest::Client> {
    let failed = |e: &dyn std::fmt::Display| Error::new(Errc::Internal, format!("building the HTTP client: {e}"));
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| failed(&e))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let builder = reqwest::Client::builder().tls_backend_preconfigured(tls).pool_max_idle_per_host(0);
    builder.redirect(reqwest::redirect::Policy::none()).build().map_err(|e| failed(&e))
}

#[cfg(test)]
mod tests {
    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let backoff = super::Backoff { initial: std::time::Duration::from_millis(100), max: std::time::Duration::from_secs(1) };
        let delays: Vec<_> = [0, 1, 2, 3, 4, 5, u32::MAX].map(|attempt| backoff.delay(attempt).as_millis()).to_vec();
        assert_eq!(delays, [100, 200, 400, 800, 1000, 1000, 1000]);
    }
}
