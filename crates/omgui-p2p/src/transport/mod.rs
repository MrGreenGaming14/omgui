use crate::BuiltinTailscaleState;
use omgui_settings_api::TailscaleSettings;
use crate::discovery::{Availability, NearbyPeer, NearbySource};
use crate::protocols::{PeerQuota, QuotaReservation, ResourceLimits};
use crate::wire;
use crate::{NodeId, protocol};
use data_encoding::{BASE64, HEXLOWER, HEXLOWER_PERMISSIVE};
use futures::future::BoxFuture;
use omgui_net::NetdClient;
use omgui_util_api::error::{Errc, Error, OrCode, Result};
use omgui_util_api::LockExt;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::BTreeMap;
use tokio::io::{AsyncRead, AsyncWrite};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{Semaphore, broadcast, mpsc, watch};
use tokio::task::JoinHandle;

const CLOSE_NO_HANDLER: u32 = 0x404;
const CLOSE_BUSY: u32 = 0x503;
const INBOUND_QUEUE: usize = 64;
const MAX_CLOSED: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransportKind {
    Quic,
    Tcp,
    TailscaleDirect,
    TailscaleRelay,
}

fn parse_kind(text: Option<&str>) -> Option<TransportKind> {
    match text {
        Some("quic") => Some(TransportKind::Quic),
        Some("tcp") => Some(TransportKind::Tcp),
        Some("tailscale_direct") => Some(TransportKind::TailscaleDirect),
        Some("tailscale_relay") => Some(TransportKind::TailscaleRelay),
        _ => None,
    }
}

pub(crate) type SendHalf = Box<dyn AsyncWrite + Send + Unpin>;
pub(crate) type RecvHalf = Box<dyn AsyncRead + Send + Unpin>;

pub struct Stream {
    pub send: SendHalf,
    pub recv: RecvHalf,
}

pub(crate) enum Discovery {
    Nearby(NearbyPeer),
    Mdns(Availability),
    Tailscale(BuiltinTailscaleState),
    TailscalePeers,
}

pub(crate) type OnDiscovery = Arc<dyn Fn(Discovery) + Send + Sync>;

pub(crate) struct Bound {
    pub udp: Vec<SocketAddr>,
    pub tcp: SocketAddr,
    pub mdns: Availability,
}

#[derive(Clone)]
pub(crate) struct Connection {
    inner: Arc<ConnectionInner>,
}

struct QueuedStream {
    stream: Stream,
    _pending: QuotaReservation,
}

struct ConnectionInner {
    netd: Arc<NetdClient>,
    conn_id: u64,
    peer: NodeId,
    alpn: Vec<u8>,
    kind: TransportKind,
    remote_addr: Option<SocketAddr>,
    inbound: tokio::sync::Mutex<mpsc::Receiver<QueuedStream>>,
    done: watch::Sender<Option<String>>,
    _permit: Option<QuotaReservation>,
}

#[derive(Clone)]
struct Link {
    peer: NodeId,
    streams: mpsc::Sender<QueuedStream>,
    done: watch::Sender<Option<String>>,
}

#[derive(Default)]
struct ConnState {
    conns: Mutex<BTreeMap<u64, Link>>,
    closed_ids: Mutex<BTreeMap<u64, String>>,
}

struct InboundBudget {
    conns: Arc<PeerQuota>,
    pending_streams: Arc<PeerQuota>,
    attach_timeout: Duration,
}

pub(crate) struct BindOptions<'a> {
    pub bind: SocketAddr,
    pub mdns: bool,
    pub name: &'a str,
    pub limits: &'a ResourceLimits,
}

