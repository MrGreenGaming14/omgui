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

fn marker_script() -> String {
    if cfg!(windows) {
        "cmd /d /c \"ping -n 3 127.0.0.1 >nul & echo x> marker\"".to_owned()
    } else {
        "(sleep 1; touch marker) & wait".to_owned()
    }
}

#[tokio::test]
async fn timeout_stops_long_running_process_and_reports_it() {
    use std::time::Instant;

    let dir = tempfile::tempdir().expect("tempdir");
    let script = marker_script();
    let started = Instant::now();
    let result = run_with_timeout(dir.path().to_path_buf(), script.clone(), Duration::from_millis(150), std::future::pending())
        .await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "process was not stopped: {elapsed:?}");
    let error = result.expect_err("expected a timeout error");
    assert!(error.contains("timeout after 150 milliseconds"), "{error}");
    assert!(error.contains(&script), "{error}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!dir.path().join("marker").exists(), "grandchild survived the timeout");
}

#[tokio::test]
async fn cancellation_stops_the_process_without_waiting_for_the_timeout() {
    use std::time::Instant;

    let dir = tempfile::tempdir().expect("tempdir");
    let script = marker_script();
    let (stop, cancelled) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        stop.send_replace(true);
    });
    let started = Instant::now();
    let result = run_cancellable(dir.path().to_path_buf(), script.clone(), cancelled).await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "process was not stopped: {elapsed:?}");
    let error = result.expect_err("expected a stop error");
    assert!(error.contains("was stopped"), "{error}");
    assert!(error.contains(&script), "{error}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!dir.path().join("marker").exists(), "grandchild survived cancellation");
}
