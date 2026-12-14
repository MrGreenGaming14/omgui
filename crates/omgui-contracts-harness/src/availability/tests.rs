use super::*;

#[tokio::test]
async fn probe_reports_missing_ready_and_failing_executables() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, bad) = (dir.path().join("ok"), dir.path().join("bad"));
    omgui_util::exec::write_executable(&ok, "#!/bin/sh\n[ \"$*\" = --version ] || exit 1\necho 'fake 4.5.6'\n").unwrap();
    omgui_util::exec::write_executable(&bad, "#!/bin/sh\necho 'bad flag' >&2\nexit 3\n").unwrap();
    assert_eq!(Availability::probe(&dir.path().join("missing"), &[]).await.status, AvailabilityStatus::NotInstalled);
    let ready = Availability::probe(&ok, &["--version"]).await;
    let executable = if cfg!(windows) { ok.with_extension("cmd") } else { ok };
    assert_eq!(ready.status, AvailabilityStatus::Ready);
    assert_eq!(ready.version.as_deref(), Some("4.5.6"));
    assert_eq!(ready.executable, Some(executable));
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
