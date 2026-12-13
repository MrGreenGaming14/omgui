use crate::kit::RpcError;
use crate::kit::proc::TailBuffer;
use omgui_util::LockExt;
use omgui_util::workload::{Owner, track_tokio};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::{oneshot, watch};

use crate::kit::jsonrpc::{INTERNAL, INVALID_PARAMS, METHOD_NOT_FOUND};

const RESOURCE_NOT_FOUND: i64 = -32002;

#[derive(Deserialize)]
struct ReadRequest {
    path: String,
    line: Option<u32>,
    limit: Option<u32>,
}

#[derive(Deserialize)]
struct WriteRequest {
    path: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateRequest {
    command: String,
    args: Option<Vec<String>>,
    env: Option<Vec<EnvVariable>>,
    cwd: Option<String>,
    output_byte_limit: Option<u64>,
}

#[derive(Deserialize)]
struct EnvVariable {
    name: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalRef {
    terminal_id: String,
}

fn fail(code: i64, message: impl Into<String>) -> RpcError {
    RpcError::Command { command: "request".into(), message: message.into(), code: Some(code.to_string()), data: None }
}

fn io_error(path: &str, err: &io::Error) -> RpcError {
    let code = match err.kind() {
        io::ErrorKind::PermissionDenied => INVALID_PARAMS,
        io::ErrorKind::NotFound => RESOURCE_NOT_FOUND,
        _ => INTERNAL,
    };
    fail(code, format!("{path}: {err}"))
}

fn params<T: DeserializeOwned>(params: Json) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|e| fail(INVALID_PARAMS, e.to_string()))
}

pub struct Host {
    root: PathBuf,
    terminals: Mutex<HashMap<String, Arc<Terminal>>>,
    next: AtomicU64,
}

struct Terminal {
    output: Arc<Mutex<TailBuffer>>,
    exit: watch::Receiver<Option<Json>>,
    kill: Mutex<Option<oneshot::Sender<()>>>,
}

impl Terminal {
    fn kill(&self) {
        if let Some(kill) = self.kill.locked().take() {
            let _ = kill.send(());
        }
    }
}

impl Host {
    pub fn new(cwd: &Path) -> io::Result<Self> {
        Ok(Self { root: omgui_util::fs::canonicalize(cwd)?, terminals: Mutex::default(), next: AtomicU64::new(1) })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        let path = Path::new(path);
        let rel = match path.strip_prefix(&self.root) {
            Ok(rel) => rel,
            Err(_) if path.is_absolute() => {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is outside the session directory", path.display())));
            }
            Err(_) => path,
        };
        omgui_util::fs::confine(&self.root, rel)
    }

    pub async fn serve(&self, method: &str, request: Json) -> Result<Json, RpcError> {
        match method {
            "fs/read_text_file" => {
                let request: ReadRequest = params(request)?;
                let path = self.resolve(&request.path).map_err(|e| io_error(&request.path, &e))?;
                let text = tokio::fs::read_to_string(path).await.map_err(|e| io_error(&request.path, &e))?;
                let skip = request.line.map_or(0, |line| line.saturating_sub(1) as usize);
                let take = request.limit.map_or(usize::MAX, |limit| limit as usize);
                Ok(json!({ "content": text.split_inclusive('\n').skip(skip).take(take).collect::<String>() }))
            }
            "fs/write_text_file" => {
                let request: WriteRequest = params(request)?;
                let path = self.resolve(&request.path).map_err(|e| io_error(&request.path, &e))?;
                if let Some(parent) = path.parent() {
                    tokio::fs::create_dir_all(parent).await.map_err(|e| io_error(&request.path, &e))?;
                }
                tokio::fs::write(&path, request.content).await.map_err(|e| io_error(&request.path, &e))?;
                Ok(Json::Null)
            }
            "terminal/create" => self.create(params(request)?),
            "terminal/output" => {
                let terminal = self.terminal(params(request)?)?;
                let exit = terminal.exit.borrow().clone();
                let output = terminal.output.locked();
                Ok(json!({ "output": output.text(), "truncated": output.truncated(), "exitStatus": exit }))
            }
            "terminal/wait_for_exit" => {
                let mut exit = self.terminal(params(request)?)?.exit.clone();
                let status = exit.wait_for(Option::is_some).await.map_err(|_| RpcError::Closed)?.clone();
                Ok(status.unwrap_or(Json::Null))
            }
            "terminal/kill" => self.terminal(params(request)?).map(|t| t.kill()).map(|()| json!({})),
            "terminal/release" => {
                let TerminalRef { terminal_id } = params(request)?;
                let terminal = self.terminals.locked().remove(&terminal_id).ok_or_else(|| unknown(&terminal_id))?;
                terminal.kill();
                Ok(json!({}))
            }
            other => Err(fail(METHOD_NOT_FOUND, format!("method not found: {other}"))),
        }
    }

