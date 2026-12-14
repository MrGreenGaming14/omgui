use super::proc;
use super::proc::ExitCause;
use async_trait::async_trait;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error};
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use std::collections::HashMap;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
#[cfg(test)]
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;

/// How long a harness gets to finish its startup sequence.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, thiserror::Error)]
pub enum RpcError {
    #[error("the executable `{0}` wasn't found")]
    NotFound(String),
    #[error("harness i/o failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("{}{}", exit_reason(status.as_ref(), stream_failure.as_deref(), *cause), if stderr.is_empty() { String::new() } else { format!(": {stderr}") })]
    Exited { status: Option<ExitStatus>, stderr: String, stream_failure: Option<String>, cause: ExitCause },
    #[error("the harness offers RPC protocol versions {offered:?}, this client supports {min}..={max}")]
    Version { offered: Vec<u32>, min: u32, max: u32 },
    #[error("RPC protocol error: {0}")]
    Protocol(String),
    #[error("the harness rejected `{command}`: {message}")]
    Command { command: String, message: String, code: Option<String>, data: Option<String> },
    #[error("the harness didn't become ready within {0:?}")]
    StartTimeout(Duration),
    #[error("the RPC client is closed")]
    Closed,
    #[error("malformed JSON: {0}")]
    Json(#[from] serde_json::Error),
}

impl RpcError {
    pub fn code(&self) -> Option<&str> {
        match self {
            RpcError::Command { code, .. } => code.as_deref(),
            _ => None,
        }
    }

    pub fn errc(&self) -> Errc {
        match self {
            RpcError::NotFound(_) => Errc::NotFound,
            RpcError::Io(_) => Errc::Io,
            RpcError::Exited { .. } | RpcError::Closed => Errc::Closed,
            RpcError::Version { .. } => Errc::Unsupported,
            RpcError::Protocol(_) => Errc::Protocol,
            RpcError::Command { code, .. } if code.as_deref() == Some("session_busy") => Errc::Busy,
            RpcError::Command { .. } => Errc::Rejected,
            RpcError::StartTimeout(_) => Errc::Timeout,
            RpcError::Json(_) => Errc::Parse,
        }
    }
}

impl From<RpcError> for Error {
    fn from(err: RpcError) -> Self {
        let code = err.errc();
        match &err {
            RpcError::Io(io) => Error::from(std::io::Error::new(io.kind(), err.to_string())),
            _ => Error::new(code, err.to_string()),
        }
    }
}

fn exit_reason(status: Option<&ExitStatus>, stream_failure: Option<&str>, cause: ExitCause) -> String {
    let detail = match cause {
        ExitCause::Other => "the harness exited",
        ExitCause::AppShutdown => "OMGUI requested harness shutdown",
        ExitCause::StreamCleanup => "OMGUI stopped the harness after an RPC stream failure",
        ExitCause::UnknownKill => "the harness received SIGKILL from an unknown source",
        ExitCause::KernelOomInGroup => "the harness received SIGKILL from an unknown source; the kernel recorded an OOM kill in this workload since launch",
        ExitCause::SystemdOomd => "systemd-oomd killed this workload under memory pressure (SIGKILL)",
    };
    let mut text = match (stream_failure, cause) {
        (Some(failure), ExitCause::Other) => failure.to_owned(),
        (Some(failure), _) => format!("{detail}: {failure}"),
        (None, _) => detail.to_owned(),
    };
    if let Some(status) = status {
        use std::fmt::Write;
        let _ = write!(text, " ({status})");
    } else if stream_failure.is_none() {
        text.push_str(" (unknown status)");
    }
    text
}

/// A startup failure names the stage and keeps codes, statuses and versions, never the child's output.
pub fn startup_error(harness: &str, stage: &str, error: RpcError) -> Error {
    let detail = match &error {
        RpcError::NotFound(_) => "the executable was not found".to_owned(),
        RpcError::Io(io) => format!("i/o failed ({:?})", io.kind()),
        RpcError::Exited { status, stream_failure: None, cause: ExitCause::Other, .. } => match status {
            Some(status) => format!("it exited ({status})"),
            None => "it exited".to_owned(),
        },
        RpcError::Exited { status, stream_failure, cause, .. } => exit_reason(status.as_ref(), stream_failure.as_deref(), *cause),
        RpcError::Version { offered, min, max } => format!("it offers RPC protocol versions {offered:?} but this client supports {min}..={max}"),
        RpcError::StartTimeout(timeout) => format!("it did not answer within {timeout:?}"),
        RpcError::Command { code, .. } => match code.as_deref().filter(|code| code.chars().all(|c| c.is_ascii_digit() || c == '-')) {
            Some(code) => format!("it rejected the request (code {code})"),
            None => "it rejected the request".to_owned(),
        },
        RpcError::Protocol(_) => "it sent an unexpected message".to_owned(),
        RpcError::Json(_) => "it sent malformed JSON".to_owned(),
        RpcError::Closed => "it closed the connection".to_owned(),
    };
    let hint = if matches!(&error, RpcError::NotFound(_)) {
        "Install it or check its executable override in config.toml."
    } else if matches!(&error, RpcError::Exited { cause: ExitCause::SystemdOomd, .. }) {
        "Check Process Manager and reduce memory use before reconnecting."
    } else {
        "Run the CLI in a terminal to see its error."
    };
    Error::new(error.errc(), format!("Could not start {harness} ({stage}): {detail}. {hint}"))
}

pub type Result<T, E = RpcError> = std::result::Result<T, E>;

#[derive(Debug)]
pub enum Incoming {
    Response { id: String, result: Result<Json> },
    Request { id: Json, method: String, params: Json },
    Notification { method: String, params: Json },
    Cancel { id: Json },
}

pub trait Framing: Send + Sync + 'static {
    fn request(&self, id: &Json, method: &str, params: Json) -> Json;
    fn notification(&self, method: &str, params: Json) -> Json;
    fn response(&self, id: Json, method: &str, result: Result<Json>) -> Json;
    fn classify(&self, msg: Json) -> Option<Incoming>;
    fn trace_frame(&self, _frame: &Json) -> bool { true }
    fn exit_stderr(&self, stderr: String) -> String { stderr }
}

