//! One stdio rust-analyzer, exposing only an outline of a snapshot read from disk.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::exec::{NoWindow, retry_busy};
use omgui_util::workload::{Owner, track_tokio};
use process_wrap::tokio::{ChildWrapper, CommandWrap};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use url::Url;

const MAX_SOURCE: usize = 1024 * 1024;
const MAX_HEADER: u64 = 4096;
const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(30);

pub struct Analyzer {
    // Take the turn *before* reading the file. Queued clients hold neither stale snapshots nor large buffers.
    turn: tokio::sync::Mutex<mpsc::Sender<Query>>,
    process: Arc<Process>,
    worker: JoinHandle<()>,
}

struct Query {
    uri: Url,
    text: String,
    reply: oneshot::Sender<Result<Value>>,
}

struct Process(Mutex<Option<Box<dyn ChildWrapper>>>);

impl Process {
    fn stop(&self) {
        if let Some(mut child) = self.0.locked().take() {
            // Kill the group, not just the direct child covered by Tokio's kill_on_drop.
            let _ = child.start_kill();
        }
    }
}

struct Session {
    process: Arc<Process>,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: i32,
}

impl Drop for Session {
    fn drop(&mut self) { self.process.stop(); }
}

impl Drop for Analyzer {
    fn drop(&mut self) { self.stop(); }
}

impl Analyzer {
    pub async fn start(executable: &Path, root: &Path) -> Result<Self> {
        let uri = file_uri(root)?;
        let mut command = Command::new(executable);
        command.no_window().current_dir(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        track_tokio(&mut command, Owner::Job(format!("rust-analyzer: {}", root.display())))?;
        let mut command = CommandWrap::from(command);
        omgui_util::exec::tree(&mut command);
        let mut child = retry_busy(|| command.spawn()).context("starting rust-analyzer")?;
        let input = child.stdin().take().expect("piped stdin");
        let output = BufReader::new(child.stdout().take().expect("piped stdout"));
        let process = Arc::new(Process(Mutex::new(Some(child))));
        let mut session = Session { process: process.clone(), input, output, id: 0 };
        timeout(DEADLINE, session.initialize(&uri)).await.map_err(|_| timed_out())??;
        let (send, receive) = mpsc::channel(1);
        let worker = tokio::spawn(session.run(receive));
        Ok(Self { turn: tokio::sync::Mutex::new(send), process, worker })
    }

    pub fn healthy(&self) -> bool { self.process.0.locked().is_some() }

    fn stop(&self) {
        self.process.stop();
        self.worker.abort();
    }

    /// The caller authorizes the canonical file within this analyzer's workspace.
    pub async fn symbols(&self, file: &Path) -> Result<Value> {
        timeout(DEADLINE, async {
            let turn = self.turn.lock().await;
            if !self.healthy() { return Err(closed()); }
            let uri = file_uri(file)?;
            let mut bytes = Vec::new();
            tokio::fs::File::open(file).await?.take(MAX_SOURCE as u64 + 1).read_to_end(&mut bytes).await?;
            if bytes.len() > MAX_SOURCE {
                return fail(Errc::InvalidArgument, format!("Rust source exceeds {MAX_SOURCE} bytes"));
            }
            let text = String::from_utf8(bytes).map_err(|_| Error::new(Errc::InvalidArgument, "Rust source is not UTF-8"))?;
            let (reply, receive) = oneshot::channel();
            turn.send(Query { uri, text, reply }).await.map_err(|_| closed())?;
            receive.await.map_err(|_| closed())?
        }).await.map_err(|_| timed_out())?
    }
}

fn file_uri(path: &Path) -> Result<Url> {
    Url::from_file_path(path).map_err(|_| Error::new(Errc::InvalidArgument, "invalid rust-analyzer file path"))
}

fn closed() -> Error { Error::new(Errc::Closed, "rust-analyzer connection closed") }
fn timed_out() -> Error { Error::new(Errc::Timeout, "rust-analyzer timed out") }
fn protocol(message: &str) -> Error { Error::new(Errc::Protocol, format!("rust-analyzer: {message}")) }

impl Session {
    async fn initialize(&mut self, root: &Url) -> Result<()> {
        let result = self.request("initialize", json!({
            "processId": std::process::id(),
            "rootUri": root.as_str(),
            "capabilities": {"textDocument": {"documentSymbol": {"hierarchicalDocumentSymbolSupport": true}}},
            "initializationOptions": {
                // Outlines are syntactic. An explicit empty project skips Cargo workspace discovery.
                "linkedProjects": [{"crates": []}],
                "cargo": {"buildScripts": {"enable": false}, "autoreload": false, "sysroot": null},
                "procMacro": {"enable": false},
                "checkOnSave": false,
                "diagnostics": {"enable": false},
                "cachePriming": {"enable": false},
                "numThreads": 2
            }
        })).await?;
        let provider = &result["capabilities"]["documentSymbolProvider"];
        if provider != true && !provider.is_object() {
            return fail(Errc::Unsupported, "rust-analyzer does not support document symbols");
        }
        self.notify("initialized", json!({})).await
    }

