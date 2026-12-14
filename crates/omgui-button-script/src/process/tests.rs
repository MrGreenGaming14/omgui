#[test]
fn output_tail_keeps_the_final_meaningful_line() {
    let mut tail = Tail::default();
    tail.push(b"previous\r\n  final");
    tail.push(b" line  \r\n \t\n");
    assert_eq!(tail.finish().as_deref(), Some("final line"));

    let mut tail = Tail::default();
    tail.push(&[b'x'; LINE_LIMIT / 2]);
    tail.push(&[b'x'; LINE_LIMIT / 2]);
    tail.push(b"end");
    let line = tail.finish().unwrap();
    assert!(line.starts_with('…') && line.ends_with("end"));
    assert_eq!(line.strip_prefix('…').unwrap().len(), LINE_LIMIT);
}

const DESCENDANT_ADDR: &str = "OMGUI_BUTTON_TEST_DESCENDANT_ADDR";
const READY_LIMIT: Duration = Duration::from_secs(5);
const STOP_GRACE: Duration = Duration::from_secs(1);

#[test]
#[ignore = "launched by the process stop tests"]
fn stop_test_descendant() {
    use std::io::Read;
    use std::net::TcpStream;

    let addr = std::env::var(DESCENDANT_ADDR).unwrap().parse().unwrap();
    let mut connection = TcpStream::connect_timeout(&addr, READY_LIMIT).expect("connect to stop test");
    // Connecting announces readiness. Hold the socket open until killed or until
    // the test drops its end, with a longer failsafe if the test wedges.
    connection.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let _ = connection.read(&mut [0]);
}

struct Descendant {
    dir: tempfile::TempDir,
    listener: tokio::net::TcpListener,
    script: String,
}

impl Descendant {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("bind descendant listener");
        let addr = listener.local_addr().unwrap();
        let exe = std::env::current_exe().expect("test executable");
        let exe = exe.to_str().expect("UTF-8 test executable path");
        let args = "--ignored --exact process::stop_test_descendant";
        #[cfg(windows)]
        let script = format!(r#"set "{DESCENDANT_ADDR}={addr}" && "{exe}" {args}"#);
        #[cfg(not(windows))]
        let script = format!("{DESCENDANT_ADDR}={addr} {} {args} & wait", omgui_util::exec::shell_quote(exe));
        Self { dir, listener, script }
    }

    async fn assert_stopped(
        &self,
        run: impl Future<Output = Result<Option<String>, String>>,
        when_ready: impl FnOnce(),
        result_limit: Duration,
        expected: &str,
    ) {
        use std::io::ErrorKind;
        use tokio::time::timeout;

        tokio::pin!(run);
        let mut connection = timeout(READY_LIMIT, async {
            tokio::select! {
                biased;
                accepted = self.listener.accept() => accepted.expect("accept descendant connection").0,
                result = &mut run => panic!("script exited before its descendant connected: {result:?}"),
            }
        }).await.expect("descendant did not connect before the readiness deadline");

        when_ready();
        let error = timeout(result_limit, run).await.expect("script did not stop promptly").expect_err("script did not report being stopped");
        assert!(error.contains(expected), "expected {expected:?}, got {error}");
        assert!(error.contains(&self.script), "error omitted the script: {error}");

        let closed = timeout(STOP_GRACE, connection.read(&mut [0])).await
            .unwrap_or_else(|_| panic!("descendant survived after {error}"));
        match closed {
            Ok(0) => {}
            Err(error) if matches!(error.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) => {}
            other => panic!("expected the descendant connection to close after {error}, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn timeout_stops_long_running_process_and_reports_it() {
    let descendant = Descendant::new().await;
    let limit = Duration::from_secs(2);
    let run = run_with_timeout(descendant.dir.path().to_path_buf(), descendant.script.clone(), limit, std::future::pending());
    descendant.assert_stopped(run, || {}, limit + STOP_GRACE, "timeout after 2 seconds").await;
}

#[tokio::test]
async fn cancellation_stops_the_process_without_waiting_for_the_timeout() {
    let descendant = Descendant::new().await;
    let (stop, cancelled) = watch::channel(false);
    let run = run_cancellable(descendant.dir.path().to_path_buf(), descendant.script.clone(), cancelled);
    descendant.assert_stopped(run, || { stop.send_replace(true); }, STOP_GRACE, "was stopped").await;
}
