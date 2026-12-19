use super::*;

#[cfg(unix)]
#[tokio::test]
async fn versions_quoting_and_running_programs() {
    let versions = [("omp/19.0.0\n", Some("19.0.0")), ("codex-cli 0.46.0", Some("0.46.0")), ("2.0.14 (Claude Code)", Some("2.0.14")),
        ("opencode 1.2.3-beta.1+build", Some("1.2.3-beta.1+build")), ("v1.2.3, built", Some("1.2.3")), ("gemini 0.9.", Some("0.9")), ("x86 build 7", None)];
    versions.iter().for_each(|&(text, want)| assert_eq!(parse_version(text).as_deref(), want, "{text}"));
    assert_eq!(shell_quote("it's"), r"'it'\''s'");
    let dir = tempfile::tempdir().unwrap();
    let (ok, bad) = (dir.path().join("ok tool"), dir.path().join("bad"));
    write_executable(&ok, "#!/bin/sh\necho \"v$1\"\n").unwrap();
    write_executable(&bad, "#!/bin/sh\necho 'bad flag' >&2\nexit 3\n").unwrap();
    assert!(crate::program::which(&ok).as_deref() == Some(ok.as_path()) && crate::program::which("sh").is_some());
    assert_eq!(probe_cli(&ok, &["1.2"], Duration::from_secs(5)).await.unwrap(), "v1.2\n");
    assert!(probe_cli(&bad, &[], Duration::from_secs(5)).await.unwrap_err().to_string().contains("bad flag"));
    assert!(run_checked(Command::new(&bad)).await.unwrap_err().message.contains("bad flag"));
    let tail = StderrTail::spawn(&b"a\nb\xff\nc"[..], 2);
    tokio::time::timeout(Duration::from_secs(5), tail.closed()).await.unwrap();
    assert_eq!(tail.joined(), "b\u{fffd}\nc");
    let mut attempts = 0;
    let err = retry_busy(|| { attempts += 1; std::process::Command::new(dir.path().join("missing")).output() }).unwrap_err();
    assert!(err.kind() == io::ErrorKind::NotFound && attempts == 1);
}

#[tokio::test]
async fn stderr_tail_reads_on_a_thread() {
    let tail = StderrTail::spawn_reader(std::io::Cursor::new(b"one\ntwo\nthree\n".to_vec()), 2);
    tail.closed().await;
    assert_eq!(tail.joined(), "two\nthree");
}
