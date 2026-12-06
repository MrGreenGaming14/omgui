use super::proc;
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
    #[error("the harness exited ({}){}", status.map_or_else(|| "unknown status".to_owned(), |s| s.to_string()), if stderr.is_empty() { String::new() } else { format!(": {stderr}") })]
    Exited { status: Option<ExitStatus>, stderr: String },
    #[error("the harness offers RPC protocol versions {offered:?}, this client supports {min}..={max}")]
    Version { offered: Vec<u32>, min: u32, max: u32 },
    #[error("RPC protocol error: {0}")]
    Protocol(String),
    #[error("the harness rejected `{command}`: {message}")]
    Command { command: String, message: String, code: Option<String> },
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

/// A startup failure names the stage and keeps codes, statuses and versions, never the child's output.
pub fn startup_error(harness: &str, stage: &str, error: RpcError) -> Error {
    let detail = match &error {
        RpcError::NotFound(_) => "the executable was not found".to_owned(),
        RpcError::Io(io) => format!("i/o failed ({:?})", io.kind()),
        RpcError::Exited { status: Some(status), .. } => format!("it exited ({status})"),
        RpcError::Exited { status: None, .. } => "it exited".to_owned(),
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
        "Install it or select its executable in Harness settings."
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
        _ => Err(RpcError::Command { command: text("command"), message: text("error"), code: msg["code"].as_str().map(str::to_owned) }),
    }
}

pub fn decode<T: DeserializeOwned>(data: Json) -> Result<T> {
    let data = if data.is_null() { Json::Object(serde_json::Map::new()) } else { data };
    Ok(serde_json::from_value(data)?)
}

#[derive(Clone, Debug)]
struct Exit {
    status: Option<ExitStatus>,
    stderr: String,
}

impl Exit {
    fn error(&self) -> RpcError {
        RpcError::Exited { status: self.status, stderr: self.stderr.clone() }
    }
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Option<oneshot::Sender<Result<Json>>>>,
    tasks: HashMap<String, AbortHandle>,
    exited: Option<Exit>,
}

struct Core<F> {
    framing: F,
    out: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    state: Mutex<State>,
}

const FRAMES: &str = "omgui_harness::frames";

impl<F: Framing> Core<F> {
    fn send(&self, frame: &Json) -> Result<()> { self.write(frame, true) }

    fn write(&self, frame: &Json, trace: bool) -> Result<()> {
        if trace && self.framing.trace_frame(frame) {
            tracing::trace!(target: FRAMES, %frame, "to harness");
        }
        let mut line = serde_json::to_vec(frame)?;
        line.push(b'\n');
        self.enqueue(line, || self.gone())
    }

    fn enqueue(&self, line: Vec<u8>, on_closed: impl FnOnce() -> RpcError) -> Result<()> {
        // Resolving a failed send can lock state. Drop the output guard first.
        let sent = self.out.locked().as_ref().is_some_and(|out| out.send(line).is_ok());
        sent.then_some(()).ok_or_else(on_closed)
    }

    fn begin_request_as(self: &Arc<Self>, id: Json, method: &str, params: Json) -> Result<impl Future<Output = Result<Json>> + use<F>> {
        let key = id_key(&id);
        let (tx, rx) = oneshot::channel();
        {
            let mut state = self.state.locked();
            if let Some(exit) = &state.exited {
                return Err(exit.error());
            }
            match state.pending.entry(key.clone()) {
                std::collections::hash_map::Entry::Vacant(slot) => { slot.insert(Some(tx)); }
                std::collections::hash_map::Entry::Occupied(_) => return Err(RpcError::Protocol("duplicate outgoing request ID".to_owned())),
            }
        }
        let pending = PendingRequest { core: Arc::downgrade(self), key };
        self.send(&self.framing.request(&id, method, params))?;
        Ok(async move {
            let result = rx.await.map_err(|_| pending.core.upgrade().map_or(RpcError::Closed, |core| core.gone()))?;
            drop(pending);
            result
        })
    }

