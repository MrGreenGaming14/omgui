use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use omgui_mcp::CancellationToken;
use omgui_net::{BoxReader, BoxWriter, NetdClient, NetdSlot, TlsVerifySigner};
use omgui_trust::NodeIdentity;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};

use crate::hosts::{AgentSocket, Host};
use crate::prompts::{HostKeyChange, HostKeyPrompt, PromptQueue};
use crate::service::{MAX_FILE, RemoteServiceConfig};

pub fn host_name(hostname: &str, port: u16) -> String {
    if port == 22 {
        hostname.to_owned()
    } else {
        format!("[{hostname}]:{port}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct KnownKey {
    pub file: PathBuf,
    pub line: usize,
    pub key_type: String,
    pub fingerprint: String,
}

pub(crate) fn default_agent_from_env() -> Option<PathBuf> {
    let env = std::env::var_os("SSH_AUTH_SOCK")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    #[cfg(windows)]
    let env = env.or_else(|| Some(PathBuf::from(r"\\.\pipe\openssh-ssh-agent")));
    env
}

#[derive(Deserialize)]
struct Prompt {
    operation: String,
    host: String,
    hostname: String,
    port: u16,
    key_type: String,
    fingerprint: String,
    previous: Vec<KnownKey>,
}

type Connections = Mutex<HashMap<String, CancellationToken>>;

struct PendingConnection<'a> {
    connections: &'a Connections,
    operation: String,
    cancel: CancellationToken,
}

impl Drop for PendingConnection<'_> {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.connections.locked().remove(&self.operation);
    }
}

pub(crate) struct Connector {
    config: RemoteServiceConfig,
    prompts: Weak<PromptQueue>,
    slot: NetdSlot,
    connections: Arc<Connections>,
    signer: OnceLock<Result<Arc<dyn TlsVerifySigner>>>,
}

impl Connector {
    pub(crate) fn new(
        config: RemoteServiceConfig,
        prompts: &Arc<PromptQueue>,
        slot: NetdSlot,
        identity: Option<NodeIdentity>,
    ) -> Self {
        let signer = identity.map_or_else(OnceLock::new, |identity| {
            OnceLock::from(Ok(Arc::new(identity) as Arc<dyn TlsVerifySigner>))
        });
        Self {
            config,
            prompts: Arc::downgrade(prompts),
            slot,
            connections: Arc::default(),
            signer,
        }
    }

    async fn client(&self) -> Result<Arc<NetdClient>> {
        let signer = self
            .signer
            .get_or_init(|| {
                NodeIdentity::generate().map(|id| Arc::new(id) as Arc<dyn TlsVerifySigner>)
            })
            .clone()?;
        let client = self.slot.get_or_spawn(signer).await?;
        let prompts = self.prompts.clone();
        let connections = Arc::downgrade(&self.connections);
        client.register_handler(
            "ssh.host_key_prompt",
            Arc::new(move |params| {
                let prompts = prompts.clone();
                let connections = connections.clone();
                Box::pin(async move {
                    let p: Prompt = serde_json::from_value(params)?;
                    let Some(prompts) = prompts.upgrade() else {
                        return Ok(Value::Bool(false));
                    };
                    let Some(cancel) = connections
                        .upgrade()
                        .and_then(|live| live.locked().get(&p.operation).cloned())
                    else {
                        return Ok(Value::Bool(false));
                    };
                    let change = if p.previous.is_empty() {
                        HostKeyChange::New
                    } else {
                        HostKeyChange::Changed {
                            previous: p.previous,
                        }
                    };
                    let prompt = HostKeyPrompt {
                        host: p.host,
                        hostname: p.hostname,
                        port: p.port,
                        key_type: p.key_type,
                        fingerprint: p.fingerprint,
                        change,
                    };
                    let accepted = tokio::select! {
                        biased;
                        () = cancel.cancelled() => false,
                        accepted = prompts.decide(prompt) => accepted,
                    };
                    Ok(Value::Bool(accepted))
                })
            }),
        );
        Ok(client)
    }

    pub(crate) async fn disconnect(&self, host: &str) {
        if let Some(netd) = self.slot.current() {
            let _: Result<()> = netd.call("ssh.disconnect", &json!({"host": host})).await;
        }
    }

