//! Linux desktop ownership. The lock lives with the data, not with the display or executable.

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iced::{Subscription, Task, window};
use iced::window::raw_window_handle::RawWindowHandle;
use omgui_ui_core::app::{App, FeatureMsg, Message, Shared};
use omgui_ui_core::watch::{PtrKey, Source, watch};
use omgui_util::LockExt;
use tokio::io::AsyncWriteExt;

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
const ACK: u8 = 1;

pub enum Launch {
    Primary(Instance),
    Handled,
    Unresponsive,
}

pub struct Instance {
    listener: Arc<UnixListener>,
    // Never unlink the lock file: another launcher could already have opened it.
    _lock: File,
}

pub fn primary(data: &Path) -> io::Result<Launch> {
    let dir = data.join("instance");
    DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    let lock = OpenOptions::new().write(true).create(true).truncate(false).open(dir.join("lock"))?;
    let dir = File::open(dir)?;
    // A deeply nested data directory can exceed sockaddr_un's path limit.
    let socket = PathBuf::from(format!("/proc/self/fd/{}/wake.sock", dir.as_raw_fd()));
    let deadline = Instant::now() + RESPONSE_TIMEOUT;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                // The kernel releases the lock on a crash, but leaves the socket path.
                match fs::remove_file(&socket) {
                    Ok(()) => {}
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
                let listener = UnixListener::bind(&socket)?;
                listener.set_nonblocking(true)?;
                return Ok(Launch::Primary(Instance { listener: Arc::new(listener), _lock: lock }));
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error),
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() { return Ok(Launch::Unresponsive) }
        match UnixStream::connect(&socket) {
            Ok(mut stream) => {
                stream.set_read_timeout(Some(remaining))?;
                let mut reply = [0];
                match stream.read_exact(&mut reply) {
                    Ok(()) if reply == [ACK] => return Ok(Launch::Handled),
                    Ok(()) => return Err(io::Error::new(ErrorKind::InvalidData, "invalid activation response")),
                    Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return Ok(Launch::Unresponsive),
                    Err(error) if matches!(error.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset) => {}
                    Err(error) => return Err(error),
                }
            }
            Err(error) if matches!(error.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound) => {}
            Err(error) => return Err(error),
        }
        // The owner may still be binding, or may have exited while we connected.
        std::thread::sleep(Duration::from_millis(25).min(remaining));
    }
}

pub fn report_launch(message: &str) { eprintln!("{message}"); }

impl Instance {
    pub fn wakeups(&self) -> impl Fn() -> Subscription<Message> + use<> {
        let listener = self.listener.clone();
        move || {
            let owned = listener.clone();
            watch(PtrKey(&listener), move || Wakeups::Starting(owned), |stream| {
                Some(Activate(Shared(Arc::new(Mutex::new(Some(stream))))).into())
            })
        }
    }
}

enum Wakeups {
    Starting(Arc<UnixListener>),
    Listening(tokio::net::UnixListener),
}

impl Source for Wakeups {
    type Item = tokio::net::UnixStream;

    async fn next(&mut self) -> Option<Self::Item> {
        // Register with the Iced Tokio runtime when the subscription first polls.
        if let Self::Starting(listener) = self {
            *self = Self::Listening(tokio::net::UnixListener::from_std(listener.try_clone().ok()?).ok()?);
        }
        let Self::Listening(listener) = self else { unreachable!() };
        listener.accept().await.ok().map(|(stream, _)| stream)
    }
}

#[derive(Clone, Debug)]
struct Activate(Shared<Mutex<Option<tokio::net::UnixStream>>>);

impl FeatureMsg for Activate {
    fn update(self, app: &mut App) -> Task<Message> {
        let Some(id) = app.shell.windows.main else { return Task::none() };
        let Some(mut stream) = self.0.0.locked().take() else { return Task::none() };
        window::run(id, |window| matches!(
            window.window_handle().map(|handle| handle.as_raw()),
            Ok(RawWindowHandle::Wayland(_))
        )).then(move |wayland| if wayland {
            window::request_user_attention(id, Some(window::UserAttention::Informational))
        } else {
            window::minimize(id, false).chain(window::gain_focus(id))
        }).chain(Task::future(async move {
            let _ = stream.write_all(&[ACK]).await;
        }).discard())
    }
}

#[cfg(test)]
mod tests;
