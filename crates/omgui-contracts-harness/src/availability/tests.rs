use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

fn count(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

async fn wait_for(path: &Path) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !path.exists() { tokio::time::sleep(Duration::from_millis(5)).await; }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {}", path.display()));
}

fn root(dir: &Path) -> String { dir.display().to_string().replace('\\', "/") }

#[tokio::test]
async fn probe_reports_missing_ready_and_failing_executables() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, bad) = (dir.path().join("ok"), dir.path().join("bad"));
    omgui_util::exec::write_executable(&ok, "#!/bin/sh\necho \"fake 4.5.6\"\n").unwrap();
    omgui_util::exec::write_executable(&bad, "#!/bin/sh\necho 'bad flag' >&2\nexit 3\n").unwrap();
    assert_eq!(Availability::probe(Path::new("omgui-no-such-harness"), &[]).await.status, AvailabilityStatus::NotInstalled);
    let ready = Availability::probe(&ok, &["--version"]).await;
    let resolved = omgui_util::exec::resolve(&ok);
    assert_eq!((ready.version.as_deref(), ready.executable.as_deref()), (Some("4.5.6"), Some(resolved.as_path())));
    let failed = Availability::probe(&bad, &["--version"]).await;
    assert_eq!(failed.status, AvailabilityStatus::Failed);
    assert!(failed.detail.unwrap().contains("bad flag"));
}

#[cfg(windows)]
#[tokio::test]
async fn probe_finds_and_runs_a_cmd_shim_on_path() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fake-npm-cli.cmd"), "@echo off\r\necho fake-npm-cli 7.8.9\r\n").unwrap();
    let path = std::env::join_paths([dir.path()]).unwrap();
    let found = omgui_util::exec::which_in(Path::new("fake-npm-cli"), Some(&path), None).unwrap();
    assert_eq!(found, dir.path().join("fake-npm-cli.cmd"));
    let ready = Availability::probe(&found, &["--version"]).await;
    assert!(ready.is_ready(), "{ready:?}");
    assert_eq!(ready.version.as_deref(), Some("7.8.9"));
}

