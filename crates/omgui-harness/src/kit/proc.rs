use super::rpc::RpcError;
use omgui_contracts_harness::SessionConfig;
use omgui_util::exec::{NoWindow, StderrTail, retry_busy};
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
#[cfg(windows)]
use process_wrap::tokio::ChildWrapper;

#[cfg(target_os = "linux")]
#[path = "oomd.rs"]
mod oomd;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitCause {
    Other,
    AppShutdown,
    StreamCleanup,
    UnknownKill,
    KernelOomInGroup,
    SystemdOomd,
}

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

pub fn spawn(cmd: &mut omgui_util::workload::Tracked) -> io::Result<Child> {
    pipe_stdio(cmd.command_mut());
    retry_busy(|| cmd.spawn())
}

pub fn spawn_piped(cmd: Command) -> Result<Piped, RpcError> {
    spawn_filtered(cmd.into(), |_| true)
}

pub(super) fn spawn_filtered(mut cmd: omgui_util::workload::Tracked, keep_stderr: impl FnMut(&[u8]) -> bool + Send + 'static) -> Result<Piped, RpcError> {
    let program = cmd.command_mut().as_std().get_program().to_string_lossy().into_owned();
    let error = |err: io::Error| match err.kind() {
        io::ErrorKind::NotFound => RpcError::NotFound(program.clone()),
        _ => RpcError::Io(err),
    };
    #[cfg(unix)]
    let guardian = {
        let (guardian, pgid) = group_guardian().map_err(RpcError::Io)?;
        cmd.command_mut().process_group(pgid);
        Some(guardian)
    };
    #[cfg(target_os = "linux")]
    let launched = oomd::now();
    #[cfg(not(windows))]
    let inner = spawn(&mut cmd).map_err(error)?;
    #[cfg(windows)]
    let inner: Box<dyn ChildWrapper> = {
        pipe_stdio(cmd.command_mut());
        let mut cmd = cmd.wrapped();
        omgui_util::exec::job_tree(&mut cmd);
        retry_busy(|| cmd.spawn()).map_err(error)?
    };
    let mut child = RpcChild {
        #[cfg(target_os = "linux")]
        workload: inner.id().and_then(|pid| oomd::Workload::capture(pid, launched)),
        stop: None,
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
    Ok(Piped { child, stdin, stdout, stderr: StderrTail::spawn_filtered(stderr, STDERR_LINES, keep_stderr) })
}

pub struct RpcChild {
    #[cfg(not(windows))]
    inner: Child,
    #[cfg(windows)]
    inner: Box<dyn ChildWrapper>,
    #[cfg(unix)]
    guardian: Option<Child>,
    stop: Option<ExitCause>,
    #[cfg(target_os = "linux")]
    workload: Option<oomd::Workload>,
}

impl RpcChild {
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        if let Some(guardian) = &mut self.guardian {
            let status = self.inner.wait().await?;
            #[cfg(target_os = "linux")]
            if std::os::unix::process::ExitStatusExt::signal(&status) == Some(libc::SIGKILL)
                && let Some(workload) = &mut self.workload {
                workload.killed();
            }
            // wait closes guardian stdin, terminating descendants even if they hold stdout.
            let _ = guardian.wait().await;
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
        self.stop_for(ExitCause::AppShutdown);
    }

    pub(super) fn stop_for(&mut self, cause: ExitCause) {
        // A shutdown can race an already dead child or the final frame drain.
        // Reaping a completed exit must not turn it into an app-requested kill.
        #[cfg(windows)]
        let status = self.inner.inner_mut().try_wait();
        #[cfg(not(windows))]
        let status = self.inner.try_wait();
        if matches!(status, Ok(Some(_))) { return; }
        self.stop.get_or_insert(cause);
        #[cfg(unix)]
        if let Some(guardian) = &mut self.guardian { drop(guardian.stdin.take()); }
        let _ = self.inner.start_kill();
    }

    pub(super) async fn cause(self, status: Option<ExitStatus>, closing: bool) -> ExitCause {
        if self.stop == Some(ExitCause::AppShutdown) { return ExitCause::AppShutdown; }
        #[cfg(unix)]
        if status.and_then(|s| std::os::unix::process::ExitStatusExt::signal(&s)) == Some(libc::SIGKILL) {
            #[cfg(target_os = "linux")]
            if let Some(workload) = self.workload {
                return workload.cause(self.stop).await;
            }
            return self.stop.unwrap_or(ExitCause::UnknownKill);
        }
        self.stop.unwrap_or_else(|| if closing && status.is_some() { ExitCause::AppShutdown } else { ExitCause::Other })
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
