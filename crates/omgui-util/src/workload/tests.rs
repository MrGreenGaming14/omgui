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

fn command(manager: &Manager, owner: Owner, program: &str) -> (u64, Command) {
    let enrollment = manager.enroll(owner).unwrap();
    let id = manager.groups.locked().last_id;
    let mut command = Command::new(program);
    enrollment.attach(&mut command).unwrap();
    (id, command)
}

#[test]
#[ignore = "requires a delegated systemd user session, setsid, and python3"]
fn delegated_budget_and_controls() {
    const MIB: u64 = 1024 * 1024;
    let manager = Manager::start(Limits { tasks: 12, memory_high: 48 * MIB, memory_max: 100 * MIB, cpu_percent: 100 }).unwrap();
    let own_cgroup = fs::read_to_string("/proc/self/cgroup").unwrap();
    assert!(!own_cgroup.contains(SCOPE_PREFIX), "the control process must not share the workload budget");
    assert_eq!(fs::read_to_string(manager.root.join("cpu.max")).unwrap().trim(), "100000 100000");

    let (_, mut reusable) = command(&manager, Owner::Job("reusable command".into()), "/bin/true");
    for _ in 0..2 { assert!(reusable.status().unwrap().success()); }
    drop(reusable);

    let (terminal, mut shell) = command(&manager, Owner::Terminal { id: 3, label: "test shell".into() }, "/bin/sh");
    assert!(shell.args(["-c", "setsid /bin/sleep 20 </dev/null >/dev/null 2>&1 &"]).status().unwrap().success());
    drop(shell);
    eventually(|| manager.snapshot().unwrap().groups.iter().any(|g| g.id == terminal && g.usage.tasks == 1));
    manager.control(terminal, Control::Pause).unwrap();
    eventually(|| manager.snapshot().unwrap().groups.iter().any(|g| g.id == terminal && g.paused));
    manager.control(terminal, Control::Resume).unwrap();
    eventually(|| manager.snapshot().unwrap().groups.iter().any(|g| g.id == terminal && !g.paused));

    let (bursty, mut shell) = command(&manager, Owner::Job("bounded burst".into()), "/bin/bash");
    let mut burst = shell.args(["-c", "for ((i=0;i<20;i++)); do /bin/sleep 20 & done; wait"])
        .stderr(Stdio::null()).spawn().unwrap();
    drop(shell);
    eventually(|| {
        let sample = manager.snapshot().unwrap();
        assert!(sample.total.tasks <= 12);
        sample.total.task_limit_hits > 0
    });
    assert!(matches!(manager.control(bursty, Control::Pause).unwrap_err().kind(), io::ErrorKind::Unsupported));
    manager.control(bursty, Control::Kill).unwrap();
    assert!(!burst.wait().unwrap().success());
    assert!(manager.snapshot().unwrap().groups.iter().any(|g| g.id == terminal), "stopping a job must not touch an unrelated group");

    let alloc = |bytes: u64| {
        let (id, mut cmd) = command(&manager, Owner::Job("memory probe".into()), "python3");
        let child = cmd.args(["-c", "import sys,time; buf=bytearray(int(sys.argv[1])); buf[::4096]=bytes(len(buf[::4096])); time.sleep(20)", &bytes.to_string()]).spawn().unwrap();
        (id, child)
    };
    let (one, mut first) = alloc(32 * MIB);
    let (two, mut second) = alloc(32 * MIB);
    eventually(|| {
        let sample = manager.snapshot().unwrap();
        assert!(sample.total.memory <= 100 * MIB);
        sample.total.memory_throttles > 0 && [one, two].into_iter().all(|id| {
            sample.groups.iter().any(|g| g.id == id && (8 * MIB..48 * MIB).contains(&g.usage.resident))
        })
    });
    fs::write(manager.root.join("memory.high"), "max").unwrap();
    let (_, mut third) = alloc(120 * MIB);
    eventually(|| {
        let total = manager.snapshot().unwrap().total;
        total.oom_kills > 0 && total.memory <= 100 * MIB
    });

    manager.shutdown();
    assert!(manager.enroll(Owner::Job("late launch".into())).is_err());
    for child in [&mut first, &mut second, &mut third] { eventually(|| child.try_wait().unwrap().is_some()); }
    eventually(|| number(&manager.root, "pids.current").is_ok_and(|n| n == 0) || !manager.root.exists());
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
