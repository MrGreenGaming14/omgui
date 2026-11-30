//! Sandbox providers: one row per kind that probes this machine and starts the stub in a sandbox.

use crate::task::SandboxConfig;
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::exec::{NoWindow, run_checked, shell_quote, which};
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

loa_util::str_enum! {
    /// The kinds of sandbox: `Local` is a host child without isolation, `Vm` is qemu.
    pub SandboxKind { Local => "local", Docker => "docker", Firecracker => "firecracker", Vm => "vm", Ssh => "ssh", Peer => "peer" }
}

impl schemars::JsonSchema for SandboxKind {
    fn schema_name() -> std::borrow::Cow<'static, str> { "SandboxKind".into() }
    fn inline_schema() -> bool { true }
    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string", "enum": Self::VALUES })
    }
}

/// Per call options of `sandbox_task`; each provider reads the ones that apply to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SandboxOptions {
    /// Container image (docker).
    pub image: Option<String>,
    /// SSH host alias or `user@host` (ssh).
    pub host: Option<String>,
    /// Node key or name of the peer (peer).
    pub peer: Option<String>,
    /// Allow network access from inside the sandbox (docker, firecracker, vm).
    pub network: Option<bool>,
    pub memory_mib: Option<u32>,
    pub cpus: Option<u32>,
}

/// What a provider needs to start one sandbox.
#[derive(Clone, Debug)]
pub struct SandboxSpec {
    /// Unique per run: names containers and remote directories.
    pub name: String,
    /// Host directory the worker works on.
    pub workspace: PathBuf,
    /// The whole environment the stub and its commands get.
    pub env: Vec<(String, String)>,
    pub options: SandboxOptions,
}

/// How the workspace reaches the stub root: the host directory itself (or a mount), or copied in and out.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceMode {
    Shared,
    Copied,
}

/// Byte streams to and from a running stub.
pub struct Channel {
    pub reader: Box<dyn AsyncRead + Send + Unpin>,
    pub writer: Box<dyn AsyncWrite + Send + Unpin>,
}

/// Whether a provider can be used on this machine now.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Ready,
    /// Installed, but it needs settings (an image, a host, a grant).
    NotConfigured,
    /// Missing software, hardware or permission.
    Unavailable,
}

/// One provider's availability with the reason, as the Tools panel shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderStatus {
    pub kind: SandboxKind,
    pub availability: Availability,
    pub detail: String,
}

/// Streams to the peers that granted this node sandbox access; the app backs it with its node.
pub struct PeerLink {
    /// The peers that can run a sandbox now as `(key, name besides the key)`; `None` while peer networking is off.
    pub peers: Box<dyn Fn() -> Option<Vec<(String, Option<String>)>> + Send + Sync>,
    /// Opens a stream to the peer's [`serve_stub`].
    pub open: Box<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<Channel>> + Send>> + Send + Sync>,
}

/// What the providers read: the settings, the stub binary and the peer link.
#[derive(Clone, Default)]
pub struct Machine {
    pub config: SandboxConfig,
    pub stub: Option<PathBuf>,
    pub peers: Option<Arc<PeerLink>>,
}

/// One running sandbox with the stub started in it; dropping it cleans up on a best effort basis.
pub struct Sandbox {
    /// The channel to the stub, taken once.
    pub channel: Option<Channel>,
    pub mode: WorkspaceMode,
    child: Option<Child>,
    /// Removes what the sandbox leaves outside its process, with the stderr text that means nothing was left.
    teardown: Option<(std::process::Command, Option<&'static str>)>,
    provider: &'static str,
}

impl Sandbox {
    /// Spawns `command` with the stub on its stdio.
    pub(crate) fn process(provider: &'static str, mut command: Command, mode: WorkspaceMode, teardown: Option<(std::process::Command, Option<&'static str>)>) -> Result<Self> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        let mut child = command.spawn()?;
        let channel = Channel { reader: Box::new(child.stdout.take().expect("piped stdout")), writer: Box::new(child.stdin.take().expect("piped stdin")) };
        Ok(Self { channel: Some(channel), mode, child: Some(child), teardown, provider })
    }

    /// Stops the sandbox and removes what its provider created for it.
    pub async fn stop(mut self) -> Result<()> {
        if let Some((cmd, gone)) = self.teardown.take()
            && let Err(error) = run_checked(Command::from(cmd)).await
            && !gone.is_some_and(|gone| error.msg.contains(gone))
        {
            return fail(Errc::Io, format!("{}: teardown failed ({error})", self.provider));
        }
        self.channel.take();
        if let Some(mut child) = self.child.take() {
            if child.try_wait()?.is_none() {
                child.kill().await?;
            }
            child.wait().await?;
        }
        Ok(())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Some((mut cmd, _)) = self.teardown.take() {
            let _ = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        }
    }
}

