pub mod pipe;

use omgui_exec::exec::StderrTail;
use omgui_util_api::error::Result;

pub(crate) const NETD: &str = if cfg!(windows) { "omgui-netd.exe" } else { "omgui-netd" };

pub(crate) fn daemon_tree(cmd: &mut process_wrap::tokio::CommandWrap) {
    #[cfg(windows)]
    omgui_workload::process::job_tree(cmd);
    #[cfg(unix)]
    { omgui_workload::process::tree(cmd); cmd.wrap(process_wrap::tokio::KillOnDrop); }
}

pub(crate) fn stderr_tail(stderr: Option<tokio::process::ChildStderr>) -> Result<Option<StderrTail>> {
    #[cfg(windows)]
    let stderr_tail = stderr.map(|r| r.into_owned_handle().map(|h| StderrTail::spawn_reader(std::fs::File::from(h), 20)))
        .transpose().map_err(|e| omgui_util_api::error::err(omgui_util_api::error::Errc::Io, format!("reading the daemon's stderr: {e}")))?;
    #[cfg(not(windows))]
    let stderr_tail = stderr.map(|r| StderrTail::spawn(r, 20));
    Ok(stderr_tail)
}
