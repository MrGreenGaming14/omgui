use omgui_util::workload::{Owner, track_tokio};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

pub(crate) async fn run(cwd: PathBuf, script: String) -> Result<Option<String>, String> {
    run_with_timeout(cwd, script, Duration::from_secs(600)).await
}

/// `sh -c script` (`cmd /C` on Windows) in `cwd`: null stdin, piped output, the whole tree killed on drop.
pub(crate) fn shell(cwd: &Path, script: &str) -> Result<Box<dyn process_wrap::tokio::ChildWrapper>, String> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut raw = std::process::Command::new("cmd");
        raw.args(["/D", "/S", "/C"]).raw_arg(format!("\"{script}\""));
        Command::from(raw)
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    };
    command.current_dir(cwd).stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    track_tokio(&mut command, Owner::Job("Button script".into())).map_err(|error| format!("`{script}` could not start: {error}"))?;
    let mut command = process_wrap::tokio::CommandWrap::from(command);
    omgui_util::exec::tree(&mut command);
    command.wrap(process_wrap::tokio::KillOnDrop);
    command.spawn().map_err(|error| format!("`{script}` could not start: {error}"))
}

async fn run_with_timeout(
    cwd: PathBuf,
    script: String,
    timeout: Duration,
) -> Result<Option<String>, String> {
    let mut child = shell(&cwd, &script)?;
    let mut stdout = child.stdout().take().expect("piped stdout");
    let mut stderr = child.stderr().take().expect("piped stderr");
    let (mut out, mut err) = (Tail::default(), Tail::default());
    let status = tokio::time::timeout(timeout, async {
        tokio::try_join!(child.inner_mut().wait(), out.drain(&mut stdout), err.drain(&mut stderr))
    }).await;
    let failed = |code: String| {
        let detail = err.finish().map_or_else(String::new, |line| format!(": {line}"));
        format!("`{script}` exited with {code}{detail}")
    };
    match status {
        Ok(Ok((status, (), ()))) if status.success() => Ok(out.finish()),
        Ok(Ok((status, (), ()))) => Err(failed(status.code().map_or_else(|| status.to_string(), |code| code.to_string()))),
        Ok(Err(error)) => Err(format!("`{script}` could not complete: {error}")),
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(failed(timeout_message(timeout)))
        }
    }
}

fn timeout_message(timeout: Duration) -> String {
    let secs = timeout.as_secs();
    match secs {
        0 => format!("timeout after {} milliseconds", timeout.as_millis()),
        n if n % 60 == 0 => format!("timeout after {} minutes", n / 60),
        n => format!("timeout after {n} seconds"),
    }
}

const LINE_LIMIT: usize = 8192;

/// Retain at most the suffix of the current and last meaningful lines.
#[derive(Default)]
struct Tail {
    current: Vec<u8>,
    last: Vec<u8>,
    truncated: bool,
    last_truncated: bool,
}

impl Tail {
    async fn drain(&mut self, mut input: impl AsyncRead + Unpin) -> std::io::Result<()> {
        let mut buf = [0; 4096];
        loop {
            let read = input.read(&mut buf).await?;
            if read == 0 { return Ok(()) }
            self.push(&buf[..read]);
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            let (line, ended) = part.strip_suffix(b"\n").map_or((part, false), |line| (line, true));
            let excess = (self.current.len() + line.len()).saturating_sub(LINE_LIMIT);
            let dropped = excess.min(self.current.len());
            self.truncated |= self.current[..dropped].iter().chain(&line[..excess - dropped])
                .any(|b| !b.is_ascii_whitespace());
            self.current.drain(..dropped);
            self.current.extend_from_slice(&line[excess - dropped..]);
            if ended { self.end_line() }
        }
    }

    fn end_line(&mut self) {
        if self.truncated || !String::from_utf8_lossy(&self.current).trim().is_empty() {
            std::mem::swap(&mut self.current, &mut self.last);
            self.last_truncated = self.truncated;
        }
        self.current.clear();
        self.truncated = false;
    }

    fn finish(mut self) -> Option<String> {
        self.end_line();
        if self.last.is_empty() { return None }
        let line = String::from_utf8_lossy(&self.last);
        let line = line.trim();
        Some(if self.last_truncated { format!("…{line}") } else { line.to_owned() })
    }
}

#[cfg(test)]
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

#[cfg(test)]
#[tokio::test]
async fn timeout_stops_long_running_process_and_reports_it() {
    use std::time::Instant;

    let dir = tempfile::tempdir().expect("tempdir");
    let script = if cfg!(windows) {
        "cmd /d /c \"ping -n 3 127.0.0.1 >nul & echo x> marker\""
    } else {
        "(sleep 1; touch marker) & wait"
    }
    .to_owned();
    let started = Instant::now();
    let result = run_with_timeout(dir.path().to_path_buf(), script.clone(), Duration::from_millis(150))
        .await;
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "process was not stopped: {elapsed:?}");
    let error = result.expect_err("expected a timeout error");
    assert!(error.contains("timeout after 150 milliseconds"), "{error}");
    assert!(error.contains(&script), "{error}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!dir.path().join("marker").exists(), "grandchild survived the timeout");
}
