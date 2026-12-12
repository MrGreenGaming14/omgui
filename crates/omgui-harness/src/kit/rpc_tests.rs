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
    fn response(&self, id: Json, _: &str, result: Result<Json>) -> Json {
        json!({ "id": id, "result": result.unwrap() })
    }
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
    let exit = Arc::new(Exit { status: Some(status), stderr: "test process failed".to_owned(), stream_failure: None, cause: ExitCause::Other });
    let assert_exit = |error| match error {
        RpcError::Exited { status, stderr, .. } => {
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
            Err(core.gone())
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
        next: AtomicU64::new(0), kill: watch::channel(()).0,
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

        async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {
            // Session event queues can still be full when the transport exits.
            let _ = self.events.send(json!("closed")).await;
        }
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
        assert!(matches!(rpc.closed().await, RpcError::Exited { cause: ExitCause::AppShutdown, .. }));
        assert!(rpc.disconnect_reason().unwrap().contains("OMGUI requested"));
        assert_eq!(received.try_recv().unwrap(), json!(3));
        assert_eq!(received.recv().await, Some(json!("closed")));
    }).await.expect("forced shutdown should reap the child without draining notifications");
}

#[cfg(unix)]
#[tokio::test]
async fn natural_child_exit_resolves_pending_requests_even_when_stdout_dispatch_is_blocked() {
    struct Notifications(mpsc::Sender<Json>, Arc<tokio::sync::Notify>);

    #[async_trait]
    impl Inbound for Notifications {
        async fn on_notification(&self, _: &str, params: Json) {
            if params == 2 { self.1.notify_one(); }
            let _ = self.0.send(params).await;
        }
        async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
    }

    let (events, _received) = mpsc::channel(1);
    let dispatching = Arc::new(tokio::sync::Notify::new());
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "read -r frame; printf '%s\\n' 1 2; read -r finish; exit 7"]);
    let rpc = StdioRpc::spawn(cmd, TestFraming, Arc::new(Notifications(events, dispatching.clone()))).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(3), async {
        let pending = rpc.begin_request_as(json!(1), "test", Json::Null).unwrap();
        dispatching.notified().await;
        // Exit only after stdout dispatch reaches the full event queue.
        rpc.send(&json!(2)).unwrap();
        pending.await
    }).await.expect("a full event queue must not hide the child's exit").unwrap_err();
    assert!(matches!(error, RpcError::Exited { status: Some(status), cause: ExitCause::Other, .. } if status.code() == Some(7)));
}

