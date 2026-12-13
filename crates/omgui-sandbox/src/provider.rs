use omgui_settings::app::SandboxSettings;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::exec::{NoWindow, run_checked, shell_quote, which};
use omgui_util::workload::{Owner, track_tokio};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use Availability::*;

pub(crate) type Fut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[cfg(all(test, target_os = "linux"))]
#[path = "real_provider_tests.rs"]
mod real_provider_tests;

omgui_util::str_enum! {
    pub SandboxKind { Local => "local", Docker => "docker", Firecracker => "firecracker", Vm => "vm", Ssh => "ssh", Peer => "peer" }
}

impl schemars::JsonSchema for SandboxKind {
    fn schema_name() -> std::borrow::Cow<'static, str> { "SandboxKind".into() }
    fn inline_schema() -> bool { true }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string", "enum": Self::VALUES })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SandboxOptions {
    pub image: Option<String>,
    pub host: Option<String>,
    pub peer: Option<String>,
    pub network: Option<bool>,
    pub memory_mib: Option<u32>,
    pub cpus: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct SandboxSpec {
    pub name: String,
    pub workspace: PathBuf,
    pub env: Vec<(String, String)>,
    pub options: SandboxOptions,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceMode {
    Shared,
    Copied,
}

pub struct Channel {
    pub reader: Box<dyn AsyncRead + Send + Unpin>,
    pub writer: Box<dyn AsyncWrite + Send + Unpin>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Ready,
    NotConfigured,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderStatus {
    pub kind: SandboxKind,
    pub availability: Availability,
    pub detail: String,
}

pub struct PeerLink {
    pub peers: Box<dyn Fn() -> Option<Vec<(String, Option<String>)>> + Send + Sync>,
    pub open: Box<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Channel>> + Send>> + Send + Sync>,
}

#[derive(Clone, Default)]
pub struct Machine {
    pub config: SandboxSettings,
    pub stub: Option<PathBuf>,
    pub peers: Option<Arc<PeerLink>>,
}

pub(crate) enum Teardown {
    Docker { program: PathBuf, endpoint: String, id: String },
    Ssh(std::process::Command),
}

pub struct Sandbox {
    pub channel: Option<Channel>,
    pub mode: WorkspaceMode,
    child: Option<Child>,
    teardown: Option<Teardown>,
    scratch: Option<tempfile::TempDir>,
    provider: &'static str,
}

impl Sandbox {
    pub(crate) fn process(provider: &'static str, mut command: Command, mode: WorkspaceMode, teardown: Option<Teardown>) -> Result<Self> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let mut command = track_tokio(command, Owner::Job(format!("Sandbox ({provider})")))?;
        let mut child = command.spawn()?;
        let channel = Channel { reader: Box::new(child.stdout.take().expect("piped stdout")), writer: Box::new(child.stdin.take().expect("piped stdin")) };
        Ok(Self { channel: Some(channel), mode, child: Some(child), teardown, scratch: None, provider })
    }

    #[cfg(feature = "vm")]
    pub(crate) fn with_scratch(mut self, directory: tempfile::TempDir) -> Self {
        self.scratch = Some(directory);
        self
    }

    #[cfg(all(feature = "vm", target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>> {
        self.child.as_mut().expect("VM provider owns a child").try_wait().map_err(Into::into)
    }

    pub async fn stop(self) -> Result<()> {
        // Explicit stop owns its cleanup even if the waiting tool call is dropped.
        tokio::spawn(self.stop_owned()).await.map_err(|error| Error::new(Errc::Io, format!("Sandbox cleanup: {error}")))?
    }

    async fn stop_owned(mut self) -> Result<()> {
        if let Some(teardown) = self.teardown.take() {
            let result = match teardown {
                Teardown::Docker { program, endpoint, id } => docker_remove(&program, &endpoint, &id).await,
                Teardown::Ssh(cmd) => command_deadline(Command::from(cmd), "SSH sandbox cleanup").await.map(drop),
            };
            if let Err(error) = result {
                return fail(Errc::Io, format!("{}: teardown failed ({error})", self.provider));
            }
        }
        self.channel.take();
        if let Some(mut child) = self.child.take() {
            if child.try_wait()?.is_none() {
                child.kill().await?;
            }
            child.wait().await?;
        }
        if let Some(directory) = self.scratch.take() { directory.close()?; }
        Ok(())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child { let _ = child.start_kill(); }
        if let Some(teardown) = self.teardown.take() {
            let mut cmd = match teardown {
                Teardown::Docker { program, endpoint, id } => docker_rm_request(&program, &endpoint, &id),
                Teardown::Ssh(cmd) => cmd,
            };
            let _ = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        }
    }
}

pub(crate) struct Provider {
    pub(crate) kind: SandboxKind,
    pub(crate) offered: fn(&Machine) -> bool,
    pub(crate) describe: fn(&Machine) -> String,
    pub(crate) probe: fn(Machine) -> Fut<(Availability, String)>,
    pub(crate) start: fn(Machine, SandboxSpec) -> Fut<Result<Sandbox>>,
}

pub(crate) fn now<T: Send + 'static>(value: T) -> Fut<T> { Box::pin(std::future::ready(value)) }

const NO_STUB: &str = "omgui-sandbox-stub was not found next to the app or on PATH (set OMGUI_SANDBOX_STUB)";
const NO_SH: &str = "Git for Windows (sh.exe) was not found; sandbox file sync and file tools need it";
const REMOTE_STUB_UNSUPPORTED: &str = "the sandbox stub on Windows runs only on the local provider";

static PROVIDERS: &[Provider] = &[
    Provider {
        kind: SandboxKind::Local,
        offered: |m| m.stub.is_some() && (!cfg!(windows) || omgui_util::exec::posix_sh().is_some()),
        describe: |_| "this machine, in the workspace or its isolated checkout; no OS level isolation".into(),
        probe: |m| now(match m.stub {
            Some(_) if cfg!(windows) && omgui_util::exec::posix_sh().is_none() => (Unavailable, NO_SH.into()),
            Some(stub) if omgui_util::exec::is_executable(&stub) => (Ready, format!("Runs on this machine without OS isolation; checkout preference: {}", crate::isolation::backend_name())),
            _ => (Unavailable, NO_STUB.into()),
        }),
        start: |m, spec| Box::pin(local_start(m, spec)),
    },
    Provider {
        kind: SandboxKind::Docker,
        offered: |m| cfg!(target_os = "linux") && which("docker").is_some() && m.stub.is_some(),
        describe: |m| {
            let network = if m.config.docker_network { "on" } else { "off" };
            format!("a Docker container (default image {}; network {network})", m.config.docker_image)
        },
        probe: |m| Box::pin(docker_probe(m)),
        start: |m, spec| Box::pin(docker_start(m, spec)),
    },
    #[cfg(feature = "vm")]
    crate::vm::FIRECRACKER,
    #[cfg(feature = "vm")]
    crate::vm::QEMU,
    Provider {
        kind: SandboxKind::Ssh,
        offered: |m| !cfg!(windows) && which("ssh").is_some() && m.stub.is_some(),
        describe: |m| match ssh_hosts(&m.config).as_slice() {
            [] => "an SSH host; set options.host".into(),
            [only] => format!("the SSH host {only} (options.host may name another)"),
            hosts => format!("an SSH host; set options.host to one of {}", hosts.join(", ")),
        },
        probe: |m| now(match (cfg!(windows), which("ssh"), &m.stub, &ssh_hosts(&m.config)[..]) {
            (true, ..) => (Unavailable, REMOTE_STUB_UNSUPPORTED.into()),
            (_, None, ..) => (Unavailable, "No ssh client is installed".into()),
            (_, _, None, _) => (Unavailable, NO_STUB.into()),
            (.., []) => (NotConfigured, "Add a host to ~/.ssh/config or the sandbox settings".into()),
            (.., hosts) => (Ready, format!("{}; hosts must run {} on {}", hosts.join(", "), std::env::consts::OS, std::env::consts::ARCH)),
        }),
        start: |m, spec| Box::pin(ssh_start(m, spec)),
    },
    Provider {
        kind: SandboxKind::Peer,
        offered: |m| peers(m).is_some(),
        describe: |m| match peers(m).unwrap_or_default().as_slice() {
            [] => "a peer node that granted sandbox access (none right now); set options.peer".into(),
            peers => {
                let peers: Vec<String> = peers.iter().map(|(key, name)| name.as_ref().map_or_else(|| key.clone(), |name| format!("{key} ({name})"))).collect();
                format!("a peer node; set options.peer to one of {}", peers.join(", "))
            }
        },
        probe: |m| now(match peers(&m) {
            None => (Unavailable, "Peer networking is not running".into()),
            Some(peers) if peers.is_empty() => (NotConfigured, "No peer has granted this device sandbox access".into()),
            Some(peers) => (Ready, peers.into_iter().map(|(key, name)| name.unwrap_or(key)).collect::<Vec<_>>().join(", ")),
        }),
        start: |m, spec| Box::pin(peer_start(m, spec)),
    },
];

pub(crate) fn offered(machine: &Machine) -> Vec<(SandboxKind, String)> {
    PROVIDERS.iter().filter(|row| (row.offered)(machine)).map(|row| (row.kind, (row.describe)(machine))).collect()
}

pub(crate) async fn probe(machine: Machine) -> Vec<ProviderStatus> {
    let mut statuses = Vec::new();
    for row in PROVIDERS {
        let (availability, detail) = (row.probe)(machine.clone()).await;
        statuses.push(ProviderStatus { kind: row.kind, availability, detail });
    }
    statuses
}

pub(crate) async fn ensure_ready(machine: &Machine, kind: SandboxKind) -> Result<()> {
    let Some(row) = PROVIDERS.iter().find(|row| row.kind == kind) else {
        return fail(Errc::Unsupported, format!("no provider for sandbox kind `{kind}`"));
    };
    let (availability, detail) = (row.probe)(machine.clone()).await;
    if availability == Ready { Ok(()) } else { fail(Errc::Unsupported, format!("{kind}: {detail}")) }
}

pub async fn start(machine: &Machine, kind: SandboxKind, spec: SandboxSpec) -> Result<Sandbox> {
    let Some(row) = PROVIDERS.iter().find(|row| row.kind == kind) else { return fail(Errc::NotFound, format!("no provider for sandbox kind `{kind}`")) };
    (row.start)(machine.clone(), spec).await
}

pub(crate) fn program(name: &str) -> Result<PathBuf> {
    which(name).ok_or_else(|| Error::new(Errc::NotFound, format!("{name} is not installed")))
}

fn stub(machine: &Machine) -> Result<PathBuf> {
    machine.stub.clone().ok_or_else(|| Error::new(Errc::NotFound, NO_STUB))
}

pub(crate) fn find_stub() -> Option<PathBuf> {
    const STUB: &str = "omgui-sandbox-stub";
    let explicit = std::env::var_os("OMGUI_SANDBOX_STUB").map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    let near = exe.iter().flat_map(|exe| exe.ancestors().skip(1).take(5).map(|dir| dir.join(STUB)));
    explicit.into_iter().chain(near).find_map(which).or_else(|| which(STUB))
}

fn system_env() -> Vec<(String, String)> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut env: Vec<(String, String)> = ["SystemRoot", "windir", "ComSpec", "PATHEXT"].into_iter().filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?))).collect();
    if let Ok(root) = std::env::var("SystemRoot") {
        let sh = omgui_util::exec::posix_sh().and_then(|sh| sh.parent().map(|dir| format!(";{}", dir.display())));
        env.push(("PATH".to_owned(), format!(r"{root}\System32;{root}{}", sh.unwrap_or_default())));
    }
    env
}