impl Framing for &'static dyn Framing {
    fn request(&self, id: &Json, method: &str, params: Json) -> Json { (**self).request(id, method, params) }
    fn notification(&self, method: &str, params: Json) -> Json { (**self).notification(method, params) }
    fn response(&self, id: Json, method: &str, result: Result<Json>) -> Json { (**self).response(id, method, result) }
    fn classify(&self, msg: Json) -> Option<Incoming> { (**self).classify(msg) }
    fn trace_frame(&self, frame: &Json) -> bool { (**self).trace_frame(frame) }
    fn exit_stderr(&self, stderr: String) -> String { (**self).exit_stderr(stderr) }
}

#[async_trait]
pub trait Inbound: Send + Sync + 'static {
    /// Reject a request at receipt rather than letting its task run after admission changes.
    fn reject_request(&self, _method: &str) -> Option<RpcError> { None }

    async fn on_request(&self, method: &str, _params: Json) -> Result<Json> {
        Err(RpcError::Protocol(format!("the harness sent an unexpected request `{method}`")))
    }
    async fn on_notification(&self, method: &str, params: Json);
    async fn on_closed(&self, status: Option<ExitStatus>, stderr: &str);
    fn defers_requests(&self) -> bool {
        false
    }
    async fn on_deferred(&self, _id: Json, _method: &str, _params: Json) {}
    async fn on_response(&self, _id: &str, _result: &Result<Json>) {}
}

pub fn id_key(id: &Json) -> String {
    id.as_str().map_or_else(|| id.to_string(), str::to_owned)
}

pub fn v1_command(id: Option<&Json>, method: &str, params: Json) -> Json {
    let mut frame = if let Json::Object(map) = params { map } else { serde_json::Map::new() };
    frame.entry("type").or_insert_with(|| method.into());
    match id {
        Some(id) => frame.insert("id".to_owned(), id.clone()),
        None => frame.remove("id"),
    };
    Json::Object(frame)
}

pub fn v1_result(msg: &Json) -> Result<Json> {
    let text = |key: &str| msg[key].as_str().unwrap_or_default().to_owned();
    match msg["success"].as_bool() {
        Some(true) => Ok(msg.get("data").cloned().unwrap_or(Json::Null)),
        _ => Err(RpcError::Command { command: text("command"), message: text("error"), code: msg["code"].as_str().map(str::to_owned), data: None }),
    }
}

pub fn decode<T: DeserializeOwned>(data: Json) -> Result<T> {
    let data = if data.is_null() { Json::Object(serde_json::Map::new()) } else { data };
    Ok(serde_json::from_value(data)?)
}