    fn gone(&self) -> RpcError {
        self.state.locked().exited.as_ref().map_or(RpcError::Closed, Exit::error)
    }

    async fn dispatch(self: &Arc<Self>, line: &[u8], inbound: &Arc<dyn Inbound>) {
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
        match self.framing.classify(msg) {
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
                if let Some(task) = self.state.locked().tasks.remove(&id_key(&id)) {
                    task.abort();
                }
            }
        }
    }

    fn serve(self: &Arc<Self>, id: Json, method: String, params: Json, inbound: Arc<dyn Inbound>) {
        let core = self.clone();
        let key = id_key(&id);
        let mut state = self.state.locked();
        let task = tokio::spawn({
            let key = key.clone();
            async move {
                let result = inbound.on_request(&method, params).await;
                core.state.locked().tasks.remove(&key);
                if let Err(err) = core.send(&core.framing.response(id, &method, result)) {
                    tracing::warn!(%err, method, "couldn't answer the harness");
                }
            }
        });
        state.tasks.insert(key, task.abort_handle());
    }

    fn exited(&self, exit: &Exit) {
        {
            let mut state = self.state.locked();
            state.exited = Some(exit.clone());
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
    exit: watch::Receiver<Option<Exit>>,
    kill: Mutex<Option<oneshot::Sender<()>>>,
}

impl<F: Framing> StdioRpc<F> {
    pub fn spawn(cmd: Command, framing: F, inbound: Arc<dyn Inbound>) -> Result<Self> {
        Self::spawn_with_stderr(cmd, framing, inbound, Arc::new(|_| {}))
    }

    /// Like `spawn`, and also hands every stderr line to `on_stderr` while the child runs.
    pub fn spawn_with_stderr(cmd: Command, framing: F, inbound: Arc<dyn Inbound>, on_stderr: Arc<dyn Fn(&str) + Send + Sync>) -> Result<Self> {
        let proc::Piped { mut child, mut stdin, stdout, stderr } = proc::spawn_piped_with(cmd, on_stderr)?;
        let (out, mut lines) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        let core = Arc::new(Core { framing, out: Mutex::new(Some(out)), state: Mutex::default() });
        let (exit_tx, exit) = watch::channel(None);
        let (kill, kill_rx) = oneshot::channel();
        let reader = core.clone();
        tokio::spawn(async move {
            let status = tokio::select! {
                biased;
                _ = kill_rx => {
                    child.stop();
                    child.wait().await
                }
                // Keep forced shutdown selectable while dispatch waits for a bounded receiver,
                // including while draining the last frames after a normal exit.
                status = async {
                    let mut stdout = BufReader::new(stdout);
                    let mut line = Vec::with_capacity(4096);
                    loop {
                        tokio::select! {
                            read = stdout.read_until(b'\n', &mut line) => match read {
                                Ok(0) | Err(_) => break child.wait().await,
                                Ok(_) => {
                                    reader.dispatch(&line, &inbound).await;
                                    line.clear();
                                }
                            },
                            status = child.wait() => {
                                let _ = tokio::time::timeout(Duration::from_millis(150), async {
                                    while stdout.read_until(b'\n', &mut line).await.is_ok_and(|count| count > 0) {
                                        reader.dispatch(&line, &inbound).await;
                                        line.clear();
                                    }
                                }).await;
                                break status;
                            }
                        }
                    }
                } => status,
            }.ok();
            let _ = tokio::time::timeout(Duration::from_secs(2), stderr.closed()).await;
            let stderr = reader.framing.exit_stderr(stderr.joined().trim().to_owned());
            let exit = Exit { status, stderr };
            reader.exited(&exit);
            exit_tx.send_replace(Some(exit.clone()));
            inbound.on_closed(exit.status, &exit.stderr).await;
        });
        Ok(Self { core, next: AtomicU64::new(1), exit, kill: Mutex::new(Some(kill)) })
    }

    pub fn next_id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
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
        self.exit.borrow().is_some()
    }

    pub async fn closed(&self) -> RpcError {
        let mut exit = self.exit.clone();
        exit.wait_for(Option::is_some).await.ok().and_then(|exit| exit.as_ref().map(Exit::error)).unwrap_or(RpcError::Closed)
    }

    pub fn kill(&self) {
        if let Some(kill) = self.kill.locked().take() {
            let _ = kill.send(());
        }
    }

    pub async fn shutdown(&self, grace: Duration) -> Option<ExitStatus> {
        self.core.out.locked().take();
        let mut exit = self.exit.clone();
        if tokio::time::timeout(grace, exit.wait_for(Option::is_some)).await.is_err() {
            self.kill();
        }
        exit.wait_for(Option::is_some).await.ok().and_then(|exit| exit.as_ref().and_then(|e| e.status))
    }
}