fn stub_command(stub: &Path, root: &Path, env: Vec<(String, String)>) -> Command {
    let mut cmd = Command::new(stub);
    cmd.no_window().arg(root).current_dir(root).env_clear().envs(system_env()).envs(env);
    cmd
}

async fn local_start(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    Sandbox::process("local", stub_command(&stub(&m)?, &spec.workspace, spec.env), WorkspaceMode::Shared, None)
}

const MOUNTED_STUB: &str = "/opt/omgui/omgui-sandbox-stub";

const CLIENT_ENV: &[&str] = &[
    "PATH", "HOME", "XDG_RUNTIME_DIR", "DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_CONFIG", "DOCKER_CERT_PATH", "DOCKER_TLS_VERIFY",
    "SystemRoot", "windir", "ComSpec", "PATHEXT", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "ProgramData", "ProgramFiles",
];

fn docker(program: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.no_window().env_clear().envs(CLIENT_ENV.iter().filter_map(|key| std::env::var_os(key).map(|value| (key, value))));
    cmd
}

async fn bounded_command(command: Command, label: &str) -> Result<String> {
    let command = track_tokio(command, Owner::Job(label.to_owned()))?;
    command_deadline(command, label).await
}

async fn command_deadline(command: impl Into<omgui_util::workload::Tracked>, label: &str) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(5), run_checked(command)).await
        .map_err(|_| Error::new(Errc::Io, format!("{label} did not respond within 5 s")))?
}

