use crate::NodeId;
use crate::transport::{RecvHalf, SendHalf, Stream};
use futures::Future;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Result, fail};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, Sleep};

#[derive(Clone, Debug)]
pub struct LimitsConfig {
    pub max_inbound_connections_per_peer: usize,
    pub max_inbound_connections: usize,
    pub max_inbound_streams_per_peer: usize,
    pub max_inbound_streams: usize,
    pub max_pending_streams_per_peer: usize,
    pub max_pending_streams: usize,
    pub connection_idle_timeout: Duration,
    pub stream_idle_timeout: Duration,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_inbound_connections_per_peer: 16,
            max_inbound_connections: 256,
            max_inbound_streams_per_peer: 32,
            max_inbound_streams: 512,
            max_pending_streams_per_peer: 64,
            max_pending_streams: 1024,
            connection_idle_timeout: Duration::from_secs(60),
            stream_idle_timeout: Duration::from_secs(300),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Limits {
    inner: Arc<LimitsInner>,
}

struct LimitsInner {
    config: LimitsConfig,
    connections: Arc<Budget>,
    streams: Arc<Budget>,
    pending: Arc<Budget>,
}

struct Budget {
    max_global: usize,
    max_peer: usize,
    used: Mutex<Used>,
}

struct Used {
    total: usize,
    peers: HashMap<NodeId, usize>,
}

pub(crate) struct Permit {
    budget: Arc<Budget>,
    peer: NodeId,
}

impl Budget {
    fn new(max_peer: usize, max_global: usize) -> Arc<Self> {
        Arc::new(Self { max_global, max_peer, used: Mutex::new(Used { total: 0, peers: HashMap::new() }) })
    }

    fn try_acquire(self: &Arc<Self>, peer: NodeId, kind: &str) -> Result<Permit> {
        let mut used = self.used.locked();
        let peer_used = used.peers.get(&peer).copied().unwrap_or(0);
        if peer_used >= self.max_peer {
            return fail(Errc::Busy, format!("the peer's inbound {kind} limit is reached"));
        }
        if used.total >= self.max_global {
            return fail(Errc::Busy, format!("the global inbound {kind} limit is reached"));
        }
        used.peers.insert(peer, peer_used + 1);
        used.total += 1;
        Ok(Permit { budget: Arc::clone(self), peer })
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut used = self.budget.used.locked();
        used.total = used.total.saturating_sub(1);
        let remove = match used.peers.get_mut(&self.peer) {
            Some(count) if *count <= 1 => true,
            Some(count) => {
                *count -= 1;
                false
            }
            None => false,
        };
        if remove {
            used.peers.remove(&self.peer);
        }
    }
}

impl Limits {
    pub(crate) fn new(config: LimitsConfig) -> Self {
        let connections = Budget::new(config.max_inbound_connections_per_peer, config.max_inbound_connections);
        let streams = Budget::new(config.max_inbound_streams_per_peer, config.max_inbound_streams);
        let pending = Budget::new(config.max_pending_streams_per_peer, config.max_pending_streams);
        Self { inner: Arc::new(LimitsInner { config, connections, streams, pending }) }
    }

    pub(crate) fn try_acquire_connection(&self, peer: NodeId) -> Result<Permit> {
        self.inner.connections.try_acquire(peer, "connection")
    }

    pub(crate) fn try_acquire_stream(&self, peer: NodeId) -> Result<Permit> {
        self.inner.streams.try_acquire(peer, "stream")
    }

    pub(crate) fn try_acquire_pending(&self, peer: NodeId) -> Result<Permit> {
        self.inner.pending.try_acquire(peer, "pending stream")
    }

    pub(crate) fn connection_idle_timeout(&self) -> Duration {
        self.inner.config.connection_idle_timeout
    }

    pub(crate) fn track(&self, stream: Stream) -> (Stream, IdleDeadline) {
        let activity = Arc::new(Activity::new());
        let Stream { send, recv } = stream;
        let send: SendHalf = Box::new(TrackedSend { inner: send, activity: Arc::clone(&activity) });
        let recv: RecvHalf = Box::new(TrackedRecv { inner: recv, activity: Arc::clone(&activity) });
        (Stream { send, recv }, IdleDeadline::new(activity, self.inner.config.stream_idle_timeout))
    }

    #[cfg(test)]
    pub(crate) fn tracked_peers(&self) -> (usize, usize) {
        (self.inner.connections.used.locked().peers.len(), self.inner.streams.used.locked().peers.len())
    }
}

struct Activity {
    last: Mutex<Instant>,
}

impl Activity {
    fn new() -> Self {
        Self { last: Mutex::new(Instant::now()) }
    }

    fn touch(&self) {
        *self.last.locked() = Instant::now();
    }

    fn last(&self) -> Instant {
        *self.last.locked()
    }
}

struct TrackedSend {
    inner: SendHalf,
    activity: Arc<Activity>,
}

impl AsyncWrite for TrackedSend {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_write(cx, buf);
        if matches!(&result, Poll::Ready(Ok(written)) if *written > 0) {
            this.activity.touch();
        }
        result
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

struct TrackedRecv {
    inner: RecvHalf,
    activity: Arc<Activity>,
}

impl AsyncRead for TrackedRecv {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let result = Pin::new(&mut this.inner).poll_read(cx, buf);
        if matches!(&result, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            this.activity.touch();
        }
        result
    }
}

pub(crate) struct IdleDeadline {
    activity: Arc<Activity>,
    idle: Duration,
    seen: Instant,
    sleep: Pin<Box<Sleep>>,
}

impl IdleDeadline {
    fn new(activity: Arc<Activity>, idle: Duration) -> Self {
        let seen = activity.last();
        Self { activity, idle, seen, sleep: Box::pin(tokio::time::sleep_until(seen + idle)) }
    }
}

impl Future for IdleDeadline {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let last = this.activity.last();
        if last != this.seen {
            this.seen = last;
            this.sleep.as_mut().reset(last + this.idle);
        }
        this.sleep.as_mut().poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::pending;
    use omgui_trust::PublicKey;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn peer(byte: u8) -> NodeId {
        PublicKey([byte; 32])
    }

