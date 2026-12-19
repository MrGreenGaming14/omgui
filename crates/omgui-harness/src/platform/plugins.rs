use super::ManagedChild;
use std::path::Path;

pub(crate) fn spawn_child(program: &Path, args: &[String], cwd: &Path, agy: bool) -> std::io::Result<ManagedChild> {
    use std::process::Stdio;
    let mut command = tokio::process::Command::new(program);
    command.args(args).current_dir(cwd).stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if agy { command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true"); }
    let mut command = omgui_exec::workload::track_tokio(command, omgui_exec::workload::Owner::Job("Plugin action".into()))?;
    #[cfg(unix)]
    command.command_mut().process_group(0);
    #[cfg(windows)]
    {
        use omgui_exec::exec::NoWindow as _;
        command.command_mut().no_window();
        let mut command = command.wrapped();
        omgui_exec::exec::job_tree(&mut command);
        command.spawn()
    }
    #[cfg(not(windows))]
    command.spawn()
}

pub(crate) async fn kill_tree(child: &mut ManagedChild) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL); }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

#[cfg(feature = "omp")]
pub(crate) const XDG_SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

pub(crate) fn metadata_options(_follow_links: bool) -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | if _follow_links { 0 } else { libc::O_NOFOLLOW });
    }
    options
}
