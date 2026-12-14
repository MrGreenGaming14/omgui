//! OMP daemon v1 + LSP module v1 (coding-agent/src/{daemon,lsp/mux}/protocol.ts).
//! A private daemon keeps its children in this broker's workload. Never upgrade,
//! terminate or borrow credentials from the user's independent daemon.
use super::{Launch, LspConnection, LspMuxStrategy, router::Router};
use std::collections::BTreeMap;
use tokio::sync::mpsc;

mod identity;
use futures::future::BoxFuture;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::exec::{NoWindow, retry_busy};
#[cfg(windows)]
use omgui_util::exec::job_tree as tree;
#[cfg(not(windows))]
use omgui_util::exec::tree;
use omgui_util::workload::{AnalyzerReservation, track_analyzer};
use process_wrap::tokio::ChildWrapper;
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
    fn launch_variable(&self, name: &str) -> bool { identity::ENV.contains(&name) }

    fn launch(&self, root: &Path, env: &BTreeMap<String, String>, init: Value) -> Result<Launch> {
        identity::launch(&self.analyzer, root, env, init)
    }

    fn acquire<'a>(&'a self, launch: &'a Launch) -> BoxFuture<'a, Result<Box<dyn LspConnection>>> {
        Box::pin(self.connect(launch, None))
    }
}

struct Connection {
    router: Router,
    // The lease and any unfinished reservation are bound to the control connection.
    _daemon: Daemon,
}

impl LspConnection for Connection {
    fn healthy(&self) -> bool { self.router.healthy() }

    fn serve(&self, init_id: Value, incoming: mpsc::Receiver<Value>, outgoing: mpsc::Sender<Value>) -> BoxFuture<'_, Result<()>> {
        Box::pin(self.router.serve(init_id, incoming, outgoing))
    }
}

struct Daemon {
    control: Option<BufReader<Socket>>,
    process: Option<Worker>,
}

struct Worker {
    child: Box<dyn ChildWrapper>,
    _runtime: tempfile::TempDir,
    _memory: AnalyzerReservation,
    _verified: Option<std::fs::File>,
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

    /// Keep the verified file open across daemon startup. On Linux a rename of
    /// the approved path cannot substitute another binary after the digest check.
    pub async fn acquire_verified(&self, launch: &Launch, file: std::fs::File) -> Result<Box<dyn LspConnection>> {
        self.connect(launch, Some(file)).await
    }

    async fn connect(&self, launch: &Launch, file: Option<std::fs::File>) -> Result<Box<dyn LspConnection>> {
        let connect = async {
            let (stream, daemon) = self.attach(launch, file).await?;
            let router = Router::start(stream, launch.root.clone(), launch.init.clone()).await?;
            Ok(Box::new(Connection { router, _daemon: daemon }) as Box<dyn LspConnection>)
        };
        timeout(Duration::from_secs(30), connect).await
            .map_err(|_| Error::new(Errc::Timeout, "OMP LSP mux startup timed out"))?
    }

    async fn attach(&self, launch: &Launch, file: Option<std::fs::File>) -> Result<(BufReader<Socket>, Daemon)> {
        if !self.omp.is_absolute() || launch.executable != self.analyzer || !self.analyzer.is_absolute() || !launch.root.is_absolute() {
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
        let (cmd, memory) = track_analyzer(cmd)?;
        let mut cmd = cmd.wrapped();
        tree(&mut cmd);
        let child = retry_busy(|| cmd.spawn()).context("starting OMP LSP mux")?;
        let mut worker = Worker { child, _runtime: dir, _memory: memory, _verified: file };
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
        let command = &self.analyzer;
        #[cfg(target_os = "linux")]
        let pinned = worker._verified.as_ref().map(|file| {
            use std::os::fd::AsRawFd;
            PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd()))
        });
        #[cfg(target_os = "linux")]
        let command = pinned.as_ref().unwrap_or(command);
        let mut params = json!({"command":command, "args":launch.args, "cwd":launch.root,
            "initializationOptions":launch.init["initializationOptions"]});
        let reservation = call(&mut control, json!({"id":"reserve", "op":"call", "module":"lsp", "method":"acquire", "params":params})).await?;
        let reservation = &reservation["result"];
        let key = reservation["key"].as_str().ok_or_else(protocol)?;
        let channel = reservation["token"].as_str().ok_or_else(protocol)?;
        params["spawnEnv"] = serde_json::to_value(&launch.env)?;
        let opened = call(&mut control, json!({"id":"open", "op":"open", "kind":"lsp", "scope":reservation["scope"], "key":key, "params":params})).await?;
        let daemon = Daemon { control: Some(control), process: Some(worker) };
        let unit = opened["unit"]["id"].as_str().ok_or_else(protocol)?;
        call(&mut stream, json!({"id":"attach", "op":"attach", "unit":unit, "channel":channel})).await?;
        Ok((stream, daemon))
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