async fn docker_cli(program: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::from(docker(program));
    command.args(args);
    bounded_command(command, "Docker").await
}

async fn docker_endpoint(program: &Path) -> Result<String> {
    // A context overrides DOCKER_HOST. Bind mounts must resolve on this machine, not an SSH/TCP host.
    let endpoint = if std::env::var_os("DOCKER_CONTEXT").is_none_or(|value| value.is_empty())
        && let Some(host) = std::env::var_os("DOCKER_HOST").filter(|value| !value.is_empty())
    {
        host.into_string().map_err(|_| Error::new(Errc::InvalidArgument, "DOCKER_HOST must be UTF-8"))?
    } else {
        docker_cli(program, &["context", "inspect", "--format", "{{.Endpoints.docker.Host}}"]).await?.trim().to_owned()
    };
    if endpoint.strip_prefix("unix://").is_some_and(|path| Path::new(path).is_absolute()) { Ok(endpoint) }
    else { fail(Errc::Unsupported, "use a local Docker Unix socket; sandbox bind mounts cannot use a remote context") }
}

fn docker_cmd(program: &Path, endpoint: &str) -> std::process::Command {
    let mut command = docker(program);
    command.env_remove("DOCKER_CONTEXT").args(["--host", endpoint]);
    command
}

fn valid_image(image: &str) -> bool {
    !image.is_empty() && !image.starts_with('-') && !image.chars().any(|c| c.is_control() || c.is_whitespace())
}

