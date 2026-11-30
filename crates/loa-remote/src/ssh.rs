//! SSH over `russh`: ProxyJump chains, host key checks, ssh-agent auth, pooled connections, commands and PTY shells.

use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use russh::client::{self, AuthResult, Msg};
use russh::keys::PublicKeyOrCertificate;
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Sig};
use serde::Serialize;
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::hosts::{AgentSocket, Endpoint, Host};
use crate::known_hosts::{KnownHosts, fingerprint};
use crate::prompts::{HostKeyChange, HostKeyPrompt, PromptQueue};
use crate::sftp::Sftp;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// A connection that misses three keepalives is redialled on next use.
const KEEPALIVE: Duration = Duration::from_secs(30);

pub(crate) fn ssh_err(host: &str, e: russh::Error) -> Error {
    Error::new(Errc::Io, format!("ssh to {host}: {e}"))
}

fn auth_err(msg: String) -> Error {
    Error::new(Errc::Auth, msg)
}

/// `SSH_AUTH_SOCK`; on Windows, falling back to the OpenSSH agent pipe.
pub(crate) fn default_agent_from_env() -> Option<PathBuf> {
    let env = std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from);
    #[cfg(windows)]
    let env = env.or_else(|| Some(PathBuf::from(r"\\.\pipe\openssh-ssh-agent")));
    env
}

pub(crate) struct ClientHandler {
    host: String,
    hop: Endpoint,
    known: Arc<KnownHosts>,
    prompts: Arc<PromptQueue>,
    rejection: Arc<Mutex<Option<String>>>,
}

impl ClientHandler {
    async fn check(&self, presented: &PublicKeyOrCertificate) -> std::result::Result<(), String> {
        let (hostname, port) = (&self.hop.hostname, self.hop.port);
        let Some(change) = self.known.check(hostname, port, presented).map_err(|e| e.to_string())? else { return Ok(()) };
        let (key_type, key) = match presented {
            PublicKeyOrCertificate::PublicKey { key, .. } => (key.algorithm().as_str().to_owned(), key.key_data()),
            PublicKeyOrCertificate::Certificate(c) => (c.algorithm().as_str().to_owned(), c.public_key()),
        };
        let changed = matches!(change, HostKeyChange::Changed { .. });
        let prompt = HostKeyPrompt { host: self.host.clone(), hostname: hostname.clone(), port, key_type, fingerprint: fingerprint(key), change };
        if !self.prompts.decide(prompt).await {
            return Err(if changed { "the host key CHANGED and the new key was not accepted" } else { "the new host key was not accepted" }.into());
        }
        self.known.add(hostname, port, key).map_err(|e| format!("accepted, but saving it failed: {e}"))
    }
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, presented: &PublicKeyOrCertificate) -> std::result::Result<bool, Self::Error> {
        let checked = self.check(presented).await;
        let accepted = checked.is_ok();
        *self.rejection.locked() = checked.err();
        Ok(accepted)
    }
}

pub(crate) type SshHandle = client::Handle<ClientHandler>;

/// An authenticated connection, with the jump connections it tunnels through kept alive.
pub(crate) struct Session {
    pub(crate) host: String,
    pub(crate) handle: SshHandle,
    _jumps: Vec<SshHandle>,
    sftp: tokio::sync::Mutex<Option<Arc<Sftp>>>,
}

impl Session {
    pub(crate) async fn sftp(&self) -> Result<Arc<Sftp>> {
        let mut slot = self.sftp.lock().await;
        if let Some(s) = slot.as_ref() {
            return Ok(s.clone());
        }
        let s = Arc::new(Sftp::open(&self.handle, &self.host).await?);
        *slot = Some(s.clone());
        Ok(s)
    }

    pub(crate) async fn reset_sftp(&self) {
        *self.sftp.lock().await = None;
    }
}

type Slot = Arc<tokio::sync::Mutex<Option<(Vec<Endpoint>, Arc<Session>)>>>;

/// Dials hosts and keeps one connection per host for reuse.
pub(crate) struct Connector {
    known: Arc<KnownHosts>,
    prompts: Arc<PromptQueue>,
    default_agent: Option<PathBuf>,
    ssh: Arc<client::Config>,
    pool: Mutex<HashMap<String, Slot>>,
}

