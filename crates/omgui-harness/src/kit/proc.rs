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
    let guardian = if grouped {
        let (guardian, pgid) = group_guardian().map_err(RpcError::Io)?;
        cmd.process_group(pgid);
        Some(guardian)
    } else {
        None
    };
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
    let mut child = RpcChild {
        inner,
        #[cfg(unix)]
        guardian,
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
    guardian: Option<Child>,
    #[cfg(windows)]
    grouped: bool,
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
        if self.grouped {
            let status = self.inner.inner_mut().wait().await;
            let _ = self.inner.start_kill();
            return status;
        }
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn grouped_processes_do_not_survive_their_desktop() {
        use tokio::net::{UnixListener, UnixStream};
        use tokio::time::{sleep, timeout};

        const CASE: &str = "kit::proc::tests::grouped_processes_do_not_survive_their_desktop";
        const ROLE: &str = "OMGUI_TEST_GROUP_ROLE";
        const SOCKET: &str = "OMGUI_TEST_GROUP_SOCKET";
        let exe = std::env::current_exe().unwrap();
        match std::env::var(ROLE).as_deref() {
            Ok("worker") => {
                let _connection = UnixStream::connect(std::env::var_os(SOCKET).unwrap()).await.unwrap();
                sleep(Duration::from_secs(20)).await;
            }
            Ok("desktop") => {
                let mut cli = Command::new("/bin/sh");
                cli.args(["-c", "\"$0\" --exact \"$1\" & exec \"$0\" --exact \"$1\""])
                    .arg(exe).arg(CASE).env(ROLE, "worker");
                let _session = spawn_piped(cli, true).unwrap();
                sleep(Duration::from_secs(20)).await;
            }
            _ => {
                let dir = tempfile::tempdir().unwrap();
                let socket = dir.path().join("live");
                let listener = UnixListener::bind(&socket).unwrap();
                let start = || async {
                    let host = Command::new(&exe).args(["--exact", CASE])
                        .env(ROLE, "desktop").env(SOCKET, &socket).kill_on_drop(true)
                        .stdout(Stdio::null()).stderr(Stdio::inherit()).spawn().unwrap();
                    let (cli, _) = listener.accept().await.unwrap();
                    let (descendant, _) = listener.accept().await.unwrap();
                    (host, [cli, descendant])
                };
                timeout(Duration::from_secs(10), async {
                    let (mut crashed, old_group) = start().await;
                    let (mut peer, peer_group) = start().await;
                    crashed.kill().await.unwrap(); // SIGKILL bypasses Rust destructors.
                    let (mut restarted, new_group) = start().await;
                    for mut connection in old_group {
                        assert_eq!(connection.read(&mut [0]).await.unwrap(), 0);
                    }
                    for connection in peer_group.iter().chain(&new_group) {
                        assert_eq!(connection.try_read(&mut [0]).unwrap_err().kind(), io::ErrorKind::WouldBlock);
                    }
                    peer.kill().await.unwrap();
                    restarted.kill().await.unwrap();
                }).await.expect("the crashed desktop's entire group should exit promptly");
            }
        }
    }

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