#[derive(Debug)]
struct Exit {
    status: Option<ExitStatus>,
    cause: ExitCause,
    stderr: String,
    stream_failure: Option<String>,
}

impl Exit {
    fn error(&self) -> RpcError {
        RpcError::Exited { status: self.status, stderr: self.stderr.clone(), stream_failure: self.stream_failure.clone(), cause: self.cause }
    }
}

#[derive(Default)]
enum ExitState {
    #[default]
    Running,
    Draining,
    Exited(Arc<Exit>),
}

impl ExitState {
    fn error(&self) -> RpcError {
        match self {
            Self::Exited(exit) => exit.error(),
            _ => RpcError::Closed,
        }
    }
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Option<oneshot::Sender<Result<Json>>>>,
    // Unlike response correlation, inbound ownership must distinguish wire ID types.
    tasks: HashMap<Json, AbortHandle>,
    exit: ExitState,
}

struct Core<F> {
    framing: F,
    out: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    state: Mutex<State>,
}

const FRAMES: &str = "omgui_harness::frames";

type Classifier<F> = fn(&F, Json, &dyn Fn(&str) -> bool) -> Option<Incoming>;

impl<F: Framing> Core<F> {
    fn send(&self, frame: &Json) -> Result<()> { self.write(frame, true) }

    fn write(&self, frame: &Json, trace: bool) -> Result<()> {
        self.enqueue(self.encode(frame, trace)?, || Err(self.gone()))
    }

    fn encode(&self, frame: &Json, trace: bool) -> Result<Vec<u8>> {
        if trace && self.framing.trace_frame(frame) {
            tracing::trace!(target: FRAMES, %frame, "to harness");
        }
        let mut line = serde_json::to_vec(frame)?;
        line.push(b'\n');
        Ok(line)
    }

    fn enqueue(&self, line: Vec<u8>, on_closed: impl FnOnce() -> Result<()>) -> Result<()> {
        // Resolving a failed send can lock state. Drop the output guard first.
        let sent = self.out.locked().as_ref().is_some_and(|out| out.send(line).is_ok());
        if sent { Ok(()) } else { on_closed() }
    }

    fn begin_request_as(self: &Arc<Self>, id: Json, method: &str, params: Json) -> Result<impl Future<Output = Result<Json>> + use<F>> {
        let key = id_key(&id);
        let (tx, rx) = oneshot::channel();
        let send = {
            let mut state = self.state.locked();
            let send = match &state.exit {
                ExitState::Running => true,
                ExitState::Draining => false,
                ExitState::Exited(exit) => return Err(exit.error()),
            };
            match state.pending.entry(key.clone()) {
                std::collections::hash_map::Entry::Vacant(slot) => { slot.insert(Some(tx)); }
                std::collections::hash_map::Entry::Occupied(_) => return Err(RpcError::Protocol("duplicate outgoing request ID".to_owned())),
            }
            send
        };
        let pending = PendingRequest { core: Arc::downgrade(self), key };
        if send {
            let line = self.encode(&self.framing.request(&id, method, params), true)?;
            self.enqueue(line, || match &self.state.locked().exit {
                // Status can resolve between registration and enqueue. Keep the
                // waiter so exit publication supplies the completed diagnostic.
                ExitState::Draining => Ok(()),
                exit => Err(exit.error()),
            })?;
        }
        Ok(async move {
            let result = rx.await.map_err(|_| pending.core.upgrade().map_or(RpcError::Closed, |core| core.gone()))?;
            drop(pending);
            result
        })
    }

    fn gone(&self) -> RpcError {
        self.state.locked().exit.error()
    }

    #[cfg(test)]
    async fn dispatch(self: &Arc<Self>, line: &[u8], inbound: &Arc<dyn Inbound>) {
        self.dispatch_with_classifier(line, inbound, |framing, msg, _| framing.classify(msg)).await;
    }