impl Connector {
    pub(crate) fn new(known: KnownHosts, prompts: Arc<PromptQueue>, default_agent: Option<PathBuf>) -> Self {
        let ssh = client::Config { keepalive_interval: Some(KEEPALIVE), keepalive_max: 3, nodelay: true, ..client::Config::default() };
        Self { known: Arc::new(known), prompts, default_agent, ssh: Arc::new(ssh), pool: Mutex::default() }
    }

    pub(crate) async fn disconnect(&self, host: &str) {
        let slot = self.pool.locked().remove(host);
        if let Some(slot) = slot
            && let Some((_, session)) = slot.lock().await.take()
        {
            let _ = session.handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
        }
    }

    /// A live connection to `host`: the pooled one unless it closed or the host's hops changed.
    pub(crate) async fn session(&self, host: &Host) -> Result<Arc<Session>> {
        let slot = self.pool.locked().entry(host.name.clone()).or_default().clone();
        let mut pooled = slot.lock().await;
        if let Some((hops, session)) = pooled.as_ref()
            && !session.handle.is_closed()
            && host.hops().eq(hops.iter())
        {
            return Ok(session.clone());
        }
        *pooled = None;
        let mut jumps: Vec<SshHandle> = Vec::with_capacity(host.jumps.len());
        for hop in &host.jumps {
            let next = self.hop(host, hop, jumps.last()).await?;
            jumps.push(next);
        }
        let handle = self.hop(host, &host.target, jumps.last()).await?;
        let session = Arc::new(Session { host: host.name.clone(), handle, _jumps: jumps, sftp: tokio::sync::Mutex::new(None) });
        *pooled = Some((host.hops().cloned().collect(), session.clone()));
        Ok(session)
    }

    async fn hop(&self, host: &Host, hop: &Endpoint, via: Option<&SshHandle>) -> Result<SshHandle> {
        let label = format!("{}:{}", hop.hostname, hop.port);
        let rejection = Arc::new(Mutex::new(None));
        let (known, prompts) = (self.known.clone(), self.prompts.clone());
        let handler = ClientHandler { host: host.name.clone(), hop: hop.clone(), known, prompts, rejection: rejection.clone() };
        let connected = match via {
            None => {
                let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((hop.hostname.as_str(), hop.port)))
                    .await
                    .map_err(|_| Error::new(Errc::Timeout, format!("connecting to {label} timed out")))?
                    .map_err(|e| Error::new(Errc::Io, format!("connecting to {label}: {e}")))?;
                client::connect_stream(self.ssh.clone(), tcp, handler).await
            }
            Some(jump) => {
                let channel = jump.channel_open_direct_tcpip(hop.hostname.clone(), u32::from(hop.port), "127.0.0.1", 0).await.map_err(|e| ssh_err(&label, e))?;
                client::connect_stream(self.ssh.clone(), channel.into_stream(), handler).await
            }
        };
        let mut handle = connected.map_err(|e| match rejection.locked().take() {
            Some(reason) => auth_err(format!("host key for {label} refused: {reason}")),
            None => ssh_err(&label, e),
        })?;
        let no_agent = || auth_err(format!("no ssh-agent socket for {label}: set IdentityAgent or SSH_AUTH_SOCK"));
        let socket = match &hop.agent {
            AgentSocket::Path(p) => p.clone(),
            AgentSocket::Default => self.default_agent.clone().ok_or_else(no_agent)?,
            AgentSocket::Disabled => return Err(no_agent()),
        };
        authenticate(&mut handle, &hop.user, &label, &socket).await?;
        Ok(handle)
    }
}

