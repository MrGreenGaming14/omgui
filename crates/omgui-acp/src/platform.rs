use omgui_harness::platform::{ManagedChild, take_output};
use omgui_util::workload::{Owner, track_tokio};
use std::process::ExitStatus;
use tokio::process::{ChildStderr, ChildStdout, Command};
use tokio::sync::oneshot;

pub(crate) const BRIDGE: &str = if cfg!(windows) { "omgui-bridge.exe" } else { "omgui-bridge" };

type Terminal = (ManagedChild, Option<ChildStdout>, Option<ChildStderr>);

pub(crate) fn spawn_terminal(command: Command, _number: u64) -> std::io::Result<Terminal> {
    #[cfg(windows)]
    let owner = Owner::Terminal { id: _number, label: "ACP tool process".into() };
    #[cfg(not(windows))]
    let owner = Owner::Job("ACP tool process".into());
    let command = track_tokio(command, owner)?;
    #[cfg(windows)]
    let mut command = {
        let mut command = command.wrapped();
        omgui_util::exec::job_tree(&mut command);
        command
    };
    #[cfg(not(windows))]
    let mut command = command;
    let mut child = command.spawn()?;
    let (stdout, stderr) = take_output(&mut child);
    Ok((child, stdout, stderr))
}

pub(crate) async fn reap_terminal(child: ManagedChild, killed: oneshot::Receiver<()>) -> Option<ExitStatus> {
    #[cfg(windows)]
    {
        let mut child = child;
        tokio::select! {
            status = child.inner_mut().wait() => status,
            _ = killed => {
                let _ = child.start_kill();
                child.inner_mut().wait().await
            }
        }.ok()
    }
    #[cfg(not(windows))]
    omgui_harness::kit::proc::reap(child, Some(killed)).await
}

pub(crate) fn exit_signal(_status: ExitStatus) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        let signal = _status.signal()?;
        const NAMES: [(i32, &str); 7] = [(1, "HUP"), (2, "INT"), (6, "ABRT"), (9, "KILL"), (11, "SEGV"), (13, "PIPE"), (15, "TERM")];
        let name = NAMES.iter().find(|(n, _)| *n == signal).map_or_else(|| signal.to_string(), |(_, name)| (*name).to_owned());
        Some(format!("SIG{name}"))
    }
    #[cfg(not(unix))]
    None
}
