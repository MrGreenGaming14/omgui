//! An HTTP/1 client for the selected local Docker Engine. It never runs the CLI
//! or follows redirects; all requests use the same socket or local named pipe.

use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Incoming;
use hyper::header::{CONNECTION, CONTENT_TYPE, HOST, UPGRADE};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use omgui_util::error::{Errc, Error, Result, fail};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;

const MIN_API_MINOR: u16 = 42;
const MAX_API_MINOR: u16 = 52;
pub(super) const INVENTORY_LIMIT: usize = 200;
pub(super) const MAX_TAIL: u32 = 1_000;
const DEFAULT_TAIL: u32 = 100;
const CONFIG_LIMIT: usize = 1024 * 1024;
const BODY_LIMIT: usize = 4 * 1024 * 1024;
const OUTPUT_LIMIT: usize = 128 * 1024;
const CHUNK_SIZE: usize = 8 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub(super) struct Engine {
    endpoint: Arc<Endpoint>,
    minor: u16,
    os: DaemonOs,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DaemonOs {
    Linux,
    Windows,
}

#[derive(Deserialize)]
struct Version {
    #[serde(rename = "ApiVersion")]
    api: String,
    #[serde(rename = "MinAPIVersion")]
    minimum: String,
    #[serde(rename = "Os")]
    os: DaemonOs,
}

#[derive(Debug, PartialEq, Eq)]
enum Endpoint {
    #[cfg(unix)]
    Unix(PathBuf),
    #[cfg(windows)]
    Pipe(PathBuf),
}

impl Endpoint {
    fn parse(host: &str) -> Result<Self> {
        if !host.contains(['?', '#', '%', '\\']) && !host.chars().any(char::is_control) {
            #[cfg(unix)]
            if let Some(path) = host.strip_prefix("unix://")
                && path.starts_with('/') && !path.starts_with("//") && path.len() > 1
            {
                return Ok(Self::Unix(path.into()));
            }
            #[cfg(windows)]
            if let Some(name) = host.strip_prefix("npipe:////./pipe/")
                && !name.is_empty() && !name.contains(['/', '*', ':', '"', '<', '>', '|'])
                && name.trim() == name && !name.ends_with('.')
            {
                return Ok(Self::Pipe(format!(r"\\.\pipe\{name}").into()));
            }
        }
        fail(Errc::Unsupported, "Docker requires a local Unix socket or Windows named pipe; remote endpoints are not supported")
    }

    async fn connect(&self) -> Result<Connection> {
        let io = match self {
            #[cfg(unix)]
            Self::Unix(path) => tokio::net::UnixStream::connect(path).await,
            #[cfg(windows)]
            Self::Pipe(path) => {
                use tokio::net::windows::named_pipe::ClientOptions;
                const ERROR_PIPE_BUSY: i32 = 231;
                let options = ClientOptions::new();
                loop {
                    match options.open(path) {
                        Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                        result => break result,
                    }
                }
            }
        };
        io.map_err(|e| io_error(e, "Could not connect to the selected local Docker Engine"))
    }
}

fn io_error(error: io::Error, message: &'static str) -> Error {
    use io::ErrorKind as Kind;
    let code = match error.kind() {
        Kind::NotFound => Errc::NotFound,
        Kind::PermissionDenied => Errc::PermissionDenied,
        Kind::InvalidInput => Errc::InvalidArgument,
        Kind::TimedOut => Errc::Timeout,
        Kind::BrokenPipe | Kind::ConnectionReset | Kind::ConnectionAborted | Kind::NotConnected => Errc::Closed,
        _ => Errc::Io,
    };
    Error::new(code, message)
}

#[cfg(unix)]
type Connection = tokio::net::UnixStream;
#[cfg(windows)]
type Connection = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(unix)]
const DEFAULT_HOST: &str = "unix:///var/run/docker.sock";
#[cfg(windows)]
const DEFAULT_HOST: &str = "npipe:////./pipe/docker_engine";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DockerConfig {
    current_context: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContextMetadata {
    #[serde(alias = "name")]
    name: String,
    #[serde(alias = "endpoints")]
    endpoints: ContextEndpoints,
}

#[derive(Deserialize)]
struct ContextEndpoints {
    docker: ContextDocker,
}

#[derive(Deserialize)]
struct ContextDocker {
    #[serde(rename = "Host", alias = "host")]
    host: String,
}

fn env_text(value: Option<OsString>) -> Result<Option<String>> {
    value.filter(|text| !text.is_empty())
        .map(|text| text.into_string().map_err(|_| Error::new(Errc::InvalidArgument, "Invalid Docker environment setting")))
        .transpose()
}

async fn config_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e, "Could not open Docker configuration")),
    };
    let mut bytes = Vec::new();
    file.take((CONFIG_LIMIT + 1) as u64).read_to_end(&mut bytes).await
        .map_err(|e| io_error(e, "Could not read Docker configuration"))?;
    if bytes.len() > CONFIG_LIMIT {
        return fail(Errc::InvalidArgument, "Docker configuration is too large");
    }
    // Never echo JSON parse messages, which can quote credentials or host strings.
    serde_json::from_slice(&bytes).map(Some).map_err(|_| Error::new(Errc::Parse, "Invalid Docker configuration"))
}

