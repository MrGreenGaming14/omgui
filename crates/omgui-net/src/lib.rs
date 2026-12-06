//! Supervised client for the omgui-netd companion daemon.

pub mod pipe;

use futures::future::BoxFuture;
use omgui_trust::{NodeIdentity, PublicKey};
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{Owner, track_tokio};
use omgui_util::{LockExt, RwLockExt};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStdin;
use tokio::sync::{broadcast, oneshot};

const MAX_FRAME: usize = 16 << 20;
const EVENT_CAPACITY: usize = 8192;

pub type BoxReader = Box<dyn tokio::io::AsyncRead + Send + Unpin>;
pub type BoxWriter = Box<dyn tokio::io::AsyncWrite + Send + Unpin>;

/// Signs TLS 1.3 CertificateVerify transcripts with the node identity.
pub trait TlsVerifySigner: Send + Sync + 'static {
    fn public_key(&self) -> PublicKey;
    fn sign_tls13_verify(&self, transcript: &[u8]) -> Result<[u8; 64]>;
}

impl TlsVerifySigner for NodeIdentity {
    fn public_key(&self) -> PublicKey { NodeIdentity::public_key(self) }
    fn sign_tls13_verify(&self, transcript: &[u8]) -> Result<[u8; 64]> { NodeIdentity::sign_tls13_verify(self, transcript) }
}

#[derive(Clone, Debug)] pub struct Event { pub name: String, pub data: Value }

pub type Handler = Arc<dyn Fn(Value) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

/// Locates the omgui-netd binary: `OMGUI_NETD`, a sibling of the current executable, then `omgui-netd` on `PATH`.
pub fn find_netd() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("OMGUI_NETD") {
        let path = PathBuf::from(path);
        if path.is_file() { return Some(path); }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let name = if cfg!(windows) { "omgui-netd.exe" } else { "omgui-netd" };
            if dir.join(name).is_file() { return Some(dir.join(name)); }
        }
    }
    omgui_util::exec::which("omgui-netd")
}

fn rpc_error(code: &str, msg: &str) -> Error {
    Error::new(map_code(code), msg.to_string())
}

fn map_code(code: &str) -> Errc {
    const ALL: &[Errc] = &[Errc::PermissionDenied, Errc::InvalidArgument, Errc::NotFound, Errc::Closed, Errc::Busy, Errc::Io,
                          Errc::Timeout, Errc::Unsupported, Errc::Internal, Errc::Auth, Errc::AlreadyExists, Errc::Cancelled,
                          Errc::Locked, Errc::Conflict, Errc::Corrupt, Errc::Protocol, Errc::Rejected, Errc::Parse, Errc::Unknown];
    ALL.iter().find(|v| format!("{v:?}") == code).copied().unwrap_or(Errc::Internal)
}

async fn write_frame(w: &mut BoxWriter, frame: &Value) -> Result<()> {
    let body = serde_json::to_vec(frame)?;
    if body.len() > MAX_FRAME {
        return fail(Errc::Protocol, format!("control frame too large: {} bytes", body.len()));
    }
    let mut buf = Vec::with_capacity(body.len() + 4);
    buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?; w.flush().await?;
    Ok(())
}