    async fn run(mut self, mut queries: mpsc::Receiver<Query>) {
        loop {
            // Only select on cancellation-safe operations. Once the first byte arrives, finish
            // the frame (or retire the connection), even when no client is presently attached.
            tokio::select! {
                query = queries.recv() => {
                    let Some(Query { uri, text, reply }) = query else { return };
                    // A cancelled caller must not tear down another client's server. Finish
                    // a started exchange (including didClose) even if its receiver goes away.
                    if reply.is_closed() { continue; }
                    let result = timeout(DEADLINE, self.outline(&uri, text)).await.unwrap_or_else(|_| Err(timed_out()));
                    let fatal = result.as_ref().is_err_and(|e| e.code != Errc::Rejected);
                    if fatal { self.process.stop(); }
                    let _ = reply.send(result);
                    if fatal { return; }
                }
                ready = self.output.fill_buf() => {
                    if !ready.is_ok_and(|bytes| !bytes.is_empty()) { return; }
                    if !matches!(timeout(DEADLINE, self.receive(None)).await, Ok(Ok(None))) { return; }
                }
            }
        }
    }

    async fn outline(&mut self, uri: &Url, text: String) -> Result<Value> {
        let mut open = json!({"textDocument": {"uri": uri.as_str(), "languageId": "rust", "version": 1}});
        open["textDocument"]["text"] = Value::String(text);
        self.notify("textDocument/didOpen", open).await?;
        let mut delay = Duration::from_millis(25);
        let result = loop {
            let params = json!({"textDocument": {"uri": uri.as_str()}});
            match self.request("textDocument/documentSymbol", params).await {
                // RA answers null until its VFS is ready. An actual empty outline is an array.
                Ok(Value::Null) => {
                    sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_millis(250));
                }
                Ok(value @ Value::Array(_)) => break Ok(value),
                Ok(_) => return Err(protocol("invalid document symbols")),
                Err(e) if e.code == Errc::Rejected => break Err(e),
                Err(e) => return Err(e),
            }
        };
        self.notify("textDocument/didClose", json!({"textDocument": {"uri": uri.as_str()}})).await?;
        result
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        let mut message = json!({"jsonrpc": "2.0", "method": method});
        message["params"] = params;
        self.send(message).await
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id = self.id.checked_add(1).ok_or_else(|| protocol("request IDs exhausted"))?;
        let mut message = json!({"jsonrpc": "2.0", "method": method, "id": self.id});
        message["params"] = params;
        self.send(message).await?;
        loop {
            if let Some(value) = self.receive(Some(self.id)).await? { return Ok(value); }
        }
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        let bytes = serde_json::to_vec(&message)?;
        drop(message);
        if bytes.len() > MAX_MESSAGE { return Err(protocol("outgoing message too large")); }
        self.input.write_all(format!("Content-Length: {}\r\n\r\n", bytes.len()).as_bytes()).await?;
        self.input.write_all(&bytes).await?;
        self.input.flush().await?;
        Ok(())
    }

