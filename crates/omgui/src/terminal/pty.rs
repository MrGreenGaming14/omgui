use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use bytes::{Bytes, BytesMut};
use omgui_remote::{RemoteService, ShellRead, ShellReader, ShellWriter};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::mpsc;

use super::Target;

const BURST_LIMIT: usize = 256 * 1024;
const READ_CHUNK: usize = 64 * 1024;
const READ_QUEUE: usize = 64;
const EIO: i32 = 5;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSize { pub cols: u16, pub rows: u16, pub cell_width: u16, pub cell_height: u16 }
impl Default for GridSize { fn default() -> Self { Self { cols: 80, rows: 24, cell_width: 0, cell_height: 0 } } }
pub enum Reader {
    Local { queue: mpsc::Receiver<Result<ShellRead>>, pending: Option<Result<ShellRead>> },
    Remote(ShellReader),
}

impl Reader {
    async fn read(&mut self) -> Result<ShellRead> {
        let (queue, pending) = match self {
            Self::Remote(reader) => return Ok(reader.read().await),
            Self::Local { queue, pending } => (queue, pending),
        };
        let next = match pending.take() {
            Some(next) => next,
            None => queue.recv().await.unwrap_or_else(|| Err(Error::new(Errc::Closed, "terminal channel is closed"))),
        };
        let Ok(ShellRead::Data(first)) = next else { return next };
        let (mut burst, mut joined) = (BytesMut::new(), false);
        while (if joined { burst.len() } else { first.len() }) < BURST_LIMIT {
            match queue.try_recv() {
                Ok(Ok(ShellRead::Data(bytes))) => {
                    if !joined { burst.extend_from_slice(&first); joined = true; }
                    burst.extend_from_slice(&bytes);
                }
                Ok(other) => {
                    *pending = Some(other);
                    break;
                }
                Err(_) => break,
            }
        }
        Ok(ShellRead::Data(if joined { burst.freeze() } else { first }))
    }
}

pub enum Writer { Local(LocalWriter), Remote(ShellWriter) }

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

pub struct PtyChannel { pub reader: Reader, pub writer: Writer }
impl std::fmt::Debug for PtyChannel { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("PtyChannel") } }
pub async fn open(target: Target, size: GridSize, remote: Arc<RemoteService>) -> Result<PtyChannel> {
    let host = match target {
        Target::Local(cwd) => return spawn(&cwd, size, CommandBuilder::new_default_prog()),
        Target::Remote(host) => host,
    };
    let shell = remote.open_shell(&host, size.cols, size.rows).await.map_err(|e| Error::new(e.code, format!("remote host {host}: {}", e.msg)))?;
    Ok(PtyChannel { reader: Reader::Remote(shell.reader), writer: Writer::Remote(shell.writer) })
}

pub fn read_stream(reader: Reader) -> impl futures::Stream<Item = Result<ShellRead, String>> + Send {
    futures::stream::unfold(Some(reader), |reader| async move {
        let mut reader = reader?;
        let read = reader.read().await.map_err(|e| e.to_string());
        let more = matches!(read, Ok(ShellRead::Data(_)));
        Some((read, more.then_some(reader)))
    })
}

type Master = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;
fn pty_size(s: GridSize) -> PtySize { PtySize { rows: s.rows, cols: s.cols, pixel_width: s.cell_width.saturating_mul(s.cols), pixel_height: s.cell_height.saturating_mul(s.rows) } }
fn spawn_error(e: impl std::fmt::Display) -> Error { Error::new(Errc::Io, format!("cannot start shell: {e}")) }

fn spawn(cwd: &Path, size: GridSize, mut command: CommandBuilder) -> Result<PtyChannel> {
    if !cwd.is_dir() { return Err(Error::new(Errc::NotFound, format!("working directory {} is not a directory", cwd.display()))) }
    let pair = native_pty_system().openpty(pty_size(size)).map_err(spawn_error)?;
    let (reader, writer) = (pair.master.try_clone_reader().map_err(spawn_error)?, pair.master.take_writer().map_err(spawn_error)?);
    command.cwd(cwd);
    for (k, v) in [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")] { command.env(k, v) }
    let mut child = pair.slave.spawn_command(command).map_err(spawn_error)?;
    drop(pair.slave);
    let mut killer = child.clone_killer();
    let master: Master = Arc::new(Mutex::new(Some(pair.master)));
    #[cfg(windows)]
    let console = Arc::clone(&master);
    let (exit_tx, exit_rx) = std::sync::mpsc::channel();
    let wait = move || {
        let exit_code = child.wait().ok().filter(|s| s.signal().is_none()).map(|s| s.exit_code());
        #[cfg(windows)]
        drop(console.locked().take());
        let _ = exit_tx.send(exit_code);
    };
    std::thread::Builder::new().name("omgui-pty-wait".into()).spawn(wait).inspect_err(|_| drop(killer.kill()))?;
    let (tx, rx) = mpsc::channel(READ_QUEUE);
    let read = move || {
        read_loop(reader, &tx);
        let _ = tx.blocking_send(Ok(ShellRead::Closed { exit_status: exit_rx.recv().ok().flatten() }));
    };
    std::thread::Builder::new().name("omgui-pty".into()).spawn(read).inspect_err(|_| drop(killer.kill()))?;
    let writer = LocalWriter { writer: Arc::new(Mutex::new(writer)), master, killer: Some(killer) };
    Ok(PtyChannel { reader: Reader::Local { queue: rx, pending: None }, writer: Writer::Local(writer) })
}

fn read_loop(mut reader: Box<dyn Read + Send>, tx: &mpsc::Sender<Result<ShellRead>>) {
    let mut scratch = vec![0u8; READ_CHUNK];
    loop {
        let chunk = match reader.read(&mut scratch) {
            Ok(0) => return,
            Ok(n) => Ok(ShellRead::Data(Bytes::copy_from_slice(&scratch[..n]))),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.raw_os_error() == Some(EIO) => return,
            Err(e) => Err(e.into()),
        };
        let failed = chunk.is_err();
        if tx.blocking_send(chunk).is_err() || failed { return }
    }
}

pub struct LocalWriter { writer: Arc<Mutex<Box<dyn Write + Send>>>, master: Master, killer: Option<Box<dyn ChildKiller + Send + Sync>> }

impl Drop for LocalWriter {
    fn drop(&mut self) {
        self.kill();
        #[cfg(windows)]
        if let Some(master) = self.master.locked().take() { let _ = std::thread::Builder::new().name("omgui-pty-close".into()).spawn(move || drop(master)); }
    }
}

impl LocalWriter {
    async fn write(&mut self, bytes: Bytes) -> Result<()> {
        let writer = Arc::clone(&self.writer);
        let write = move || { let mut w = writer.locked(); w.write_all(&bytes).and_then(|()| w.flush()) };
        Ok(tokio::task::spawn_blocking(write).await??)
    }
    fn resize(&self, size: GridSize) -> Result<()> {
        let master = self.master.locked();
        let master = master.as_ref().ok_or_else(|| Error::new(Errc::Closed, "terminal channel is closed"))?;
        master.resize(pty_size(size)).map_err(|e| Error::new(Errc::Io, e.to_string()))
    }
    fn kill(&mut self) { let _ = self.killer.take().map(|mut killer| killer.kill()); }
}