async fn read_frame(r: &mut BoxReader) -> Result<Value> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME {
        return fail(Errc::Protocol, format!("control frame too large: {len} bytes"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    serde_json::from_slice(&buf).map_err(|e| Error::new(Errc::Parse, format!("bad control frame: {e}")))
}

struct ClientInner {
    endpoint: String,
    write: tokio::sync::Mutex<BoxWriter>,
    next_id: AtomicU64,
    pending: std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>,
    events: broadcast::Sender<Event>,
    handlers: RwLock<HashMap<String, Handler>>,
    pubkey: PublicKey,
    child: std::sync::Mutex<Option<Box<dyn process_wrap::tokio::ChildWrapper>>>,
    stdin: std::sync::Mutex<Option<ChildStdin>>,
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        self.stdin.locked().take(); // EOF triggers graceful shutdown; grace period, then kill
        let mut child = self.child.locked().take();
        if let Some(child) = child.as_mut() {
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline && !matches!(child.try_wait(), Ok(Some(_))) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.start_kill();
        }
    }
}

fn handle_frame(this: &Arc<ClientInner>, frame: Value) {
    if let Some(name) = frame.get("event").and_then(Value::as_str) {
        let ev = Event { name: name.to_string(), data: frame.get("data").cloned().unwrap_or(Value::Null) };
        let _ = this.events.send(ev);
        return;
    }
    if frame.get("method").is_some() {
        let id = frame.get("id").cloned().unwrap_or(Value::Null);
        let method = frame.get("method").and_then(Value::as_str).unwrap_or_default().to_string();
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        let handler = this.handlers.read_ok().get(&method).cloned();
        let this = this.clone();
        tokio::spawn(async move {
            let result = match handler {
                Some(h) => h(params).await,
                None => Err(Error::new(Errc::Unsupported, format!("method not found: {method}"))),
            };
            let frame = match result {
                Ok(value) => json!({"id": id, "result": value}),
                Err(e) => json!({"id": id, "error": {"code": format!("{:?}", e.code), "msg": e.msg}}),
            };
            let mut w = this.write.lock().await;
            let _ = write_frame(&mut w, &frame).await;
        });
        return;
    }
    if let Some(id) = frame.get("id").and_then(Value::as_u64) {
        if let Some(tx) = this.pending.locked().remove(&id) {
            let result = match frame.get("error") {
                Some(err) => Err(rpc_error(
                    err.get("code").and_then(Value::as_str).unwrap_or("Internal"),
                    err.get("msg").and_then(Value::as_str).unwrap_or_default(),
                )),
                None => Ok(frame.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = tx.send(result);
        }
    }
}

/// A live connection to an omgui-netd daemon.
pub struct NetdClient {
    inner: Arc<ClientInner>,
}

impl std::fmt::Debug for NetdClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetdClient").field("pid", &self.pid()).field("endpoint", &self.inner.endpoint).finish_non_exhaustive()
    }
}

fn daemon_detail(stderr_tail: &Option<omgui_util::exec::StderrTail>, prefix: &str) -> String {
    let tail = stderr_tail.as_ref().map(|t| t.joined()).unwrap_or_default();
    if tail.is_empty() { prefix.to_string() } else { format!("{prefix}; stderr:\n{tail}") }
}

async fn connect_auth(
    endpoint: &str,
    abort: impl FnMut() -> Option<String>,
    tag: u8,
    key: &[u8],
    what: &str,
) -> Result<pipe::Stream> {
    let mut stream = pipe::connect_retry(endpoint, Duration::from_secs(5), abort)
        .await
        .map_err(|e| Error::new(Errc::Io, format!("connecting to daemon at {endpoint}: {e}")))?;
    let mut auth = Vec::with_capacity(1 + key.len());
    auth.push(tag);
    auth.extend_from_slice(key);
    stream.write_all(&auth).await.map_err(|e| Error::new(Errc::Io, format!("authenticating {what}: {e}")))?;
    let mut ack = [0u8; 1];
    match tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut ack)).await {
        Ok(Ok(_)) if ack[0] == 1 => Ok(stream),
        Ok(Ok(_)) => Err(Error::new(Errc::Auth, format!("{what} rejected (ack {:02x})", ack[0]))),
        Ok(Err(e)) => Err(Error::new(Errc::Io, format!("{what} ack: {e}"))),
        Err(_) => Err(Error::new(Errc::Timeout, format!("{what} ack timed out"))),
    }
}

impl NetdClient {
    pub async fn spawn(exe: &Path, signer: Arc<dyn TlsVerifySigner>) -> Result<Arc<Self>> {
        let secret_hex = omgui_util::text::random_hex(32);
        let secret: [u8; 32] = data_encoding::HEXLOWER.decode(secret_hex.as_bytes()).expect("random_hex yields lowercase hex").try_into().expect("64 hex chars decode to 32 bytes");
        let endpoint = pipe::new_endpoint();
        let mut cmd = omgui_util::exec::command(exe, &[], &[], None);
        cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        track_tokio(&mut cmd, Owner::Job("OMGUI network companion".into()))?;
        let mut cmd = process_wrap::tokio::CommandWrap::from(cmd);
        #[cfg(windows)]
        omgui_util::exec::job_tree(&mut cmd);
        #[cfg(unix)]
        { omgui_util::exec::tree(&mut cmd); cmd.wrap(process_wrap::tokio::KillOnDrop); }
        let mut child = cmd.spawn().map_err(|e| Error::new(Errc::Io, format!("spawning {exe:?}: {e}")))?;
        let mut stdin = child.stdin().take().ok_or_else(|| Error::new(Errc::Io, "daemon stdin unavailable"))?;
        let stderr = child.stderr().take();
        #[cfg(windows)]
        let stderr_tail = stderr.map(|r| r.into_owned_handle().map(|h| omgui_util::exec::StderrTail::spawn_reader(std::fs::File::from(h), 20)))
            .transpose().map_err(|e| Error::new(Errc::Io, format!("reading the daemon's stderr: {e}")))?;
        #[cfg(not(windows))]
        let stderr_tail = stderr.map(|r| omgui_util::exec::StderrTail::spawn(r, 20));
        let mut line = serde_json::to_vec(&json!({"pipe": endpoint, "secret": secret_hex}))?;
        line.push(b'\n');
        if let Err(e) = stdin.write_all(&line).await {
            return Err(Error::new(Errc::Io, daemon_detail(&stderr_tail, &format!("writing bootstrap to daemon: {e}"))));
        }
        let abort = || match child.try_wait() {
            Ok(None) => None,
            Ok(Some(_)) => Some(daemon_detail(&stderr_tail, "daemon exited")),
            Err(e) => Some(format!("waiting on daemon: {e}")),
        };
        let stream = connect_auth(&endpoint, abort, 1, &secret, "control").await?;
        let (read_half, write_half) = pipe::split_stream(stream);
        let (event_tx, _) = broadcast::channel(EVENT_CAPACITY);
        let inner = Arc::new(ClientInner {
            endpoint,
            write: tokio::sync::Mutex::new(write_half),
            next_id: AtomicU64::new(1),
            pending: std::sync::Mutex::new(HashMap::new()),
            events: event_tx,
            handlers: RwLock::new(HashMap::new()),
            pubkey: signer.public_key(),
            child: std::sync::Mutex::new(Some(child)),
            stdin: std::sync::Mutex::new(Some(stdin)),
        });
        let client = Arc::new(NetdClient { inner: inner.clone() });
        client.register_handler("auth.sign_tls_verify", Arc::new(move |params| {
            let signer = signer.clone();
            Box::pin(async move {
                let b64 = params.get("transcript_b64").and_then(Value::as_str)
                    .ok_or_else(|| Error::new(Errc::InvalidArgument, "auth.sign_tls_verify: missing transcript_b64"))?;
                let transcript = data_encoding::BASE64.decode(b64.as_bytes())
                    .map_err(|e| Error::new(Errc::Parse, format!("auth.sign_tls_verify: bad base64: {e}")))?;
                Ok(json!({"sig_b64": data_encoding::BASE64.encode(&signer.sign_tls13_verify(&transcript)?)}))
            })
        }));
        let weak = Arc::downgrade(&inner);
        tokio::spawn(async move {
            let mut read = read_half;
            loop {
                let Ok(frame) = read_frame(&mut read).await else { break };
                let Some(this) = weak.upgrade() else { break };
                handle_frame(&this, frame);
            }
            if let Some(this) = weak.upgrade() {
                let pending = std::mem::take(&mut *this.pending.locked());
                let error = Error::new(Errc::Closed, "control channel closed".to_string());
                for (_, tx) in pending {
                    let _ = tx.send(Err(error.clone()));
                }
            }
        });
        Ok(client)
    }

