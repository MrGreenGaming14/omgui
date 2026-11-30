//! One `omp/surface/1` connection: a reliable stream plus size-limited unreliable datagrams (as QUIC gives),
//! and an in-memory pair.

use crate::OrErr;
use crate::proto::protocol;
use crate::proto::wire::StreamMessage;
use bytes::{Buf, Bytes, BytesMut};
use loa_util::error::{Errc, Result, fail};
use prost::Message;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Mutex, mpsc};

/// The datagrams of a connection; `max: None` carries none (the TCP fallback).
pub struct Datagrams {
    max: Option<usize>,
    tx: mpsc::Sender<Bytes>,
    rx: Mutex<mpsc::Receiver<Bytes>>,
}

impl Datagrams {
    /// Largest datagram `send` accepts right now; `None` without datagrams.
    pub fn max_size(&self) -> Option<usize> {
        self.max
    }

    /// Queues one datagram; a full send buffer drops it silently. Too large is `Errc::InvalidArgument`.
    pub fn send(&self, datagram: Bytes) -> Result<()> {
        let Some(max) = self.max else { return fail(Errc::Unsupported, "the connection does not carry datagrams") };
        if datagram.len() > max {
            return fail(Errc::InvalidArgument, format!("datagram of {} bytes exceeds the {max} byte limit", datagram.len()));
        }
        match self.tx.try_send(datagram) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => fail(Errc::Closed, "the connection is closed"),
        }
    }

    /// The next datagram. Cancel safe: dropping the future loses no datagram.
    pub async fn recv(&self) -> Result<Bytes> {
        if self.max.is_none() {
            return fail(Errc::Unsupported, "the connection does not carry datagrams");
        }
        let next = self.rx.lock().await.recv().await;
        next.ok_or_else(|| loa_util::error::Error::new(Errc::Closed, "the connection is closed"))
    }
}

pub type BoxReader = Box<dyn AsyncRead + Send + Unpin>;
pub type BoxWriter = Box<dyn AsyncWrite + Send + Unpin>;

pub struct Transport {
    pub reader: BoxReader,
    pub writer: BoxWriter,
    pub datagrams: Arc<Datagrams>,
}

impl Transport {
    pub(crate) fn into_messages(self) -> (MessageReader, MessageWriter, Arc<Datagrams>) {
        let reader = MessageReader { inner: self.reader, buf: BytesMut::new() };
        (reader, MessageWriter { inner: self.writer, buf: Vec::new() }, self.datagrams)
    }
}

/// Two connected in-memory transports; `max_datagram: None` is the TCP fallback.
pub fn memory_pair(max_datagram: Option<usize>) -> (Transport, Transport) {
    let end = |stream: tokio::io::DuplexStream, tx, rx| {
        let (read, write) = tokio::io::split(stream);
        let datagrams = Arc::new(Datagrams { max: max_datagram, tx, rx: Mutex::new(rx) });
        Transport { reader: Box::new(read), writer: Box::new(write), datagrams }
    };
    let (a, b) = tokio::io::duplex(256 * 1024);
    let ((a_tx, b_rx), (b_tx, a_rx)) = (mpsc::channel(1024), mpsc::channel(1024));
    (end(a, a_tx, a_rx), end(b, b_tx, b_rx))
}

/// Largest stream message accepted: a whole frame on the TCP fallback.
const MAX_STREAM_MESSAGE: usize = 64 * 1024 * 1024;

/// Reads length delimited [`StreamMessage`]s. `next` is cancel safe.
pub(crate) struct MessageReader {
    inner: BoxReader,
    buf: BytesMut,
}

impl MessageReader {
    /// `None` at a clean end of stream.
    pub async fn next(&mut self) -> Result<Option<StreamMessage>> {
        loop {
            let mut wanted = 8 * 1024;
            if let Some(last) = self.buf.iter().take(10).position(|byte| byte & 0x80 == 0) {
                let len = prost::decode_length_delimiter(&self.buf[..]).or_err(Errc::Parse)?;
                if len > MAX_STREAM_MESSAGE {
                    return Err(protocol(format!("{len} bytes exceed the {MAX_STREAM_MESSAGE} byte limit")));
                }
                let prefix = last + 1;
                if self.buf.len() >= prefix + len {
                    self.buf.advance(prefix);
                    return Ok(Some(StreamMessage::decode(self.buf.split_to(len).freeze()).or_err(Errc::Parse)?));
                }
                wanted = wanted.max(prefix + len - self.buf.len());
            } else if self.buf.len() >= 10 {
                return Err(protocol("message length prefix is not a varint"));
            }
            self.buf.reserve(wanted);
            if self.inner.read_buf(&mut self.buf).await? == 0 {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
        }
    }
}

/// Writes length delimited [`StreamMessage`]s, reusing one buffer.
pub(crate) struct MessageWriter {
    inner: BoxWriter,
    buf: Vec<u8>,
}

impl MessageWriter {
    pub async fn send(&mut self, msg: impl Into<StreamMessage>) -> Result<()> {
        self.buf.clear();
        msg.into().encode_length_delimited(&mut self.buf).or_err(Errc::Internal)?;
        self.inner.write_all(&self.buf).await?;
        Ok(self.inner.flush().await?)
    }

    pub async fn finish(&mut self) -> Result<()> {
        Ok(self.inner.shutdown().await?)
    }
}