impl Connection {
    fn open(
        netd: Arc<NetdClient>,
        conn_id: u64,
        peer: NodeId,
        alpn: Vec<u8>,
        (kind, remote_addr): (TransportKind, Option<SocketAddr>),
        state: &ConnState,
        permit: Option<QuotaReservation>,
    ) -> Self {
        let (streams, inbound) = mpsc::channel(INBOUND_QUEUE);
        let (done, _) = watch::channel(None);
        let reason = state.closed_ids.locked().remove(&conn_id);
        if let Some(reason) = reason {
            done.send_replace(Some(reason));
        } else {
            state.conns.locked().insert(conn_id, Link { peer, streams, done: done.clone() });
        }
        Self {
            inner: Arc::new(ConnectionInner {
                netd,
                conn_id,
                peer,
                alpn,
                kind,
                remote_addr,
                inbound: tokio::sync::Mutex::new(inbound),
                done,
                _permit: permit,
            }),
        }
    }

    pub fn remote(&self) -> NodeId { self.inner.peer }

    pub fn alpn(&self) -> &[u8] { &self.inner.alpn }

    pub fn kind(&self) -> TransportKind { self.inner.kind }
    pub fn remote_addr(&self) -> Option<SocketAddr> { self.inner.remote_addr }
    pub(crate) fn closed_watch(&self) -> watch::Receiver<Option<String>> { self.inner.done.subscribe() }

    pub async fn open_stream(&self) -> Result<Stream> {
        let resp: Value = self.inner.netd.call("p2p.open_stream", &json!({ "conn_id": self.inner.conn_id }))
            .await.map_err(|e| omgui_util_api::error::err(e.code, format!("opening a stream on {}: {}", self.inner.peer, e.message)))?;
        let token = hex16(resp.get("stream_token").and_then(Value::as_str).ok_or_else(|| protocol("p2p.open_stream returned no stream_token"))?)?;
        let (recv, send) = self.inner.netd.open_data_stream(token).await.map_err(|e| omgui_util_api::error::err(e.code, format!("connecting the stream pipe: {}", e.message)))?;
        Ok(Stream { send, recv })
    }

    pub async fn accept_stream(&self) -> Result<Stream> {
        let mut inbound = self.inner.inbound.lock().await;
        let mut done = self.inner.done.subscribe();
        loop {
            tokio::select! {
                stream = inbound.recv() => match stream {
                    Some(queued) => return Ok(queued.stream),
                    None => return Err(closed()),
                },
                changed = done.changed() => {
                    if changed.is_err() || done.borrow_and_update().is_some() {
                        return Err(closed());
                    }
                }
            }
        }
    }

    pub fn close(&self, code: u32, reason: &[u8]) {
        let reason = String::from_utf8_lossy(reason);
        self.inner.done.send_replace(Some(format!("{code}: {reason}")));
        spawn_best_effort(close_conn(self.inner.netd.clone(), self.inner.conn_id, code, Cow::Owned(reason.into_owned())));
    }

}

impl Drop for ConnectionInner {
    fn drop(&mut self) {
        if self.done.borrow().is_none() {
            spawn_best_effort(close_conn(self.netd.clone(), self.conn_id, 0, Cow::Borrowed("connection handles dropped")));
        }
    }
}

async fn close_conn(netd: Arc<NetdClient>, conn_id: u64, code: u32, reason: Cow<'static, str>) {
    if let Err(error) = netd.call::<_, Value>("p2p.close_conn", &json!({ "conn_id": conn_id, "code": code, "reason": reason })).await {
        tracing::debug!(%error, "closing connection {} failed", conn_id);
    }
}

fn spawn_best_effort(future: impl Future<Output = ()> + Send + 'static) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(future);
    }
}

pub(crate) type Handler = Arc<dyn Fn(Connection) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Clone, Default)]
pub(crate) struct Router(pub BTreeMap<Vec<u8>, Handler>);

impl Router {
    async fn dispatch(&self, conn: Connection) {
        match self.0.get(conn.alpn()) {
            Some(handler) => handler(conn).await,
            None => conn.close(CLOSE_NO_HANDLER, b"no handler"),
        }
    }
}

fn alpn_text(label: &[u8]) -> Result<&str> {
    std::str::from_utf8(label).or_code(Errc::InvalidArgument)
}

fn availability(state: &str, reason: &str) -> Availability {
    match state {
        "off" => Availability::Off("turned off".into()),
        "active" => Availability::Active("announcing and browsing on the LAN".into()),
        "failed" => Availability::Failed(reason.to_owned()),
        _ => Availability::Failed(format!("unknown mDNS state {state:?}")),
    }
}