/// One kind of sandbox.
pub(crate) struct Provider {
    pub(crate) kind: SandboxKind,
    /// Whether `sandbox_task` offers it; it can still fail at run time (a stopped daemon, an unreachable host).
    pub(crate) offered: fn(&Machine) -> bool,
    /// What it is and which options it takes, for the agent.
    pub(crate) describe: fn(&Machine) -> String,
    pub(crate) probe: fn(Machine) -> Fut<(Availability, String)>,
    pub(crate) start: fn(Machine, SandboxSpec) -> Fut<Result<Sandbox>>,
}

pub(crate) fn now<T: Send + 'static>(value: T) -> Fut<T> { Box::pin(std::future::ready(value)) }

const NO_STUB: &str = "loa-sandbox-stub was not found next to the app or on PATH (set LOA_SANDBOX_STUB)";
/// Docker and SSH run the stub in a Linux guest; a Windows host only has a Windows stub.
const REMOTE_STUB_UNSUPPORTED: &str = "the sandbox stub on Windows runs only on the local provider";

static PROVIDERS: &[Provider] = &[
    Provider {
        kind: SandboxKind::Local,
        offered: |m| m.stub.is_some(),
        describe: |_| "this machine, in the workspace or its isolated checkout; no OS level isolation".into(),
        probe: |m| now(match m.stub {
            Some(_) => (Ready, format!("Runs on this machine without OS isolation; isolated tasks use a {} checkout", crate::isolation::backend_name())),
            None => (Unavailable, NO_STUB.into()),
        }),
        start: |m, spec| Box::pin(local_start(m, spec)),
    },
    Provider {
        kind: SandboxKind::Docker,
        offered: |m| !cfg!(windows) && which("docker").is_some() && m.stub.is_some(),
        describe: |m| {
            let network = if m.config.docker_network { "on" } else { "off" };
            format!("a Docker container (options.image, default {}; network {network} unless options.network)", m.config.docker_image)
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
        // The user knows peers by name; the key stands in for an unnamed one.
        probe: |m| now(match peers(&m) {
            None => (Unavailable, "Peer networking is not running".into()),
            Some(peers) if peers.is_empty() => (NotConfigured, "No peer has granted this device sandbox access".into()),
            Some(peers) => (Ready, peers.into_iter().map(|(key, name)| name.unwrap_or(key)).collect::<Vec<_>>().join(", ")),
        }),
        start: |m, spec| Box::pin(peer_start(m, spec)),
    },
];

/// The kinds `sandbox_task` offers on `machine`, each with its description.
pub(crate) fn offered(machine: &Machine) -> Vec<(SandboxKind, String)> {
    PROVIDERS.iter().filter(|row| (row.offered)(machine)).map(|row| (row.kind, (row.describe)(machine))).collect()
}

/// Checks every provider kind on `machine`.
pub(crate) async fn probe(machine: Machine) -> Vec<ProviderStatus> {
    let mut statuses = Vec::new();
    for row in PROVIDERS {
        let (availability, detail) = (row.probe)(machine.clone()).await;
        statuses.push(ProviderStatus { kind: row.kind, availability, detail });
    }
    statuses
}

/// Starts a `kind` sandbox for `spec`.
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

/// The stub: `LOA_SANDBOX_STUB`, then next to the executable or up to five directories above it, then `PATH`.
pub(crate) fn find_stub() -> Option<PathBuf> {
    const STUB: &str = "loa-sandbox-stub";
    let explicit = std::env::var_os("LOA_SANDBOX_STUB").map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    let near = exe.iter().flat_map(|exe| exe.ancestors().skip(1).take(5).map(|dir| dir.join(STUB)));
    explicit.into_iter().chain(near).find_map(which).or_else(|| which(STUB))
}

/// What Windows processes need to start, and nothing a secret could hide in: the system locations, with
/// `PATH` limited to the system directories and the host's POSIX `sh`. Unix needs nothing.
fn system_env() -> Vec<(String, String)> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let mut env: Vec<(String, String)> = ["SystemRoot", "windir", "ComSpec", "PATHEXT"].into_iter().filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?))).collect();
    if let Ok(root) = std::env::var("SystemRoot") {
        let sh = which("sh").and_then(|sh| sh.parent().map(|dir| format!(";{}", dir.display())));
        env.push(("PATH".to_owned(), format!(r"{root}\System32;{root}{}", sh.unwrap_or_default())));
    }
    env
}

