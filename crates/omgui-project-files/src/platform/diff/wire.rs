use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, FdFlags, fcntl_setfd};
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer, SendAncillaryMessage,
    SendFlags, recvmsg, send, sendmsg,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub(super) const MAX_REQUEST: usize = 64 * 1024;
pub(super) const MAX_REPLY: usize = 1024 * 1024;
const MARKER: u8 = b'F';
const CONTROL_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DiffKind {
    Directory,
    File,
    Link,
    Special,
}

impl DiffKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Directory => "directory",
            Self::File => "file",
            Self::Link => "link",
            Self::Special => "special",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Row {
    pub(super) name: String,
    pub(super) kind: DiffKind,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub(super) enum Request {
    Start { root: String },
    Directory { segments: Vec<String> },
    List { segments: Vec<String>, limit: usize },
    Open { segments: Vec<String> },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub(super) enum Reply {
    Ready,
    RootRefused { message: String },
    Failed { message: String },
    Ok,
    Missing,
    Refused { message: String },
    Rows { rows: Vec<Row>, more: bool },
}

pub(super) fn protocol(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("protocol error: {reason}"))
}

pub(super) struct Channel<'fd> {
    fd: BorrowedFd<'fd>,
    deadline: Option<Instant>,
}

impl<'fd> Channel<'fd> {
    pub(super) fn new(fd: BorrowedFd<'fd>, deadline: Option<Instant>) -> Self {
        Self { fd, deadline }
    }

    fn expired(&self) -> io::Result<()> {
        match self.deadline {
            Some(deadline) if Instant::now() >= deadline => Err(io::Error::new(io::ErrorKind::TimedOut, "timed out")),
            _ => Ok(()),
        }
    }

    fn wait(&self, flags: PollFlags) -> io::Result<()> {
        let Some(deadline) = self.deadline else { return Ok(()) };
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
            }
            let timeout = Timespec { tv_sec: left.as_secs() as _, tv_nsec: left.subsec_nanos() as _ };
            let mut fds = [PollFd::new(&self.fd, flags)];
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) | Err(Errno::INTR) => {}
                Ok(_) => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(super) fn send_frame(&self, value: &impl Serialize, cap: usize) -> io::Result<()> {
        self.send_payload(&serde_json::to_vec(value)?, cap)
    }

    pub(super) fn send_payload(&self, payload: &[u8], cap: usize) -> io::Result<()> {
        if payload.len() > cap {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame exceeds its size limit"));
        }
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        let mut rest = frame.as_slice();
        while !rest.is_empty() {
            self.expired()?;
            match send(self.fd, rest, SendFlags::empty()) {
                Ok(sent) => rest = &rest[sent..],
                Err(Errno::AGAIN) => self.wait(PollFlags::OUT)?,
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub(super) fn recv_frame<T: DeserializeOwned>(&self, cap: usize) -> io::Result<Option<T>> {
        let mut length = [0; 4];
        if !self.recv_exact(&mut length, true)? {
            return Ok(None);
        }
        let length = u32::from_be_bytes(length) as usize;
        if length > cap {
            return Err(protocol("frame exceeds its size limit"));
        }
        let mut payload = vec![0; length];
        self.recv_exact(&mut payload, false)?;
        serde_json::from_slice(&payload).map(Some).map_err(|_| protocol("malformed frame"))
    }

    fn recv_exact(&self, buffer: &mut [u8], end_allowed: bool) -> io::Result<bool> {
        let mut filled = 0;
        while filled < buffer.len() {
            self.expired()?;
            let (received, fds, truncated) = match self.recv(&mut buffer[filled..]) {
                Ok(result) => result,
                Err(Errno::AGAIN) => {
                    self.wait(PollFlags::IN)?;
                    continue;
                }
                Err(Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            };
            if truncated || !fds.is_empty() {
                return Err(protocol("unexpected descriptor"));
            }
            if received == 0 {
                if filled == 0 && end_allowed {
                    return Ok(false);
                }
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            filled += received;
        }
        Ok(true)
    }

    fn recv(&self, buffer: &mut [u8]) -> Result<(usize, Vec<OwnedFd>, bool), Errno> {
        let mut space = [MaybeUninit::<u8>::uninit(); CONTROL_BYTES];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let message = recvmsg(self.fd, &mut [IoSliceMut::new(buffer)], &mut control, RecvFlags::empty())?;
        let mut fds = Vec::new();
        for ancillary in control.drain() {
            if let RecvAncillaryMessage::ScmRights(received) = ancillary {
                for fd in received {
                    fcntl_setfd(&fd, FdFlags::CLOEXEC)?;
                    fds.push(fd);
                }
            }
        }
        Ok((message.bytes, fds, message.flags.contains(ReturnFlags::CTRUNC)))
    }

    pub(super) fn send_marker(&self, fd: BorrowedFd<'_>) -> io::Result<()> {
        let fds = [fd];
        let mut space = [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
            return Err(io::Error::other("descriptor does not fit its control buffer"));
        }
        loop {
            self.expired()?;
            match sendmsg(self.fd, &[IoSlice::new(&[MARKER])], &mut control, SendFlags::empty()) {
                Ok(1) => return Ok(()),
                Ok(_) | Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => self.wait(PollFlags::OUT)?,
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(super) fn recv_marker(&self) -> io::Result<OwnedFd> {
        loop {
            self.expired()?;
            let mut byte = [0];
            match self.recv(&mut byte) {
                Ok((0, ..)) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok((_, mut fds, truncated)) => {
                    if truncated || byte != [MARKER] || fds.len() != 1 {
                        return Err(protocol("malformed descriptor marker"));
                    }
                    return Ok(fds.pop().expect("one descriptor"));
                }
                Err(Errno::AGAIN) => self.wait(PollFlags::IN)?,
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}