fn parse_peer(value: &Value) -> Option<NearbyPeer> {
    let key = value.get("peer_hex").and_then(Value::as_str).and_then(|hex| NodeId::from_hex(hex).ok())?;
    let addresses = value.get("addresses").and_then(Value::as_array)?
        .iter().filter_map(|addr| addr.as_str().and_then(|text| text.parse().ok())).collect();
    let source = match value.get("source").and_then(Value::as_str) {
        Some("tailscale") => NearbySource::Tailscale,
        _ => NearbySource::Mdns,
    };
    let name = value.get("name").and_then(Value::as_str).filter(|name| !name.is_empty()).map(str::to_owned);
    Some(NearbyPeer::new(key, source, name, addresses))
}

fn parse_addr(value: Option<&Value>) -> Result<SocketAddr> {
    let text = value.and_then(Value::as_str).ok_or_else(|| protocol("missing address"))?;
    text.parse().map_err(|e| omgui_util_api::error::err(Errc::Protocol, format!("invalid address {text:?}: {e}")))
}

fn parse_addrs(value: Option<&Value>) -> Result<Vec<SocketAddr>> {
    let array = value.and_then(Value::as_array).ok_or_else(|| protocol("missing address list"))?;
    array.iter().map(|value| parse_addr(Some(value))).collect()
}

fn hex16(text: &str) -> Result<[u8; 16]> {
    let bytes = HEXLOWER_PERMISSIVE.decode(text.as_bytes()).map_err(|e| omgui_util_api::error::err(Errc::Protocol, format!("invalid hex {text:?}: {e}")))?;
    bytes.try_into().map_err(|_| omgui_util_api::error::err(Errc::Protocol, format!("expected 32 hex characters, got {}", text.len())))
}

fn closed() -> Error {
    omgui_util_api::error::err(Errc::Closed, "the connection ended")
}

fn try_reserve_inbound(
    pending_streams: &Arc<PeerQuota>,
    link: &Link,
) -> Option<(QuotaReservation, mpsc::OwnedPermit<QueuedStream>)> {
    if link.done.borrow().is_some() {
        return None;
    }
    let queue_permit = link.streams.clone().try_reserve_owned().ok()?;
    let pending = pending_streams.try_reserve(link.peer, 1).ok()?;
    Some((pending, queue_permit))
}

