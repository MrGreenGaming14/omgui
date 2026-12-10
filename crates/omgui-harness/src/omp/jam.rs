//! The in-process launcher has its own inherited connection. Neither commands
//! nor worker tool authority are routed through OMP's session RPC stream.
use super::rpc::host_tool_result;
use crate::kit::rpc;
use omgui_contracts_base::tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_contracts_harness::{NativeWorkerConfig, NativeWorkerState, NativeWorkerStatus};
use omgui_util::error::{Errc, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque, hash_map::Entry};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};

const CHILD_FD: libc::c_int = 3;
const MAX_FRAME: usize = 1024 * 1024;
const MAX_IN_FLIGHT: usize = 32;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(1);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const UNKNOWN_ATTEMPT: &str = "unknown_jam_worker";

pub(super) fn compatible(output: &[u8]) -> bool {
    std::str::from_utf8(output).is_ok_and(|version| version.trim() == "omp/19.4.4")
}

pub(super) fn inherit(command: &mut Command, extension: &Path) -> io::Result<UnixStream> {
    let (parent, child) = std::os::unix::net::UnixStream::pair()?;
    parent.set_nonblocking(true)?;
    let parent = UnixStream::from_std(parent)?;
    // The pair starts close-on-exec. Only the OMP child gets its end (FD 3),
    // and the command owns the original until spawn returns, including errors.
    unsafe {
        command.pre_exec(move || {
            let fd = child.as_raw_fd();
            let ret = if fd == CHILD_FD {
                libc::fcntl(fd, libc::F_SETFD, 0)
            } else {
                libc::dup2(fd, CHILD_FD)
            };
            if ret == -1 { return Err(io::Error::last_os_error()); }
            Ok(())
        });
    }
    command.arg("--extension").arg(extension).env("OMGUI_JAM_FD", "3");
    Ok(parent)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ready {
    #[serde(rename = "type")]
    kind: String,
    protocol_version: u32,
    supports_jam_workers: bool,
    jam_worker_access: Vec<String>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
enum Request<'a> {
    StartJamWorker {
        id: &'a str,
        attempt_id: &'a str,
        prompt: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        effort: Option<&'a str>,
        access: &'static str,
        tools: Vec<Tool<'a>>,
    },
    GetJamWorker { id: &'a str, attempt_id: &'a str },
    CancelJamWorker { id: &'a str, attempt_id: &'a str },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Tool<'a> {
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
    load_mode: &'static str,
}

enum Operation {
    Start(NativeWorkerConfig, Vec<ToolSpec>),
    Status(String),
    Cancel(String),
}

type Reply = oneshot::Sender<Result<NativeWorkerStatus>>;

pub(super) struct Launcher {
    requests: mpsc::Sender<(Operation, Reply)>,
    task: JoinHandle<()>,
}

impl Launcher {
    pub(super) async fn connect(socket: UnixStream, mut exited: oneshot::Receiver<()>) -> Option<Self> {
        let (read, write) = socket.into_split();
        let mut read = BufReader::new(read);
        let mut line = Vec::new();
        let ready = tokio::select! {
            result = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_frame(&mut read, &mut line)) => result.ok()?.ok()?,
            _ = &mut exited => return None,
        };
        let ready: Ready = serde_json::from_value(ready).ok()?;
        if ready.kind != "ready" || ready.protocol_version != 1 || !ready.supports_jam_workers
            || !ready.jam_worker_access.iter().any(|access| access == "read-only")
        {
            return None;
        }
        let (requests, rx) = mpsc::channel(MAX_IN_FLIGHT);
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = serve(read, write, line, rx) => {},
                _ = exited => {},
            }
        });
        Some(Self { requests, task })
    }

    pub(super) fn is_open(&self) -> bool { !self.requests.is_closed() }
    pub(super) fn close(&self) { self.task.abort(); }

    pub(super) async fn start(&self, config: NativeWorkerConfig, tools: Vec<ToolSpec>) -> Result<NativeWorkerStatus> {
        self.request(Operation::Start(config, tools)).await
    }

    pub(super) async fn status(&self, attempt_id: &str) -> Result<NativeWorkerStatus> {
        self.request(Operation::Status(attempt_id.into())).await
    }

    pub(super) async fn cancel(&self, attempt_id: &str) -> Result<NativeWorkerStatus> {
        self.request(Operation::Cancel(attempt_id.into())).await
    }

    async fn request(&self, op: Operation) -> Result<NativeWorkerStatus> {
        let (reply, response) = oneshot::channel();
        let closed = || Error::new(Errc::Closed, "OMP jam launcher connection closed");
        tokio::time::timeout(REQUEST_TIMEOUT, async {
            self.requests.send((op, reply)).await.map_err(|_| closed())?;
            response.await.map_err(|_| closed())?
        }).await.map_err(|_| Error::new(Errc::Timeout, "OMP did not answer the jam worker request"))?
    }
}

