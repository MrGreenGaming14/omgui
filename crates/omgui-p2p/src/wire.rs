use crate::transport::{RecvHalf, SendHalf, Stream};
use crate::{protocol, refused};
use omgui_util::error::{Errc, Error, Result};
use omgui_trust::Action;
use prost::{Message, Oneof};
use std::future::poll_fn;
use std::pin::Pin;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWrite};

pub const CONTROL: &[u8] = b"omp/control/1";
pub const SESSION: &[u8] = b"omp/session/1";
pub const FOLDER: &[u8] = b"omp/folder/1";
pub const MAX_FRAME_SIZE: usize = 1024 * 1024;

fn timed_out(what: &str) -> Error {
    Error::new(Errc::Timeout, format!("{what} timed out"))
}

pub async fn send<M: Message>(tx: &mut SendHalf, message: &M) -> Result<()> {
    send_checked(tx, message, || Ok(())).await
}

pub async fn send_idle<M: Message>(tx: &mut SendHalf, message: &M, limit: Duration) -> Result<()> {
    tokio::time::timeout(limit, send(tx, message)).await.map_err(|_| timed_out("sending frame"))?
}

pub(crate) async fn send_checked<M: Message>(
    tx: &mut (impl AsyncWrite + Unpin),
    message: &M,
    check: impl Fn() -> Result<()>,
) -> Result<()> {
    let len = message.encoded_len();
    if len == 0 || len > MAX_FRAME_SIZE {
        return Err(protocol(format!("frame of {len} bytes is empty or exceeds {MAX_FRAME_SIZE}")));
    }
    let mut bytes = Vec::with_capacity(4 + len);
    bytes.extend_from_slice(&(len as u32).to_be_bytes());
    message.encode(&mut bytes).map_err(|e| protocol(e.to_string()))?;
    let mut remaining = bytes.as_slice();
    while !remaining.is_empty() {
        let written = poll_fn(|cx| {
            check()?;
            Pin::new(&mut *tx).poll_write(cx, remaining).map_err(omgui_util::error::Error::from)
        }).await?;
        if written == 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
        }
        remaining = &remaining[written..];
    }
    poll_fn(|cx| {
        check()?;
        Pin::new(&mut *tx).poll_flush(cx).map_err(omgui_util::error::Error::from)
    }).await
}

pub(crate) async fn send_checked_idle<M: Message>(
    tx: &mut (impl AsyncWrite + Unpin),
    message: &M,
    check: impl Fn() -> Result<()>,
    limit: Duration,
) -> Result<()> {
    tokio::time::timeout(limit, send_checked(tx, message, check)).await.map_err(|_| timed_out("sending frame"))?
}

pub async fn recv<M: Message + Default>(rx: &mut RecvHalf) -> Result<Option<M>> {
    let mut header = [0u8; 4];
    if rx.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    recv_body(rx, &mut header).await
}

async fn recv_body<M: Message + Default>(rx: &mut RecvHalf, header: &mut [u8; 4]) -> Result<Option<M>> {
    rx.read_exact(&mut header[1..]).await?;
    let len = u32::from_be_bytes(*header) as usize;
    if len == 0 || len > MAX_FRAME_SIZE {
        return Err(protocol(format!("invalid frame size: {len}")));
    }
    let mut data = vec![0; len];
    rx.read_exact(&mut data).await?;
    M::decode(data.as_slice()).map(Some).map_err(|e| protocol(format!("decode: {e}")))
}

pub async fn recv_idle<M: Message + Default>(rx: &mut RecvHalf, limit: Duration) -> Result<Option<M>> {
    tokio::time::timeout(limit, recv(rx)).await.map_err(|_| timed_out("reading frame"))?
}

pub async fn recv_framed_idle<M: Message + Default>(rx: &mut RecvHalf, frame_limit: Duration) -> Result<Option<M>> {
    let mut header = [0u8; 4];
    if rx.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    tokio::time::timeout(frame_limit, recv_body(rx, &mut header)).await.map_err(|_| timed_out("reading frame"))?
}

pub trait Envelope: Message + Default {
    fn ack(error: Option<String>) -> Self;
    fn into_ack(self) -> Result<Self>;
}

pub async fn expect<M: Envelope>(rx: &mut RecvHalf) -> Result<M> {
    recv::<M>(rx).await?.ok_or_else(|| protocol("the stream ended early"))?.into_ack()
}

pub async fn expect_idle<M: Envelope>(rx: &mut RecvHalf, limit: Duration) -> Result<M> {
    recv_idle::<M>(rx, limit).await?.ok_or_else(|| protocol("the stream ended early"))?.into_ack()
}

pub async fn call<Req: Message, Rep: Envelope>(stream: &mut Stream, request: &Req) -> Result<Rep> {
    send(&mut stream.send, request).await?;
    expect(&mut stream.recv).await
}

pub async fn call_idle<Req: Message, Rep: Envelope>(stream: &mut Stream, request: &Req, limit: Duration) -> Result<Rep> {
    send_idle(&mut stream.send, request, limit).await?;
    expect_idle(&mut stream.recv, limit).await
}

