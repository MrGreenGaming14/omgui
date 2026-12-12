use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use omgui_util::workload::{Owner, track_tokio};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::watch;

/// The default wall-clock limit for one shell action.
pub const TIMEOUT: Duration = Duration::from_secs(600);

/// Runs one shell action to completion (or the default timeout).
pub async fn run(cwd: PathBuf, script: String) -> Result<Option<String>, String> {
    run_with_timeout(cwd, script, TIMEOUT, std::future::pending()).await
}

/// Runs one shell action until a sticky stop signal arrives. An already
/// cancelled plan is rejected before any child is spawned.
pub async fn run_cancellable(
    cwd: PathBuf,
    script: String,
    cancel: watch::Receiver<bool>,
) -> Result<Option<String>, String> {
    if *cancel.borrow() {
        return Err(stopped(&script));
    }
    run_with_timeout(cwd, script, TIMEOUT, wait_cancelled(cancel)).await
}

async fn wait_cancelled(mut receiver: watch::Receiver<bool>) {
    loop {
        if *receiver.borrow() { return; }
        if receiver.changed().await.is_err() { return; }
    }
}

fn stopped(script: &str) -> String {
    format!("`{script}` was stopped")
}

/// `sh -c script` (`cmd /C` on Windows) in `cwd`: null stdin, piped output, the whole tree killed on drop.
pub fn shell(cwd: &Path, script: &str) -> Result<Box<dyn process_wrap::tokio::ChildWrapper>, String> {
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

enum Outcome<T> {
    Finished(T),
    TimedOut,
    Cancelled,
}

async fn run_with_timeout(
    cwd: PathBuf,
    script: String,
    timeout: Duration,
    cancel: impl Future<Output = ()>,
) -> Result<Option<String>, String> {
    let mut child = shell(&cwd, &script)?;
    let mut stdout = child.stdout().take().expect("piped stdout");
    let mut stderr = child.stderr().take().expect("piped stderr");
    let (mut out, mut err) = (Tail::default(), Tail::default());
    tokio::pin!(cancel);
    // The block keeps the child and pipe borrows inside the select so the
    // kill path below can use the child again.
    let outcome = {
        let running = async {
            tokio::try_join!(child.inner_mut().wait(), out.drain(&mut stdout), err.drain(&mut stderr))
        };
        tokio::pin!(running);
        tokio::select! {
            result = &mut running => Outcome::Finished(result),
            _ = tokio::time::sleep(timeout) => Outcome::TimedOut,
            _ = &mut cancel => Outcome::Cancelled,
        }
    };
    let failed = |code: String| {
        let detail = err.finish().map_or_else(String::new, |line| format!(": {line}"));
        format!("`{script}` exited with {code}{detail}")
    };
    match outcome {
        Outcome::Finished(Ok((status, (), ()))) if status.success() => Ok(out.finish()),
        Outcome::Finished(Ok((status, (), ()))) => Err(failed(status.code().map_or_else(|| status.to_string(), |code| code.to_string()))),
        Outcome::Finished(Err(error)) => Err(format!("`{script}` could not complete: {error}")),
        Outcome::TimedOut => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(failed(timeout_message(timeout)))
        }
        Outcome::Cancelled => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(stopped(&script))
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
include!("process/tests.rs");
