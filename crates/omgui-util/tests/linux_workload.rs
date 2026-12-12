//! Opt-in kernel checks. Run each test in a separate invocation on a Linux systemd user session.
#![cfg(target_os = "linux")]
use omgui_util::workload::{self, Owner, PressureState, Protection};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Managed;
impl Managed {
    fn start() -> Self {
        assert!(
            matches!(workload::init(), Protection::Active(_)),
            "systemd user delegation required"
        );
        Self
    }
}
impl Drop for Managed {
    fn drop(&mut self) {
        workload::shutdown();
    }
}

fn worker(script: &str) -> Child {
    let mut cmd = Command::new("python3");
    cmd.args(["-u", "-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    workload::track(&mut cmd, Owner::Job("pressure test".into())).unwrap();
    cmd.spawn().unwrap()
}
fn ready(child: &mut Child) -> String {
    let mut line = String::new();
    assert!(
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap()
            > 0
    );
    line.trim().to_owned()
}
fn release(child: &mut Child) {
    child.stdin.take().unwrap().write_all(b"go\n").unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
#[ignore = "live cgroup: set OMGUI_WORKLOAD_PIDS_MAX=32 and run separately"]
fn pid_storm_is_contained_while_sibling_can_start() {
    let _scope = Managed::start();
    let mut burst = worker(
        "import threading\ngate=threading.Event()\ntry:\n for _ in range(64): threading.Thread(target=gate.wait,daemon=True).start()\nexcept RuntimeError: pass\nprint(threading.active_count());input()",
    );
    assert_eq!(ready(&mut burst), "32");
    let mut sibling =
        worker("import subprocess; subprocess.run(['/bin/true'], check=True); print('ok')");
    assert_eq!(ready(&mut sibling), "ok");
    assert!(sibling.wait().unwrap().success());
    let snap = workload::snapshot();
    let hit = snap
        .groups
        .iter()
        .find(|g| g.usage.task_limit_hits > 0)
        .unwrap();
    println!(
        "leaf tasks={} limit hits={} sibling tool exited 0; pressure={:?}",
        hit.usage.tasks,
        hit.usage.task_limit_hits,
        workload::pressure_status().state
    );
    assert_eq!(hit.usage.tasks, 32);
    assert_ne!(workload::pressure_status().state, PressureState::Hold);
    release(&mut burst);
}

#[test]
#[ignore = "live cgroup: 790 sleeping threads, run separately"]
fn healthy_high_task_workloads_admitted() {
    let _scope = Managed::start();
    let mut workers = Vec::new();
    for _ in 0..10 {
        let mut child = worker(
            "import threading\ne=threading.Event()\nfor _ in range(78): threading.Thread(target=e.wait,daemon=True).start()\nprint(threading.active_count());input()",
        );
        assert_eq!(ready(&mut child), "79");
        workers.push(child);
    }
    let mut holds = 0;
    for _ in 0..12 {
        holds += usize::from(workload::pressure_status().state == PressureState::Hold);
        thread::sleep(Duration::from_secs(1));
    }
    let snap = workload::snapshot();
    println!(
        "{} live groups; tasks={}; holds={holds}/12",
        snap.groups.len(),
        snap.total.tasks
    );
    assert_eq!((snap.groups.len(), snap.total.tasks, holds), (10, 790, 0));
    for mut child in workers {
        release(&mut child);
    }
}

fn wait_for(state: PressureState, timeout: Duration) {
    let start = Instant::now();
    loop {
        let reading = workload::pressure_status();
        if reading.state == state {
            println!(
                "after {:.1}s {}",
                start.elapsed().as_secs_f64(),
                serde_json::to_string(&reading).unwrap()
            );
            return;
        }
        assert!(
            start.elapsed() < timeout,
            "timed out waiting for {state:?}: {}",
            serde_json::to_string(&reading).unwrap()
        );
        thread::sleep(Duration::from_millis(200));
    }
}

fn cap_private_scope() -> PathBuf {
    let mut probe = worker("print(open('/proc/self/cgroup').read().strip())");
    let line = ready(&mut probe);
    assert!(probe.wait().unwrap().success());
    let leaf = PathBuf::from("/sys/fs/cgroup").join(line.strip_prefix("0::/").unwrap());
    let root = leaf.parent().unwrap();
    assert_eq!(root.file_name(), Some(Path::new("work").as_os_str()));
    // Never change the host or caller's limits: only the fresh, private workload manager's cgroup.
    assert!(
        root.parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(&format!("omgui-work-{}-", std::process::id()))
    );
    let cap = 128 * 1024 * 1024;
    fs::write(root.join("memory.swap.max"), "0").unwrap();
    fs::write(root.join("memory.max"), cap.to_string()).unwrap();
    root.to_owned()
}

#[test]
#[ignore = "live cgroup: lower only this fixture's headroom, run separately"]
fn hold_refuses_new_work_and_preserves_running_process_and_sample() {
    let _scope = Managed::start();
    let mut active = worker("print(open('/proc/self/cgroup').read().strip()); input()");
    let line = ready(&mut active);
    let leaf = PathBuf::from("/sys/fs/cgroup").join(line.strip_prefix("0::/").unwrap());
    let root = leaf.parent().unwrap();
    let id = leaf.file_name().unwrap().to_str().unwrap();
    assert_eq!(root.file_name().unwrap(), "work");
    assert!(root.parent().unwrap().file_name().unwrap().to_string_lossy()
        .starts_with(&format!("omgui-work-{}-", std::process::id())));
    fs::write(root.join("memory.high"), (128 * 1024 * 1024).to_string()).unwrap();
    wait_for(PressureState::Hold, Duration::from_secs(5));
    let refusal = workload::enroll(Owner::Session("new".into())).err().unwrap();
    assert_eq!(refusal.kind(), std::io::ErrorKind::WouldBlock);
    assert!(workload::analyzer_admission().is_err());
    assert_eq!(fs::read(workload::launch_marker().unwrap()).unwrap(), b"H");
    assert_eq!(workload::snapshot().total.oom_kills, 0);
    for exited in [false, true] {
        if exited { release(&mut active); }
        let start = Instant::now();
        loop {
            if let Some(sample) = workload::recent_memory().iter().find(|row| row.group_id == id && row.exited == exited) {
                assert!(sample.other_bytes > 0);
                println!("{sample:?}");
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(4));
            thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
#[ignore = "live cgroup: bounded 128 MiB OOM and recovery, run separately"]
fn bounded_memory_contention_and_recovery() {
    let _scope = Managed::start();
    let Protection::Active(limits) = workload::snapshot().protection else { unreachable!() };
    let root = cap_private_scope();
    let mut fill = worker(
        "from pathlib import Path\nr=Path('/sys/fs/cgroup'+open('/proc/self/cgroup').read().strip()[3:]).parent\nb=[]\nwhile int((r/'memory.current').read_text()) < 120*1024**2:b.append(bytearray(256*1024))\nprint('ready');input()\nb.append(bytearray(64*1024**2))",
    );
    assert_eq!(ready(&mut fill), "ready");
    wait_for(PressureState::Hold, Duration::from_secs(5));
    fill.stdin.take().unwrap().write_all(b"go\n").unwrap();
    assert!(!fill.wait().unwrap().success());
    assert!(workload::snapshot().total.oom_kills > 0);
    wait_for(PressureState::Hold, Duration::from_secs(6));
    // Recovery requires room for a new session, not just an empty 128 MiB fixture.
    fs::write(root.join("memory.max"), limits.memory_max.to_string()).unwrap();
    wait_for(PressureState::Watch, Duration::from_secs(65));
    wait_for(PressureState::Normal, Duration::from_secs(45));
}

#[test]
#[ignore = "live cgroup: bounded reclaim stress, run separately"]
fn full_stalls_and_low_headroom_hold_before_oom() {
    let _scope = Managed::start();
    let root = cap_private_scope();
    // Pin just under the hard cap, then churn a small file-backed working set.
    // Throttled faults create real reclaim stalls, not synthetic PSI input.
    fs::write(root.join("memory.high"), (120 * 1024 * 1024).to_string()).unwrap();
    let mut load = worker(r#"
import mmap, os, tempfile
from pathlib import Path
root = Path('/sys/fs/cgroup' + open('/proc/self/cgroup').read().strip()[3:]).parent
buffers = []
while int((root/'memory.current').read_text()) < 122*1024**2:
    buffers.append(bytearray(256*1024))
print('ready')
with tempfile.TemporaryFile() as f:
    f.truncate(16*1024**2)
    with mmap.mmap(f.fileno(), 0) as m:
        while True:
            for off in range(0, len(m), 4096): m[off] = 1
            m.flush()
            m.madvise(mmap.MADV_DONTNEED)
            os.posix_fadvise(f.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
"#);
    assert_eq!(ready(&mut load), "ready");
    wait_for(PressureState::Hold, Duration::from_secs(45));
    assert_eq!(workload::snapshot().total.oom_kills, 0);
    load.kill().unwrap();
    load.wait().unwrap();
}