impl Drop for Launcher {
    fn drop(&mut self) { self.close(); }
}

type Bindings = HashMap<String, Option<Vec<ToolSpec>>>;

struct Pending {
    reply: Reply,
    attempt_id: String,
    command: &'static str,
}

fn enqueue(id: &str, op: Operation, bindings: &mut Bindings) -> Result<(Frame, String, &'static str)> {
    let encode = |request: &Request<'_>| Frame::encode(request).map_err(|err| Error::new(Errc::InvalidArgument, err.to_string()));
    Ok(match op {
        Operation::Start(config, tools) => {
            let Entry::Vacant(slot) = bindings.entry(config.attempt_id) else {
                return Err(Error::new(Errc::Conflict, "jam attempt already has a native worker binding"));
            };
            let frame = encode(&Request::StartJamWorker {
                id, attempt_id: slot.key(), prompt: &config.prompt, model: config.model.as_deref(), effort: config.effort.as_deref(),
                access: "read-only",
                tools: tools.iter().map(|tool| Tool {
                    name: &tool.name, description: &tool.description, parameters: &tool.input_schema, load_mode: "essential",
                }).collect(),
            })?;
            // A worker can call a tool before acknowledging start. Install the
            // immutable binding before making the request visible on the wire.
            let attempt_id = slot.key().clone();
            slot.insert(Some(tools));
            (frame, attempt_id, "start_jam_worker")
        }
        Operation::Status(attempt_id) => {
            let frame = encode(&Request::GetJamWorker { id, attempt_id: &attempt_id })?;
            (frame, attempt_id, "get_jam_worker")
        }
        Operation::Cancel(attempt_id) => {
            let frame = encode(&Request::CancelJamWorker { id, attempt_id: &attempt_id })?;
            (frame, attempt_id, "cancel_jam_worker")
        }
    })
}

async fn serve(mut read: BufReader<OwnedReadHalf>, mut write: OwnedWriteHalf, mut line: Vec<u8>, mut requests: mpsc::Receiver<(Operation, Reply)>) -> io::Result<()> {
    let mut bindings = Bindings::new();
    let mut pending = HashMap::<String, Pending>::new();
    let mut outgoing = VecDeque::<Frame>::new();
    let mut offset = 0;
    let mut next_id = 0u64;
    let mut tools = JoinSet::<serde_json::Result<Frame>>::new();
    loop {
        tokio::select! {
            frame = read_frame(&mut read, &mut line) => {
                let mut frame = frame?;
                match frame["type"].as_str() {
                    Some("response") => {
                        let Some(id) = frame["id"].as_str() else { return invalid("jam launcher response is missing an ID"); };
                        let Some(request) = pending.remove(id) else { continue; };
                        if frame["command"] != request.command || !frame["success"].is_boolean() {
                            return invalid("unexpected jam launcher response");
                        }
                        let result = rpc::v1_result(&frame).and_then(rpc::decode::<NativeWorkerStatus>);
                        let unknown = result.as_ref().err().is_some_and(|err| err.code() == Some(UNKNOWN_ATTEMPT));
                        // Keep the attempt identifier reserved, but revoke tools as
                        // soon as the terminal response arrives, before another call.
                        if (unknown || result.as_ref().is_ok_and(|status| status.state != NativeWorkerState::Running)
                            || request.command == "start_jam_worker" && matches!(result, Err(rpc::RpcError::Command { .. })))
                            && let Some(binding) = bindings.get_mut(&request.attempt_id)
                        {
                            *binding = None;
                        }
                        let result = if unknown { Err(Error::new(Errc::NotFound, "OMP does not know this jam attempt")) } else { result.map_err(Error::from) };
                        let _ = request.reply.send(result);
                    }
                    Some("host_tool_call") => {
                        let Some(id) = frame.as_object_mut().and_then(|f| f.remove("id")).filter(Value::is_string) else {
                            return invalid("jam worker tool call is missing an ID");
                        };
                        let call = tool_call(frame, &bindings);
                        match call {
                            Ok(call) if tools.len() < MAX_IN_FLIGHT => {
                                tools.spawn(async move {
                                    let output = call.await.unwrap_or_else(|e| ToolOutput::error(e.msg));
                                    tool_frame(&id, output)
                                });
                            }
                            other => {
                                let error = other.err().unwrap_or("too many outstanding jam worker tool calls");
                                outgoing.push_back(tool_frame(&id, ToolOutput::error(error)).map_err(io::Error::other)?);
                            }
                        }
                    }
                    _ => return invalid("unexpected message on the jam launcher channel"),
                }
            }
            request = requests.recv() => {
                let Some((op, reply)) = request else { return Ok(()); };
                if reply.is_closed() { continue; }
                if pending.len() >= MAX_IN_FLIGHT {
                    pending.retain(|_, req| !req.reply.is_closed());
                }
                if pending.len() >= MAX_IN_FLIGHT || outgoing.len() >= MAX_IN_FLIGHT {
                    let _ = reply.send(Err(Error::new(Errc::Busy, "too many outstanding OMP jam launcher requests")));
                    continue;
                }
                next_id += 1;
                let id = format!("j{next_id}");
                match enqueue(&id, op, &mut bindings) {
                    Ok((frame, attempt_id, command)) => {
                        pending.insert(id, Pending { reply, attempt_id, command });
                        outgoing.push_back(frame);
                    }
                    Err(error) => { let _ = reply.send(Err(error)); }
                }
            }
            Some(result) = tools.join_next(), if !tools.is_empty() => {
                outgoing.push_back(result.map_err(io::Error::other)?.map_err(io::Error::other)?);
            }
            result = async { write.write(&outgoing.front().unwrap().0[offset..]).await }, if !outgoing.is_empty() => {
                let count = result?;
                if count == 0 { return Err(io::ErrorKind::WriteZero.into()); }
                offset += count;
                if offset == outgoing.front().unwrap().0.len() {
                    outgoing.pop_front();
                    offset = 0;
                }
            }
        }
        if outgoing.len() > MAX_IN_FLIGHT { return invalid("jam launcher output queue is full"); }
    }
}