/// Authenticates `handle` as `user` with every identity the agent on `socket` offers (FIDO2 and certificates included).
async fn authenticate(handle: &mut SshHandle, user: &str, host: &str, socket: &Path) -> Result<()> {
    let agent_err = |e: russh::keys::Error| auth_err(format!("ssh-agent at {}: {e}", socket.display()));
    #[cfg(unix)]
    let connected = AgentClient::connect_uds(socket).await;
    #[cfg(windows)]
    let connected = AgentClient::connect_named_pipe(socket).await;
    let mut agent = connected.map_err(agent_err)?;
    let identities = agent.request_identities().await.map_err(agent_err)?;
    let tried = identities.len();
    for identity in identities {
        let outcome = match identity {
            AgentIdentity::PublicKey { key, .. } => {
                let hash = match key.algorithm().is_rsa() {
                    true => handle.best_supported_rsa_hash().await.map_err(|e| ssh_err(host, e))?.flatten(),
                    false => None,
                };
                handle.authenticate_publickey_with(user, key, hash, &mut agent).await
            }
            AgentIdentity::Certificate { certificate, .. } => handle.authenticate_certificate_with(user, certificate, None, &mut agent).await,
        };
        match outcome {
            Ok(AuthResult::Success) => return Ok(()),
            Ok(AuthResult::Failure { .. }) => {}
            // The agent refused to sign (a FIDO2 touch not given): try the next identity.
            Err(e) => tracing::debug!(host, user, error = %e, "agent could not sign"),
        }
    }
    Err(auth_err(format!("authentication as {user}@{host} failed: none of the {tried} agent identities was accepted")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExecEnd {
    Exited,
    TimedOut,
    Cancelled,
}

/// Captured result of a remote command; `*_dropped` count bytes past the output limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ExecOutput {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) exit_status: Option<u32>,
    pub(crate) exit_signal: Option<String>,
    pub(crate) stdout_dropped: u64,
    pub(crate) stderr_dropped: u64,
    pub(crate) end: ExecEnd,
}

#[derive(Default)]
struct Capped(Vec<u8>, u64);

impl Capped {
    fn push(&mut self, data: &[u8], cap: usize) {
        let take = cap.saturating_sub(self.0.len()).min(data.len());
        self.0.extend_from_slice(&data[..take]);
        self.1 += (data.len() - take) as u64;
    }
}

pub(crate) async fn exec(session: &Session, command: &str, max_output: usize, timeout: Duration, cancel: &CancellationToken) -> Result<ExecOutput> {
    let host = &session.host;
    let mut channel = session.handle.channel_open_session().await.map_err(|e| ssh_err(host, e))?;
    channel.exec(true, command).await.map_err(|e| ssh_err(host, e))?;
    let (mut stdout, mut stderr, mut exit_status, mut exit_signal) = (Capped::default(), Capped::default(), None, None);
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let end = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break ExecEnd::Cancelled,
            () = &mut deadline => break ExecEnd::TimedOut,
            msg = channel.wait() => match msg {
                None | Some(ChannelMsg::Close) => break ExecEnd::Exited,
                Some(ChannelMsg::Data { data }) => stdout.push(&data, max_output),
                Some(ChannelMsg::ExtendedData { data, ext: 1 }) => stderr.push(&data, max_output),
                Some(ChannelMsg::ExitStatus { exit_status: s }) => exit_status = Some(s),
                Some(ChannelMsg::ExitSignal { signal_name: Sig::Custom(s), .. }) => exit_signal = Some(s),
                Some(ChannelMsg::ExitSignal { signal_name: s, .. }) => exit_signal = Some(format!("{s:?}")),
                Some(ChannelMsg::Failure) => return Err(Error::new(Errc::Unsupported, format!("{host} refused to run the command"))),
                Some(_) => {}
            },
        }
    };
    if end != ExecEnd::Exited {
        // Ask the server to stop the process; closing the channel ends it on servers that ignore signals.
        let _ = channel.signal(Sig::KILL).await;
        let _ = channel.close().await;
    }
    let text = |c: &Capped| String::from_utf8_lossy(&c.0).into_owned();
    Ok(ExecOutput { stdout: text(&stdout), stderr: text(&stderr), exit_status, exit_signal, stdout_dropped: stdout.1, stderr_dropped: stderr.1, end })
}

const TERM: &str = "xterm-256color";