async fn docker_probe(m: Machine) -> (Availability, String) {
    if !cfg!(target_os = "linux") { return (Unavailable, "Docker sandboxes currently need a Linux host and a native Linux stub".into()); }
    let Some(program) = which("docker") else { return (Unavailable, "Docker is not installed".into()) };
    if m.stub.as_ref().is_none_or(|stub| !omgui_util::exec::is_executable(stub)) { return (Unavailable, NO_STUB.into()); }
    if !valid_image(&m.config.docker_image) { return (NotConfigured, "Set a valid Docker image name".into()); }
    let check = async {
        let endpoint = docker_endpoint(&program).await?;
        let mut info = Command::from(docker_cmd(&program, &endpoint));
        info.args(["info", "--format", "{{.OSType}} {{.Architecture}}"]);
        let platform = bounded_command(info, "Docker daemon").await?;
        let expected = match (std::env::consts::ARCH, platform.trim()) {
            ("aarch64", "linux aarch64" | "linux arm64") => "linux/arm64",
            ("x86_64", "linux x86_64" | "linux amd64") => "linux/amd64",
            _ => return Ok((Unavailable, format!("Docker reports {}; the Linux sandbox stub needs a matching native daemon", platform.trim()))),
        };
        let mut image = Command::from(docker_cmd(&program, &endpoint));
        image.args(["image", "inspect", "--format", "{{.Os}}/{{.Architecture}}", "--", &m.config.docker_image]);
        Ok(match bounded_command(image, "Docker image inspect").await {
            Ok(platform) if platform.trim() == expected => (Ready, format!("Local Linux daemon and image {} available; the stub starts when a run is requested", m.config.docker_image)),
            Ok(platform) => (NotConfigured, format!("Image {} is {}; use an image for {expected}", m.config.docker_image, platform.trim())),
            Err(error) => (NotConfigured, format!("Cannot inspect image {} locally: {error}. Make the image available before starting a sandbox.", m.config.docker_image)),
        })
    };
    check.await.unwrap_or_else(|error: Error| (Unavailable, format!("Docker is not usable: {error}")))
}