fn tool_call(mut frame: Value, bindings: &Bindings) -> std::result::Result<impl Future<Output = Result<ToolOutput>> + use<>, &'static str> {
    let attempt_id = frame["jamAttemptId"].as_str().ok_or("invalid jam attempt binding")?;
    let tools = bindings.get(attempt_id).and_then(Option::as_ref).ok_or("unknown jam attempt binding")?;
    let name = frame["toolName"].as_str().ok_or("missing jam worker tool name")?;
    let tool = tools.iter().find(|tool| tool.name == name).ok_or("unknown jam worker tool")?;
    let ctx = CallCtx { session_id: attempt_id.into(), harness: Some(super::HARNESS.into()), ..Default::default() };
    let args = frame.as_object_mut().and_then(|frame| frame.remove("arguments")).filter(Value::is_object)
        .ok_or("missing jam worker tool arguments object")?;
    // Do not start a callback until the caller has reserved an in-flight slot.
    let run = tool.run.clone();
    Ok(async move { run(ctx, args).await })
}

fn tool_frame(id: &Value, output: ToolOutput) -> serde_json::Result<Frame> {
    Frame::encode(&host_tool_result(id, output)).or_else(|_| {
        Frame::encode(&json!({"type":"host_tool_result", "id":id, "isError":true,
            "result":{"content":[{"type":"text", "text":"jam worker tool output exceeded the frame limit"}]}}))
    })
}

#[derive(Default)]
struct Frame(Vec<u8>);

impl Frame {
    fn encode(value: &impl Serialize) -> serde_json::Result<Self> {
        let mut frame = Self::default();
        serde_json::to_writer(&mut frame, value)?;
        frame.0.push(b'\n');
        Ok(frame)
    }
}

impl io::Write for Frame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME - self.0.len() { return invalid("jam launcher frame exceeds the size limit"); }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

// Persist partial reads across select! branches, and never buffer more than MAX_FRAME.
async fn read_frame(read: &mut BufReader<OwnedReadHalf>, line: &mut Vec<u8>) -> io::Result<Value> {
    loop {
        let available = read.fill_buf().await?;
        if available.is_empty() { return Err(io::ErrorKind::UnexpectedEof.into()); }
        let newline = available.iter().position(|&b| b == b'\n');
        let len = newline.unwrap_or(available.len());
        if len > MAX_FRAME - line.len() { return invalid("jam launcher frame exceeds the size limit"); }
        line.extend_from_slice(&available[..len]);
        read.consume(len + usize::from(newline.is_some()));
        if newline.is_some() {
            let frame = serde_json::from_slice(line).map_err(io::Error::other)?;
            line.clear();
            return Ok(frame);
        }
    }
}

fn invalid<T>(message: &'static str) -> io::Result<T> { Err(io::Error::new(io::ErrorKind::InvalidData, message)) }