/// One read from a shell channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellRead {
    /// Output (stdout and stderr, as a PTY merges them).
    Data(Bytes),
    /// The shell ended; every later read returns this again.
    Closed { exit_status: Option<u32> },
}

/// Output side of an interactive shell.
pub struct ShellReader {
    half: ChannelReadHalf,
    /// Output that arrived while the PTY and shell requests were answered.
    pending: VecDeque<Bytes>,
    exit_status: Option<u32>,
    done: bool,
    _session: Arc<Session>,
}

/// Input and control side of an interactive shell; dropping it hangs up.
pub struct ShellWriter {
    host: String,
    half: Option<ChannelWriteHalf<Msg>>,
    _session: Arc<Session>,
}

/// An open interactive shell.
pub struct Shell {
    pub reader: ShellReader,
    pub writer: ShellWriter,
}

pub(crate) async fn open_shell(session: Arc<Session>, cols: u16, rows: u16) -> Result<Shell> {
    let host = session.host.clone();
    let ssh = |e| ssh_err(&host, e);
    let channel = session.handle.channel_open_session().await.map_err(ssh)?;
    channel.request_pty(true, TERM, u32::from(cols), u32::from(rows), 0, 0, &[]).await.map_err(ssh)?;
    channel.request_shell(true).await.map_err(ssh)?;
    let (mut read, write) = channel.split();
    // Wait for both answers, keeping any output that races ahead of the second one.
    let (mut pending, mut answers) = (VecDeque::new(), 0);
    while answers < 2 {
        match read.wait().await {
            Some(ChannelMsg::Success) => answers += 1,
            Some(ChannelMsg::Failure) => {
                let what = if answers == 0 { "a terminal" } else { "a shell" };
                return Err(Error::new(Errc::Unsupported, format!("{host} refused to open {what}")));
            }
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => pending.push_back(data),
            Some(ChannelMsg::Close | ChannelMsg::Eof) | None => return Err(Error::new(Errc::Closed, format!("{host} closed the shell channel at once"))),
            Some(_) => {}
        }
    }
    let reader = ShellReader { half: read, pending, exit_status: None, done: false, _session: session.clone() };
    Ok(Shell { reader, writer: ShellWriter { host, half: Some(write), _session: session } })
}

impl ShellReader {
    /// The next chunk of output, or [`ShellRead::Closed`].
    pub async fn read(&mut self) -> ShellRead {
        if let Some(data) = self.pending.pop_front() {
            return ShellRead::Data(data);
        }
        while !self.done {
            match self.half.wait().await {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => return ShellRead::Data(data),
                Some(ChannelMsg::ExitStatus { exit_status }) => self.exit_status = Some(exit_status),
                Some(ChannelMsg::Close) | None => self.done = true,
                Some(_) => {}
            }
        }
        ShellRead::Closed { exit_status: self.exit_status }
    }
}

impl ShellWriter {
    pub fn host(&self) -> &str {
        &self.host
    }

    fn half(&self) -> Result<&ChannelWriteHalf<Msg>> {
        self.half.as_ref().ok_or_else(|| Error::new(Errc::Closed, format!("the shell on {} is closed", self.host)))
    }

    fn ssh(&self, e: russh::Error) -> Error {
        ssh_err(&self.host, e)
    }

    /// Sends keyboard input.
    pub async fn write(&mut self, bytes: Bytes) -> Result<()> {
        self.half()?.data_bytes(bytes).await.map_err(|e| self.ssh(e))
    }

    /// Tells the remote PTY its new size.
    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        self.half()?.window_change(u32::from(cols), u32::from(rows), 0, 0).await.map_err(|e| self.ssh(e))
    }

    /// Hangs up: sends EOF and closes the channel.
    pub async fn close(&mut self) -> Result<()> {
        let Some(half) = self.half.take() else { return Ok(()) };
        let _ = half.eof().await;
        half.close().await.map_err(|e| self.ssh(e))
    }
}

impl Drop for ShellWriter {
    fn drop(&mut self) {
        if let (Some(half), Ok(runtime)) = (self.half.take(), tokio::runtime::Handle::try_current()) {
            runtime.spawn(async move { half.close().await });
        }
    }
}