fn docker_rm_request(program: &Path, endpoint: &str, id: &str) -> std::process::Command {
    let mut command = docker_cmd(program, endpoint);
    command.args(["rm", "-f", "--", id]);
    command
}

async fn docker_remove(program: &Path, endpoint: &str, id: &str) -> Result<()> {
    let remove = docker_rm_request(program, endpoint, id);
    if let Err(error) = command_deadline(Command::from(remove), "Docker container removal").await
        && !error.msg.contains("No such container")
        && !error.msg.contains("already in progress")
    {
        return Err(error);
    }
    // --rm may be removing the container concurrently with our explicit remove.
    // A transient response is not evidence of cleanup; query the exact immutable id.
    let filter = format!("id={id}");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let mut list = Command::from(docker_cmd(program, endpoint));
            list.args(["ps", "--all", "--quiet", "--no-trunc", "--filter", &filter]);
            if run_checked(list).await?.trim().is_empty() { return Ok(()); }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.unwrap_or_else(|_| fail(Errc::Io, format!("could not confirm Docker container {id} was removed within 5 s")))
}

async fn docker_start(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    if !cfg!(target_os = "linux") { return fail(Errc::Unsupported, "Docker sandboxes need a Linux host"); }
    let (program, stub) = (program("docker")?, stub(&m)?);
    let endpoint = docker_endpoint(&program).await?;
    let mut cmd = docker_cmd(&program, &endpoint);
    let network = if spec.options.network.unwrap_or(m.config.docker_network) { "bridge" } else { "none" };
    let stub = omgui_util::fs::canonicalize(stub)?;
    let source = stub.to_str().ok_or_else(|| Error::new(Errc::InvalidArgument, "Docker stub path must be UTF-8"))?;
    // The stub is the only host mount. Copy project files over its protocol, including
    // when the app can read an ovnfs mount that the Docker daemon cannot access.
    let mount = format!("type=bind,\"src={}\",dst={MOUNTED_STUB},readonly", source.replace('"', "\"\""));
    cmd.args(["create", "--pull=never", "--rm", "-i", "--name", &spec.name, "--network", network, "--workdir", "/workspace", "--mount"])
        .arg(mount);
    if let Some(memory) = spec.options.memory_mib {
        cmd.arg("--memory").arg(format!("{memory}m"));
    }
    if let Some(cpus) = spec.options.cpus {
        cmd.arg("--cpus").arg(cpus.to_string());
    }
    // The Docker CLI otherwise adds values from the user's proxy settings to the
    // container environment, even with the network disabled.
    for proxy in ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "FTP_PROXY", "ALL_PROXY",
                  "http_proxy", "https_proxy", "no_proxy", "ftp_proxy", "all_proxy"] {
        cmd.arg("--env").arg(format!("{proxy}="));
    }
    for (key, value) in &spec.env {
        cmd.arg("--env").arg(format!("{key}={value}"));
    }
    let image = spec.options.image.as_deref().unwrap_or(&m.config.docker_image);
    if !valid_image(image) { return fail(Errc::InvalidArgument, "invalid Docker image name"); }
    cmd.args(["--entrypoint", MOUNTED_STUB, "--", image, "/workspace"]);
    // Keep creation supervised if the awaiting tool call drops. A successful result no
    // longer held by a caller is dropped, triggering the same cleanup as an interrupted run.
    tokio::spawn(async move {
        let created = bounded_command(cmd.into(), "Docker container creation").await?;
        let id = created.trim();
        if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            // Creation succeeded but the CLI did not return the documented id;
            // the unique name from the create request is the only handle left.
            command_deadline(Command::from(docker_rm_request(&program, &endpoint, &spec.name)), "Docker container cleanup").await?;
            return fail(Errc::Protocol, "Docker did not return a container id");
        }
        let mut attach = docker_cmd(&program, &endpoint);
        attach.args(["start", "-ai", "--", id]);
        let cleanup = Teardown::Docker { program: program.clone(), endpoint: endpoint.clone(), id: id.to_owned() };
        match Sandbox::process("docker", attach.into(), WorkspaceMode::Copied, Some(cleanup)) {
            Ok(sandbox) => Ok(sandbox),
            Err(error) => {
                // Container creation has succeeded but the attach client did not start.
                docker_remove(&program, &endpoint, id).await?;
                Err(error)
            }
        }
    }).await.map_err(|error| Error::new(Errc::Io, format!("Docker startup: {error}")))?
}

