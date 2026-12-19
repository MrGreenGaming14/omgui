use super::rpc::RpcError;
use omgui_contracts_harness::SessionConfig;
use omgui_exec::exec::{NoWindow, StderrTail, retry_busy};
use std::io;
use std::path::Path;
use std::process::Stdio;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::oneshot;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitCause {
    Other,
    AppShutdown,
    StreamCleanup,
    UnknownKill,
    KernelOomInGroup,
    SystemdOomd,
}

pub struct Piped {
    pub child: RpcChild,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: StderrTail,
}

pub fn session_command(config: &SessionConfig, default: &Path) -> Command {
    let mut cmd = Command::new(omgui_exec::exec::resolve(config.executable.as_deref().unwrap_or(default)));
    cmd.no_window();
    cmd.current_dir(&config.cwd).envs(&config.env);
    cmd
}

pub(crate) fn pipe_stdio(cmd: &mut Command) {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
}

pub fn spawn(cmd: &mut omgui_exec::workload::Tracked) -> io::Result<Child> {
    pipe_stdio(cmd.command_mut());
    retry_busy(|| cmd.spawn())
}

pub fn spawn_piped(cmd: Command) -> Result<Piped, RpcError> {
    spawn_filtered(cmd.into(), |_| true)
}

pub use crate::platform::process::RpcChild;
pub(super) use crate::platform::process::spawn_filtered;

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
