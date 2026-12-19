use omgui_jam::run::ResolvedInvocation;
use omgui_workload::process::NoWindow as _;
use std::{fs::{self, File}, io, path::Path};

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

pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        if meta.file_attributes() & 0x400 != 0 { return true; }
    }
    meta.is_symlink()
}

pub(crate) fn open_reviewed_executable(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 1);
    options.open(path)
}

pub(crate) fn configure_invocation(command: &mut tokio::process::Command, invocation: &ResolvedInvocation) {
    command.no_window().args(invocation.args());
    #[cfg(windows)]
    if let Some(raw_arg) = invocation.raw_arg() { command.raw_arg(raw_arg); }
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
