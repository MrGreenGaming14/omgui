use super::rpc::RpcError;
use omgui_contracts::harness::SessionConfig;
use omgui_util::exec::{NoWindow, StderrTail, retry_busy};
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
#[cfg(windows)]
use process_wrap::tokio::{ChildWrapper, CommandWrap};

const STDERR_LINES: usize = 64;

pub struct Piped {
    pub child: RpcChild,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: StderrTail,
}

pub fn session_command(config: &SessionConfig, default: &Path) -> Command {
    let mut cmd = Command::new(omgui_util::exec::resolve(config.executable.as_deref().unwrap_or(default)));
    cmd.no_window();
    cmd.current_dir(&config.cwd).envs(&config.env);
    cmd
}

fn pipe_stdio(cmd: &mut Command) {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
}

pub fn spawn(cmd: &mut Command) -> io::Result<Child> {
    pipe_stdio(cmd);
    retry_busy(|| cmd.spawn())
}

pub fn spawn_piped(cmd: Command) -> Result<Piped, RpcError> {
    spawn_piped_with(cmd, Arc::new(|_| {}))
}

/// Like `spawn_piped`, and also hands every stderr line to `on_stderr` as it arrives.
pub fn spawn_piped_with(mut cmd: Command, on_stderr: Arc<dyn Fn(&str) + Send + Sync>) -> Result<Piped, RpcError> {
    let program = cmd.as_std().get_program().to_string_lossy().into_owned();
    let error = |err: io::Error| match err.kind() {
        io::ErrorKind::NotFound => RpcError::NotFound(program.clone()),
        _ => RpcError::Io(err),
    };
    #[cfg(unix)]
    let guardian = {
        let (guardian, pgid) = group_guardian().map_err(RpcError::Io)?;
        cmd.process_group(pgid);
        Some(guardian)
    };
    #[cfg(not(windows))]
    let inner = spawn(&mut cmd).map_err(error)?;
    #[cfg(windows)]
    let inner: Box<dyn ChildWrapper> = {
        pipe_stdio(&mut cmd);
        let mut cmd = CommandWrap::from(cmd);
        omgui_util::exec::job_tree(&mut cmd);
        retry_busy(|| cmd.spawn()).map_err(error)?
    };
    let mut child = RpcChild {
        inner,
        #[cfg(unix)]
        guardian,
    };
    #[cfg(not(windows))]
    let pipes = (child.inner.stdin.take(), child.inner.stdout.take(), child.inner.stderr.take());
    #[cfg(windows)]
    let pipes = (child.inner.stdin().take(), child.inner.stdout().take(), child.inner.stderr().take());
    let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
        return Err(RpcError::Protocol("child pipes were not created".to_owned()));
    };
    Ok(Piped { child, stdin, stdout, stderr: StderrTail::spawn_with(stderr, STDERR_LINES, move |line| on_stderr(line)) })
}

pub struct RpcChild {
    #[cfg(not(windows))]
    inner: Child,
    #[cfg(windows)]
    inner: Box<dyn ChildWrapper>,
    #[cfg(unix)]
    guardian: Option<Child>,
}

impl RpcChild {
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        if let Some(guardian) = &mut self.guardian {
            let status = self.inner.wait().await?;
            // wait closes guardian stdin, terminating descendants even if they hold stdout.
            guardian.wait().await?;
            return Ok(status);
        }
        #[cfg(windows)]
        {
            let status = self.inner.inner_mut().wait().await;
            let _ = self.inner.start_kill();
            return status;
        }
        #[cfg(not(windows))]
        self.inner.wait().await
    }

    pub fn stop(&mut self) {
        #[cfg(unix)]
        if let Some(guardian) = &mut self.guardian { drop(guardian.stdin.take()); }
        let _ = self.inner.start_kill();
    }
}

// The guardian is the process group leader. The desktop owns the only writable end
// of its stdin pipe (close-on-exec). Even SIGKILL of the desktop delivers EOF.
// Signalling group 0 from inside it avoids storing or trusting a reusable PID.
#[cfg(unix)]
fn group_guardian() -> io::Result<(Child, i32)> {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "read -r owner; kill -KILL 0"])
        .env_clear().current_dir("/").process_group(0)
        .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    let guardian = retry_busy(|| command.spawn())?;
    let pgid = guardian.id().and_then(|id| i32::try_from(id).ok())
        .ok_or_else(|| io::Error::other("could not identify the new harness process group"))?;
    Ok((guardian, pgid))
}

pub async fn reap(mut child: Child, kill: Option<oneshot::Receiver<()>>) -> Option<std::process::ExitStatus> {
    if let Some(kill) = kill {
        tokio::select! {
            status = child.wait() => return status.ok(),
            _ = kill => {}
        }
    }
    let _ = child.kill().await;
    child.wait().await.ok()
}

#[derive(Debug, Default)]
pub struct TailBuffer {
    bytes: Vec<u8>,
    limit: Option<usize>,
    truncated: bool,
}

impl TailBuffer {
    pub fn new(limit: Option<usize>) -> Self {
        Self { limit, ..Self::default() }
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        let Some(over) = self.limit.and_then(|limit| self.bytes.len().checked_sub(limit)).filter(|over| *over > 0) else { return };
        let cut = (over..self.bytes.len()).find(|i| self.bytes[*i] & 0b1100_0000 != 0b1000_0000).unwrap_or(self.bytes.len());
        self.bytes.drain(..cut);
        self.truncated = true;
    }

    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.bytes)
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }
}

#[cfg(test)]
#[path = "proc_tests.rs"]
mod tests;