impl<F: Framing> Drop for StdioRpc<F> {
    fn drop(&mut self) {
        self.core.out.locked().take();
    }
}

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
mod tests {
    use super::*;
    use serde_json::json;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt as _;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt as _;
    use std::sync::atomic::AtomicBool;
    use std::task::{Context, Poll, Wake, Waker};

    struct TestFraming;

    impl Framing for TestFraming {
        fn request(&self, id: &Json, method: &str, params: Json) -> Json { json!({ "id": id, "method": method, "params": params }) }
        fn notification(&self, _: &str, _: Json) -> Json { unreachable!() }
        fn response(&self, _: Json, _: &str, _: Result<Json>) -> Json { unreachable!() }
        fn classify(&self, msg: Json) -> Option<Incoming> {
            if msg.is_number() {
                return Some(Incoming::Notification { method: "test".to_owned(), params: msg });
            }
            Some(Incoming::Response { id: id_key(&msg["id"]), result: Ok(msg["result"].clone()) })
        }
    }

    struct TestInbound;

    #[async_trait]
    impl Inbound for TestInbound {
        async fn on_notification(&self, _: &str, _: Json) {}
        async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
    }

    #[test]
    fn failed_writes_release_output_before_reporting_exit() {
        #[derive(Default)]
        struct WakeFlag(AtomicBool);

        impl Wake for WakeFlag {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        #[cfg(unix)]
        let status = ExitStatus::from_raw(1 << 8);
        #[cfg(windows)]
        let status = ExitStatus::from_raw(1);
        let exit = Exit { status: Some(status), stderr: "test process failed".to_owned() };
        let assert_exit = |error| match error {
            RpcError::Exited { status, stderr } => {
                assert_eq!(status, exit.status);
                assert_eq!(stderr, exit.stderr);
            }
            other => panic!("expected an exit error, got {other:?}"),
        };

        for sender_present in [false, true] {
            let (out, frames) = mpsc::unbounded_channel();
            let core = Arc::new(Core { framing: TestFraming, out: Mutex::new(Some(out)), state: Mutex::default() });
            let mut pending = std::pin::pin!(core.begin_request_as(json!("pending"), "test", Json::Null).unwrap());
            let wake = Arc::new(WakeFlag::default());
            let waker = Waker::from(wake.clone());
            let mut cx = Context::from_waker(&waker);
            assert!(pending.as_mut().poll(&mut cx).is_pending());

            drop(frames);
            if !sender_present {
                core.out.locked().take();
            }
            assert!(matches!(core.send(&Json::Null), Err(RpcError::Closed)));

            let failed_write = core.enqueue(b"null\n".to_vec(), || {
                // Stop exactly at error resolution. Detect the retained guard without
                // deadlocking, then let exit run on another thread before resolving it.
                assert!(core.out.try_lock().is_ok(), "output guard retained with sender_present={sender_present}");
                std::thread::scope(|scope| scope.spawn(|| core.exited(&exit)).join().unwrap());
                core.gone()
            });
            assert_exit(failed_write.unwrap_err());
            assert!(wake.0.load(Ordering::Relaxed), "exit did not wake the pending request");
            let Poll::Ready(result) = pending.as_mut().poll(&mut cx) else {
                panic!("request was still pending after exit");
            };
            assert_exit(result.unwrap_err());
            assert_exit(core.send(&Json::Null).unwrap_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn timed_out_and_aborted_requests_release_their_slots() {
        let (out, mut frames) = mpsc::unbounded_channel();
        let rpc = Arc::new(StdioRpc {
            core: Arc::new(Core { framing: TestFraming, out: Mutex::new(Some(out)), state: Mutex::default() }),
            next: AtomicU64::new(0), exit: watch::channel(None).1, kill: Mutex::new(None),
        });
        let inbound: Arc<dyn Inbound> = Arc::new(TestInbound);
        let request = {
            let rpc = rpc.clone();
            tokio::spawn(async move {
                tokio::time::timeout(Duration::from_secs(1), rpc.request_as(json!("old"), "test", Json::Null)).await
            })
        };
        assert!(frames.recv().await.is_some());
        assert!(rpc.core.state.locked().pending.contains_key("old"));
        assert!(request.await.unwrap().is_err());
        assert!(rpc.core.state.locked().pending.is_empty());

        let request = {
            let rpc = rpc.clone();
            tokio::spawn(async move { rpc.request_as(json!("cancelled"), "test", Json::Null).await })
        };
        assert!(frames.recv().await.is_some());
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        assert!(rpc.core.state.locked().pending.is_empty());

        let request = {
            let rpc = rpc.clone();
            tokio::spawn(async move { rpc.request_as(json!("current"), "test", Json::Null).await })
        };
        assert!(frames.recv().await.is_some());
        rpc.core.dispatch(br#"{"id":"old","result":null}"#, &inbound).await;
        rpc.core.dispatch(br#"{"id":"cancelled","result":null}"#, &inbound).await;
        assert!(!request.is_finished());
        rpc.core.dispatch(br#"{"id":"current","result":"ok"}"#, &inbound).await;
        assert_eq!(request.await.unwrap().unwrap(), "ok");
        assert!(rpc.core.state.locked().pending.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn forced_shutdown_reaps_child_while_notification_delivery_is_blocked() {
        use std::os::unix::process::ExitStatusExt;

        struct Notifications {
            events: mpsc::Sender<Json>,
            dispatching: watch::Sender<u64>,
        }

        #[async_trait]
        impl Inbound for Notifications {
            async fn on_notification(&self, _: &str, params: Json) {
                self.dispatching.send_replace(params.as_u64().unwrap());
                let _ = self.events.send(params).await;
            }

            async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
        }

        let (events, mut received) = mpsc::channel(1);
        let (dispatching, mut observed) = watch::channel(0);
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "printf '%s\\n' 1 2 3 4; exec sleep 10"]);
        let rpc = StdioRpc::spawn(cmd, TestFraming, Arc::new(Notifications { events, dispatching })).unwrap();

        tokio::time::timeout(Duration::from_secs(3), async {
            // Resuming consumption after backpressure delivers both notifications in order.
            drop(observed.wait_for(|&last| last == 2).await.unwrap());
            assert_eq!(received.recv().await, Some(json!(1)));
            assert_eq!(received.recv().await, Some(json!(2)));

            // The fourth dispatch now waits behind the third. Do not drain the receiver.
            drop(observed.wait_for(|&last| last == 4).await.unwrap());
            let status = rpc.shutdown(Duration::from_millis(20)).await.unwrap();
            assert_eq!(status.signal(), Some(libc::SIGKILL));
            assert_eq!(received.try_recv().unwrap(), json!(3));
        }).await.expect("forced shutdown should reap the child without draining notifications");
    }
}
