use omgui_settings::app::SandboxSettings;
use omgui_util::error::{Context, Errc, Error, Result, fail};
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

#[cfg(all(test, any(target_os = "linux", windows)))]
#[path = "real_provider_tests.rs"]
mod real_provider_tests;

#[cfg(test)]
#[path = "docker_tests.rs"]
mod docker_tests;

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

type Peers = Vec<(String, Option<String>)>;

pub struct PeerLink {
    pub peers: Box<dyn Fn() -> Option<Peers> + Send + Sync>,
    pub open: Box<dyn Fn(String) -> Fut<Result<Channel>> + Send + Sync>,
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
const REMOTE_STUB_UNSUPPORTED: &str = "the native Windows sandbox stub cannot run on an SSH host";
const DOCKER_HOST_SUPPORTED: bool = cfg!(any(target_os = "linux", windows));
const LINUX_STUB: &str = "omgui-sandbox-stub-linux";
const NO_LINUX_STUB: &str = "Linux sandbox stub missing: install omgui-sandbox-stub-linux beside the app or set OMGUI_SANDBOX_STUB_LINUX";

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
        offered: |m| DOCKER_HOST_SUPPORTED && which("docker").is_some() && docker_stub(m).is_ok(),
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

fn docker_stub(machine: &Machine) -> Result<PathBuf> {
    if !cfg!(windows) { return stub(machine); }
    windows_docker_stub(std::env::var_os("OMGUI_SANDBOX_STUB_LINUX").map(PathBuf::from), std::env::current_exe)
}

fn windows_docker_stub(override_path: Option<PathBuf>, executable: impl FnOnce() -> std::io::Result<PathBuf>) -> Result<PathBuf> {
    let path = override_path.or_else(|| executable().ok().map(|path| path.with_file_name(LINUX_STUB)))
        .ok_or_else(|| Error::new(Errc::NotFound, NO_LINUX_STUB))?;
    if !path.is_absolute() {
        return fail(Errc::InvalidArgument, "OMGUI_SANDBOX_STUB_LINUX must be an absolute path");
    }
    if !path.is_file() {
        return fail(Errc::NotFound, format!("{NO_LINUX_STUB} ({})", path.display()));
    }
    Ok(path)
}

fn docker_mount(stub: &Path, windows: bool) -> Result<String> {
    let source = stub.to_str().ok_or_else(|| Error::new(Errc::InvalidArgument, "Docker stub path must be UTF-8"))?;
    let source = if windows {
        let path = source.strip_prefix(r"\\?\").unwrap_or(source);
        if !matches!(path.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic()) {
            return fail(Errc::Unsupported, "Docker Desktop needs the Linux stub on a local drive, not a UNC share; set OMGUI_SANDBOX_STUB_LINUX");
        }
        path
    } else { source };
    let source = if source.contains('"') { std::borrow::Cow::Owned(source.replace('"', "\"\"")) } else { std::borrow::Cow::Borrowed(source) };
    Ok(format!("type=bind,\"src={source}\",dst={MOUNTED_STUB},readonly"))
}

fn linux_stub_mount(stub: &Path) -> Result<String> {
    let path = omgui_util::fs::canonicalize(stub)?;
    let mount = docker_mount(&path, cfg!(windows))?;
    if cfg!(windows) { validate_windows_docker_stub(&path)?; }
    Ok(mount)
}

fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}

fn valid_elf_segments(file: &mut std::fs::File, header: &[u8; 64], file_len: u64) -> std::io::Result<bool> {
    use std::io::{ErrorKind, Read, Seek, SeekFrom};
    if &header[..7] != b"\x7fELF\x02\x01\x01"
        || !matches!(header[7], 0 | 3)
        || !matches!(le_u16(&header[16..18]), 2 | 3)
        || le_u16(&header[18..20]) != 62
        || le_u32(&header[20..24]) != 1
        || le_u64(&header[24..32]) == 0
    {
        return Ok(false);
    }
    let phoff = le_u64(&header[32..40]);
    let phentsize = le_u16(&header[54..56]);
    let phnum = le_u16(&header[56..58]);
    let Some(table_len) = u64::from(phentsize).checked_mul(u64::from(phnum)) else { return Ok(false); };
    let Some(table_end) = phoff.checked_add(table_len) else { return Ok(false); };
    if phoff < 64 || phentsize != 56 || phnum == 0 || table_end > file_len {
        return Ok(false);
    }
    let Ok(table_len) = usize::try_from(table_len) else { return Ok(false); };
    file.seek(SeekFrom::Start(phoff))?;
    let mut table = vec![0u8; table_len];
    match file.read_exact(&mut table) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(false),
        Err(error) => return Err(error),
    }
    let mut loadable = false;
    for ph in table.as_chunks::<56>().0 {
        let p_type = le_u32(&ph[0..4]);
        if p_type == 3 {
            return Ok(false);
        }
        if p_type == 1 {
            let p_offset = le_u64(&ph[8..16]);
            let p_filesz = le_u64(&ph[32..40]);
            if p_offset.checked_add(p_filesz).is_none_or(|end| end > file_len) {
                return Ok(false);
            }
            loadable = true;
        }
    }
    Ok(loadable)
}