    pub(crate) async fn session(&self, host: &Host) -> Result<Session> {
        let hops = host.hops().map(|hop| {
            let agent = match &hop.agent {
                AgentSocket::Path(path) => Some(path),
                AgentSocket::Default => self.config.agent.as_ref(),
                AgentSocket::Disabled => None,
            };
            json!({"alias": hop.alias, "hostname": hop.hostname, "port": hop.port, "user": hop.user, "agent": agent})
        }).collect::<Vec<_>>();
        let netd = self.client().await?;
        let pending = PendingConnection {
            connections: &self.connections,
            operation: omgui_util::text::random_hex(16),
            cancel: CancellationToken::new(),
        };
        pending
            .connections
            .locked()
            .insert(pending.operation.clone(), pending.cancel.clone());
        let params = json!({"host": host.name, "hops": hops, "known_hosts": self.config.known_hosts, "known_hosts_write": self.config.known_hosts_write, "operation": pending.operation});
        let (client, operation, cancel) = (
            netd.clone(),
            pending.operation.clone(),
            pending.cancel.clone(),
        );
        let id = tokio::spawn(async move {
            cancellable_call(
                &client,
                "ssh.connect",
                "ssh.cancel_connect",
                &params,
                &operation,
                &cancel,
            )
            .await
        })
        .await??;
        Ok(Session {
            id,
            netd,
            host: host.name.clone(),
        })
    }
}

pub(crate) struct Session {
    id: u64,
    netd: Arc<NetdClient>,
    host: String,
}

impl Session {
    pub(crate) async fn realpath(&self, path: &str) -> Result<String> {
        self.netd
            .call(
                "ssh.sftp_realpath",
                &json!({"session": self.id, "path": path}),
            )
            .await
    }

    pub(crate) async fn stat(&self, path: &str, follow: bool) -> Result<Option<FileAttributes>> {
        self.netd
            .call(
                "ssh.sftp_stat",
                &json!({"session": self.id, "path": path, "follow": follow}),
            )
            .await
    }

    pub(crate) async fn read(&self, path: &str) -> Result<Vec<u8>> {
        let data: String = self
            .netd
            .call("ssh.sftp_read", &json!({"session": self.id, "path": path}))
            .await?;
        STANDARD.decode(data).map_err(|e| {
            Error::new(
                Errc::Protocol,
                format!("sftp on {}: invalid file data: {e}", self.host),
            )
        })
    }

    pub(crate) async fn list(&self, path: &str) -> Result<Vec<FileAttributes>> {
        self.netd
            .call("ssh.sftp_list", &json!({"session": self.id, "path": path}))
            .await
    }

    pub(crate) async fn write(&self, path: &str, data: &[u8]) -> Result<WriteMode> {
        self.netd
            .call(
                "ssh.sftp_write",
                &json!({"session": self.id, "path": path, "data": STANDARD.encode(data)}),
            )
            .await
    }

    pub(crate) async fn exec(
        &self,
        command: &str,
        timeout_secs: u64,
        cancel: &CancellationToken,
    ) -> Result<ExecOutput> {
        let operation = omgui_util::text::random_hex(16);
        let params = json!({"session": self.id, "command": command, "timeout_secs": timeout_secs, "operation": operation});
        cancellable_call(
            &self.netd,
            "ssh.exec",
            "ssh.cancel_exec",
            &params,
            &operation,
            cancel,
        )
        .await
    }

    pub(crate) async fn open_shell(self, cols: u16, rows: u16) -> Result<Shell> {
        #[derive(Deserialize)]
        struct Opened {
            stream_token: [u8; 16],
        }

        let opened: Opened = self
            .netd
            .call(
                "ssh.open_shell",
                &json!({"session": self.id, "cols": cols, "rows": rows}),
            )
            .await?;
        let (read, write) = self.netd.open_data_stream(opened.stream_token).await?;
        let (frames, receiver) = mpsc::channel(1);
        tokio::spawn(write_shell_frames(write, receiver));
        Ok(Shell {
            reader: ShellReader {
                pipe: read,
                closed: None,
                _netd: Arc::clone(&self.netd),
            },
            writer: ShellWriter {
                host: self.host,
                frames: Some(frames),
                _netd: self.netd,
            },
        })
    }
}