async fn select_endpoint(config_dir: Option<&Path>, host: Option<&str>, context: Option<&str>) -> Result<Endpoint> {
    // Match the CLI resolver: nonempty DOCKER_HOST selects the virtual default
    // context, then DOCKER_CONTEXT takes precedence over saved currentContext.
    if let Some(host) = host {
        return Endpoint::parse(host);
    }
    let Some(config_dir) = config_dir else {
        return match context {
            None | Some("default") => Endpoint::parse(DEFAULT_HOST),
            _ => fail(Errc::NotFound, "Could not locate the Docker configuration directory"),
        };
    };
    let saved = if context.is_none() {
        config_json::<DockerConfig>(&config_dir.join("config.json")).await?.and_then(|config| config.current_context)
    } else {
        None
    };
    match context.or(saved.as_deref()) {
        None | Some("" | "default") => Endpoint::parse(DEFAULT_HOST),
        Some(name) => {
            let digest = format!("{:x}", Sha256::digest(name.as_bytes()));
            let path = config_dir.join("contexts").join("meta").join(digest).join("meta.json");
            let meta = config_json::<ContextMetadata>(&path).await?
                .ok_or_else(|| Error::new(Errc::NotFound, "The selected Docker context was not found"))?;
            if meta.name != name {
                return fail(Errc::Parse, "Docker context metadata does not match the selected context");
            }
            Endpoint::parse(&meta.endpoints.docker.host)
        }
    }
}

fn parse_version(version: &str) -> Result<u16> {
    version.strip_prefix("1.").and_then(|minor| minor.parse().ok())
        .ok_or_else(|| Error::new(Errc::Protocol, "Invalid Docker Engine API version"))
}

async fn deadline<T>(duration: Duration, request: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(duration, request).await
        .map_err(|_| Error::new(Errc::Timeout, "The local Docker Engine operation timed out"))?
}

async fn send(endpoint: &Endpoint, method: Method, path: &str, body: Option<Bytes>, upgrade: bool) -> Result<Response<Incoming>> {
    let io = deadline(CONNECT_TIMEOUT, endpoint.connect()).await?;
    let mut builder = Request::builder().method(method).uri(path).header(HOST, "docker");
    if body.is_some() {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    if upgrade {
        builder = builder.header(CONNECTION, "Upgrade").header(UPGRADE, "tcp");
    }
    let request = builder.body(Full::new(body.unwrap_or_default()))
        .map_err(|_| Error::new(Errc::Internal, "Could not construct a Docker request"))?;
    let (mut sender, conn) = hyper::client::conn::http1::Builder::new()
        .max_buf_size(64 * 1024).handshake(TokioIo::new(io)).await.map_err(http_error)?;
    tokio::spawn(async move { let _ = conn.with_upgrades().await; });
    sender.send_request(request).await.map_err(http_error)
}

fn http_error(_: hyper::Error) -> Error {
    Error::new(Errc::Protocol, "The local Docker Engine connection failed")
}

fn response_error(status: StatusCode) -> Error {
    let code = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Errc::PermissionDenied,
        StatusCode::NOT_FOUND => Errc::NotFound,
        StatusCode::CONFLICT => Errc::Conflict,
        StatusCode::BAD_REQUEST => Errc::InvalidArgument,
        StatusCode::SERVICE_UNAVAILABLE => Errc::Busy,
        _ => Errc::Protocol,
    };
    // Daemon error bodies may include environment values, commands or host paths.
    Error::new(code, format!("Docker Engine rejected the request (HTTP {})", status.as_u16()))
}