fn validate_windows_docker_stub(path: &Path) -> Result<()> {
    use std::io::{ErrorKind, Read};
    let mut header = [0u8; 64];
    let mut file = std::fs::File::open(path).with_context(|| format!("Cannot open Linux sandbox stub {}", path.display()))?;
    let file_len = file.metadata().with_context(|| format!("Cannot stat Linux sandbox stub {}", path.display()))?.len();
    let valid_elf = match file.read_exact(&mut header) {
        Ok(()) => valid_elf_segments(&mut file, &header, file_len),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
    .with_context(|| format!("Cannot read Linux sandbox stub {}", path.display()))?;
    if valid_elf {
        return Ok(());
    }
    fail(Errc::Unsupported, format!("Linux sandbox stub {} must be an x86-64 Linux ELF executable, not omgui-sandbox-stub.exe; check OMGUI_SANDBOX_STUB_LINUX", path.display()))
}

const CLIENT_ENV: &[&str] = &[
    "PATH", "HOME", "XDG_RUNTIME_DIR", "DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_CONFIG", "DOCKER_CERT_PATH", "DOCKER_TLS_VERIFY",
    "SystemRoot", "windir", "ComSpec", "PATHEXT", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "ProgramData", "ProgramFiles",
];

fn docker(program: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.no_window().env_clear().envs(CLIENT_ENV.iter().filter_map(|key| std::env::var_os(key).map(|value| (key, value))));
    cmd
}

const COMMAND_DEADLINE: Duration = Duration::from_secs(5);
const CREATE_DEADLINE: Duration = Duration::from_secs(30);

async fn bounded_command(command: Command, label: &str) -> Result<String> {
    command_within(command, label, COMMAND_DEADLINE).await
}

async fn command_within(command: Command, label: &str, deadline: Duration) -> Result<String> {
    let command = track_tokio(command, Owner::Job(label.to_owned()))?;
    tokio::time::timeout(deadline, run_checked(command)).await
        .map_err(|_| Error::new(Errc::Io, format!("{label} did not respond within {} s", deadline.as_secs())))?
}

async fn command_deadline(command: impl Into<omgui_util::workload::Tracked>, label: &str) -> Result<String> {
    tokio::time::timeout(COMMAND_DEADLINE, run_checked(command)).await
        .map_err(|_| Error::new(Errc::Io, format!("{label} did not respond within {} s", COMMAND_DEADLINE.as_secs())))?
}

async fn docker_cli(program: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::from(docker(program));
    command.args(args);
    bounded_command(command, "Docker").await
}

async fn docker_endpoint(program: &Path) -> Result<String> {
    let endpoint = if std::env::var_os("DOCKER_CONTEXT").is_none_or(|value| value.is_empty())
        && let Some(host) = std::env::var_os("DOCKER_HOST").filter(|value| !value.is_empty())
    {
        host.into_string().map_err(|_| Error::new(Errc::InvalidArgument, "DOCKER_HOST must be UTF-8"))?
    } else {
        docker_cli(program, &["context", "inspect", "--format", "{{.Endpoints.docker.Host}}"]).await?.trim().to_owned()
    };
    validate_docker_endpoint(&endpoint, cfg!(windows))?;
    Ok(endpoint)
}

fn validate_docker_endpoint(endpoint: &str, windows: bool) -> Result<()> {
    if windows {
        if local_docker_pipe(endpoint) { Ok(()) }
        else { fail(Errc::Unsupported, "select a local Docker Desktop named pipe; sandbox bind mounts cannot use a remote context") }
    } else if endpoint.strip_prefix("unix://").is_some_and(|path| Path::new(path).is_absolute()) {
        Ok(())
    } else {
        fail(Errc::Unsupported, "use a local Docker Unix socket; sandbox bind mounts cannot use a remote context")
    }
}

fn local_docker_pipe(endpoint: &str) -> bool {
    endpoint.strip_prefix("npipe:////./pipe/").is_some_and(|name| {
        !name.is_empty() && !matches!(name, "." | "..") && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    })
}

fn docker_cmd(program: &Path, endpoint: &str) -> std::process::Command {
    let mut command = docker(program);
    command.env_remove("DOCKER_CONTEXT").env_remove("DOCKER_HOST").args(["--host", endpoint]);
    command
}

fn valid_image(image: &str) -> bool {
    !image.is_empty() && !image.starts_with('-') && !image.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn docker_platform(info: Result<String>, windows: bool, arch: &str) -> Result<&'static str> {
    let platform = info.map_err(|error| {
        if windows { Error::new(Errc::Io, format!("Docker engine is not running or unreachable; start Docker Desktop and check its local context: {error}")) } else { error }
    })?;
    let platform = platform.trim();
    if windows && platform.split_whitespace().next() == Some("windows") {
        return fail(Errc::Unsupported, "Docker Desktop is running Windows containers; switch to Linux containers");
    }
    match (if windows { "x86_64" } else { arch }, platform) {
        ("aarch64", "linux aarch64" | "linux arm64") => Ok("linux/arm64"),
        ("x86_64", "linux x86_64" | "linux amd64") => Ok("linux/amd64"),
        _ if windows => fail(Errc::Unsupported, format!("Docker Desktop reports {platform}; the Linux sandbox stub requires a Linux x86-64 daemon (linux/amd64)")),
        _ => fail(Errc::Unsupported, format!("Docker reports {platform}; the Linux sandbox stub needs a matching native daemon")),
    }
}

async fn docker_engine(program: &Path, endpoint: &str) -> Result<&'static str> {
    let mut info = Command::from(docker_cmd(program, endpoint));
    info.args(["info", "--format", "{{.OSType}} {{.Architecture}}"]);
    docker_platform(bounded_command(info, "Docker daemon").await, cfg!(windows), std::env::consts::ARCH)
}