    pub async fn call<Req: Serialize + ?Sized, Resp: DeserializeOwned>(&self, method: &str, params: &Req) -> Result<Resp> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.inner.pending.locked().insert(id, tx);
        if let Err(e) = {
            let mut w = self.inner.write.lock().await;
            write_frame(&mut w, &json!({"id": id, "method": method, "params": params})).await
        } {
            self.inner.pending.locked().remove(&id);
            return Err(Error::new(e.code, format!("calling {method}: {}", e.msg)));
        }
        match rx.await {
            Ok(Ok(value)) => serde_json::from_value(value)
                .map_err(|e| Error::new(Errc::Parse, format!("decoding {method} result: {e}"))),
            Ok(Err(e)) => Err(e),
            Err(_) => fail(Errc::Closed, format!("control channel closed while calling {method}")),
        }
    }

    pub fn register_handler(&self, method: &str, handler: Handler) { self.inner.handlers.write_ok().insert(method.to_string(), handler); }

    pub fn subscribe_events(&self) -> broadcast::Receiver<Event> { self.inner.events.subscribe() }

    pub async fn open_data_stream(&self, token: [u8; 16]) -> Result<(BoxReader, BoxWriter)> {
        Ok(pipe::split_stream(connect_auth(&self.inner.endpoint, || None, 2, &token, "data stream").await?))
    }

    pub fn is_running(&self) -> bool { self.inner.child.locked().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) }

    pub async fn shutdown(&self) {
        self.inner.stdin.locked().take();
        let child = self.inner.child.locked().take();
        if let Some(mut child) = child {
            if tokio::time::timeout(Duration::from_secs(1), child.wait()).await.is_err() {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }
    }

    pub fn pid(&self) -> Option<u32> { self.inner.child.locked().as_ref().and_then(|c| c.id()) }

    pub fn endpoint(&self) -> &str { &self.inner.endpoint }
}

/// A lazily spawned, shared `NetdClient` that respawns after the daemon dies.
#[derive(Clone, Default)]
pub struct NetdSlot(Arc<SlotInner>);

#[derive(Default)]
struct SlotInner {
    state: std::sync::Mutex<Option<Arc<NetdClient>>>,
    gate: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for NetdSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.debug_struct("NetdSlot").finish_non_exhaustive() }
}

impl NetdSlot {
    pub async fn get_or_spawn(&self, signer: Arc<dyn TlsVerifySigner>) -> Result<Arc<NetdClient>> {
        let _gate = self.0.gate.lock().await;
        if let Some(client) = self.0.state.locked().as_ref() {
            match (client.is_running(), client.inner.pubkey == signer.public_key()) {
                (true, true) => return Ok(client.clone()),
                (true, false) => return fail(Errc::InvalidArgument, "running netd client serves a different public key"),
                _ => {}
            }
        }
        let exe = find_netd().ok_or_else(|| Error::new(Errc::NotFound, "omgui-netd executable not found"))?;
        let client = NetdClient::spawn(&exe, signer).await?;
        *self.0.state.locked() = Some(client.clone());
        Ok(client)
    }

    pub fn current(&self) -> Option<Arc<NetdClient>> { self.0.state.locked().clone() }

    pub async fn shutdown(&self) {
        let client = self.0.state.locked().take();
        if let Some(client) = client {
            client.shutdown().await;
        }
    }
}