/// Runs `stub` in `root` with only [`system_env`] and `env`.
fn stub_command(stub: &Path, root: &Path, env: Vec<(String, String)>) -> Command {
    let mut cmd = Command::new(stub);
    cmd.no_window().arg(root).current_dir(root).env_clear().envs(system_env()).envs(env);
    cmd
}

async fn local_start(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    Sandbox::process("local", stub_command(&stub(&m)?, &spec.workspace, spec.env), WorkspaceMode::Shared, None)
}

/// Where the host stub is mounted read only in a container; the image's C library must match the host's.
const MOUNTED_STUB: &str = "/opt/loa/loa-sandbox-stub";

/// Host variables the Docker CLI needs to find its daemon; they never reach the container.
const CLIENT_ENV: &[&str] = &[
    "PATH", "HOME", "XDG_RUNTIME_DIR", "DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_CONFIG", "DOCKER_CERT_PATH", "DOCKER_TLS_VERIFY",
    "SystemRoot", "windir", "ComSpec", "PATHEXT", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "ProgramData", "ProgramFiles",
];

fn docker(program: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.no_window().env_clear().envs(CLIENT_ENV.iter().filter_map(|key| std::env::var_os(key).map(|value| (key, value))));
    cmd
}

async fn docker_probe(m: Machine) -> (Availability, String) {
    let docker = match (cfg!(windows), which("docker"), &m.stub) {
        (true, ..) => return (Unavailable, REMOTE_STUB_UNSUPPORTED.into()),
        (_, None, _) => return (Unavailable, "Docker is not installed".into()),
        (_, _, None) => return (Unavailable, NO_STUB.into()),
        (_, Some(docker), _) => docker,
    };
    let mut command = Command::from(self::docker(&docker));
    command.args(["version", "--format", "{{.Server.Version}}"]);
    match tokio::time::timeout(Duration::from_secs(5), run_checked(command)).await {
        Ok(Ok(version)) => (Ready, format!("Docker {}, default image {}", version.trim(), m.config.docker_image)),
        Ok(Err(error)) => (Unavailable, format!("The Docker daemon is not reachable: {error}")),
        Err(_) => (Unavailable, "The Docker daemon is not reachable: no answer within 5 s".into()),
    }
}

async fn docker_start(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    let (program, stub) = (program("docker")?, stub(&m)?);
    let mut cmd = docker(&program);
    let network = if spec.options.network.unwrap_or(m.config.docker_network) { "bridge" } else { "none" };
    cmd.args(["run", "--rm", "-i", "--name", &spec.name, "--network", network, "--mount"])
        .arg(format!("type=bind,src={},dst=/workspace", spec.workspace.display()))
        .args(["--workdir", "/workspace", "--mount"])
        .arg(format!("type=bind,src={},dst={MOUNTED_STUB},readonly", stub.display()));
    if let Some(memory) = spec.options.memory_mib {
        cmd.arg("--memory").arg(format!("{memory}m"));
    }
    if let Some(cpus) = spec.options.cpus {
        cmd.arg("--cpus").arg(cpus.to_string());
    }
    for (key, value) in &spec.env {
        cmd.arg("--env").arg(format!("{key}={value}"));
    }
    let image = spec.options.image.as_deref().filter(|image| !image.is_empty()).unwrap_or(&m.config.docker_image);
    cmd.args([image, MOUNTED_STUB, "/workspace"]);
    let mut remove = docker(&program);
    remove.args(["rm", "-f", &spec.name]);
    // `--rm` may have removed the container already when the stub exited.
    Sandbox::process("docker", cmd.into(), WorkspaceMode::Shared, Some((remove, Some("No such container"))))
}