async fn docker_probe(m: Machine) -> (Availability, String) {
    if !DOCKER_HOST_SUPPORTED { return (Unavailable, "Docker sandboxes need Linux or Docker Desktop on Windows".into()); }
    let Some(program) = which("docker") else {
        let message = if cfg!(windows) { "Docker CLI not found; install Docker Desktop and put docker.exe on PATH" } else { "Docker is not installed" };
        return (Unavailable, message.into());
    };
    if !cfg!(windows) && !m.stub.as_deref().is_some_and(omgui_util::exec::is_executable) {
        return (Unavailable, NO_STUB.into());
    }
    if !valid_image(&m.config.docker_image) { return (NotConfigured, "Set a valid Docker image name".into()); }
    let check = async {
        let endpoint = docker_endpoint(&program).await?;
        let expected = docker_engine(&program, &endpoint).await?;
        if cfg!(windows) { linux_stub_mount(&docker_stub(&m)?)?; }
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

fn is_missing_container(error: &Error) -> bool {
    let lower = error.msg.to_ascii_lowercase();
    lower.contains("no such container") || lower.contains("already in progress")
}

async fn docker_remove_best_effort(program: &Path, endpoint: &str, target: &str) -> Result<()> {
    let remove = docker_rm_request(program, endpoint, target);
    match command_deadline(Command::from(remove), "Docker container removal").await {
        Ok(_) => Ok(()),
        Err(error) if is_missing_container(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

async fn docker_remove(program: &Path, endpoint: &str, id: &str) -> Result<()> {
    docker_remove_best_effort(program, endpoint, id).await?;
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

fn docker_create(cmd: &mut std::process::Command, config: &SandboxSettings, spec: &SandboxSpec, mount: &str) -> Result<()> {
    let network = if config.docker_network && spec.options.network != Some(false) { "bridge" } else { "none" };
    cmd.args(["create", "--pull=never", "--rm", "-i", "--name", &spec.name, "--network", network, "--workdir", "/workspace", "--mount", mount]);
    if let Some(memory) = spec.options.memory_mib {
        cmd.arg("--memory").arg(format!("{memory}m"));
    }
    if let Some(cpus) = spec.options.cpus {
        cmd.arg("--cpus").arg(cpus.to_string());
    }
    for proxy in ["HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY", "FTP_PROXY", "ALL_PROXY",
                  "http_proxy", "https_proxy", "no_proxy", "ftp_proxy", "all_proxy"] {
        cmd.arg("--env").arg(format!("{proxy}="));
    }
    for (key, value) in &spec.env {
        cmd.arg("--env").arg(format!("{key}={value}"));
    }
    let image = spec.options.image.as_deref().unwrap_or(&config.docker_image);
    if !valid_image(image) { return fail(Errc::InvalidArgument, "invalid Docker image name"); }
    cmd.args(["--entrypoint", MOUNTED_STUB, "--", image, "/workspace"]);
    Ok(())
}

async fn docker_start(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    if !DOCKER_HOST_SUPPORTED { return fail(Errc::Unsupported, "Docker sandboxes need Linux or Docker Desktop on Windows"); }
    let program = program("docker")?;
    let endpoint = docker_endpoint(&program).await?;
    if cfg!(windows) { docker_engine(&program, &endpoint).await?; }
    let mut cmd = docker_cmd(&program, &endpoint);
    docker_create(&mut cmd, &m.config, &spec, &linux_stub_mount(&docker_stub(&m)?)?)?;
    tokio::spawn(async move {
        let created = match command_within(cmd.into(), "Docker container creation", CREATE_DEADLINE).await {
            Ok(created) => created,
            Err(error) => {
                if let Err(cleanup) = docker_remove_best_effort(&program, &endpoint, &spec.name).await {
                    return Err(Error::new(error.code, format!("{error} (cleanup failed: {cleanup})")));
                }
                return Err(error);
            }
        };
        let id = created.trim();
        if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            if let Err(cleanup) = docker_remove_best_effort(&program, &endpoint, &spec.name).await {
                return fail(Errc::Protocol, format!("Docker did not return a container id (cleanup failed: {cleanup})"));
            }
            return fail(Errc::Protocol, "Docker did not return a container id");
        }
        let mut attach = docker_cmd(&program, &endpoint);
        attach.args(["start", "-ai", "--", id]);
        let cleanup = Teardown::Docker { program: program.clone(), endpoint: endpoint.clone(), id: id.to_owned() };
        match Sandbox::process("docker", attach.into(), WorkspaceMode::Copied, Some(cleanup)) {
            Ok(sandbox) => Ok(sandbox),
            Err(error) => {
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

fn peers(m: &Machine) -> Option<Peers> {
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