macro_rules! messages {
    ($($(#[$meta:meta])* $name:ident { $($(#[$f:meta])* $field:ident: $ty:ty),* $(,)? })*) => {$(
        $(#[$meta])* #[derive(Clone, PartialEq, Message)]
        pub struct $name { $($(#[$f])* pub $field: $ty),* }
    )*};
}

macro_rules! frame {
    ($frame:ident, $body:ident, $name:tt, $tags:tt { $($variant:ident($ty:ty) = $tag:tt),* $(,)? }) => {
        #[derive(Clone, PartialEq, Message)]
        pub struct $frame { #[prost(oneof = $name, tags = $tags)] pub body: Option<$body> }
        #[derive(Clone, PartialEq, Oneof)]
        pub enum $body { $(#[prost(message, tag = $tag)] $variant($ty)),* }
        impl From<$body> for $frame { fn from(body: $body) -> Self { Self { body: Some(body) } } }
        impl Envelope for $frame {
            fn ack(error: Option<String>) -> Self { $body::Ack(Ack { error: error.unwrap_or_default() }).into() }
            fn into_ack(self) -> Result<Self> {
                match self.body {
                    Some($body::Ack(Ack { error })) if !error.is_empty() => Err(refused(error)),
                    None => Err(protocol("empty frame")),
                    _ => Ok(self),
                }
            }
        }
    };
}

messages! {
    Ack { #[prost(string, tag = "1")] error: String }
    ViewSurface { #[prost(string, tag = "1")] uri: String }
    ProtocolVersion { #[prost(string, tag = "1")] name: String, #[prost(uint32, tag = "2")] version: u32 }
    Hello {
        #[prost(string, tag = "1")] app_version: String,
        #[prost(message, repeated, tag = "2")] protocols: Vec<ProtocolVersion>,
        #[prost(string, tag = "3")] name: String,
        #[prost(uint32, tag = "4")] port: u32,
    }
    Presence { #[prost(bool, tag = "1")] online: bool, #[prost(int64, optional, tag = "2")] last_seen_ms: Option<i64> }
    GrantDelivery { #[prost(bytes = "vec", tag = "1")] token: Vec<u8>, #[prost(bytes = "vec", tag = "2")] root: Vec<u8> }
    GrantRenewal { #[prost(bytes = "vec", tag = "1")] grant_id: Vec<u8> }
    GrantRenewalResult { #[prost(bytes = "vec", optional, tag = "1")] token: Option<Vec<u8>>, #[prost(string, tag = "2")] refusal: String }
    GrantRevocation { #[prost(bytes = "vec", tag = "1")] grant_id: Vec<u8> }

    Challenge { #[prost(bytes = "vec", tag = "1")] nonce: Vec<u8> }
    PresentedGrant { #[prost(bytes = "vec", tag = "1")] token: Vec<u8>, #[prost(bytes = "vec", tag = "2")] proof: Vec<u8> }
    Present { #[prost(message, repeated, tag = "1")] grants: Vec<PresentedGrant> }
    ListSessions {}
    SessionEntry {
        #[prost(string, tag = "1")] id: String,
        #[prost(string, tag = "2")] title: String,
        #[prost(string, tag = "3")] harness: String,
        #[prost(int64, tag = "4")] created_ms: i64,
        #[prost(string, repeated, tag = "5")] actions: Vec<String>,
        #[prost(bool, tag = "6")] partial: bool,
        #[prost(uint64, tag = "7")] last_seq: u64,
    }
    SessionList { #[prost(message, repeated, tag = "1")] sessions: Vec<SessionEntry> }
    Seed {
        #[prost(uint64, tag = "1")] source_seq: u64,
        #[prost(message, repeated, tag = "2")] patches: Vec<omgui_bus::proto::Patch>,
        #[prost(string, repeated, tag = "3")] actions: Vec<String>,
    }
    DriveResult {
        #[prost(message, optional, tag = "1")] patch: Option<omgui_bus::proto::Patch>,
        #[prost(uint64, optional, tag = "2")] conflict_current: Option<u64>,
        #[prost(string, tag = "3")] error: String,
    }
    Prompt { #[prost(string, tag = "1")] session: String, #[prost(string, tag = "2")] text: String }
    Answer {
        #[prost(string, tag = "1")] session: String,
        #[prost(uint64, tag = "2")] decision: u64,
        #[prost(string, repeated, tag = "3")] values: Vec<String>,
        #[prost(string, optional, tag = "4")] reason: Option<String>,
    }
    Subscribe { #[prost(string, tag = "1")] session: String, #[prost(uint64, tag = "2")] after_source_seq: u64, #[prost(bool, tag = "3")] supports_continuations: bool }
    WireUpdate { #[prost(uint64, tag = "1")] source_seq: u64, #[prost(message, optional, tag = "2")] patch: Option<omgui_bus::proto::Patch>, #[prost(bool, tag = "3")] more: bool }
    Drive {
        #[prost(string, tag = "1")] session: String,
        #[prost(uint64, tag = "2")] base_seq: u64,
        #[prost(bytes = "vec", tag = "3")] draft: Vec<u8>,
        #[prost(int64, tag = "4")] ts: i64,
    }

    FolderRequest {
        #[prost(string, tag = "1")] op: String,
        #[prost(string, tag = "2")] folder: String,
        #[prost(string, tag = "3")] path: String,
        #[prost(uint64, tag = "4")] size: u64,
        #[prost(bytes = "vec", tag = "5")] data: Vec<u8>,
    }
    WireEntry { #[prost(string, tag = "1")] name: String, #[prost(bool, tag = "2")] dir: bool, #[prost(uint64, tag = "3")] size: u64 }
    FolderReply {
        #[prost(string, tag = "1")] error: String,
        #[prost(bool, tag = "2")] ready: bool,
        #[prost(message, repeated, tag = "3")] entries: Vec<WireEntry>,
        #[prost(bytes = "vec", tag = "4")] data: Vec<u8>,
        #[prost(bool, tag = "5")] done: bool,
    }
}

frame!(ControlFrame, Control, "Control", "1, 2, 3, 4, 5, 6, 7" {
    Hello(Hello) = "1", Presence(Presence) = "2", GrantDelivery(GrantDelivery) = "3", GrantRenewal(GrantRenewal) = "4",
    GrantRenewalResult(GrantRenewalResult) = "5", GrantRevocation(GrantRevocation) = "6", Ack(Ack) = "7",
});

frame!(Frame, Body, "Body", "1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13" {
    Subscribe(Subscribe) = "1", Update(WireUpdate) = "2", Drive(Drive) = "3", Challenge(Challenge) = "4",
    Present(Present) = "5", ListSessions(ListSessions) = "6", SessionList(SessionList) = "7", Seed(Seed) = "8",
    DriveResult(DriveResult) = "9", Prompt(Prompt) = "10", Ack(Ack) = "11", Answer(Answer) = "12",
    ViewSurface(ViewSurface) = "13",
});

impl Envelope for FolderReply {
    fn ack(error: Option<String>) -> Self { Self { done: error.is_some(), ready: error.is_none(), error: error.unwrap_or_default(), ..Self::default() } }
    fn into_ack(self) -> Result<Self> { if self.error.is_empty() { Ok(self) } else { Err(refused(self.error)) } }
}

pub fn replica_patch(dom: &omgui_core::Dom, encoded: omgui_bus::proto::Patch) -> Result<omgui_core::Patch> {
    use omgui_contracts_base::session::{is_opencode_record, shared_text};
    use omgui_core::{Op, Patch, schema::{TEXT, is_host_only_field}};
    let mut patch = Patch::try_from(encoded).map_err(|e| protocol(e.to_string()))?;
    let node = dom.get(patch.node);
    match &mut patch.op {
        Op::Insert { kind, attrs, text, .. } => {
            if is_opencode_record(*kind, attrs) { *text = shared_text(*kind, attrs, text).to_owned(); }
            attrs.retain(|name, _| !is_host_only_field(*kind, name));
        }
        Op::Set { name, value } if node.is_some_and(|n| is_host_only_field(n.kind, name)) => *value = None,
        Op::Set { name, value } if name == TEXT => {
            if let (Some(n), Some(text)) = (node.filter(|n| is_opencode_record(n.kind, &n.attrs)), value.as_ref().and_then(|v| v.as_str())) {
                *value = Some(shared_text(n.kind, &n.attrs, text).into());
            }
        }
        Op::Append { text } => {
            if let Some(n) = node.filter(|n| is_opencode_record(n.kind, &n.attrs)) {
                let complete = format!("{}{text}", n.text);
                patch.op = Op::Set { name: TEXT.into(), value: Some(shared_text(n.kind, &n.attrs, &complete).into()) };
            }
        }
        _ => {}
    }
    Ok(patch)
}

pub fn actions(names: &[String]) -> Vec<Action> { names.iter().filter_map(|a| Action::parse(a)).collect() }

#[cfg(test)]
#[tokio::test]
async fn checked_send_does_not_resume_writing_after_authorization_ends() {
    use crate::refused;
    use std::cell::Cell;

    let (mut tx, mut rx) = tokio::io::duplex(1);
    let allowed = Cell::new(true);
    let reply = FolderReply { data: vec![1, 2, 3], done: true, ..FolderReply::default() };
    {
        let send = send_checked(&mut tx, &reply, || if allowed.get() { Ok(()) } else { Err(refused("grant ended")) });
        tokio::pin!(send);
        assert!(futures::poll!(&mut send).is_pending());
        allowed.set(false);
        assert_eq!(rx.read_u8().await.unwrap(), 0);
        assert_eq!(send.await.unwrap_err().code, omgui_util::error::Errc::Rejected);
    }
    drop(tx);
    assert_eq!(rx.read(&mut [0u8]).await.unwrap(), 0);
}