    fn duplex_pair(buffer: usize) -> (Stream, Stream) {
        let (a_rx, b_tx) = tokio::io::duplex(buffer);
        let (b_rx, a_tx) = tokio::io::duplex(buffer);
        (Stream { send: Box::new(a_tx), recv: Box::new(a_rx) }, Stream { send: Box::new(b_tx), recv: Box::new(b_rx) })
    }

    #[test]
    fn per_peer_and_global_work_budgets_refuse_overload_and_release_cleanly() {
        let limits = Limits::new(LimitsConfig {
            max_inbound_connections_per_peer: 2,
            max_inbound_connections: 3,
            max_inbound_streams_per_peer: 2,
            max_inbound_streams: 4,
            ..LimitsConfig::default()
        });
        let (a, b, c) = (peer(1), peer(2), peer(3));
        let a1 = limits.try_acquire_connection(a).unwrap();
        let a2 = limits.try_acquire_connection(a).unwrap();
        assert_eq!(limits.try_acquire_connection(a).err().unwrap().code, Errc::Busy);
        let b1 = limits.try_acquire_connection(b).unwrap();
        assert_eq!(limits.try_acquire_connection(c).err().unwrap().code, Errc::Busy);
        drop(a1);
        let c1 = limits.try_acquire_connection(c).unwrap();
        drop((a2, b1, c1));
        assert_eq!(limits.tracked_peers(), (0, 0));
        assert!(limits.try_acquire_connection(a).is_ok());
    }

    #[test]
    fn busy_peer_cannot_starve_unrelated_peers_and_releases_on_drop() {
        let limits = Limits::new(LimitsConfig {
            max_inbound_streams_per_peer: 2,
            max_inbound_streams: 4,
            ..LimitsConfig::default()
        });
        let (busy, other) = (peer(1), peer(2));
        let busy_a = limits.try_acquire_stream(busy).unwrap();
        let busy_b = limits.try_acquire_stream(busy).unwrap();
        assert_eq!(limits.try_acquire_stream(busy).err().unwrap().code, Errc::Busy);
        let other_a = limits.try_acquire_stream(other).unwrap();
        let other_b = limits.try_acquire_stream(other).unwrap();
        assert_eq!(limits.tracked_peers(), (0, 2));
        drop((busy_a, busy_b));
        assert_eq!(limits.tracked_peers(), (0, 1));
        let resumed = limits.try_acquire_stream(busy).unwrap();
        drop((other_a, other_b));
        assert_eq!(limits.tracked_peers(), (0, 1));
        drop(resumed);
        assert_eq!(limits.tracked_peers(), (0, 0));
    }

    #[tokio::test]
    async fn aborted_stream_work_releases_its_permit() {
        let limits = Limits::new(LimitsConfig {
            max_inbound_streams_per_peer: 1,
            max_inbound_streams: 1,
            ..LimitsConfig::default()
        });
        let peer = peer(1);
        let permit = limits.try_acquire_stream(peer).unwrap();
        let task = tokio::spawn(async move {
            let _permit = permit;
            pending::<()>().await;
        });
        assert_eq!(limits.try_acquire_stream(peer).err().unwrap().code, Errc::Busy);
        task.abort();
        let _ = task.await;
        assert!(limits.try_acquire_stream(peer).is_ok());
    }

    #[tokio::test]
    async fn idle_stream_deadline_cleans_up_while_activity_keeps_a_stream_alive() {
        let limits = Limits::new(LimitsConfig { stream_idle_timeout: Duration::from_millis(200), ..LimitsConfig::default() });
        let (mut client, server) = duplex_pair(1024);
        let (mut tracked, mut idle) = limits.track(server);
        let reader = tokio::spawn(async move {
            let mut buf = [0u8; 16];
            let mut total = 0usize;
            while let Ok(n) = tracked.recv.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                total += n;
            }
            total
        });
        for _ in 0..5 {
            client.send.write_all(b"x").await.unwrap();
            tokio::select! {
                _ = &mut idle => panic!("an active stream reached its idle deadline"),
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
        tokio::time::timeout(Duration::from_secs(2), &mut idle).await.expect("an idle stream reached its deadline");
        drop(client);
        assert_eq!(reader.await.unwrap(), 5);
    }

    #[tokio::test]
    async fn stream_timeout_releases_the_peer_budget() {
        let limits = Limits::new(LimitsConfig {
            max_inbound_streams_per_peer: 1,
            max_inbound_streams: 1,
            stream_idle_timeout: Duration::from_millis(40),
            ..LimitsConfig::default()
        });
        let peer = peer(1);
        let permit = limits.try_acquire_stream(peer).unwrap();
        let (mut client, server) = duplex_pair(64);
        let (mut tracked, mut idle) = limits.track(server);
        let limits_for_task = limits.clone();
        let task = tokio::spawn(async move {
            let _permit = permit;
            tokio::select! {
                _ = &mut idle => {}
                _ = tokio::io::copy(&mut tracked.recv, &mut tracked.send) => {}
            }
        });
        assert_eq!(limits_for_task.try_acquire_stream(peer).err().unwrap().code, Errc::Busy);
        tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
        assert!(limits_for_task.try_acquire_stream(peer).is_ok());
        let _ = client.send.shutdown().await;
    }
}
