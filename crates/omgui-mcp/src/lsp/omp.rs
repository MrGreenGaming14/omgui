//! OMP daemon v1 + LSP module v1 (coding-agent/src/{daemon,lsp/mux}/protocol.ts).
//! A private daemon keeps its children in this broker's workload. Never upgrade,
//! terminate or borrow credentials from the user's independent daemon.
use super::{LspConnection, LspMuxStrategy};
use crate::rust_analyzer::Analyzer;
use futures::future::BoxFuture;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::exec::{NoWindow, retry_busy, tree};
use omgui_util::workload::{Owner, track_tokio};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use serde_json::{Value, json};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::UnixStream as Socket;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeClient as Socket;
use tokio::process::Command;
use tokio::time::{sleep, timeout};

pub struct OmpLspMux {
    omp: PathBuf,
    analyzer: PathBuf,
}

impl LspMuxStrategy for OmpLspMux {
    fn harness(&self) -> &'static str { omgui_harness::omp::HARNESS }

    fn acquire<'a>(&'a self, root: &'a Path) -> BoxFuture<'a, Result<Box<dyn LspConnection>>> {
        Box::pin(async move { Ok(Box::new(Analyzer::attach(self, root).await?) as Box<dyn LspConnection>) })
    }
}

pub(crate) struct Tunnel {
    pub(crate) stream: BufReader<Socket>,
    // The lease and any unfinished reservation are bound to the control connection.
    _daemon: Daemon,
}

struct Daemon {
    control: Option<BufReader<Socket>>,
    process: Option<Worker>,
}

struct Worker {
    child: Box<dyn ChildWrapper>,
    _runtime: tempfile::TempDir,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) { let _ = self.child.start_kill(); }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let (Some(mut control), Some(mut worker)) = (self.control.take(), self.process.take()) else { return; };
        // Shutdown the private daemon rather than leaving a 5-minute warm server
        // outside the pool's capacity. Worker still guards runtime teardown/timeouts.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = timeout(Duration::from_secs(5), async {
                    control.write_all(b"{\"id\":\"end\",\"op\":\"shutdown\"}\n").await?;
                    worker.child.wait().await
                }).await;
            });
        }
    }
}

impl OmpLspMux {
    pub fn new(omp: PathBuf, analyzer: PathBuf) -> Self { Self { omp, analyzer } }

    pub(crate) async fn attach(&self, root: &Path, options: &Value) -> Result<Tunnel> {
        if !self.omp.is_absolute() || !self.analyzer.is_absolute() || !root.is_absolute() {
            return fail(Errc::InvalidArgument, "OMP mux needs absolute executable and workspace paths");
        }
        let dir = tempfile::Builder::new().prefix("omgui-lsp-").tempdir()?;
        let endpoint = endpoint(dir.path());
        let token = omgui_util::text::random_hex(32);
        omgui_util::fs::write_atomic(&dir.path().join("token"), token.as_bytes(), Some(0o600))?;
        let mut cmd = Command::new(&self.omp);
        cmd.no_window().arg("__omp_worker_daemon").current_dir(dir.path())
            .env("OMP_DAEMON_DIR", dir.path()).env_remove("OMP_DAEMON_TCP").env_remove("OMP_DAEMON_RESUME")
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        track_tokio(&mut cmd, Owner::Job("OMP LSP mux".into()))?;
        let mut cmd = CommandWrap::from(cmd);
        tree(&mut cmd);
        let child = retry_busy(|| cmd.spawn()).context("starting OMP LSP mux")?;
        let mut worker = Worker { child, _runtime: dir };
        let socket = loop {
            if worker.child.try_wait()?.is_some() {
                return fail(Errc::Closed, "OMP daemon exited before accepting an LSP connection");
            }
            match connect(&endpoint).await {
                Ok(socket) => break socket,
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => sleep(Duration::from_millis(20)).await,
                Err(e) => return Err(e.into()),
            }
        };
        let hello = json!({"v":1, "token":token, "client":{"pid":std::process::id(), "build":env!("CARGO_PKG_VERSION"), "exe":[self.omp]}});
        let mut control = handshake(socket, &hello).await?;
        let mut stream = handshake(connect(&endpoint).await?, &hello).await?;
        let mut params = json!({"command":self.analyzer, "args":[], "cwd":root, "initializationOptions":options});
        let reservation = call(&mut control, json!({"id":"reserve", "op":"call", "module":"lsp", "method":"acquire", "params":params})).await?;
        let reservation = &reservation["result"];
        let key = reservation["key"].as_str().ok_or_else(protocol)?;
        let channel = reservation["token"].as_str().ok_or_else(protocol)?;
        // Do not persist the app's full environment (including tokens) in daemon state.
        let mut env = serde_json::Map::new();
        for name in ["HOME", "PATH", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "CARGO_HOME", "TMPDIR", "TEMP", "TMP", "USERPROFILE", "SystemRoot", "LOCALAPPDATA"] {
            if let Ok(value) = std::env::var(name) { env.insert(name.into(), Value::String(value)); }
        }
        params["spawnEnv"] = Value::Object(env);
        let opened = call(&mut control, json!({"id":"open", "op":"open", "kind":"lsp", "scope":reservation["scope"], "key":key, "params":params})).await?;
        let daemon = Daemon { control: Some(control), process: Some(worker) };
        let unit = opened["unit"]["id"].as_str().ok_or_else(protocol)?;
        call(&mut stream, json!({"id":"attach", "op":"attach", "unit":unit, "channel":channel})).await?;
        Ok(Tunnel { stream, _daemon: daemon })
    }
}

#[cfg(unix)]
fn endpoint(dir: &Path) -> PathBuf { dir.join("daemon.sock") }
#[cfg(unix)]
async fn connect(endpoint: &Path) -> std::io::Result<Socket> { Socket::connect(endpoint).await }

#[cfg(windows)]
fn endpoint(dir: &Path) -> PathBuf {
    let hash = xxhash_rust::xxh64::xxh64(dir.to_string_lossy().to_lowercase().as_bytes(), 0);
    format!(r"\\.\pipe\omp-daemon-{hash:016x}").into()
}
#[cfg(windows)]
async fn connect(endpoint: &Path) -> std::io::Result<Socket> {
    tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint)
}

fn protocol() -> Error { Error::new(Errc::Protocol, "Invalid OMP LSP mux response") }

async fn handshake(socket: Socket, hello: &Value) -> Result<BufReader<Socket>> {
    let mut stream = BufReader::new(socket);
    let welcome = exchange(&mut stream, hello).await?;
    if welcome["v"] != 1 || welcome["caps"]["lsp"] != 1 {
        return fail(Errc::Unsupported, "Requires OMP daemon v1 with LSP module v1");
    }
    Ok(stream)
}

async fn call(stream: &mut BufReader<Socket>, request: Value) -> Result<Value> {
    let mut reply = exchange(stream, &request).await?;
    if reply["id"] != request["id"] || reply["ok"] != true {
        return fail(Errc::Protocol, format!("OMP LSP mux refused {}", request["id"]));
    }
    Ok(reply["result"].take())
}

async fn exchange(stream: &mut BufReader<Socket>, request: &Value) -> Result<Value> {
    let mut bytes = serde_json::to_vec(request)?;
    bytes.push(b'\n');
    stream.write_all(&bytes).await?;
    bytes.clear();
    stream.take(1024 * 1024).read_until(b'\n', &mut bytes).await?;
    if bytes.last() != Some(&b'\n') { return Err(protocol()); }
    serde_json::from_slice(&bytes).map_err(|_| protocol())
}
