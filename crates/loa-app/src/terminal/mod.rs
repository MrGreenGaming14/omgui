//! Terminal tab for local shells and SSH hosts: an `alacritty_terminal` emulator on an iced canvas over a PTY channel.

pub mod canvas;
pub mod emulator;
pub mod input;
pub mod local;
pub mod palette;
pub mod state;

pub use local::LocalShell;
pub use state::{Message, State, Status, TabId, Target};

use bytes::{Bytes, BytesMut};
use loa_remote::{RemoteService, ShellRead, ShellReader, ShellWriter};
use loa_util::error::{Errc, Error, Result};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Output joined into one read; a flood still reaches the pane in bounded pieces.
const BURST_LIMIT: usize = 256 * 1024;

/// A terminal grid in cells, plus one cell's pixel size (0 when unknown) for programs that ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

impl GridSize {
    pub const fn new(cols: u16, rows: u16) -> Self { Self { cols, rows, cell_width: 0, cell_height: 0 } }
}

impl Default for GridSize {
    fn default() -> Self { Self::new(80, 24) }
}

/// Output, or the program's end; `exit_code` is `None` when it was killed or the transport didn't say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChannelRead {
    Data(Bytes),
    Closed { exit_code: Option<u32> },
}

/// Local output queued by a reader thread; pending chunks are joined into a burst.
pub struct QueueReader {
    queue: mpsc::Receiver<Result<ChannelRead>>,
    /// What ended the last burst, returned by the next read.
    pending: Option<Result<ChannelRead>>,
}

impl QueueReader {
    fn new(queue: mpsc::Receiver<Result<ChannelRead>>) -> Self { Self { queue, pending: None } }

    pub async fn read(&mut self) -> Result<ChannelRead> {
        let next = match self.pending.take() {
            Some(next) => next,
            None => self.queue.recv().await.unwrap_or_else(|| Err(Error::new(Errc::Closed, "terminal channel is closed"))),
        };
        let Ok(ChannelRead::Data(first)) = next else { return next };
        let (mut rest, mut len) = (Vec::new(), first.len());
        while len < BURST_LIMIT {
            match self.queue.try_recv() {
                Ok(Ok(ChannelRead::Data(bytes))) => {
                    len += bytes.len();
                    rest.push(bytes);
                }
                Ok(other) => {
                    self.pending = Some(other);
                    break;
                }
                Err(_) => break,
            }
        }
        if rest.is_empty() {
            return Ok(ChannelRead::Data(first));
        }
        let mut burst = BytesMut::with_capacity(len);
        burst.extend_from_slice(&first);
        rest.iter().for_each(|chunk| burst.extend_from_slice(chunk));
        Ok(ChannelRead::Data(burst.freeze()))
    }
}

pub enum Reader {
    Local(QueueReader),
    Remote(ShellReader),
}

impl Reader {
    pub async fn read(&mut self) -> Result<ChannelRead> {
        match self {
            Self::Local(reader) => reader.read().await,
            Self::Remote(reader) => Ok(match reader.read().await {
                ShellRead::Data(data) => ChannelRead::Data(data),
                ShellRead::Closed { exit_status } => ChannelRead::Closed { exit_code: exit_status },
            }),
        }
    }
}

/// The input side of a PTY; dropping it hangs up.
pub enum Writer {
    Local(local::LocalWriter),
    Remote(ShellWriter),
}

impl Writer {
    pub async fn write(&mut self, bytes: Bytes) -> Result<()> {
        match self {
            Self::Local(writer) => writer.write(bytes).await,
            Self::Remote(writer) => writer.write(bytes).await,
        }
    }

    pub async fn resize(&mut self, size: GridSize) -> Result<()> {
        match self {
            Self::Local(writer) => writer.resize(size),
            Self::Remote(writer) => writer.resize(size.cols, size.rows).await,
        }
    }

    pub async fn close(&mut self) -> Result<()> {
        match self {
            Self::Local(writer) => {
                writer.kill();
                Ok(())
            }
            Self::Remote(writer) => writer.close().await,
        }
    }
}

/// An open PTY, split so output is read while input is written.
pub struct PtyChannel {
    pub reader: Reader,
    pub writer: Writer,
}

impl std::fmt::Debug for PtyChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("PtyChannel") }
}

/// Opens a PTY on `target`: a local program, or a login shell on a Remote host through `remote`.
pub async fn open(target: Target, size: GridSize, remote: Option<Arc<RemoteService>>) -> Result<PtyChannel> {
    let host = match target {
        Target::Local(shell) => return local::spawn(&shell.cwd, size, portable_pty::CommandBuilder::new_default_prog()),
        Target::Remote { host } => host,
    };
    let remote = remote.ok_or_else(|| Error::new(Errc::Unsupported, "no remote transport is configured"))?;
    let shell = remote.open_shell(&host, size.cols, size.rows).await.map_err(|e| Error::new(e.code, format!("remote host {host}: {}", e.msg)))?;
    Ok(PtyChannel { reader: Reader::Remote(shell.reader), writer: Writer::Remote(shell.writer) })
}
