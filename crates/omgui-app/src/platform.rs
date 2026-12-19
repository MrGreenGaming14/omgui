use std::{fs::File, io, path::Path};

pub(crate) fn shell(command: &str) -> (&'static str, Vec<std::ffi::OsString>) {
    #[cfg(unix)]
    { ("/bin/sh", vec!["-c".into(), command.into()]) }
    #[cfg(windows)]
    { ("cmd.exe", vec!["/d".into(), "/s".into(), "/c".into(), command.into()]) }
}

pub(crate) fn raw_arg(command: &mut tokio::process::Command, arg: Option<&str>) {
    #[cfg(windows)]
    if let Some(arg) = arg { command.raw_arg(arg); }
    #[cfg(not(windows))]
    let _ = (command, arg);
}

pub(crate) const RUST_ANALYZER: &str = if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" };
pub(crate) const RUSTUP: &str = if cfg!(windows) { "rustup.exe" } else { "rustup" };
pub(crate) const BRIDGE: &str = if cfg!(windows) { "omgui-bridge.exe" } else { "omgui-bridge" };

pub(crate) fn local_absolute(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))) {
            return false;
        }
    }
    path.is_absolute()
}

pub(crate) fn open_reviewed_executable(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1);
    options.open(path)
}

#[cfg(windows)]
pub(crate) use omgui_workload::process::job_tree;
#[cfg(unix)]
pub(crate) use omgui_workload::process::tree as job_tree;

pub(crate) struct Job(pub(crate) Box<dyn process_wrap::tokio::ChildWrapper>);

impl Drop for Job {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = self.0.start_kill();
    }
}