async fn run_events(
    netd: Arc<NetdClient>,
    mut events: broadcast::Receiver<omgui_net::Event>,
    router: Router,
    on_discovery: OnDiscovery,
    state: Arc<ConnState>,
    inbound: InboundBudget,
) {
    let rejects = Arc::new(Semaphore::new(16));
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::warn!(skipped, "dropped netd events; resetting tracked peer links");
                for (_, link) in std::mem::take(&mut *state.conns.locked()) {
                    link.done.send_replace(Some("network event stream overflowed".into()));
                }
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => break,
        };
        match event.name.as_str() {
            "p2p.inbound_conn" => {
                let Some(conn_id) = event.data.get("conn_id").and_then(Value::as_u64) else { continue };
                let Some(peer) = event.data.get("peer_hex").and_then(Value::as_str).and_then(|hex| NodeId::from_hex(hex).ok()) else { continue };
                let Some(kind) = parse_kind(event.data.get("transport_kind").and_then(Value::as_str)) else { continue };
                let alpn = event.data.get("alpn").and_then(Value::as_str).unwrap_or_default().as_bytes().to_vec();
                let remote_addr = event.data.get("remote_addr").and_then(Value::as_str).and_then(|a| a.parse().ok());
                let permit = match inbound.conns.try_reserve(peer, 1) {
                    Ok(permit) => permit,
                    Err(_) => {
                        if let Ok(permit) = Arc::clone(&rejects).try_acquire_owned() {
                            let netd = netd.clone();
                            let timeout = inbound.attach_timeout;
                            spawn_best_effort(async move {
                                let _permit = permit;
                                let _ = tokio::time::timeout(timeout, close_conn(netd, conn_id, CLOSE_BUSY, Cow::Borrowed("busy"))).await;
                            });
                        }
                        continue;
                    }
                };
                let conn = Connection::open(netd.clone(), conn_id, peer, alpn, (kind, remote_addr), &state, Some(permit));
                let router = router.clone();
                tokio::spawn(async move { router.dispatch(conn).await });
            }
            "p2p.inbound_stream" => {
                let Some(conn_id) = event.data.get("conn_id").and_then(Value::as_u64) else { continue };
                let Some(token) = event.data.get("stream_token").and_then(Value::as_str).and_then(|hex| hex16(hex).ok()) else { continue };
                let Some(link) = state.conns.locked().get(&conn_id).cloned() else { continue };
                let Some((pending, permit)) = try_reserve_inbound(&inbound.pending_streams, &link) else { continue };
                let netd = netd.clone();
                let timeout = inbound.attach_timeout;
                tokio::spawn(async move {
                    match tokio::time::timeout(timeout, netd.open_data_stream(token)).await {
                        Ok(Ok((recv, send))) => {
                            let _ = permit.send(QueuedStream { stream: Stream { send, recv }, _pending: pending });
                        }
                        Ok(Err(error)) => tracing::debug!(%error, "inbound stream pipe failed"),
                        Err(_) => tracing::debug!("inbound stream pipe attach timed out"),
                    }
                });
            }
            "p2p.conn_closed" => {
                let Some(conn_id) = event.data.get("conn_id").and_then(Value::as_u64) else { continue };
                let reason = event.data.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned();
                let link = state.conns.locked().remove(&conn_id);
                match link {
                    Some(link) => _ = link.done.send_replace(Some(reason)),
                    None => {
                        let mut closed = state.closed_ids.locked();
                        if !closed.contains_key(&conn_id) && closed.len() >= MAX_CLOSED
                            && let Some(&oldest) = closed.keys().next() {
                                closed.remove(&oldest);
                            }
                        _ = closed.insert(conn_id, reason);
                    }
                }
            }
            "p2p.nearby_peer" => match parse_peer(&event.data) {
                Some(peer) => on_discovery(Discovery::Nearby(peer)),
                None => tracing::debug!(data = %event.data, "unparsable nearby peer"),
            },
            "tsnet.state_changed" => {
                if let Ok(status) = serde_json::from_value(event.data) {
                    on_discovery(Discovery::Tailscale(status));
                }
            }
            "tsnet.peers_changed" => on_discovery(Discovery::TailscalePeers),
            "p2p.mdns_status" => {
                let state = event.data.get("state").and_then(Value::as_str).unwrap_or_default();
                let reason = event.data.get("reason").and_then(Value::as_str).unwrap_or_default();
                on_discovery(Discovery::Mdns(availability(state, reason)));
            }
            _ => {}
        }
    }
}

pub(crate) struct Net {
    netd: Arc<NetdClient>,
    state: Arc<ConnState>,
    events: JoinHandle<()>,
    closed: AtomicBool,
}

impl Drop for Net {
    fn drop(&mut self) {
        self.events.abort();
        if *self.closed.get_mut() {
            return;
        }
        let netd = self.netd.clone();
        spawn_best_effort(async move {
            if let Err(error) = netd.call::<_, Value>("p2p.stop", &json!({})).await {
                tracing::debug!(%error, "stopping p2p failed");
            }
        });
    }
}

