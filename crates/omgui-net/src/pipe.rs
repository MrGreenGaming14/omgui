//! Platform local-transport plumbing for omgui-netd: endpoint paths,
//! connect-with-retry, and half-close handling.
use std::time::{Duration, Instant};

#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
#[cfg(windows)]
use std::pin::Pin;
#[cfg(windows)]
use std::task::{Context, Poll};
#[cfg(windows)]
use tokio::io::AsyncWrite;

use crate::{BoxReader, BoxWriter};

#[cfg(unix)]
pub type Stream = UnixStream;
#[cfg(windows)]
pub type Stream = NamedPipeClient;

/// Returns a fresh private Unix socket or Windows named-pipe endpoint.
pub fn new_endpoint() -> String {
    let suffix = omgui_util::text::random_hex(16);
    #[cfg(unix)]
    { return unix_endpoint(&std::env::temp_dir(), &suffix).to_string_lossy().into_owned(); }
    #[cfg(windows)]
    format!(r"\\.\pipe\omgui-netd-{suffix}")
}

#[cfg(unix)]
fn unix_endpoint(root: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let socket = format!("omgui-netd-{suffix}/ipc.sock");
    let path = root.join(&socket);
    // Darwin's default TMPDIR often does not leave enough room in sun_path.
    // netd still creates a fresh private directory and restricts socket access.
    if std::os::unix::net::SocketAddr::from_pathname(&path).is_ok() {
        path
    } else {
        std::path::Path::new("/tmp").join(socket)
    }
}

/// Splits a connected stream into read/write halves; on Windows the writer's `shutdown` emits the zero-length half-close message.
pub fn split_stream(stream: Stream) -> (BoxReader, BoxWriter) {
    #[cfg(unix)]
    { let (read, write) = stream.into_split(); return (Box::new(read), Box::new(write)); }
    #[cfg(windows)]
    { let (read, write) = tokio::io::split(stream); (Box::new(read), Box::new(HalfCloseWriter(write))) }
}

/// True when `e` means the endpoint is not ready yet: the path is missing (both platforms) or the Windows named pipe is still busy.
pub fn is_transient(e: &std::io::Error) -> bool {
    #[cfg(windows)]
    if e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32) {
        return true;
    }
    e.kind() == std::io::ErrorKind::NotFound
}

pub async fn connect_retry(
    endpoint: &str,
    deadline: Duration,
    mut abort: impl FnMut() -> Option<String>,
) -> std::io::Result<Stream> {
    let start = Instant::now();
    loop {
        #[cfg(unix)]
        let res = UnixStream::connect(endpoint).await;
        #[cfg(windows)]
        let res = ClientOptions::new().open(endpoint);
        match res {
            Ok(stream) => return Ok(stream),
            Err(e) if is_transient(&e) && start.elapsed() < deadline => {
                if let Some(reason) = abort() {
                    return Err(std::io::Error::new(std::io::ErrorKind::Other, reason));
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Writer wrapper whose `poll_shutdown` performs one zero-length write: the half-close (EOF) signal of the pipe in both directions.
#[cfg(windows)]
pub struct HalfCloseWriter<W>(W);

#[cfg(windows)]
impl<W: AsyncWrite + Unpin> AsyncWrite for HalfCloseWriter<W> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_write(cx, &[]).map(|r| r.map(|_| ()))
    }
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn endpoint_falls_back_to_a_bindable_path_when_tmpdir_is_too_long() {
        use std::os::unix::net::SocketAddr;
        use std::path::Path;

        let suffix = "0123456789abcdef0123456789abcdef";
        let relative = format!("omgui-netd-{suffix}/ipc.sock");
        let long_root = Path::new("/tmp").join("a".repeat(120));
        let endpoint = super::unix_endpoint(&long_root, suffix);
        assert_eq!(endpoint, Path::new("/tmp").join(&relative));
        assert!(SocketAddr::from_pathname(endpoint).is_ok());

        let short_root = Path::new("/private/run");
        assert_eq!(super::unix_endpoint(short_root, suffix), short_root.join(relative));
    }
}