#[tokio::test]
async fn duplicate_live_host_calls_keep_the_original_owner() {
    struct Calls(mpsc::UnboundedSender<(&'static str, oneshot::Receiver<()>)>);

    #[async_trait]
    impl Inbound for Calls {
        async fn on_request(&self, _: &str, params: Json) -> Result<Json> {
            if params == "control" {
                return Ok(params);
            }
            let (alive, receiver) = oneshot::channel();
            let name = if params == "original" { "original" } else { "duplicate" };
            self.0.send((name, receiver)).unwrap();
            std::future::pending::<()>().await;
            drop(alive);
            Ok(params)
        }

        async fn on_notification(&self, _: &str, _: Json) {}
        async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
    }

    let (out, mut frames) = mpsc::unbounded_channel();
    let core = Arc::new(Core { framing: TestFraming, out: Mutex::new(Some(out)), state: Mutex::default() });
    let (started, mut active) = mpsc::unbounded_channel();
    let inbound: Arc<dyn Inbound> = Arc::new(Calls(started));
    core.serve(json!("same"), "host_tool_call".into(), json!("original"), inbound.clone());
    let (name, mut original) = active.recv().await.unwrap();
    assert_eq!(name, "original");
    core.serve(json!("same"), "host_tool_call".into(), json!("duplicate"), inbound.clone());
    core.serve(json!("unique"), "host_tool_call".into(), json!("control"), inbound);
    let response: Json = serde_json::from_slice(&frames.recv().await.unwrap()).unwrap();
    assert_eq!(response, json!({"id":"unique","result":"control"}));

    core.exited(&Arc::new(Exit { status: None, stderr: String::new(), stream_failure: None, cause: ExitCause::Other }));
    tokio::task::yield_now().await;
    let duplicates: Vec<_> = std::iter::from_fn(|| active.try_recv().ok()).map(|(name, _)| name).collect();
    let original_stopped = matches!(original.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    assert_eq!((duplicates, original_stopped), (vec![], true), "shutdown must stop the original without starting the duplicate");
}

type CallGate = (oneshot::Sender<()>, oneshot::Receiver<()>);

struct WireCall {
    gate: Mutex<Option<CallGate>>,
    // The task holds this Arc through its reply attempt, including enqueue.
    _settled: oneshot::Sender<()>,
}

#[async_trait]
impl Inbound for WireCall {
    async fn on_request(&self, method: &str, params: Json) -> Result<Json> {
        let gate = self.gate.locked().take();
        if let Some((entered, release)) = gate {
            entered.send(()).unwrap();
            release.await.unwrap();
        }
        if method == "host_tool_call" {
            Ok(json!({"type":"host_tool_result","id":params["id"],"result":params["label"]}))
        } else {
            Ok(params)
        }
    }

    async fn on_notification(&self, _: &str, _: Json) {}
    async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
}

async fn dispatch_wire_call<F: Framing>(core: &Arc<Core<F>>, line: &[u8], gate: Option<CallGate>) -> oneshot::Receiver<()> {
    let (_settled, done) = oneshot::channel();
    let inbound: Arc<dyn Inbound> = Arc::new(WireCall { gate: Mutex::new(gate), _settled });
    core.dispatch(line, &inbound).await;
    done
}

async fn hold_wire_call<F: Framing>(core: &Arc<Core<F>>, line: &[u8]) -> (oneshot::Sender<()>, oneshot::Receiver<()>) {
    let (entered, ready) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let done = dispatch_wire_call(core, line, Some((entered, held))).await;
    ready.await.expect("the wire request must reach its handler");
    (release, done)
}

#[tokio::test]
async fn numeric_and_string_host_call_ids_can_reply_independently() {
    let (out, mut peer) = mpsc::unbounded_channel();
    let framing = super::super::JsonRpc2 { header: true };
    let core = Arc::new(Core { framing, out: Mutex::new(Some(out)), state: Mutex::default() });

    tokio::time::timeout(Duration::from_secs(3), async {
        let (release, numeric_done) = hold_wire_call(&core, br#"{"jsonrpc":"2.0","id":1,"method":"echo","params":{"call":"numeric"}}"#).await;
        let string_done = dispatch_wire_call(&core, br#"{"jsonrpc":"2.0","id":"1","method":"echo","params":{"call":"string"}}"#, None).await;
        let _ = string_done.await;
        let string: Json = serde_json::from_slice(&peer.try_recv().expect("the string ID must reply while the numeric call is held")).unwrap();
        assert_eq!(string, json!({"jsonrpc":"2.0","id":"1","result":{"call":"string"}}));

        release.send(()).unwrap();
        let _ = numeric_done.await;
        let numeric: Json = serde_json::from_slice(&peer.try_recv().expect("the released numeric call must also reply")).unwrap();
        assert_eq!(numeric, json!({"jsonrpc":"2.0","id":1,"result":{"call":"numeric"}}));
        assert!(matches!(peer.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    }).await.expect("both wire calls should settle");
}

#[cfg(feature = "omp")]
#[tokio::test]
async fn host_call_cancellation_matches_the_wire_id_type() {
    let (out, mut peer) = mpsc::unbounded_channel();
    let framing = crate::omp::rpc::OmpFrames::default();
    let core = Arc::new(Core { framing, out: Mutex::new(Some(out)), state: Mutex::default() });
    let inbound: Arc<dyn Inbound> = Arc::new(TestInbound);
    let cancel_string = br#"{"type":"host_tool_cancel","targetId":"1"}"#;

    tokio::time::timeout(Duration::from_secs(3), async {
        let (release_numeric, numeric_done) = hold_wire_call(&core, br#"{"type":"host_tool_call","id":1,"label":"numeric"}"#).await;
        core.dispatch(cancel_string, &inbound).await;
        let (release_string, string_done) = hold_wire_call(&core, br#"{"type":"host_tool_call","id":"1","label":"string"}"#).await;
        core.dispatch(cancel_string, &inbound).await;
        let _ = string_done.await;
        assert!(release_string.send(()).is_err(), "the matching string call must be cancelled");
        assert!(matches!(peer.try_recv(), Err(mpsc::error::TryRecvError::Empty)));

        release_numeric.send(()).expect("cancelling the string ID must leave the numeric call running");
        let _ = numeric_done.await;
        let numeric: Json = serde_json::from_slice(&peer.try_recv().expect("the numeric ID must still reply")).unwrap();
        assert_eq!(numeric, json!({"type":"host_tool_result","id":1,"result":"numeric"}));
        assert!(matches!(peer.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    }).await.expect("the cancelled and surviving wire calls should settle");
}

#[tokio::test]
async fn transport_exit_releases_a_pending_stdin_write() {
    use tokio::io::AsyncReadExt;

    // A single two-byte write pauses midway on the in-process stream.
    let (mut input, mut peer) = tokio::io::duplex(1);
    let writer = async move { let _ = input.write_all(b"ok").await; };
    wait_with_writer(writer, async {
        let mut first = [0u8];
        peer.read_exact(&mut first).await.unwrap();
        assert_eq!(first, *b"o");
    }).await;

    let mut next = [0u8];
    assert_eq!(peer.read(&mut next).await.unwrap(), 0, "transport exit must close stdin before the pending byte is written");
}

struct PausedReply {
    started: mpsc::UnboundedSender<()>,
    resume: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Framing for PausedReply {
    fn request(&self, _: &Json, _: &str, _: Json) -> Json { unreachable!() }
    fn notification(&self, _: &str, _: Json) -> Json { unreachable!() }

    fn response(&self, id: Json, method: &str, result: Result<Json>) -> Json {
        if result.as_ref().is_ok_and(|value| value == "original") {
            self.started.send(()).unwrap();
            self.resume.locked().recv_timeout(Duration::from_secs(3)).expect("release reply construction");
        }
        TestFraming.response(id, method, result)
    }

    fn classify(&self, mut msg: Json) -> Option<Incoming> {
        if let Some(method) = msg["method"].as_str().map(str::to_owned) {
            return Some(Incoming::Request { id: msg["id"].take(), method, params: msg["params"].take() });
        }
        Some(Incoming::Cancel { id: msg["cancel"].take() })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicate_host_call_cannot_reply_during_reply_construction() {
    check_paused_reply(None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_host_call_cannot_reply_after_id_reuse() {
    check_paused_reply(Some(br#"{"cancel":"same"}"#)).await;
}

async fn check_paused_reply(cancel: Option<&[u8]>) {
    struct EchoCall {
        // The task's Arc outlives its reply attempt, so dropping the sender
        // signals completion without inspecting the ownership table.
        _done: oneshot::Sender<()>,
    }

    #[async_trait]
    impl Inbound for EchoCall {
        async fn on_request(&self, _: &str, params: Json) -> Result<Json> { Ok(params) }
        async fn on_notification(&self, _: &str, _: Json) {}
        async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
    }

    async fn deliver(core: &Arc<Core<PausedReply>>, line: &[u8]) -> oneshot::Receiver<()> {
        let (_done, done) = oneshot::channel();
        let inbound: Arc<dyn Inbound> = Arc::new(EchoCall { _done });
        core.dispatch(line, &inbound).await;
        done
    }

    tokio::time::timeout(Duration::from_secs(3), async {
        let (started, mut constructing) = mpsc::unbounded_channel();
        let (resume, release) = std::sync::mpsc::channel();
        let framing = PausedReply { started, resume: Mutex::new(release) };
        let (out, mut peer) = mpsc::unbounded_channel();
        let core = Arc::new(Core { framing, out: Mutex::new(Some(out)), state: Mutex::default() });

        let original = deliver(&core, br#"{"id":"same","method":"echo","params":"original"}"#).await;
        constructing.recv().await.expect("original reached reply construction");
        if let Some(cancel) = cancel {
            let _ = deliver(&core, cancel).await.await;
        }
        let _ = deliver(&core, br#"{"id":"same","method":"echo","params":"contender"}"#).await.await;
        let _ = deliver(&core, br#"{"id":"unique","method":"echo","params":"control"}"#).await.await;
        resume.send(()).unwrap();
        let _ = original.await;

        let replies: Vec<Json> = std::iter::from_fn(|| peer.try_recv().ok())
            .map(|line| serde_json::from_slice(&line).unwrap()).collect();
        let unique = json!({"id":"unique","result":"control"});
        let expected = if cancel.is_some() {
            [json!({"id":"same","result":"contender"}), unique]
        } else {
            [unique, json!({"id":"same","result":"original"})]
        };
        assert_eq!(replies, expected);
    }).await.expect("host calls should settle after the reply barrier opens");
}

#[tokio::test]
async fn requests_during_stderr_drain_receive_final_exit_diagnostics() {
    use tokio::io::AsyncReadExt;

    #[cfg(unix)]
    let status = ExitStatus::from_raw(7 << 8);
    #[cfg(windows)]
    let status = ExitStatus::from_raw(7);
    let assert_diagnostic = |err| match err {
        RpcError::Exited { status: received, stderr, .. } => {
            assert_eq!(received, Some(status));
            assert_eq!(stderr, "final stderr");
        }
        other => panic!("expected exit diagnostics, got {other:?}"),
    };

    tokio::time::timeout(Duration::from_secs(3), async {
        let (out, mut lines) = mpsc::unbounded_channel::<Vec<u8>>();
        let core = Arc::new(Core { framing: TestFraming, out: Mutex::new(Some(out)), state: Mutex::default() });
        let (mut stdin, mut peer) = tokio::io::duplex(1);
        let (exiting, exited) = oneshot::channel();
        let (draining, drain_started) = oneshot::channel();
        let (release, drain_done) = oneshot::channel();
        let transport = tokio::spawn({
            let core = core.clone();
            async move {
                let writer = async move {
                    let line = lines.recv().await.unwrap();
                    let _ = stdin.write_all(&line).await;
                };
                let stderr = async {
                    draining.send(()).unwrap();
                    drain_done.await.unwrap();
                    "final stderr".to_owned()
                };
                finish_transport(&core, writer, async { (Some(exited.await.unwrap()), None, std::future::ready(ExitCause::Other)) }, stderr).await
            }
        });
        core.send(&json!(0)).unwrap();
        // A full one-byte pipe proves the write has begun without making room
        // for the second byte before status is ready.
        let mut first = [0u8];
        peer.read_exact(&mut first).await.unwrap();
        assert_eq!(first, *b"0");
        exiting.send(status).unwrap();
        drain_started.await.unwrap();
        assert_eq!(peer.read(&mut first).await.unwrap(), 0, "stdin must already be closed during stderr drain");

        let mut overlap = std::pin::pin!(core.begin_request_as(json!(1), "test", Json::Null)
            .expect("a request during stderr drain should wait for the diagnostic"));
        assert!(overlap.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        release.send(()).unwrap();
        assert_diagnostic(overlap.await.unwrap_err());
        transport.await.unwrap();
        assert_diagnostic(core.begin_request_as(json!(2), "test", Json::Null).err().expect("request after exit"));
    }).await.expect("transport should close stdin and finish diagnostics");
}

#[cfg(unix)]
#[tokio::test]
async fn losing_stdout_rejects_pending_commands_even_when_the_process_keeps_running() {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "read -r frame; exec 1>&-; read -r another"]);
    let rpc = StdioRpc::spawn(cmd, TestFraming, Arc::new(TestInbound)).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(3), rpc.request_as(json!(1), "test", Json::Null))
        .await.expect("a pending command must not hang after stdout closes").unwrap_err();
    assert!(matches!(&error, RpcError::Exited { stream_failure: Some(cause), cause: ExitCause::StreamCleanup, .. } if cause == "the harness output stream closed"));
    let reason = rpc.disconnect_reason().unwrap();
    assert!(reason.contains("OMGUI stopped") && !reason.contains("oomd"), "{reason}");
}

#[cfg(unix)]
#[tokio::test]
async fn sigkill_without_a_managed_group_stays_unknown_even_with_suggestive_stderr() {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "read -r frame; echo 'systemd-oomd: private detail' >&2; kill -KILL $$"]);
    let rpc = StdioRpc::spawn(cmd, TestFraming, Arc::new(TestInbound)).unwrap();
    let error = tokio::time::timeout(Duration::from_secs(3), rpc.request_as(json!(1), "test", Json::Null))
        .await.expect("a pending command must receive the SIGKILL diagnostic").unwrap_err();
    assert!(matches!(error, RpcError::Exited { cause: ExitCause::UnknownKill, .. }));
    let reason = rpc.disconnect_reason().unwrap();
    assert!(reason.contains("SIGKILL") && reason.contains("unknown source") && !reason.contains("oomd"), "{reason}");
    let startup = startup_error("omp", "ready", error);
    assert!(startup.msg.contains("unknown source") && !startup.msg.contains("private detail"));
}
