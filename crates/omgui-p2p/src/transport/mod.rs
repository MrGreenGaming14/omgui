mod tcp;

use crate::NodeId;
use futures::future::BoxFuture;
use iroh::endpoint as quic;
use iroh::{EndpointAddr, RelayMode, SecretKey};
use omgui_util::error::{Errc, Error, OrCode, Result, fail};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::task::JoinHandle;

const QUIC_TIMEOUT: Duration = Duration::from_millis(400);
const CLOSE_NO_HANDLER: u32 = 0x404;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransportKind {
    Quic,
    Relay,
    Tcp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RelayConfig {
    #[default]
    Off,
    SelfHosted(String),
}

pub(crate) type SendHalf = Box<dyn AsyncWrite + Send + Unpin>;
pub(crate) type RecvHalf = Box<dyn AsyncRead + Send + Unpin>;

pub struct Stream {
    pub send: SendHalf,
    pub recv: RecvHalf,
}

#[derive(Clone)]
pub(crate) enum Connection {
    Quic(quic::Connection),
    Tcp(Arc<tcp::TcpConnection>),
}

impl Connection {
    pub fn remote(&self) -> NodeId {
        match self {
            Self::Quic(c) => c.remote_id(),
            Self::Tcp(c) => c.peer,
        }
    }

    pub fn alpn(&self) -> &[u8] {
        match self {
            Self::Quic(c) => c.alpn(),
            Self::Tcp(c) => &c.alpn,
        }
    }

    pub fn kind(&self) -> TransportKind {
        match self {
            Self::Quic(c) if c.paths().iter().any(|path| path.is_selected() && path.is_relay()) => TransportKind::Relay,
            Self::Quic(_) => TransportKind::Quic,
            Self::Tcp(_) => TransportKind::Tcp,
        }
    }

    pub async fn open_stream(&self) -> Result<Stream> {
        match self {
            Self::Quic(c) => c.open_bi().await.map(|(send, recv)| Stream { send: Box::new(send), recv: Box::new(recv) }).or_code(Errc::Io),
            Self::Tcp(c) => c.open_stream().await,
        }
    }

    pub async fn accept_stream(&self) -> Result<Stream> {
        match self {
            Self::Quic(c) => c.accept_bi().await.map(|(send, recv)| Stream { send: Box::new(send), recv: Box::new(recv) }).or_code(Errc::Io),
            Self::Tcp(c) => c.accept_stream().await,
        }
    }

    pub fn close(&self, code: u32, reason: &[u8]) {
        match self {
            Self::Quic(c) => c.close(code.into(), reason),
            Self::Tcp(c) => c.close(code, reason),
        }
    }

    pub async fn closed(&self) -> String {
        match self {
            Self::Quic(c) => c.closed().await.to_string(),
            Self::Tcp(c) => c.closed().await,
        }
    }
}

pub(crate) type Handler = Arc<dyn Fn(Connection) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Clone, Default)]
pub(crate) struct Router(pub BTreeMap<Vec<u8>, Handler>);

impl Router {
    fn alpns(&self) -> Vec<Vec<u8>> { self.0.keys().cloned().collect() }

    async fn dispatch(&self, conn: Connection) {
        match self.0.get(conn.alpn()) {
            Some(handler) => handler(conn).await,
            None => conn.close(CLOSE_NO_HANDLER, b"no handler"),
        }
    }
}

fn check_alpn(peer: NodeId, asked: &[u8], got: Option<&[u8]>) -> Result<()> {
    match got {
        Some(got) if got == asked => Ok(()),
        _ => fail(Errc::Io, format!("connecting to {peer}: the peer doesn't serve {}", String::from_utf8_lossy(asked))),
    }
}

pub(crate) struct Net {
    endpoint: quic::Endpoint,
    accept: JoinHandle<()>,
    tcp: tcp::Tcp,
}

impl Drop for Net {
    fn drop(&mut self) { self.accept.abort(); }
}

impl Net {
    pub async fn bind(seed: [u8; 32], bind: SocketAddr, relay: RelayConfig, router: Router) -> Result<Self> {
        let relay = match relay {
            RelayConfig::Off => RelayMode::Disabled,
            RelayConfig::SelfHosted(url) => {
                RelayMode::custom([url.parse::<iroh::RelayUrl>().map_err(|e| Error::new(Errc::InvalidArgument, format!("invalid relay {url:?}: {e}")))?])
            }
        };
        let endpoint = quic::Builder::empty()
            .crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .clear_ip_transports()
            .bind_addr(bind)
            .or_code(Errc::Io)?
            .secret_key(SecretKey::from_bytes(&seed))
            .relay_mode(relay)
            .alpns(router.alpns())
            .bind()
            .await
            .or_code(Errc::Io)?;
        let tcp = tcp::Tcp::bind(seed, bind, router.clone()).await?;
        let listening = endpoint.clone();
        let accept = tokio::spawn(async move {
            while let Some(incoming) = listening.accept().await {
                let router = router.clone();
                tokio::spawn(async move {
                    match incoming.await {
                        Ok(conn) => router.dispatch(Connection::Quic(conn)).await,
                        Err(err) => tracing::debug!(%err, "QUIC handshake failed"),
                    }
                });
            }
        });
        Ok(Self { endpoint, accept, tcp })
    }

    pub fn local_addrs(&self) -> (Vec<SocketAddr>, SocketAddr) { (self.endpoint.bound_sockets(), self.tcp.addr) }

    pub async fn dial(&self, peer: NodeId, hints: &[SocketAddr], alpn: &[u8]) -> Result<Connection> {
        if let Ok(Ok(conn)) = tokio::time::timeout(QUIC_TIMEOUT, self.dial_quic(peer, hints, alpn)).await {
            return Ok(conn);
        }
        self.tcp.dial(peer, hints, alpn).await
    }

    async fn dial_quic(&self, peer: NodeId, hints: &[SocketAddr], alpn: &[u8]) -> Result<Connection> {
        let addr = hints.iter().fold(EndpointAddr::new(peer), |addr, hint| addr.with_ip_addr(*hint));
        let conn = self.endpoint.connect(addr, alpn).await.map_err(|e| Error::new(Errc::Io, format!("connecting to {peer}: {e}")))?;
        if conn.remote_id() != peer {
            conn.close(0x403u32.into(), b"wrong node identity");
            return fail(Errc::Auth, format!("expected node {peer}, the peer proved {}", conn.remote_id()));
        }
        check_alpn(peer, alpn, Some(conn.alpn()))?;
        Ok(Connection::Quic(conn))
    }

    pub async fn dial_any(&self, addr: SocketAddr, alpn: &[u8]) -> Result<Connection> { self.tcp.connect(None, addr, alpn).await }

    pub async fn close(&self) {
        self.endpoint.close().await;
        self.accept.abort();
        self.tcp.listener.abort();
    }
}
