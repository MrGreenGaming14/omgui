use super::rpc::RpcError;
use omgui_contracts::harness::SessionConfig;
use omgui_util::exec::{NoWindow, StderrTail, retry_busy};
use std::io;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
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

pub fn spawn_piped(mut cmd: Command, grouped: bool) -> Result<Piped, RpcError> {
    let program = cmd.as_std().get_program().to_string_lossy().into_owned();
    let error = |err: io::Error| match err.kind() {
        io::ErrorKind::NotFound => RpcError::NotFound(program.clone()),
        _ => RpcError::Io(err),
    };
    #[cfg(unix)]
    if grouped {
        cmd.process_group(0);
    }
    #[cfg(not(windows))]
    let inner = spawn(&mut cmd).map_err(error)?;
    #[cfg(windows)]
    let inner: Box<dyn ChildWrapper> = if grouped {
        pipe_stdio(&mut cmd);
        let mut cmd = CommandWrap::from(cmd);
        omgui_util::exec::job_tree(&mut cmd);
        retry_busy(|| cmd.spawn()).map_err(error)?
    } else {
        Box::new(spawn(&mut cmd).map_err(error)?)
    };
    #[cfg(unix)]
    let group = inner.id().and_then(|pid| i32::try_from(pid).ok()).filter(|pid| grouped && *pid > 0);
    let mut child = RpcChild {
        inner,
        #[cfg(unix)]
        group,
        #[cfg(windows)]
        grouped,
    };
    #[cfg(not(windows))]
    let pipes = (child.inner.stdin.take(), child.inner.stdout.take(), child.inner.stderr.take());
    #[cfg(windows)]
    let pipes = (child.inner.stdin().take(), child.inner.stdout().take(), child.inner.stderr().take());
    let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
        return Err(RpcError::Protocol("child pipes were not created".to_owned()));
    };
    Ok(Piped { child, stdin, stdout, stderr: StderrTail::spawn(stderr, STDERR_LINES) })
}

pub struct RpcChild {
    #[cfg(not(windows))]
    inner: Child,
    #[cfg(windows)]
    inner: Box<dyn ChildWrapper>,
    #[cfg(unix)]
    group: Option<libc::pid_t>,
    #[cfg(windows)]
    grouped: bool,
}

impl RpcChild {
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        #[cfg(unix)]
        if let Some(group) = self.group {
            loop {
                match exited_unreaped(group) {
                    Ok(true) => {
                        self.kill_group();
                        break;
                    }
                    Ok(false) => tokio::time::sleep(std::time::Duration::from_millis(100)).await,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(err) => {
                        // Without a waitable leader, never signal a potentially reused group ID.
                        self.group = None;
                        tracing::debug!(%err, "couldn't watch the harness process group");
                        break;
                    }
                }
            }
        }
        #[cfg(windows)]
        if self.grouped {
            let status = self.inner.inner_mut().wait().await;
            let _ = self.inner.start_kill();
            return status;
        }
        self.inner.wait().await
    }

    pub fn stop(&mut self) {
        #[cfg(unix)]
        self.kill_group();
        let _ = self.inner.start_kill();
    }

    #[cfg(unix)]
    fn kill_group(&mut self) {
        if let Some(group) = self.group.take() {
            // Only signal while the group leader is still ours and has not been reaped.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

#[cfg(unix)]
impl Drop for RpcChild {
    fn drop(&mut self) {
        self.kill_group();
    }
}

#[cfg(unix)]
fn exited_unreaped(pid: libc::pid_t) -> io::Result<bool> {
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    // WNOWAIT keeps the leader's PID reserved until the group has been stopped.
    let result = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, info.as_mut_ptr(), libc::WEXITED | libc::WNOWAIT | libc::WNOHANG) };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { info.assume_init().si_pid() } != 0)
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn grouped_child_cleanup_closes_inherited_pipes_after_leader_exit_or_stop() {
        for force_stop in [false, true] {
            let mut cmd = Command::new("/bin/sh");
            // The worker holds stdout open after the leader exits. Its timeout also
            // bounds the fixture lifetime if cleanup fails.
            cmd.args(["-c", "(printf 'ready\\n'; exec sleep 10) & read -r finish; exit 7"]);
            let Piped { mut child, mut stdin, stdout, .. } = spawn_piped(cmd, true).unwrap();
            let mut stdout = BufReader::new(stdout);
            let mut line = String::new();
            let limit = Duration::from_secs(3);
            tokio::time::timeout(limit, stdout.read_line(&mut line)).await.unwrap().unwrap();
            assert_eq!(line, "ready\n");
            if force_stop {
                child.stop();
            } else {
                stdin.write_all(b"finish\n").await.unwrap();
            }
            let status = tokio::time::timeout(limit, child.wait()).await.unwrap().unwrap();
            if force_stop {
                assert_eq!(status.signal(), Some(libc::SIGKILL));
            } else {
                assert_eq!(status.code(), Some(7));
            }
            assert_eq!(tokio::time::timeout(limit, stdout.read_to_end(&mut Vec::new())).await.unwrap().unwrap(), 0);
        }
    }
}