/// The hosts of the settings, else the aliases of `~/.ssh/config`.
fn ssh_hosts(config: &SandboxConfig) -> Vec<String> {
    match (&config.ssh_hosts[..], loa_util::fs::home()) {
        ([], Some(home)) => loa_util::ssh::aliases(&home.join(".ssh/config")),
        (hosts, _) => hosts.to_vec(),
    }
}

/// The host's `ssh` connects, so keys stay in `ssh-agent` and `~/.ssh/config` applies. The stub is uploaded to a
/// private directory under `/tmp/loa-sandbox`, beside the workspace root so copying out never brings it back.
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
    let dir = format!("/tmp/loa-sandbox/{}", spec.name);
    let (q_dir, q_root, q_stub) = (shell_quote(&dir), shell_quote(&format!("{dir}/workspace")), shell_quote(&format!("{dir}/loa-sandbox-stub")));
    // Never prompts: the app has no terminal to answer on.
    let remote = |script: String| {
        let mut cmd = std::process::Command::new(&ssh);
        cmd.no_window().args(["-T", "-o", "BatchMode=yes", "--", host, &script]);
        cmd
    };
    let cleanup = format!("rm -rf -- {q_dir}");
    let binary = tokio::fs::read(&local_stub).await?;
    let mut upload = Command::from(remote(format!("umask 077 && mkdir -p -- {q_root} && cat > {q_stub} && chmod 700 -- {q_stub}")))
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).kill_on_drop(true).spawn()?;
    let written = upload.stdin.take().expect("piped stdin").write_all(&binary).await;
    let output = upload.wait_with_output().await?;
    if !output.status.success() || written.is_err() {
        let _ = Command::from(remote(cleanup)).output().await;
        return fail(Errc::Io, format!("ssh: stub upload failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
    }
    Sandbox::process("ssh", remote(format!("exec {q_stub} {q_root}")).into(), WorkspaceMode::Copied, Some((remote(cleanup), None)))
}

fn peers(m: &Machine) -> Option<Vec<(String, Option<String>)>> {
    m.peers.as_ref().and_then(|link| (link.peers)())
}

async fn peer_start(m: Machine, spec: SandboxSpec) -> Result<Sandbox> {
    let Some(peer) = spec.options.peer else { return fail(Errc::InvalidArgument, "peer: peer is required") };
    match &m.peers {
        Some(link) if peers(&m).unwrap_or_default().iter().any(|(key, _)| *key == peer) => {
            let channel = (link.open)(peer).await?;
            Ok(Sandbox { channel: Some(channel), mode: WorkspaceMode::Copied, child: None, teardown: None, provider: "peer" })
        }
        _ => fail(Errc::PermissionDenied, format!("peer: no sandbox grant from peer {peer}")),
    }
}

/// Protocol name for peer sandbox streams on the node's router.
pub const PROTOCOL: &str = "loa-sandbox";

/// The peer side of a sandbox stream: runs `stub` in a new temporary directory with an empty environment and
/// pipes the stream to it until either side ends.
pub async fn serve_stub(channel: Channel, stub: &Path) -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut sandbox = Sandbox::process("peer", stub_command(stub, root.path(), Vec::new()), WorkspaceMode::Copied, None)?;
    let (Channel { mut reader, mut writer }, Channel { reader: mut stdout, writer: mut stdin }) = (channel, sandbox.channel.take().expect("a new sandbox"));
    // Closing the stub's stdin ends it, which ends the outbound copy.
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