    async fn receive(&mut self, expected: Option<i32>) -> Result<Option<Value>> {
        let mut message = read_frame(&mut self.output).await?;
        if message["jsonrpc"] != "2.0" { return Err(protocol("invalid JSON-RPC version")); }
        if let Some(method) = message.get("method") {
            if !method.is_string() || message.get("result").is_some() || message.get("error").is_some() {
                return Err(protocol("invalid server message"));
            }
            if let Some(id) = message.get_mut("id") {
                if !id.is_string() && !id.is_i64() { return Err(protocol("invalid server request ID")); }
                // No client-side actions, configuration, or workspace edits are offered.
                let mut rejection = json!({"jsonrpc": "2.0", "error": {"code": -32601, "message": "Method not found"}});
                rejection["id"] = id.take();
                self.send(rejection).await?;
            }
            return Ok(None);
        }
        if !expected.is_some_and(|id| message["id"] == id) { return Err(protocol("unexpected response ID")); }
        match (message.get("result"), message.get("error")) {
            (Some(_), None) => Ok(Some(message["result"].take())),
            (None, Some(error)) if error["code"].is_i64() && error["message"].is_string() => {
                fail(Errc::Rejected, format!("rust-analyzer error {}: {}", error["code"], error["message"]))
            }
            _ => Err(protocol("invalid response")),
        }
    }
}

async fn read_frame(reader: &mut (impl AsyncBufRead + Unpin)) -> Result<Value> {
    let mut header = reader.take(MAX_HEADER);
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        header.read_line(&mut line).await?;
        let Some(line) = line.strip_suffix("\r\n") else { return Err(protocol("truncated or oversized header")) };
        if line.is_empty() { break; }
        let (name, value) = line.split_once(':').ok_or_else(|| protocol("invalid header"))?;
        if name.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() { return Err(protocol("duplicate Content-Length")); }
            length = Some(value.trim().parse::<usize>().map_err(|_| protocol("invalid Content-Length"))?);
        }
    }
    let length = length.filter(|n| (1..=MAX_MESSAGE).contains(n)).ok_or_else(|| protocol("missing or out-of-bounds Content-Length"))?;
    let mut bytes = vec![0; length];
    header.into_inner().read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| protocol("invalid JSON"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rejects_ambiguous_or_truncated_frames() {
        for frame in [
            "Content-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            "Content-Length: 2\r\n\r\n{",
            "Content-Length: 2\r\n\r\n}{",
        ] {
            assert!(read_frame(&mut frame.as_bytes()).await.is_err());
        }
        let huge = format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE + 1);
        assert_eq!(read_frame(&mut huge.as_bytes()).await.unwrap_err().code, Errc::Protocol);
    }

    #[tokio::test]
    #[ignore = "requires an installed rust-analyzer on PATH"]
    async fn two_clients_observe_current_disk_symbols() -> Result<()> {
        let executable = omgui_util::exec::which("rust-analyzer").expect("rust-analyzer on PATH");
        let dir = tempfile::Builder::new().prefix("outline project ").tempdir()?;
        let root = dir.path().canonicalize()?;
        std::fs::write(root.join("Cargo.toml"), "[package]\nname = 'outline'\nversion = '0.1.0'\nedition = '2021'\n")?;
        std::fs::create_dir(root.join("src"))?;
        let lib = root.join("src/lib.rs");
        let other = root.join("src/other.rs");
        std::fs::write(&lib, "pub struct Before;\n")?;
        std::fs::write(&other, "pub fn other() {}\n")?;
        let first = Arc::new(Analyzer::start(&executable, &root).await?);
        let second = first.clone();
        let (a, b) = tokio::try_join!(first.symbols(&lib), second.symbols(&other))?;
        assert_eq!(a[0]["name"], "Before");
        assert_eq!(b[0]["name"], "other");
        std::fs::write(&lib, "pub struct After;\n")?;
        assert_eq!(second.symbols(&lib).await?[0]["name"], "After");
        std::fs::write(&lib, "")?;
        assert_eq!(first.symbols(&lib).await?, json!([]));
        Ok(())
    }
}