    async fn dispatch_with_classifier(self: &Arc<Self>, line: &[u8], inbound: &Arc<dyn Inbound>, classify: Classifier<F>) {
        let line = line.trim_ascii();
        if line.is_empty() {
            return;
        }
        let msg = match serde_json::from_slice(line) {
            Ok(msg) => msg,
            Err(err) => return tracing::warn!(%err, "the harness wrote a line that isn't JSON"),
        };
        if self.framing.trace_frame(&msg) {
            tracing::trace!(target: FRAMES, frame = %String::from_utf8_lossy(line), "from harness");
        }
        let incoming = classify(&self.framing, msg, &|id| self.state.locked().pending.contains_key(id));
        match incoming {
            None => {}
            Some(Incoming::Response { id, result }) => {
                inbound.on_response(&id, &result).await;
                match self.state.locked().pending.get_mut(&id).and_then(Option::take) {
                    Some(tx) => drop(tx.send(result)),
                    None => tracing::debug!(id, "a response nobody waits for"),
                }
            }
            Some(Incoming::Notification { method, params }) => inbound.on_notification(&method, params).await,
            Some(Incoming::Request { id, method, params }) if inbound.defers_requests() => {
                inbound.on_deferred(id, &method, params).await
            }
            Some(Incoming::Request { id, method, params }) => self.serve(id, method, params, inbound.clone()),
            Some(Incoming::Cancel { id }) => {
                if let Some(task) = self.state.locked().tasks.remove(&id) {
                    task.abort();
                }
            }
        }
    }

    fn serve(self: &Arc<Self>, id: Json, method: String, params: Json, inbound: Arc<dyn Inbound>) {
        use std::collections::hash_map::Entry;

        let mut state = self.state.locked();
        let Entry::Vacant(slot) = state.tasks.entry(id.clone()) else {
            // Both results would have the same ID. Only the original may answer.
            tracing::warn!(method, "ignoring a duplicate in-flight harness request");
            return;
        };
        if let Some(error) = inbound.reject_request(&method) {
            drop(state);
            let _ = self.send(&self.framing.response(id, &method, Err(error)));
            return;
        }
        let core = self.clone();
        let task = tokio::spawn(async move {
            let result = inbound.on_request(&method, params).await;
            let line = core.encode(&core.framing.response(id.clone(), &method, result), true);
            let sent = {
                // Cancel may have let this ID be reused during reply construction.
                // Commit the reply while the slot still belongs to this task.
                let mut state = core.state.locked();
                let Entry::Occupied(slot) = state.tasks.entry(id) else { return };
                if slot.get().id() != tokio::task::id() {
                    return;
                }
                let sent = line.and_then(|line| core.enqueue(line, || Err(RpcError::Closed)));
                slot.remove();
                sent
            };
            if let Err(err) = sent {
                tracing::warn!(%err, method, "couldn't answer the harness");
            }
        });
        slot.insert(task.abort_handle());
    }

    fn exited(&self, exit: &Arc<Exit>) {
        {
            let mut state = self.state.locked();
            state.exit = ExitState::Exited(exit.clone());
            for tx in state.pending.drain().filter_map(|(_, tx)| tx) {
                let _ = tx.send(Err(exit.error()));
            }
            state.tasks.drain().for_each(|(_, task)| task.abort());
        }
        // Publish the exit before disconnecting the sender so failed writes can report it.
        self.out.locked().take();
    }
}

// A pending request owns its slot until the waiter returns or is dropped. A response
// takes only the sender so a completed waiter cannot remove a newly registered slot.
struct PendingRequest<F: Framing> {
    core: std::sync::Weak<Core<F>>,
    key: String,
}

impl<F: Framing> Drop for PendingRequest<F> {
    fn drop(&mut self) {
        if let Some(core) = self.core.upgrade() {
            core.state.locked().pending.remove(&self.key);
        }
    }
}

pub struct StdioRpc<F: Framing> {
    core: Arc<Core<F>>,
    next: AtomicU64,
    // The only receiver belongs to the transport until it publishes the exit.
    kill: watch::Sender<()>,
}

async fn wait_with_writer<T>(writer: impl Future<Output = ()>, status: impl Future<Output = T>) -> T {
    tokio::pin!(status);
    tokio::select! {
        biased;
        exit = &mut status => exit,
        () = writer => status.await,
    }
}

async fn finish_transport<F: Framing, C: Future<Output = ExitCause>>(
    core: &Core<F>,
    writer: impl Future<Output = ()>,
    status: impl Future<Output = (Option<ExitStatus>, Option<String>, C)>,
    stderr: impl Future<Output = String>,
) -> Arc<Exit> {
    let (status, stream_failure, cause) = wait_with_writer(writer, async {
        let outcome = status.await;
        // Mark the drain before dropping the writer's receiver. New requests
        // can wait for diagnostics without queuing bytes that will never be sent.
        core.state.locked().exit = ExitState::Draining;
        outcome
    }).await;
    let (stderr, cause) = tokio::join!(stderr, cause);
    let exit = Arc::new(Exit { status, stderr: core.framing.exit_stderr(stderr), stream_failure, cause });
    core.exited(&exit);
    exit
}

