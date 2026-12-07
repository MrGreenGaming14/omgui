use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use omgui_contracts_base::surface::SurfaceUri;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::exec::StderrTail;
use omgui_util::workload::{Owner, track_tokio};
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
use crate::spec::ServerSpec;
use omgui_contracts_account::McpTransport;

const STDERR_DRAIN: Duration = Duration::from_secs(1);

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
    pub connect_timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        let backoff = Backoff { initial: Duration::from_millis(500), max: Duration::from_secs(30) };
        Self { backoff, connect_timeout: Duration::from_secs(30) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Starting,
    Running,
    Stopped,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Status { server: String, status: Status },
    ToolsChanged { server: String },
    ResourcesChanged { server: String },
    Removed { server: String },
}

#[derive(Clone, Debug)]
pub struct ServerView {
    pub spec: ServerSpec,
    pub status: Status,
    pub tools: Vec<ToolView>,
}

#[derive(Clone, Debug)]
pub struct ToolView {
    pub tool: Tool,
    pub allowed: bool,
}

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
    run: Option<(CancellationToken, JoinHandle<()>)>,
}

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

struct Client(Arc<Shared>);

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(ClientCapabilities::default(), Implementation::new("omgui", env!("CARGO_PKG_VERSION")))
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
        Ok(Self::with_http(options, http_client()?))
    }

    pub(crate) fn with_http(options: Options, http: reqwest::Client) -> Self {
        let (events, _) = broadcast::channel(256);
        Self { inner: Arc::new(Inner { servers: Mutex::default(), events, options, http }) }
    }

    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.inner.events.subscribe()
    }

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

    pub async fn remove(&self, name: &str) -> Result<ServerSpec> {
        let entry = self.inner.servers.locked().remove(name).ok_or_else(|| unknown(name))?;
        finish(entry.run).await;
        let _ = self.inner.events.send(Event::Removed { server: name.to_owned() });
        Ok(entry.spec)
    }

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

    pub fn start(&self, name: &str) -> Result<()> {
        let mut servers = self.inner.servers.locked();
        let entry = servers.get_mut(name).ok_or_else(|| unknown(name))?;
        entry.spec.enabled = true;
        if entry.run.as_ref().is_none_or(|(_, task)| task.is_finished()) {
            entry.run = Some(self.spawn(entry));
        }
        Ok(())
    }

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

    pub async fn restart(&self, name: &str) -> Result<()> {
        self.stop(name).await?;
        self.start(name)
    }

    pub async fn shutdown(&self) {
        let runs: Vec<_> = self.inner.servers.locked().values_mut().filter_map(|entry| entry.run.take()).collect();
        runs.iter().for_each(|(stop, _)| stop.cancel());
        for (_, task) in runs {
            let _ = task.await;
        }
    }

    pub fn specs(&self) -> Vec<ServerSpec> {
        self.inner.servers.locked().values().map(|entry| entry.spec.clone()).collect()
    }

    pub fn status(&self, name: &str) -> Option<Status> {
        self.shared(name).ok().map(|shared| shared.status.borrow().clone())
    }

    pub fn watch(&self, name: &str) -> Option<watch::Receiver<Status>> {
        self.shared(name).ok().map(|shared| shared.status.subscribe())
    }

    pub fn view(&self, filter: &Filter) -> Vec<ServerView> {
        let servers = self.inner.servers.locked();
        let view = |entry: &Entry| {
            let tools = entry.shared.tools.locked().clone();
            let tools = tools.iter().map(|tool| ToolView { allowed: filter(&entry.spec.name, &*tool.name), tool: tool.clone() });
            ServerView { spec: entry.spec.clone(), status: entry.shared.status.borrow().clone(), tools: tools.collect() }
        };
        servers.values().map(view).collect()
    }

    pub fn tools(&self, server: &str, filter: &Filter) -> Result<Vec<Tool>> {
        let tools = self.shared(server)?.tools.locked().clone();
        Ok(tools.iter().filter(|tool| filter(server, &*tool.name)).cloned().collect())
    }

    pub async fn call_tool(&self, server: &str, tool: &str, arguments: Option<JsonObject>, filter: &Filter) -> Result<CallToolResult> {
        if !filter(server, tool) {
            return fail(Errc::PermissionDenied, format!("tool `{tool}` of server `{server}` isn't allowed here"));
        }
        let mut params = CallToolRequestParams::new(tool.to_owned());
        params.arguments = arguments;
        self.shared(server)?.peer()?.call_tool(params).await.map_err(service_failed(server))
    }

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

    pub async fn surfaces(&self, server: &str) -> Result<Vec<(SurfaceUri, Resource)>> {
        let resources = self.list_resources(server).await?;
        Ok(resources.into_iter().filter_map(|resource| Some((surface_uri(&resource)?, resource))).collect())
    }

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
    fn drop(&mut self) {
        self.servers.locked().values().filter_map(|entry| entry.run.as_ref()).for_each(|(stop, _)| stop.cancel());
    }
}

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

type Connection<H> = (RunningService<RoleClient, H>, Option<StderrTail>);

async fn last_line(stderr: Option<StderrTail>) -> Option<String> {
    let stderr = stderr?;
    let _ = tokio::time::timeout(STDERR_DRAIN, stderr.closed()).await;
    stderr.joined().lines().rev().find(|line| !line.trim().is_empty()).map(str::to_owned)
}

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

async fn connect<H: ClientHandler>(spec: &ServerSpec, handler: H, http: &reqwest::Client, timeout: Duration) -> Result<Connection<H>> {
    let failed = |message: String| Error::new(Errc::Io, format!("couldn't connect to `{}`: {message}", spec.name));
    let (serving, stderr) = match &spec.transport {
        McpTransport::Stdio { command: program, args, env } => {
            let mut command = omgui_util::exec::command_with_env(std::path::Path::new(program), env.iter());
            command.args(args);
            track_tokio(&mut command, Owner::Job(format!("MCP: {}", spec.name))).map_err(|e| failed(format!("can't run `{program}`: {e}")))?;
            #[cfg_attr(not(any(unix, windows)), expect(unused_mut))]
            let mut command = process_wrap::tokio::CommandWrap::from(command);
            #[cfg(unix)]
            command.wrap(process_wrap::tokio::ProcessGroup::leader());
            #[cfg(windows)]
            omgui_util::exec::job_tree(&mut command);
            let (transport, stderr) = TokioChildProcess::builder(command)
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| failed(format!("can't run `{program}`: {e}")))?;
            let stderr = stderr.map(|s| StderrTail::spawn(logged(&spec.name, s), 20));
            (tokio::time::timeout(timeout, handler.serve(transport)).await, stderr)
        }
        McpTransport::Http { url, headers: extra } => {
            let mut headers = HashMap::with_capacity(extra.len());
            for (name, value) in extra {
                let bad = |e: &dyn std::fmt::Display| failed(format!("header `{name}`: {e}"));
                headers.insert(http::HeaderName::from_bytes(name.as_bytes()).map_err(|e| bad(&e))?, http::HeaderValue::from_str(value).map_err(|e| bad(&e))?);
            }
            let config = StreamableHttpClientTransportConfig::with_uri(url.as_str()).custom_headers(headers);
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

fn http_client() -> Result<reqwest::Client> {
    let failed = |e: &dyn std::fmt::Display| Error::new(Errc::Internal, format!("building the HTTP client: {e}"));
    let mut tls = omgui_util::tls::client_config()?;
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
