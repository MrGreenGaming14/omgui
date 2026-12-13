use super::*;
use crate::workload::{track, track_tokio};
use std::{process::{Command, Stdio}, time::Duration};

fn until(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(10), "workload condition timed out: {:?}", snapshot());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn nested_windows_workloads() {
    if std::env::var_os("OMGUI_TEST_COMMIT_LIMIT").is_some() {
        let allocation = unsafe { VirtualAlloc(None, 128 << 20, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        assert!(allocation.is_null(), "a 64 MiB job must reject a 128 MiB commitment");
        return;
    }
    // The manager has process-wide state. Isolate limits and shutdown from parallel tests.
    if std::env::var_os("OMGUI_TEST_JOB_CHILD").is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "workload::platform::tests::nested_windows_workloads", "--nocapture"])
            .env("OMGUI_TEST_JOB_CHILD", "1").env("OMGUI_PRESSURE_MODE", "shadow")
            .env("OMGUI_INSTANCE_PIDS_MAX", "12").env("OMGUI_WORKLOAD_PIDS_MAX", "4")
            .status().unwrap();
        assert!(status.success());
        return;
    }
    let Protection::Active(limits) = init() else { panic!("{:?}", snapshot()) };
    assert_eq!(limits.tasks, 12);
    assert!(limits.memory_max > 0);
    let m = manager().unwrap();
    let mut caps = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    unsafe {
        QueryInformationJobObject(Some(handle(&m.root.0)), JobObjectExtendedLimitInformation,
            std::ptr::from_mut(&mut caps).cast(), size_of_val(&caps) as u32, None).unwrap();
    }
    assert_eq!(caps.JobMemoryLimit as u64, limits.memory_max);
    assert!(caps.BasicLimitInformation.LimitFlags.contains(JOB_OBJECT_LIMIT_JOB_MEMORY));
    if limits.cpu_percent > 0 {
        let mut cpu = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(Some(handle(&m.root.0)), JobObjectCpuRateControlInformation,
                std::ptr::from_mut(&mut cpu).cast(), size_of_val(&cpu) as u32, None).unwrap();
            assert!(cpu.ControlFlags.contains(JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP));
            assert!((1..=10000).contains(&cpu.Anonymous.CpuRate));
        }
    }
    let bounded = reserve(Owner::Job("bounded allocation".into()), false).unwrap().unwrap();
    caps.JobMemoryLimit = 64 << 20;
    bounded.0.set(JobObjectExtendedLimitInformation, &caps).unwrap();
    use std::os::windows::process::CommandExt;
    let mut probe = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "workload::platform::tests::nested_windows_workloads"])
        .env("OMGUI_TEST_COMMIT_LIMIT", "1").creation_flags(SUSPENDED).spawn().unwrap();
    bounded.assign(probe.as_raw_handle(), true).unwrap();
    assert!(probe.wait().unwrap().success());
    drop(bounded);
    let pressure = pressure_status();
    assert!(pressure.available && !pressure.enforce);
    assert!(pressure.signals.host.memory_headroom_pct.is_some());
    assert!(pressure.signals.host.memory_some_avg10_pct.is_none());
    let mut echo = Command::new("cmd.exe");
    echo.args(["/d", "/c", "echo tracked"]);
    let out = track(&mut echo, Owner::Job("probe".into())).unwrap().output().unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), "tracked");

    let mut cmd = tokio::process::Command::new("cmd.exe");
    cmd.args(["/d", "/c", "ping.exe -n 60 127.0.0.1 & echo done"]).stdout(Stdio::piped()).kill_on_drop(true);
    let owner = Owner::Session("fixture".into());
    let mut tree = track_tokio(cmd, owner.clone()).unwrap().wrapped();
    crate::exec::job_tree(&mut tree);
    let mut child = tree.spawn().unwrap();
    use tokio::io::AsyncReadExt;
    let mut byte = [0];
    tokio::time::timeout(Duration::from_secs(5), child.stdout().as_mut().unwrap().read_exact(&mut byte)).await.unwrap().unwrap();
    until(|| snapshot().groups.iter().any(|g| g.owner == owner && g.usage.tasks >= 2 && g.usage.memory > 0 && g.usage.resident > 0));
    let id = snapshot().largest_workload().unwrap().id;
    assert!(task_budget().unwrap().current >= 2);
    assert!(recent_memory().iter().any(|s| s.group_id == id.to_string() && s.peak_bytes > 0));
    for action in [Control::Pause, Control::Resume] { assert_eq!(control(id, action).unwrap_err().kind(), io::ErrorKind::Unsupported); }

    let mut terminal = tokio::process::Command::new("cmd.exe");
    terminal.args(["/d", "/q"]).stdin(Stdio::piped()).stdout(Stdio::null()).kill_on_drop(true);
    let mut shell = track_tokio(terminal, Owner::Terminal { id: 5, label: "shell".into() }).unwrap().spawn().unwrap();
    assert_eq!(snapshot().groups.len(), 2);
    control(id, Control::Kill).unwrap();
    tokio::time::timeout(Duration::from_secs(5), child.wait()).await.unwrap().unwrap();
    until(|| !snapshot().groups.iter().any(|g| g.id == id));
    assert!(shell.try_wait().unwrap().is_none());
    assert!(matches!(snapshot().groups.as_slice(), [Group { owner: Owner::Terminal { .. }, .. }]));
    assert!(recent_memory().iter().any(|s| s.group_id == id.to_string() && s.exited));

    // Exceed the leaf process cap with a suspended child; it must not run.
    let job = reserve(Owner::Job("limited".into()), false).unwrap().unwrap();
    let spawn = || {
        Command::new("cmd.exe").creation_flags(SUSPENDED).spawn().unwrap()
    };
    let mut children = Vec::new();
    for _ in 0..m.per_job {
        let child = spawn();
        job.assign(child.as_raw_handle(), false).unwrap();
        children.push(child);
    }
    let mut excess = spawn();
    let denied = job.assign(excess.as_raw_handle(), false);
    let _ = excess.kill();
    excess.wait().unwrap();
    assert!(denied.is_err());
    // Hard-limit packets are best effort. Verify the real port routing independently.
    let key = m.groups.locked().next as usize;
    unsafe {
        PostQueuedCompletionStatus(handle(&m.port), JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT, key, None).unwrap();
        PostQueuedCompletionStatus(handle(&m.port), JOB_OBJECT_MSG_JOB_MEMORY_LIMIT, key, None).unwrap();
    }
    until(|| snapshot().groups.iter().any(|g| g.usage.task_limit_hits > 0 && g.usage.memory_limit_hits > 0));
    shutdown();
    for mut child in children { child.wait().unwrap(); }
    shell.wait().await.unwrap();
}