const STREAM_EXIT_GRACE: Duration = Duration::from_millis(150);

async fn reap_broken_stream(
    child: &mut proc::RpcChild, kill: &mut watch::Receiver<()>, failure: &mut Option<String>,
) -> (std::io::Result<ExitStatus>, bool) {
    // EOF can precede the wait status even on a normal exit. Keep an explicit
    // shutdown selectable during that grace period, before escalating cleanup.
    let cause = tokio::select! {
        biased;
        _ = kill.changed() => ExitCause::AppShutdown,
        status = child.wait() => return (status, true),
        () = tokio::time::sleep(STREAM_EXIT_GRACE) => ExitCause::StreamCleanup,
    };
    if cause == ExitCause::StreamCleanup && failure.is_none() {
        *failure = Some("the harness output stream closed".into());
    }
    child.stop_for(cause);
    (child.wait().await, false)
}

impl<F: Framing> StdioRpc<F> {
    pub fn spawn(cmd: impl Into<omgui_util::workload::Tracked>, framing: F, inbound: Arc<dyn Inbound>) -> Result<Self> {
        Self::spawn_with_classifier(cmd, framing, inbound, |framing, msg, _| framing.classify(msg), |_| true)
    }

    /// Bind the reply path before the first incoming frame can be dispatched.
    pub(crate) fn spawn_bound<I: Inbound>(cmd: impl Into<omgui_util::workload::Tracked>, framing: F, bind: impl FnOnce(Writer<F>) -> Arc<I>) -> Result<(Self, Arc<I>)> {
        Self::start(cmd, framing, |rpc| {
            let inbound = bind(rpc.writer());
            (inbound.clone(), inbound)
        }, |framing, msg, _| framing.classify(msg), |_| true)
    }

    pub(crate) fn spawn_with_classifier(
        cmd: impl Into<omgui_util::workload::Tracked>, framing: F, inbound: Arc<dyn Inbound>, classify: Classifier<F>,
        keep_stderr: impl FnMut(&[u8]) -> bool + Send + 'static,
    ) -> Result<Self> {
        Self::start(cmd, framing, |_| (inbound, ()), classify, keep_stderr).map(|(rpc, ())| rpc)
    }

    fn start<T>(
        cmd: impl Into<omgui_util::workload::Tracked>, framing: F, bind: impl FnOnce(&Self) -> (Arc<dyn Inbound>, T), classify: Classifier<F>,
        keep_stderr: impl FnMut(&[u8]) -> bool + Send + 'static,
    ) -> Result<(Self, T)> {
        let proc::Piped { mut child, mut stdin, stdout, stderr } = proc::spawn_filtered(cmd.into(), keep_stderr)?;
        let (out, mut lines) = mpsc::unbounded_channel::<Vec<u8>>();
        let (stdin_failed, stdin_failure) = oneshot::channel();
        let core = Arc::new(Core { framing, out: Mutex::new(Some(out)), state: Mutex::default() });
        let writer_core = core.clone();
        let writer = async move {
            while let Some(line) = lines.recv().await {
                if let Err(error) = async { stdin.write_all(&line).await?; stdin.flush().await }.await {
                    // The receiver is about to disappear. Requests must wait
                    // for the completed exit diagnostic rather than get Closed.
                    writer_core.state.locked().exit = ExitState::Draining;
                    let _ = stdin_failed.send(format!("writing to the harness input failed ({:?})", error.kind()));
                    return;
                }
            }
        };
        let (kill, mut kill_rx) = watch::channel(());
        let reader = core.clone();
        let rpc = Self { core, next: AtomicU64::new(1), kill };
        let (inbound, bound) = bind(&rpc);
        tokio::spawn(async move {
            let status = async {
                let stdin_failure = async {
                    match stdin_failure.await {
                        Ok(failure) => failure,
                        // Dropping the sender after an orderly stdin close isn't a failure.
                        Err(_) => std::future::pending().await,
                    }
                };
                let read = async {
                    let mut stdout = BufReader::new(stdout);
                    let mut line = Vec::with_capacity(4096);
                    loop {
                        match stdout.read_until(b'\n', &mut line).await {
                            Ok(0) => return None,
                            Err(error) => return Some(format!("reading the harness output failed ({:?})", error.kind())),
                            Ok(_) => reader.dispatch_with_classifier(&line, &inbound, classify).await,
                        }
                        line.clear();
                    }
                };
                tokio::pin!(read);
                let mut failure = None;
                let (status, drain) = tokio::select! {
                    biased;
                    _ = kill_rx.changed() => {
                        child.stop();
                        (child.wait().await, false)
                    }
                    status = child.wait() => (status, true),
                    error = stdin_failure => {
                        failure = Some(error);
                        reap_broken_stream(&mut child, &mut kill_rx, &mut failure).await
                    }
                    error = &mut read => {
                        failure = error;
                        (reap_broken_stream(&mut child, &mut kill_rx, &mut failure).await.0, false)
                    }
                };
                // Observe the real process exit even if event delivery is
                // blocked. Give trailing responses a bounded chance to arrive.
                if drain {
                    tokio::select! {
                        biased;
                        _ = kill_rx.changed() => {}
                        result = tokio::time::timeout(STREAM_EXIT_GRACE, &mut read) => {
                            if let Ok(error) = result { failure = failure.or(error); }
                        }
                    }
                }
                let (status, failure) = match status {
                    Ok(status) => (Some(status), failure),
                    Err(error) => (None, failure.or_else(|| Some(format!("waiting for the harness process failed ({:?})", error.kind())))),
                };
                let closing = reader.out.locked().is_none();
                (status, failure, child.cause(status, closing))
            };
            let stderr = async {
                let _ = tokio::time::timeout(Duration::from_secs(2), stderr.closed()).await;
                stderr.joined().trim().to_owned()
            };
            let exit = finish_transport(&reader, writer, status, stderr).await;
            drop(kill_rx);
            inbound.on_closed(exit.status, &exit.stderr).await;
        });
        Ok((rpc, bound))
    }