#[tokio::test]
async fn probes_share_concurrent_processes_by_executable_and_args_and_refresh_after() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("probe");
    let root = root(dir.path());
    omgui_util::exec::write_executable(&exe, format!(r#"#!/bin/sh
printf 'x' >> "{root}/count-$1"
: > "{root}/started-$1"
while [ ! -f "{root}/release-$1" ]; do sleep 0.02; done
echo "fake 2.3.4"
"#)).unwrap();
    let release = async {
        wait_for(&dir.path().join("started---version")).await;
        wait_for(&dir.path().join("started---mode")).await;
        std::fs::write(dir.path().join("release---version"), "").unwrap();
        std::fs::write(dir.path().join("release---mode"), "").unwrap();
    };
    let (version, duplicate, mode, ()) = tokio::join!(
        Availability::probe(&exe, &["--version"]),
        Availability::probe(&exe, &["--version"]),
        Availability::probe(&exe, &["--mode"]),
        release,
    );
    assert!(version.is_ready() && duplicate.is_ready() && mode.is_ready(), "{version:?} {duplicate:?} {mode:?}");
    assert_eq!(version, duplicate);
    assert_eq!(count(&dir.path().join("count---version")), 1, "same executable and args share one process");
    assert_eq!(count(&dir.path().join("count---mode")), 1, "different args run independently");

    let refreshed = Availability::probe(&exe, &["--version"]).await;
    assert_eq!(refreshed.version.as_deref(), Some("2.3.4"));
    assert_eq!(count(&dir.path().join("count---version")), 2, "completed probes are not cached");
}

#[tokio::test]
async fn probe_flights_share_concurrent_probes_and_retry_after_completion() {
    let flights = ProbeFlights::<&str, u32>::default();
    let calls = AtomicUsize::new(0);
    let gate = Notify::new();
    let leader = flights.run("same", async {
        calls.fetch_add(1, Ordering::SeqCst);
        gate.notified().await;
        7
    });
    tokio::pin!(leader);
    assert!(futures::poll!(leader.as_mut()).is_pending());
    let follower = flights.run("same", async {
        calls.fetch_add(1, Ordering::SeqCst);
        99
    });
    tokio::pin!(follower);
    assert!(futures::poll!(follower.as_mut()).is_pending());
    assert_eq!(calls.load(Ordering::SeqCst), 1, "only the leader polls its probe future");
    gate.notify_one();
    assert_eq!(tokio::join!(leader.as_mut(), follower.as_mut()), (7, 7));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let refreshed = flights.run("same", async {
        calls.fetch_add(1, Ordering::SeqCst);
        11
    }).await;
    assert_eq!(refreshed, 11);
    assert_eq!(calls.load(Ordering::SeqCst), 2, "completed results are not cached");
}

#[tokio::test]
async fn probe_flights_share_failed_probes_and_retry_after_completion() {
    let flights = ProbeFlights::<&str, Result<u32, &'static str>>::default();
    let calls = AtomicUsize::new(0);
    let gate = Notify::new();
    let leader = flights.run("key", async {
        calls.fetch_add(1, Ordering::SeqCst);
        gate.notified().await;
        Err("bad flag")
    });
    tokio::pin!(leader);
    assert!(futures::poll!(leader.as_mut()).is_pending());
    let follower = flights.run("key", async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(9)
    });
    tokio::pin!(follower);
    assert!(futures::poll!(follower.as_mut()).is_pending());
    gate.notify_one();
    assert_eq!(tokio::join!(leader.as_mut(), follower.as_mut()), (Err("bad flag"), Err("bad flag")));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let retry = flights.run("key", async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(9)
    }).await;
    assert_eq!(retry, Ok(9));
    assert_eq!(calls.load(Ordering::SeqCst), 2, "failed results are not cached");
}

#[tokio::test]
async fn probe_flights_keep_different_keys_independent() {
    let flights = ProbeFlights::<&str, u32>::default();
    let calls = AtomicUsize::new(0);
    let (first_gate, second_gate) = (Notify::new(), Notify::new());
    let first = flights.run("first", async {
        calls.fetch_add(1, Ordering::SeqCst);
        first_gate.notified().await;
        1
    });
    let second = flights.run("second", async {
        calls.fetch_add(1, Ordering::SeqCst);
        second_gate.notified().await;
        2
    });
    tokio::pin!(first, second);
    assert!(futures::poll!(first.as_mut()).is_pending());
    assert!(futures::poll!(second.as_mut()).is_pending());
    assert_eq!(calls.load(Ordering::SeqCst), 2, "different keys elect separate leaders");
    first_gate.notify_one();
    second_gate.notify_one();
    let (first, second) = tokio::join!(first.as_mut(), second.as_mut());
    assert_eq!((first, second), (1, 2));
}

#[tokio::test]
async fn probe_flights_cancellation_releases_key_and_follower_retries() {
    let flights = ProbeFlights::<&str, u32>::default();
    let calls = AtomicUsize::new(0);
    let mut leader = Box::pin(flights.run("key", async {
        calls.fetch_add(1, Ordering::SeqCst);
        std::future::pending::<u32>().await
    }));
    assert!(futures::poll!(leader.as_mut()).is_pending());
    let follower = flights.run("key", async {
        calls.fetch_add(1, Ordering::SeqCst);
        42
    });
    tokio::pin!(follower);
    assert!(futures::poll!(follower.as_mut()).is_pending());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(leader);
    let result = tokio::time::timeout(Duration::from_secs(5), follower.as_mut()).await.unwrap();
    assert_eq!(result, 42, "the follower retries with its own unpolled future");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let next = flights.run("key", async {
        calls.fetch_add(1, Ordering::SeqCst);
        43
    }).await;
    assert_eq!(next, 43, "cancellation released the key");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}