async fn response_json<T: DeserializeOwned>(response: Response<Incoming>, limit: usize) -> Result<T> {
    if !response.status().is_success() {
        return Err(response_error(response.status()));
    }
    let bytes = Limited::new(response.into_body(), limit).collect().await.map_err(|e| {
        let message = if e.is::<LengthLimitError>() {
            "Docker Engine response exceeded the size limit"
        } else {
            "The local Docker Engine connection failed"
        };
        Error::new(Errc::Protocol, message)
    })?.to_bytes();
    serde_json::from_slice(&bytes).map_err(|_| Error::new(Errc::Protocol, "Invalid Docker Engine response"))
}

fn valid_id(id: &str) -> Result<()> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return fail(Errc::InvalidArgument, "Use the full 64-character lowercase Docker ID, not a name or short ID");
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String")]
pub(super) struct ContainerId(String);

impl TryFrom<String> for ContainerId {
    type Error = Error;

    fn try_from(id: String) -> Result<Self> {
        valid_id(&id)?;
        Ok(Self(id))
    }
}

impl FromStr for ContainerId {
    type Err = Error;

    fn from_str(id: &str) -> Result<Self> {
        valid_id(id)?;
        Ok(Self(id.to_owned()))
    }
}

impl AsRef<str> for ContainerId {
    fn as_ref(&self) -> &str { &self.0 }
}

impl fmt::Display for ContainerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
}

fn null_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> std::result::Result<Vec<T>, D::Error> {
    Option::<Vec<T>>::deserialize(d).map(Option::unwrap_or_default)
}

