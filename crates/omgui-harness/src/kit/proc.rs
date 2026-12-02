use super::rpc::RpcError;
use omgui_contracts::harness::SessionConfig;
use omgui_util::exec::{NoWindow, StderrTail, retry_busy};
use std::path::Path;
use std::process::Stdio;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;

const STDERR_LINES: usize = 64;

pub struct Piped {
    pub child: Child,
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

pub fn spawn(cmd: &mut Command) -> std::io::Result<Child> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    retry_busy(|| cmd.spawn())
}

pub fn spawn_piped(cmd: &mut Command) -> Result<Piped, RpcError> {
    let mut child = spawn(cmd).map_err(|err| spawn_error(err, cmd))?;
    let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        return Err(RpcError::Protocol("child pipes were not created".to_owned()));
    };
    Ok(Piped { child, stdin, stdout, stderr: StderrTail::spawn(stderr, STDERR_LINES) })
}

fn spawn_error(err: std::io::Error, cmd: &Command) -> RpcError {
    match err.kind() {
        std::io::ErrorKind::NotFound => RpcError::NotFound(cmd.as_std().get_program().to_string_lossy().into_owned()),
        _ => RpcError::Io(err),
    }
}

pub fn kill_group(group: Option<u32>) {
    #[cfg(unix)]
    if let Some(group) = group.and_then(|pid| i32::try_from(pid).ok()).filter(|pid| *pid > 0) {
        // The PID comes from a child we created as a new process group leader.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
    #[cfg(not(unix))]
    let _ = group;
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