impl Net {
    pub async fn bind(
        netd: Arc<NetdClient>,
        identity: &dyn omgui_bus_api::trust::Authority<NodeId>,
        options: BindOptions<'_>,
        router: Router,
        on_discovery: OnDiscovery,
    ) -> Result<(Self, Bound)> {
        let cert = BASE64.encode(&identity.self_signed_tls_cert_der());
        let alpns = router.0.keys().map(|label| alpn_text(label)).collect::<Result<Vec<_>>>()?;
        let events = netd.subscribe_events();
        let resp: Value = netd.call("p2p.bind", &json!({
            "bind_addr": options.bind.to_string(),
            "pubkey_hex": HEXLOWER.encode(&identity.public_key().0),
            "cert_der_b64": cert,
            "alpns": alpns,
            "mdns": options.mdns,
            "name": options.name,
        })).await?;
        let udp = parse_addrs(resp.get("udp"))?;
        let tcp = parse_addr(resp.get("tcp"))?;
        let status = resp.get("mdns_status").ok_or_else(|| protocol("p2p.bind returned no mdns_status"))?;
        let mdns = availability(
            status.get("state").and_then(Value::as_str).unwrap_or_default(),
            status.get("reason").and_then(Value::as_str).unwrap_or_default(),
        );
        let state = Arc::new(ConnState::default());
        let inbound = InboundBudget {
            conns: PeerQuota::new(options.limits.max_inbound_conns_per_peer, options.limits.max_inbound_conns_global, "inbound connection"),
            pending_streams: PeerQuota::new(options.limits.max_pending_streams_per_peer, options.limits.max_pending_streams_global, "pending stream"),
            attach_timeout: options.limits.handshake_idle_timeout,
        };
        let events = tokio::spawn(run_events(
            netd.clone(),
            events,
            router,
            on_discovery,
            state.clone(),
            inbound,
        ));
        Ok((Self { netd, state, events, closed: AtomicBool::new(false) }, Bound { udp, tcp, mdns }))
    }

    pub async fn dial(&self, peer: NodeId, hints: &[SocketAddr], alpn: &[u8]) -> Result<Connection> {
        let hint_strs: Vec<String> = hints.iter().map(|addr| addr.to_string()).collect();
        let label = alpn_text(alpn)?;
        let resp: Value = self.netd.call("p2p.dial", &json!({
            "peer_hex": HEXLOWER.encode(peer.as_bytes()),
            "hints": hint_strs,
            "alpn": label,
        })).await.map_err(|e| omgui_util_api::error::err(e.code, format!("connecting to {peer}: {}", e.message)))?;
        let conn_id = resp.get("conn_id").and_then(Value::as_u64).ok_or_else(|| protocol("p2p.dial returned no conn_id"))?;
        let got = resp.get("peer_hex").and_then(Value::as_str).and_then(|hex| NodeId::from_hex(hex).ok()).ok_or_else(|| protocol("p2p.dial returned no peer"))?;
        let alpn = resp.get("alpn").and_then(Value::as_str).unwrap_or_default().as_bytes().to_vec();
        let kind = parse_kind(resp.get("transport_kind").and_then(Value::as_str))
            .ok_or_else(|| protocol("p2p.dial returned an unknown transport kind"))?;
        Ok(Connection::open(self.netd.clone(), conn_id, got, alpn, (kind, None), &self.state, None))
    }

    pub async fn scan_tailscale(&self, cli: Option<&Path>, port: u16) -> Result<Vec<NearbyPeer>> {
        let peers: Value = self.netd.call("p2p.scan_tailscale", &json!({
            "cli_path": cli.map(Path::to_string_lossy),
            "port": port,
            "alpn": String::from_utf8_lossy(wire::CONTROL),
        })).await?;
        let array = peers.as_array().ok_or_else(|| protocol("p2p.scan_tailscale returned no list"))?;
        let mut found = Vec::with_capacity(array.len());
        for peer in array {
            if let Some(peer) = parse_peer(peer) {
                found.push(peer);
            }
        }
        Ok(found)
    }

    pub async fn tsnet_start(&self, dir: &Path, settings: &TailscaleSettings, auth_key: Option<String>, port: u16) -> Result<()> {
        self.netd.call::<_, Value>("tsnet.start", &json!({
            "state_dir": dir,
            "hostname": settings.hostname,
            "auth_key": auth_key,
            "p2p_port": port,
            "ssh_routing": settings.ssh_routing,
        })).await.map(drop)
    }

    pub async fn tsnet_stop(&self) -> Result<()> {
        self.netd.call::<_, Value>("tsnet.stop", &json!({})).await.map(drop)
    }