    fn create(&self, request: CreateRequest) -> Result<Json, RpcError> {
        let cwd = match &request.cwd {
            Some(cwd) => self.resolve(cwd).map_err(|e| io_error(cwd, &e))?,
            None => self.root.clone(),
        };
        let env = request.env.unwrap_or_default();
        let mut command = omgui_util::exec::command_with_env(Path::new(&request.command), env.iter().map(|var| (var.name.as_str(), var.value.as_str())));
        command.args(request.args.unwrap_or_default()).current_dir(&cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let start_failed = |e| fail(INTERNAL, format!("can't run `{}`: {e}", request.command));
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        #[cfg(windows)]
        let owner = Owner::Terminal { id: number, label: "ACP tool process".into() };
        #[cfg(not(windows))]
        let owner = Owner::Job("ACP tool process".into());
        let command = track_tokio(command, owner).map_err(start_failed)?;
        #[cfg(windows)]
        let (mut child, stdout, stderr) = {
            let mut command = command.wrapped();
            omgui_util::exec::job_tree(&mut command);
            let mut child = command.spawn().map_err(start_failed)?;
            let (stdout, stderr) = (child.stdout().take(), child.stderr().take());
            (child, stdout, stderr)
        };
        #[cfg(not(windows))]
        let (child, stdout, stderr) = {
            let mut child = { let mut command = command; command.spawn() }.map_err(start_failed)?;
            let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
            (child, stdout, stderr)
        };
        let limit = request.output_byte_limit.map(|l| usize::try_from(l).unwrap_or(usize::MAX));
        let output = Arc::new(Mutex::new(TailBuffer::new(limit)));
        let readers = [stdout.map(|out| pump(out, &output)), stderr.map(|err| pump(err, &output))];
        let (exit_tx, exit) = watch::channel(None);
        let (kill, killed) = oneshot::channel::<()>();
        tokio::spawn(async move {
            #[cfg(windows)]
            let status = {
                let status = tokio::select! {
                    status = child.inner_mut().wait() => status,
                    _ = killed => {
                        let _ = child.start_kill();
                        child.inner_mut().wait().await
                    }
                };
                drop(child);
                status.ok()
            };
            #[cfg(not(windows))]
            let status = crate::kit::proc::reap(child, Some(killed)).await;
            for reader in readers.into_iter().flatten() {
                let _ = reader.await;
            }
            exit_tx.send_replace(Some(status.map_or_else(|| json!({ "exitCode": null, "signal": null }), exit_json)));
        });
        let id = format!("term-{number}");
        self.terminals.locked().insert(id.clone(), Arc::new(Terminal { output, exit, kill: Mutex::new(Some(kill)) }));
        Ok(json!({ "terminalId": id }))
    }

    fn terminal(&self, TerminalRef { terminal_id }: TerminalRef) -> Result<Arc<Terminal>, RpcError> {
        self.terminals.locked().get(&terminal_id).cloned().ok_or_else(|| unknown(&terminal_id))
    }

    pub fn release_all(&self) {
        self.terminals.locked().drain().for_each(|(_, terminal)| terminal.kill());
    }
}

fn pump(mut from: impl AsyncRead + Unpin + Send + 'static, into: &Arc<Mutex<TailBuffer>>) -> tokio::task::JoinHandle<()> {
    let into = into.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 8192];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            into.locked().push(&buf[..n]);
        }
    })
}

fn exit_json(status: std::process::ExitStatus) -> Json {
    #[cfg(unix)]
    let signal = std::os::unix::process::ExitStatusExt::signal(&status).map(|signal| {
        const NAMES: [(i32, &str); 7] = [(1, "HUP"), (2, "INT"), (6, "ABRT"), (9, "KILL"), (11, "SEGV"), (13, "PIPE"), (15, "TERM")];
        let name = NAMES.iter().find(|(n, _)| *n == signal).map_or_else(|| signal.to_string(), |(_, name)| (*name).to_owned());
        format!("SIG{name}")
    });
    #[cfg(not(unix))]
    let signal: Option<String> = None;
    json!({ "exitCode": status.code(), "signal": signal })
}

fn unknown(id: &str) -> RpcError {
    fail(INVALID_PARAMS, format!("unknown terminal {id}"))
}