fn null_map<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> std::result::Result<BTreeMap<String, T>, D::Error> {
    Option::<BTreeMap<String, T>>::deserialize(d).map(Option::unwrap_or_default)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
pub(super) struct ContainerSummary {
    pub id: ContainerId,
    #[serde(default, deserialize_with = "null_vec")]
    pub names: Vec<String>,
    pub image: String,
    pub status: String,
    pub state: String,
    #[serde(default, deserialize_with = "null_vec")]
    pub ports: Vec<Port>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
pub(super) struct Port {
    #[serde(rename(deserialize = "IP"))]
    pub ip: Option<String>,
    pub private_port: u16,
    pub public_port: Option<u16>,
    #[serde(rename(deserialize = "Type"))]
    pub protocol: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
pub(super) struct Image {
    id: String,
    #[serde(default, deserialize_with = "null_vec")]
    repo_tags: Vec<String>,
    #[serde(default, deserialize_with = "null_vec")]
    repo_digests: Vec<String>,
    created: i64,
    size: i64,
    #[serde(default, deserialize_with = "container_count")]
    containers: Option<u64>,
}

fn container_count<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<u64>, D::Error> {
    // The Engine uses -1 where usage has not been calculated.
    Ok(Option::<i64>::deserialize(d)?.and_then(|n| u64::try_from(n).ok()))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
pub(super) struct Volume {
    name: String,
    driver: String,
    scope: String,
    created_at: Option<String>,
    #[serde(default)]
    cluster_volume: Option<ClusterVolume>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
struct ClusterVolume {
    spec: ClusterVolumeSpec,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
struct ClusterVolumeSpec {
    availability: Option<String>,
}

#[derive(Deserialize)]
struct Volumes {
    #[serde(rename = "Volumes", default, deserialize_with = "null_vec")]
    entries: Vec<Volume>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
pub(super) struct Network {
    id: String,
    name: String,
    driver: String,
    scope: String,
    internal: bool,
    attachable: bool,
    #[serde(default)]
    config_only: bool,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Lifecycle {
    Start,
    Stop,
    Restart,
    Remove,
}

impl Lifecycle {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Remove => "remove",
        }
    }

    fn route(self, id: &ContainerId) -> (Method, String) {
        match self {
            Self::Remove => (Method::DELETE, format!("/containers/{id}")),
            _ => (Method::POST, format!("/containers/{id}/{}", self.name())),
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Logs {
    pub tail: Option<u32>,
    /// Only include logs since this Unix timestamp in seconds.
    pub since: Option<u64>,
}

impl Logs {
    pub(super) fn validate(self) -> Result<Self> {
        if self.tail.is_some_and(|tail| tail > MAX_TAIL) {
            return fail(Errc::InvalidArgument, format!("Docker log tail must be at most {MAX_TAIL} lines"));
        }
        if self.since.is_some_and(|since| since > i64::MAX as u64) {
            return fail(Errc::InvalidArgument, "Docker log since timestamp is out of range");
        }
        Ok(self)
    }

    fn route(self, id: &ContainerId, follow: bool) -> String {
        let tail = self.tail.unwrap_or(DEFAULT_TAIL);
        let follow = u8::from(follow);
        let mut path = format!("/containers/{id}/logs?stdout=1&stderr=1&tail={tail}&follow={follow}");
        if let Some(since) = self.since {
            use fmt::Write;
            let _ = write!(path, "&since={since}");
        }
        path
    }
}

#[derive(Deserialize)]
struct Identity {
    #[serde(rename = "Id")]
    id: ContainerId,
}

fn ensure_identity(requested: &ContainerId, actual: &ContainerId) -> Result<()> {
    if requested != actual {
        return fail(Errc::Conflict, "Docker resolved the ID to a different container; refresh the container list");
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct InspectResponse {
    id: ContainerId,
    name: String,
    config: InspectConfig,
    state: InspectState,
    #[serde(default, deserialize_with = "null_vec")]
    mounts: Vec<Mount>,
    network_settings: Option<NetworkSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct InspectConfig {
    #[serde(default, deserialize_with = "env_names")]
    env: Vec<String>,
    #[serde(default, deserialize_with = "null_map")]
    exposed_ports: BTreeMap<String, IgnoredAny>,
}

fn env_names<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<String>, D::Error> {
    let mut names: Vec<String> = null_vec(d)?;
    for name in &mut names {
        if let Some(eq) = name.find('=') {
            name.truncate(eq);
        }
    }
    names.retain(|name| !name.is_empty());
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
struct InspectState {
    status: String,
    running: bool,
    health: Option<Health>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
struct Health {
    status: String,
    failing_streak: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "PascalCase"))]
struct Mount {
    #[serde(rename(deserialize = "Type"))]
    kind: String,
    name: Option<String>,
    destination: String,
    #[serde(rename(deserialize = "RW"))]
    writable: bool,
}

#[derive(Deserialize)]
struct NetworkSettings {
    #[serde(rename = "Ports", default, deserialize_with = "null_map")]
    ports: BTreeMap<String, Option<Vec<PortBinding>>>,
}

#[derive(Deserialize)]
struct PortBinding {
    #[serde(rename = "HostIp")]
    ip: String,
    #[serde(rename = "HostPort")]
    port: String,
}

#[derive(Serialize)]
pub(super) struct Inspection {
    id: ContainerId,
    name: String,
    env_names: Vec<String>,
    state: InspectState,
    mounts: Vec<Mount>,
    ports: Vec<Port>,
}

impl InspectResponse {
    fn sanitize(self) -> Result<Inspection> {
        let mut ports = self.network_settings.map_or_else(BTreeMap::new, |network| network.ports);
        for key in self.config.exposed_ports.into_keys() {
            ports.entry(key).or_insert(None);
        }
        let mut exposed = Vec::new();
        let invalid_port = || Error::new(Errc::Protocol, "Invalid Docker Engine port mapping");
        for (key, bindings) in ports {
            let (number, protocol) = key.split_once('/').ok_or_else(invalid_port)?;
            let private_port = number.parse().map_err(|_| invalid_port())?;
            match bindings {
                Some(bindings) if !bindings.is_empty() => {
                    for binding in bindings {
                        exposed.push(Port {
                            ip: Some(binding.ip),
                            private_port,
                            public_port: Some(binding.port.parse().map_err(|_| invalid_port())?),
                            protocol: protocol.to_owned(),
                        });
                    }
                }
                _ => exposed.push(Port { ip: None, private_port, public_port: None, protocol: protocol.to_owned() }),
            }
        }
        Ok(Inspection { id: self.id, name: self.name, env_names: self.config.env, state: self.state, mounts: self.mounts, ports: exposed })
    }
}

pub(super) type ExecStream = TokioIo<hyper::upgrade::Upgraded>;

#[derive(Deserialize)]
struct ExecInspect {
    #[serde(rename = "ContainerID")]
    container: ContainerId,
    #[serde(rename = "Running")]
    running: bool,
    #[serde(rename = "ExitCode")]
    exit_code: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct LogOutput {
    text: String,
    truncated: bool,
}

#[derive(Serialize)]
pub(super) struct CommandOutput {
    stdout: String,
    stderr: String,
    truncated: bool,
    exit_code: i64,
}

impl Engine {
    pub(super) async fn discover() -> Result<Self> {
        let host = env_text(std::env::var_os("DOCKER_HOST"))?;
        let (dir, context) = if host.is_some() {
            (None, None)
        } else {
            let dir = std::env::var_os("DOCKER_CONFIG").filter(|dir| !dir.is_empty()).map(PathBuf::from)
                .or_else(|| std::env::home_dir().map(|home| home.join(".docker")));
            (dir, env_text(std::env::var_os("DOCKER_CONTEXT"))?)
        };
        let endpoint = deadline(CONNECT_TIMEOUT, select_endpoint(dir.as_deref(), host.as_deref(), context.as_deref())).await?;
        let version: Version = deadline(CONNECT_TIMEOUT, async {
            response_json(send(&endpoint, Method::GET, "/version", None, false).await?, CONFIG_LIMIT).await
        }).await?;
        let minor = parse_version(&version.api)?.min(MAX_API_MINOR);
        if minor < MIN_API_MINOR || minor < parse_version(&version.minimum)? {
            return fail(Errc::Unsupported, "The Docker Engine API version is not supported");
        }
        Ok(Self { endpoint: Arc::new(endpoint), minor, os: version.os })
    }

    async fn request(&self, method: Method, route: &str, body: Option<Bytes>, upgrade: bool) -> Result<Response<Incoming>> {
        let path = format!("/v1.{}{route}", self.minor);
        send(&self.endpoint, method, &path, body, upgrade).await
    }

    async fn json<T: DeserializeOwned>(&self, route: &str) -> Result<T> {
        deadline(REQUEST_TIMEOUT, async {
            response_json(self.request(Method::GET, route, None, false).await?, BODY_LIMIT).await
        }).await
    }

    pub(super) async fn containers(&self) -> Result<Vec<ContainerSummary>> {
        self.list(&format!("/containers/json?all=1&limit={INVENTORY_LIMIT}")).await
    }

    async fn list<T: DeserializeOwned>(&self, route: &str) -> Result<Vec<T>> {
        let mut list: Vec<T> = self.json(route).await?;
        list.truncate(INVENTORY_LIMIT);
        Ok(list)
    }

    pub(super) async fn images(&self) -> Result<Vec<Image>> {
        self.list::<Image>("/images/json?all=1").await
    }

    pub(super) async fn volumes(&self) -> Result<Vec<Volume>> {
        let mut response: Volumes = self.json("/volumes").await?;
        response.entries.truncate(INVENTORY_LIMIT);
        Ok(response.entries)
    }

    pub(super) async fn networks(&self) -> Result<Vec<Network>> {
        self.list::<Network>("/networks").await
    }

    async fn check_id(&self, id: &ContainerId) -> Result<()> {
        // Docker falls back to name resolution even for a full-length ID. Don't
        // authorize an existing name that happens to equal a nonexistent ID.
        let identity: Identity = self.json(&format!("/containers/{id}/json")).await?;
        ensure_identity(id, &identity.id)
    }

    pub(super) async fn inspect(&self, id: &ContainerId) -> Result<Inspection> {
        let response: InspectResponse = self.json(&format!("/containers/{id}/json")).await?;
        ensure_identity(id, &response.id)?;
        response.sanitize()
    }

    /// Call only with local approval for this action and exact ID.
    pub(super) async fn lifecycle(&self, id: &ContainerId, action: Lifecycle) -> Result<()> {
        self.check_id(id).await?;
        let (method, route) = action.route(id);
        let response = deadline(REQUEST_TIMEOUT, self.request(method, &route, None, false)).await?;
        let status = response.status();
        if status.is_success() || status == StatusCode::NOT_MODIFIED && matches!(action, Lifecycle::Start | Lifecycle::Stop) {
            return Ok(());
        }
        Err(response_error(status))
    }

    async fn open_logs(&self, id: &ContainerId, options: Logs, follow: bool) -> Result<LogStream> {
        let path = options.validate()?.route(id, follow);
        self.check_id(id).await?;
        let response = deadline(REQUEST_TIMEOUT, self.request(Method::GET, &path, None, false)).await?;
        if !response.status().is_success() {
            return Err(response_error(response.status()));
        }
        let content_type = response.headers().get(CONTENT_TYPE).map(|value| value.as_bytes());
        let multiplexed = match content_type {
            Some(b"application/vnd.docker.raw-stream") => false,
            Some(b"application/vnd.docker.multiplexed-stream") => true,
            _ => return fail(Errc::Protocol, "Unexpected Docker Engine log stream format"),
        };
        Ok(LogStream::new(StreamSource::Http(response.into_body()), multiplexed))
    }

    pub(super) async fn follow_logs(&self, id: &ContainerId, options: Logs) -> Result<LogStream> {
        self.open_logs(id, options, true).await
    }

    pub(super) async fn read_logs(&self, id: &ContainerId, options: Logs) -> Result<LogOutput> {
        deadline(OUTPUT_TIMEOUT, async {
            let mut stream = self.open_logs(id, options, false).await?;
            let mut bytes = Vec::new();
            let mut truncated = false;
            while let Some(chunk) = stream.next().await? {
                let remaining = OUTPUT_LIMIT - bytes.len();
                truncated |= append_output(&mut bytes, &chunk, remaining);
                if truncated { break; }
            }
            Ok(LogOutput { text: into_text(bytes), truncated })
        }).await
    }

    /// Call only with local approval for an interactive shell on the exact ID.
    pub(super) async fn shell(&self, id: &ContainerId, rows: u16, cols: u16) -> Result<ExecStream> {
        let cmd = match self.os {
            DaemonOs::Linux => "/bin/sh",
            DaemonOs::Windows => "cmd.exe",
        };
        let (_, stream) = self.exec(id, &[cmd], Some([rows, cols])).await?;
        Ok(stream)
    }

    /// Call only with local approval for this argv on the exact ID.
    pub(super) async fn run_command(&self, id: &ContainerId, argv: &[String]) -> Result<CommandOutput> {
        deadline(OUTPUT_TIMEOUT, async {
            let (id, stream) = self.exec(id, argv, None).await?;
            let mut stream = LogStream::new(StreamSource::Exec(stream), true);
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            let mut truncated = false;
            while let Some((channel, chunk)) = stream.next_frame().await? {
                let left = OUTPUT_LIMIT - stdout.len() - stderr.len();
                let output = if channel == 2 { &mut stderr } else { &mut stdout };
                truncated |= append_output(output, &chunk, left);
            }
            let state: ExecInspect = self.json(&format!("/exec/{id}/json")).await?;
            let exit_code = state.exit_code.filter(|_| !state.running)
                .ok_or_else(|| Error::new(Errc::Protocol, "Docker did not report a command exit code"))?;
            Ok(CommandOutput { stdout: into_text(stdout), stderr: into_text(stderr), truncated, exit_code })
        }).await
    }

    async fn exec(&self, container: &ContainerId, argv: &[impl Serialize], size: Option<[u16; 2]>) -> Result<(ContainerId, ExecStream)> {
        self.check_id(container).await?;
        let tty = size.is_some();
        let mut create = json!({"Cmd": argv, "AttachStdin": tty, "AttachStdout": true, "AttachStderr": true, "Tty": tty, "Privileged": false});
        let mut start = json!({"Detach": false, "Tty": tty});
        if let Some(size) = size {
            create["ConsoleSize"] = json!(size);
            start["ConsoleSize"] = json!(size);
            if matches!(self.os, DaemonOs::Linux) {
                create["Env"] = json!(["TERM=xterm-256color"]);
            }
        }
        let id: Identity = deadline(REQUEST_TIMEOUT, async {
            let route = format!("/containers/{container}/exec");
            let response = self.request(Method::POST, &route, Some(create.to_string().into()), false).await?;
            response_json(response, CONFIG_LIMIT).await
        }).await?;
        let state: ExecInspect = self.json(&format!("/exec/{}/json", id.id)).await?;
        ensure_identity(container, &state.container)?;
        let stream = deadline(REQUEST_TIMEOUT, async {
            let route = format!("/exec/{}/start", id.id);
            let response = self.request(Method::POST, &route, Some(start.to_string().into()), true).await?;
            if response.status() != StatusCode::SWITCHING_PROTOCOLS {
                return Err(response_error(response.status()));
            }
            if !response.headers().get(UPGRADE).is_some_and(|header| header.as_bytes().eq_ignore_ascii_case(b"tcp")) {
                return fail(Errc::Protocol, "Docker Engine returned an unexpected exec upgrade");
            }
            hyper::upgrade::on(response).await.map(TokioIo::new).map_err(http_error)
        }).await?;
        Ok((id.id, stream))
    }
}

fn append_output(output: &mut Vec<u8>, chunk: &[u8], remaining: usize) -> bool {
    output.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
    chunk.len() > remaining
}

fn into_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

enum StreamSource {
    Http(Incoming),
    Exec(ExecStream),
}

impl StreamSource {
    async fn next(&mut self) -> Result<Option<Bytes>> {
        match self {
            Self::Http(body) => {
                while let Some(frame) = body.frame().await {
                    if let Ok(data) = frame.map_err(http_error)?.into_data()
                        && !data.is_empty()
                    {
                        return Ok(Some(data));
                    }
                }
                Ok(None)
            }
            Self::Exec(stream) => {
                let mut bytes = BytesMut::with_capacity(CHUNK_SIZE);
                let read = stream.read_buf(&mut bytes).await.map_err(|e| io_error(e, "Docker exec stream disconnected"))?;
                Ok((read != 0).then(|| bytes.freeze()))
            }
        }
    }
}

pub(super) struct LogStream {
    source: StreamSource,
    pending: Bytes,
    decoder: Option<Multiplex>,
}

impl LogStream {
    fn new(source: StreamSource, multiplexed: bool) -> Self {
        Self { source, pending: Bytes::new(), decoder: multiplexed.then(Multiplex::default) }
    }

    pub(super) async fn next(&mut self) -> Result<Option<Bytes>> {
        Ok(self.next_frame().await?.map(|(_, data)| data))
    }

    async fn next_frame(&mut self) -> Result<Option<(u8, Bytes)>> {
        loop {
            if self.pending.is_empty() {
                let Some(bytes) = self.source.next().await? else {
                    if self.decoder.as_ref().is_some_and(|d| d.used != 0 || d.remaining != 0) {
                        return fail(Errc::Protocol, "Docker Engine closed a partial stream frame");
                    }
                    return Ok(None);
                };
                self.pending = bytes;
            }
            if let Some(decoder) = &mut self.decoder {
                if let Some(frame) = decoder.take(&mut self.pending)? {
                    return Ok(Some(frame));
                }
            } else {
                let size = self.pending.len().min(CHUNK_SIZE);
                return Ok(Some((1, self.pending.split_to(size))));
            }
        }
    }
}

#[derive(Default)]
struct Multiplex {
    header: [u8; 8],
    used: usize,
    channel: u8,
    remaining: usize,
}

impl Multiplex {
    fn take(&mut self, pending: &mut Bytes) -> Result<Option<(u8, Bytes)>> {
        use bytes::Buf;

        if self.remaining == 0 {
            let count = (self.header.len() - self.used).min(pending.len());
            self.header[self.used..self.used + count].copy_from_slice(&pending[..count]);
            pending.advance(count);
            self.used += count;
            if self.used != self.header.len() {
                return Ok(None);
            }
            let [channel, a, b, c, d, e, f, g] = self.header;
            if channel == 3 {
                return fail(Errc::Protocol, "Docker Engine reported a stream error");
            }
            if !matches!(channel, 1 | 2) || [a, b, c] != [0, 0, 0] {
                return fail(Errc::Protocol, "Invalid Docker Engine stream frame");
            }
            self.channel = channel;
            self.remaining = u32::from_be_bytes([d, e, f, g]) as usize;
            self.used = 0;
        }
        let size = self.remaining.min(pending.len()).min(CHUNK_SIZE);
        if size == 0 { return Ok(None); }
        self.remaining -= size;
        Ok(Some((self.channel, pending.split_to(size))))
    }
}

#[cfg(test)]
pub(super) mod tests;