    pub async fn web_start(&self, mode: &str, port: u16, token: &str) -> Result<String> {
        let args = json!({ "mode": mode, "port": port, "token": token });
        let resp: Value = tokio::time::timeout(std::time::Duration::from_secs(75), self.netd.call("web.start", &args))
            .await.map_err(|_| omgui_util_api::error::err(Errc::Timeout, "starting the web app timed out"))??;
        resp.get("url").and_then(Value::as_str).filter(|url| url.starts_with("https://")).map(str::to_owned)
            .ok_or_else(|| protocol("web.start returned no HTTPS url"))
    }

    pub async fn web_stop(&self) -> Result<()> {
        tokio::time::timeout(std::time::Duration::from_secs(5), self.netd.call::<_, Value>("web.stop", &json!({})))
            .await.map_err(|_| omgui_util_api::error::err(Errc::Timeout, "stopping the web app timed out"))?.map(drop)
    }

    pub async fn tsnet_logout(&self) -> Result<()> {
        self.netd.call::<_, Value>("tsnet.logout", &json!({})).await.map(drop)
    }

    pub async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Err(error) = self.netd.call::<_, Value>("p2p.stop", &json!({})).await {
            tracing::debug!(%error, "stopping p2p failed");
        }
        let links = std::mem::take(&mut *self.state.conns.locked());
        for (_, link) in links {
            link.done.send_replace(Some("stopped".to_owned()));
        }
        self.events.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_trust::NodeIdentity;

    fn dummy_stream() -> Stream {
        let (a_rx, a_tx) = tokio::io::duplex(1024);
        Stream { send: Box::new(a_tx), recv: Box::new(a_rx) }
    }

    #[tokio::test]
    async fn pending_inbound_attach_and_queue_are_bounded_with_peer_isolation() {
        let pending_streams = PeerQuota::new(2, 3, "pending stream");
        let peer_a = NodeIdentity::generate().unwrap().public_key();
        let peer_b = NodeIdentity::generate().unwrap().public_key();

        let (tx_a1, mut rx_a1) = mpsc::channel(INBOUND_QUEUE);
        let (tx_a2, mut rx_a2) = mpsc::channel(INBOUND_QUEUE);
        let (tx_b, mut rx_b) = mpsc::channel(INBOUND_QUEUE);
        let (done_a, _) = watch::channel(None);
        let (done_b, _) = watch::channel(None);

        let link_a1 = Link { peer: peer_a, streams: tx_a1, done: done_a.clone() };
        let link_a2 = Link { peer: peer_a, streams: tx_a2, done: done_a.clone() };
        let link_b = Link { peer: peer_b, streams: tx_b, done: done_b };

        let (pending_a1, permit_a1) = try_reserve_inbound(&pending_streams, &link_a1).unwrap();
        let (pending_a2, permit_a2) = try_reserve_inbound(&pending_streams, &link_a2).unwrap();
        permit_a2.send(QueuedStream { stream: dummy_stream(), _pending: pending_a2 });
        assert!(try_reserve_inbound(&pending_streams, &link_a1).is_none());
        assert!(try_reserve_inbound(&pending_streams, &link_a2).is_none());
        assert_eq!(pending_streams.used(), (2, 1));

        let (pending_b, permit_b) = try_reserve_inbound(&pending_streams, &link_b).unwrap();
        assert!(try_reserve_inbound(&pending_streams, &link_b).is_none());
        assert_eq!(pending_streams.used(), (3, 2));

        drop((pending_a1, permit_a1));
        assert_eq!(pending_streams.peer_used(&peer_a), 1);
        drop(rx_a2.recv().await.unwrap());
        assert_eq!(pending_streams.peer_used(&peer_a), 0);

        permit_b.send(QueuedStream { stream: dummy_stream(), _pending: pending_b });
        drop(rx_b.recv().await.unwrap());
        assert!(matches!(rx_a1.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        assert_eq!(pending_streams.used(), (0, 0));

        done_a.send_replace(Some("closed".into()));
        assert!(try_reserve_inbound(&pending_streams, &link_a1).is_none());
    }
}