async fn cancellable_call<T: DeserializeOwned>(
    client: &NetdClient,
    method: &str,
    cancel_method: &str,
    params: &Value,
    operation: &str,
    cancel: &CancellationToken,
) -> Result<T> {
    if cancel.is_cancelled() {
        return Err(Error::new(Errc::Cancelled, "SSH operation was cancelled"));
    }
    let run = client.call(method, params);
    tokio::pin!(run);
    tokio::select! {
        result = &mut run => return result,
        () = cancel.cancelled() => {}
    }
    let params = json!({"operation": operation});
    loop {
        tokio::select! {
            result = &mut run => return result,
            found = client.call::<_, bool>(cancel_method, &params) => {
                if found? { return run.await; }
            }
        }
        tokio::select! {
            result = &mut run => return result,
            () = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct FileAttributes {
    pub(crate) name: String,
    pub(crate) kind: crate::service::EntryKind,
    pub(crate) size: Option<u64>,
    pub(crate) mtime: Option<u32>,
    pub(crate) permissions: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WriteMode {
    Atomic,
    InPlace,
}

pub(crate) fn too_large(path: &str, size: u64) -> Error {
    Error::new(
        Errc::InvalidArgument,
        format!("file {path} is {size} bytes, over the {MAX_FILE} byte limit"),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExecEnd {
    Exited,
    TimedOut,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ExecOutput {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) exit_status: Option<u32>,
    pub(crate) exit_signal: Option<String>,
    pub(crate) stdout_dropped: u64,
    pub(crate) stderr_dropped: u64,
    pub(crate) end: ExecEnd,
}

const DATA: u8 = 1;
const RESIZE: u8 = 2;
const EXIT_STATUS: u8 = 3;
const CLOSE: u8 = 4;
const MAX_DATA: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellRead {
    Data(Bytes),
    Closed { exit_status: Option<u32> },
}

pub struct ShellReader {
    pipe: BoxReader,
    closed: Option<ShellRead>,
    _netd: Arc<NetdClient>,
}

pub struct ShellWriter {
    host: String,
    frames: Option<mpsc::Sender<ShellFrame>>,
    _netd: Arc<NetdClient>,
}

pub struct Shell {
    pub reader: ShellReader,
    pub writer: ShellWriter,
}

impl ShellReader {
    pub async fn read(&mut self) -> ShellRead {
        if let Some(closed) = &self.closed {
            return closed.clone();
        }
        let result = self
            .next_frame()
            .await
            .unwrap_or(ShellRead::Closed { exit_status: None });
        if matches!(result, ShellRead::Closed { .. }) {
            self.closed = Some(result.clone());
        }
        result
    }

    async fn next_frame(&mut self) -> std::io::Result<ShellRead> {
        match self.pipe.read_u8().await? {
            DATA => {
                let len = self.pipe.read_u32().await? as usize;
                if len > MAX_DATA {
                    return Err(std::io::ErrorKind::InvalidData.into());
                }
                let mut bytes = vec![0; len];
                self.pipe.read_exact(&mut bytes).await?;
                Ok(ShellRead::Data(bytes.into()))
            }
            EXIT_STATUS => {
                let present = self.pipe.read_u8().await?;
                let code = self.pipe.read_u32().await?;
                Ok(ShellRead::Closed {
                    exit_status: (present == 1).then_some(code),
                })
            }
            CLOSE => Ok(ShellRead::Closed { exit_status: None }),
            _ => Err(std::io::ErrorKind::InvalidData.into()),
        }
    }
}

struct ShellFrame {
    frame: Vec<u8>,
    sent: oneshot::Sender<std::io::Result<()>>,
}

async fn write_shell_frames(mut pipe: BoxWriter, mut receiver: mpsc::Receiver<ShellFrame>) {
    while let Some(ShellFrame { frame, sent }) = receiver.recv().await {
        let closing = frame == [CLOSE];
        let result = pipe.write_all(&frame).await;
        let done = closing || result.is_err();
        let _ = sent.send(result);
        if done {
            return;
        }
    }
    // A dropped writer releases the sender, including on Windows where the
    // reader and writer share one pipe handle.
    let _ = pipe.write_all(&[CLOSE]).await;
}

impl ShellWriter {
    pub fn host(&self) -> &str {
        &self.host
    }

    fn closed(&self) -> Error {
        Error::new(
            Errc::Closed,
            format!("the shell on {} is closed", self.host),
        )
    }

    async fn send(&self, frame: Vec<u8>) -> Result<()> {
        let sender = self.frames.as_ref().ok_or_else(|| self.closed())?;
        let (sent, result) = oneshot::channel();
        sender
            .send(ShellFrame { frame, sent })
            .await
            .map_err(|_| self.closed())?;
        result.await.map_err(|_| self.closed())??;
        Ok(())
    }

    pub async fn write(&mut self, bytes: Bytes) -> Result<()> {
        for chunk in bytes.chunks(MAX_DATA) {
            let mut frame = Vec::with_capacity(5 + chunk.len());
            frame.push(DATA);
            frame.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
            frame.extend_from_slice(chunk);
            self.send(frame).await?;
        }
        Ok(())
    }

    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        let mut frame = vec![RESIZE];
        frame.extend_from_slice(&cols.to_be_bytes());
        frame.extend_from_slice(&rows.to_be_bytes());
        self.send(frame).await
    }

    pub async fn close(&mut self) -> Result<()> {
        if self.frames.is_none() {
            return Ok(());
        }
        let result = self.send(vec![CLOSE]).await;
        self.frames = None;
        result
    }
}