fn ssh_hosts(config: &SandboxSettings) -> Vec<String> {
    match (&config.ssh_hosts[..], omgui_util::fs::home()) {
        ([], Some(home)) => omgui_util::ssh::aliases(&home.join(".ssh/config")),
        (hosts, _) => hosts.to_vec(),
    }
}

async fn ssh_start(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    let (ssh, local_stub) = (program("ssh")?, stub(&m)?);
    let hosts = ssh_hosts(&m.config);
    let host = match (spec.options.host.as_deref(), hosts.as_slice()) {
        (Some(host), _) => host,
        (None, [only]) => only.as_str(),
        (None, _) => "",
    };
    if host.is_empty() || host.starts_with('-') {
        return fail(Errc::InvalidArgument, "ssh: a valid host is required");
    }
    let dir = format!("/tmp/omgui-sandbox/{}", spec.name);
    let (q_dir, q_root, q_stub) = (shell_quote(&dir), shell_quote(&format!("{dir}/workspace")), shell_quote(&format!("{dir}/omgui-sandbox-stub")));
    let remote = |script: String| {
        let mut cmd = std::process::Command::new(&ssh);
        cmd.no_window().args(["-T", "-o", "BatchMode=yes", "--", host, &script]);
        cmd
    };
    let cleanup = format!("rm -rf -- {q_dir}");
    let binary = tokio::fs::read(&local_stub).await?;
    let upload = Command::from(remote(format!("umask 077 && mkdir -p -- {q_root} && cat > {q_stub} && chmod 700 -- {q_stub}")));
    let mut upload = track_tokio(upload, Owner::Job("SSH sandbox upload".into()))?;
    upload.command_mut().stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut upload = upload.spawn()?;
    let written = upload.stdin.take().expect("piped stdin").write_all(&binary).await;
    let output = upload.wait_with_output().await?;
    if !output.status.success() || written.is_err() {
        let _ = Command::from(remote(cleanup)).output().await;
        return fail(Errc::Io, format!("ssh: stub upload failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
    }
    let result = Sandbox::process("ssh", remote(format!("exec {q_stub} {q_root}")).into(), WorkspaceMode::Copied, Some(Teardown::Ssh(remote(cleanup.clone()))));
    if result.is_err() { let _ = Command::from(remote(cleanup)).output().await; }
    result
}

fn peers(m: &Machine) -> Option<Vec<(String, Option<String>)>> {
    m.peers.as_ref().and_then(|link| (link.peers)())
}

async fn peer_start(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    let Some(peer) = spec.options.peer else { return fail(Errc::InvalidArgument, "peer: peer is required") };
    match &m.peers {
        Some(link) if peers(&m).unwrap_or_default().iter().any(|(key, _)| *key == peer) => {
            let channel = (link.open)(peer).await?;
            Ok(Sandbox { channel: Some(channel), mode: WorkspaceMode::Copied, child: None, teardown: None, scratch: None, provider: "peer" })
        }
        _ => fail(Errc::PermissionDenied, format!("peer: no sandbox grant from peer {peer}")),
    }
}

pub const PROTOCOL: &str = "omgui-sandbox";

pub async fn serve_stub(channel: Channel, stub: &Path) -> Result<()> {
    if cfg!(windows) && omgui_util::exec::posix_sh().is_none() { return fail(Errc::NotFound, NO_SH); }
    let root = tempfile::tempdir()?;
    let mut sandbox = Sandbox::process("peer", stub_command(stub, root.path(), Vec::new()), WorkspaceMode::Copied, None)?;
    let (Channel { mut reader, mut writer }, Channel { reader: mut stdout, writer: mut stdin }) = (channel, sandbox.channel.take().expect("a new sandbox"));
    let inbound = async move { tokio::io::copy(&mut reader, &mut stdin).await };
    let outbound = async {
        let copied = tokio::io::copy(&mut stdout, &mut writer).await;
        let _ = writer.shutdown().await;
        copied
    };
    let (inbound, outbound) = tokio::join!(inbound, outbound);
    sandbox.stop().await?;
    inbound?;
    outbound?;
    Ok(())
}
