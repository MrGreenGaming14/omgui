use std::borrow::Cow;
use std::path::{Path, PathBuf};
#[cfg(windows)]
pub(crate) use omgui_workload::process::job_tree as tree;
#[cfg(not(windows))]
pub(crate) use omgui_workload::process::tree;
#[cfg(unix)]
pub(crate) use tokio::net::UnixStream as Socket;
#[cfg(windows)]
pub(crate) use tokio::net::windows::named_pipe::NamedPipeClient as Socket;

pub(crate) const ANALYZER: &str = if cfg!(windows) { "rust-analyzer.exe" } else { "rust-analyzer" };

pub(crate) fn analyzer_command<'a>(path: &'a Path, _verified: Option<&std::fs::File>) -> Cow<'a, Path> {
    #[cfg(target_os = "linux")]
    if let Some(file) = _verified {
        use std::os::fd::AsRawFd;
        return Cow::Owned(PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd())));
    }
    Cow::Borrowed(path)
}

#[cfg(unix)]
pub(crate) fn endpoint(dir: &Path) -> PathBuf { dir.join("daemon.sock") }
#[cfg(unix)]
pub(crate) async fn connect(endpoint: &Path) -> std::io::Result<Socket> { Socket::connect(endpoint).await }

#[cfg(windows)]
pub(crate) fn endpoint(dir: &Path) -> PathBuf {
    let hash = xxhash_rust::xxh64::xxh64(dir.to_string_lossy().to_lowercase().as_bytes(), 0);
    format!(r"\\.\pipe\omp-daemon-{hash:016x}").into()
}
#[cfg(windows)]
pub(crate) async fn connect(endpoint: &Path) -> std::io::Result<Socket> {
    tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint)
}
