//! Local programs on a PTY: a thread reads output chunks, a second reaps the child, and the exit status follows the output.

use crate::terminal::{GridSize, PtyChannel, QueueReader, Reader, Writer};
use bytes::Bytes;
use loa_remote::ShellRead;
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{io::{self, Read, Write}, path::{Path, PathBuf}, sync::{Arc, Mutex}};
use tokio::sync::mpsc;

const READ_CHUNK: usize = 64 * 1024;
/// Chunks buffered toward the pane; when it falls behind, the kernel throttles the program.
const READ_QUEUE: usize = 64;
/// `EIO`: a PTY master's reads fail with it once every slave descriptor is closed.
const EIO: i32 = 5;

/// The user's login shell in `cwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalShell { pub cwd: PathBuf }
impl LocalShell {
    pub fn login_shell(cwd: impl Into<PathBuf>) -> Self { Self { cwd: cwd.into() } }
}

/// The PTY master, shared by the writer and (on Windows) the wait thread; `None` once released.
type Master = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;

fn pty_size(s: GridSize) -> PtySize { PtySize { rows: s.rows, cols: s.cols, pixel_width: s.cell_width.saturating_mul(s.cols), pixel_height: s.cell_height.saturating_mul(s.rows) } }
fn spawn_error(e: impl std::fmt::Display) -> Error { Error::new(Errc::Io, format!("cannot start shell: {e}")) }

pub(super) fn spawn(cwd: &Path, size: GridSize, mut command: CommandBuilder) -> Result<PtyChannel> {
    if !cwd.is_dir() { return Err(Error::new(Errc::NotFound, format!("working directory {} is not a directory", cwd.display()))) }
    let pair = native_pty_system().openpty(pty_size(size)).map_err(spawn_error)?;
    let (reader, writer) = (pair.master.try_clone_reader().map_err(spawn_error)?, pair.master.take_writer().map_err(spawn_error)?);
    command.cwd(cwd);
    for (k, v) in [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")] { command.env(k, v) }
    let mut child = pair.slave.spawn_command(command).map_err(spawn_error)?;
    // The master sees EOF on exit only once this slave end is closed.
    drop(pair.slave);
    let mut killer = child.clone_killer();
    let master: Master = Arc::new(Mutex::new(Some(pair.master)));
    #[cfg(windows)]
    let console = Arc::clone(&master);
    let (exit_tx, exit_rx) = std::sync::mpsc::channel();
    let wait = move || {
        let exit_code = child.wait().ok().filter(|s| s.signal().is_none()).map(|s| s.exit_code());
        // ConPTY keeps its output pipe open after the shell exits; closing the pseudoconsole lets the reader reach EOF.
        #[cfg(windows)]
        {
            let master = console.locked().take();
            drop(master);
        }
        let _ = exit_tx.send(exit_code);
    };
    std::thread::Builder::new().name("loa-pty-wait".into()).spawn(wait).inspect_err(|_| drop(killer.kill()))?;
    let (tx, rx) = mpsc::channel(READ_QUEUE);
    let read = move || {
        read_loop(reader, &tx);
        let exit_code = exit_rx.recv().ok().flatten();
        let _ = tx.blocking_send(Ok(ShellRead::Closed { exit_status: exit_code }));
    };
    std::thread::Builder::new().name("loa-pty".into()).spawn(read).inspect_err(|_| drop(killer.kill()))?;
    let writer = LocalWriter { writer: Arc::new(Mutex::new(writer)), master, killer: Some(killer) };
    Ok(PtyChannel { reader: Reader::Local(QueueReader::new(rx)), writer: Writer::Local(writer) })
}

fn read_loop(mut reader: Box<dyn Read + Send>, tx: &mpsc::Sender<Result<ShellRead>>) {
    // Every read lands in one scratch buffer; each chunk is copied out at its real length.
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

/// A running child's PTY; killing or dropping it hangs up (SIGHUP, like closing a terminal window).
pub struct LocalWriter { writer: Arc<Mutex<Box<dyn Write + Send>>>, master: Master, killer: Option<Box<dyn ChildKiller + Send + Sync>> }
impl Drop for LocalWriter {
    fn drop(&mut self) {
        self.kill();
        // ClosePseudoConsole can wait for its output to drain, which needs the reader this caller may be polling.
        #[cfg(windows)]
        if let Some(master) = self.master.locked().take() {
            let _ = std::thread::Builder::new().name("loa-pty-close".into()).spawn(move || drop(master));
        }
    }
}

impl LocalWriter {
    pub(crate) async fn write(&mut self, bytes: Bytes) -> Result<()> {
        let writer = Arc::clone(&self.writer);
        // A full PTY input buffer blocks, so the write runs off the executor.
        let write = move || { let mut w = writer.locked(); w.write_all(&bytes).and_then(|()| w.flush()) };
        Ok(tokio::task::spawn_blocking(write).await??)
    }
    pub(crate) fn resize(&self, size: GridSize) -> Result<()> {
        let master = self.master.locked();
        let master = master.as_ref().ok_or_else(|| Error::new(Errc::Closed, "terminal channel is closed"))?;
        master.resize(pty_size(size)).map_err(|e| Error::new(Errc::Io, e.to_string()))
    }
    /// Fails only when the child already exited.
    pub(crate) fn kill(&mut self) { let _ = self.killer.take().map(|mut killer| killer.kill()); }
}
