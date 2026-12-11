use super::*;
use std::time::Instant;

#[track_caller]
fn eventually(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if check() { return; }
        assert!(Instant::now() < deadline, "workload state did not settle");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn confirmed_terminal_does_not_count_as_a_pending_task() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("pids.current"), "0").unwrap();
    let manager = Manager {
        root: temp.path().into(),
        limits: Limits { tasks: 2, ..Limits::default() },
        workload_pids: 1,
        keeper: Mutex::new(None),
        stopped: Arc::default(),
        groups: Mutex::default(),
    };
    let terminal = manager.enroll(Owner::Terminal { id: 1, label: "shell".into() }).unwrap();
    fs::write(temp.path().join("pids.current"), "1").unwrap();
    let pending = manager.enroll(Owner::Job("pending".into()));
    assert!(matches!(pending, Err(error) if error.kind() == io::ErrorKind::WouldBlock));
    let id = manager.groups.locked().last_id;
    for action in [Control::Pause, Control::Resume] {
        assert_eq!(manager.control(id, action).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    }
    terminal.entered();
    let job = manager.enroll(Owner::Job("running".into())).unwrap();
    assert_eq!(Arc::strong_count(&terminal.0), 2);
    drop(job);
}

#[test]
fn closing_terminal_is_thawed_and_cannot_be_paused_again() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("pids.current"), "0").unwrap();
    let manager = Manager {
        root: temp.path().into(),
        limits: Limits { tasks: 2, ..Limits::default() },
        workload_pids: 1,
        keeper: Mutex::new(None),
        stopped: Arc::default(),
        groups: Mutex::default(),
    };
    let terminal = manager.enroll(Owner::Terminal { id: 1, label: "shell".into() }).unwrap();
    terminal.entered();
    let id = manager.groups.locked().last_id;
    manager.control(id, Control::Pause).unwrap();
    assert_eq!(number(&terminal.0.path, "cgroup.freeze").unwrap(), 1);
    terminal.terminal_closed().unwrap();
    assert_eq!(number(&terminal.0.path, "cgroup.freeze").unwrap(), 0);
    assert_eq!(manager.control(id, Control::Pause).unwrap_err().kind(), io::ErrorKind::Interrupted);
    assert_eq!(number(&terminal.0.path, "cgroup.freeze").unwrap(), 0);
}

#[test]
fn terminal_bootstrap_rejects_an_unrelated_file() {
    let temp = tempfile::tempdir().unwrap();
    let candidate = temp.path().join("cgroup.procs");
    fs::write(&candidate, "original content").unwrap();
    assert_eq!(join_terminal(&candidate).unwrap_err().kind(), io::ErrorKind::InvalidInput);
    assert_eq!(fs::read_to_string(candidate).unwrap(), "original content");
}

#[test]
fn enrollment_can_reuse_a_command_without_advancing_the_file_offset() {
    let temp = tempfile::tempdir().unwrap();
    let procs = temp.path().join("cgroup.procs");
    fs::write(&procs, "original").unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let enrollment = Enrollment(Arc::new(Leaf {
        owner: Owner::Job("reusable command".into()),
        path: temp.path().into(),
        procs: procs.clone(),
        stopped: Arc::clone(&stopped),
        entered: AtomicBool::new(false),
        closing: Mutex::new(false),
    }));
    let mut command = Command::new("/bin/true");
    enrollment.attach(&mut command).unwrap();
    for _ in 0..2 { assert!(command.status().unwrap().success()); }
    assert_eq!(fs::read_to_string(procs).unwrap(), "0riginal");
    stopped.store(true, Ordering::Relaxed);
    assert!(command.spawn().is_err());
}

#[test]
fn keeper_timeout_kills_and_reaps_an_incomplete_handshake() {
    let child = Command::new("/bin/sh").args(["-c", "printf incomplete; exec sleep 20"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let process = PathBuf::from(format!("/proc/{}", child.id()));
    let started = Instant::now();
    let error = start_keeper(child, "omgui-work-test.scope".into(), Duration::from_millis(50)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!process.exists());
}

#[test]
fn keeper_rejects_and_reaps_an_invalid_handshake() {
    let child = Command::new("/bin/sh").args(["-c", "printf '/invalid\\n'; exec sleep 20"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let process = PathBuf::from(format!("/proc/{}", child.id()));
    assert!(start_keeper(child, "omgui-work-test.scope".into(), Duration::from_secs(2)).is_err());
    assert!(!process.exists());
}

#[test]
fn keeper_reaps_after_its_input_closes() {
    let scope = "omgui-work-123-0123456789abcdef.scope";
    let expected = Path::new(CGROUP).join(scope).join("work");
    let child = Command::new("/bin/sh")
        .args(["-c", "printf '%s\\n' \"$1\"; read -r shutdown || :", "keeper"])
        .arg(&expected).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let process = PathBuf::from(format!("/proc/{}", child.id()));
    let (root, stdin) = start_keeper(child, scope.into(), Duration::from_secs(2)).unwrap();
    assert_eq!(root, expected);
    drop(stdin);
    eventually(|| !process.exists());
}
