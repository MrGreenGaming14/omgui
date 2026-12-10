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

    core.exited(&Exit { status: None, stderr: String::new() });
    tokio::task::yield_now().await;
    let duplicates: Vec<_> = std::iter::from_fn(|| active.try_recv().ok()).map(|(name, _)| name).collect();
    let original_stopped = matches!(original.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    assert_eq!((duplicates, original_stopped), (vec![], true), "shutdown must stop the original without starting the duplicate");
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