    pub fn next_id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) async fn request(&self, method: &str, params: Json) -> Result<Json> {
        self.request_as(self.next_id().into(), method, params).await
    }

    pub async fn request_as(&self, id: Json, method: &str, params: Json) -> Result<Json> {
        self.begin_request_as(id, method, params)?.await
    }

    pub fn begin_request_as(&self, id: Json, method: &str, params: Json) -> Result<impl Future<Output = Result<Json>> + use<F>> {
        self.core.begin_request_as(id, method, params)
    }

    pub fn notify(&self, method: &str, params: Json) -> Result<()> {
        self.core.send(&self.core.framing.notification(method, params))
    }

    pub fn send(&self, frame: &Json) -> Result<()> {
        self.core.send(frame)
    }

    pub fn writer(&self) -> Writer<F> {
        Writer(Arc::downgrade(&self.core))
    }

    pub fn has_exited(&self) -> bool {
        matches!(self.core.state.locked().exit, ExitState::Exited(_))
    }

    pub fn disconnect_reason(&self) -> Option<String> {
        let state = self.core.state.locked();
        let ExitState::Exited(exit) = &state.exit else { return None };
        Some(exit_reason(exit.status.as_ref(), exit.stream_failure.as_deref(), exit.cause))
    }

    pub async fn closed(&self) -> RpcError {
        self.kill.closed().await;
        self.core.gone()
    }

    pub fn kill(&self) {
        let _ = self.kill.send(());
    }

    pub async fn shutdown(&self, grace: Duration) -> Option<ExitStatus> {
        self.core.out.locked().take();
        if tokio::time::timeout(grace, self.kill.closed()).await.is_err() {
            self.kill();
            self.kill.closed().await;
        }
        match &self.core.state.locked().exit {
            ExitState::Exited(exit) => exit.status,
            _ => None,
        }
    }
}

impl<F: Framing> Drop for StdioRpc<F> {
    fn drop(&mut self) {
        self.core.out.locked().take();
    }
}

#[cfg_attr(test, derive(Default))]
pub struct Writer<F>(std::sync::Weak<Core<F>>);

impl<F> Clone for Writer<F> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<F: Framing> Writer<F> {
    pub async fn request_as(&self, id: Json, method: &str, params: Json) -> Result<Json> {
        self.0.upgrade().ok_or(RpcError::Closed)?.begin_request_as(id, method, params)?.await
    }

    pub fn send_private(&self, frame: &Json) -> Result<()> {
        self.0.upgrade().ok_or(RpcError::Closed)?.write(frame, false)
    }

    pub fn send(&self, frame: &Json) -> Result<()> {
        self.0.upgrade().ok_or(RpcError::Closed)?.send(frame)
    }
}

#[cfg(test)]
#[path = "rpc_tests.rs"]
mod tests;
