pub mod control;
pub mod extra;
pub mod folder;
pub mod session;

use crate::NodeId;
use crate::auth::DEFAULT_MAX_INACTIVE_PEERS;
use crate::node::{Inner, Node};
use crate::transport::{Connection, Handler, SendHalf, Stream};
use crate::wire::{self, Envelope};
use futures::FutureExt;
use futures::future::BoxFuture;
use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct ResourceLimits {
    pub max_inbound_conns_per_peer: usize,
    pub max_inbound_conns_global: usize,
    pub max_pending_streams_per_peer: usize,
    pub max_pending_streams_global: usize,
    pub max_streams_per_peer: usize,
    pub max_streams_global: usize,
    pub max_blocking_jobs_per_peer: usize,
    pub max_blocking_jobs_global: usize,
    pub max_transfer_bytes_per_peer: usize,
    pub max_transfer_bytes_global: usize,
    pub max_folder_list_entries: usize,
    pub max_folder_list_bytes: usize,
    pub max_folder_list_frame_bytes: usize,
    pub max_inactive_grant_peers: usize,
    pub handshake_idle_timeout: Duration,
    pub io_idle_timeout: Duration,
    pub overload_reply_timeout: Duration,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_inbound_conns_per_peer: 32,
            max_inbound_conns_global: 256,
            max_pending_streams_per_peer: 16,
            max_pending_streams_global: 128,
            max_streams_per_peer: 16,
            max_streams_global: 128,
            max_blocking_jobs_per_peer: 16,
            max_blocking_jobs_global: 128,
            max_transfer_bytes_per_peer: 24 * 1024 * 1024,
            max_transfer_bytes_global: 64 * 1024 * 1024,
            max_folder_list_entries: 4096,
            max_folder_list_bytes: 4 * 1024 * 1024,
            max_folder_list_frame_bytes: 512 * 1024,
            max_inactive_grant_peers: DEFAULT_MAX_INACTIVE_PEERS,
            handshake_idle_timeout: Duration::from_secs(15),
            io_idle_timeout: Duration::from_secs(30),
            overload_reply_timeout: Duration::from_millis(50),
        }
    }
}

#[derive(Default)]
struct QuotaState {
    global_used: usize,
    per_peer: HashMap<NodeId, usize>,
}

pub(crate) struct PeerQuota {
    per_peer_limit: usize,
    global_limit: usize,
    resource: &'static str,
    state: Mutex<QuotaState>,
}

impl PeerQuota {
    pub fn new(per_peer_limit: usize, global_limit: usize, resource: &'static str) -> Arc<Self> {
        Arc::new(Self {
            per_peer_limit,
            global_limit,
            resource,
            state: Mutex::default(),
        })
    }

    pub fn try_reserve(self: &Arc<Self>, peer: NodeId, amount: usize) -> Result<QuotaReservation> {
        if amount > 0 {
            let mut state = self.state.locked();
            Self::check_and_commit(&mut state, peer, amount, self.per_peer_limit, self.global_limit, self.resource)?;
        }
        Ok(QuotaReservation { quota: Arc::clone(self), peer, amount })
    }

    fn check_and_commit(
        state: &mut QuotaState,
        peer: NodeId,
        additional: usize,
        per_peer_limit: usize,
        global_limit: usize,
        resource: &'static str,
    ) -> Result<()> {
        let peer_used = state.per_peer.get(&peer).copied().unwrap_or(0);
        if peer_used.checked_add(additional).is_none_or(|next| next > per_peer_limit) {
            return Err(omgui_util_api::error::err(Errc::Busy, format!("server busy; peer {resource} limit reached")));
        }
        if state.global_used.checked_add(additional).is_none_or(|next| next > global_limit) {
            return Err(omgui_util_api::error::err(Errc::Busy, format!("server busy; global {resource} limit reached")));
        }
        state.global_used += additional;
        *state.per_peer.entry(peer).or_insert(0) += additional;
        Ok(())
    }

    #[cfg(test)]
    pub fn used(&self) -> (usize, usize) {
        let state = self.state.locked();
        (state.global_used, state.per_peer.len())
    }

    #[cfg(test)]
    pub fn peer_used(&self, peer: &NodeId) -> usize {
        self.state.locked().per_peer.get(peer).copied().unwrap_or(0)
    }
}

pub(crate) struct QuotaReservation {
    quota: Arc<PeerQuota>,
    peer: NodeId,
    amount: usize,
}

impl QuotaReservation {
    pub fn grow(&mut self, additional: usize) -> Result<()> {
        if additional == 0 {
            return Ok(());
        }
        let mut state = self.quota.state.locked();
        PeerQuota::check_and_commit(
            &mut state,
            self.peer,
            additional,
            self.quota.per_peer_limit,
            self.quota.global_limit,
            self.quota.resource,
        )?;
        self.amount += additional;
        Ok(())
    }
}

impl Drop for QuotaReservation {
    fn drop(&mut self) {
        if self.amount == 0 {
            return;
        }
        let mut state = self.quota.state.locked();
        state.global_used = state.global_used.saturating_sub(self.amount);
        if let Some(used) = state.per_peer.get_mut(&self.peer) {
            *used = used.saturating_sub(self.amount);
            if *used == 0 {
                state.per_peer.remove(&self.peer);
            }
        }
    }
}

pub(crate) struct ProtocolState {
    pub streams: Arc<PeerQuota>,
    pub blocking_jobs: Arc<PeerQuota>,
    pub transfer_memory: Arc<PeerQuota>,
}

impl ProtocolState {
    pub fn new(limits: &ResourceLimits) -> Self {
        Self {
            streams: PeerQuota::new(limits.max_streams_per_peer, limits.max_streams_global, "stream"),
            blocking_jobs: PeerQuota::new(limits.max_blocking_jobs_per_peer, limits.max_blocking_jobs_global, "blocking work"),
            transfer_memory: PeerQuota::new(limits.max_transfer_bytes_per_peer, limits.max_transfer_bytes_global, "transfer memory"),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum OverloadReply {
    Control,
    Frame,
}

impl OverloadReply {
    async fn send(self, tx: &mut SendHalf, reason: &str) -> Result<()> {
        match self {
            Self::Control => wire::send(tx, &wire::ControlFrame::ack(Some(reason.to_owned()))).await,
            Self::Frame => wire::send(tx, &wire::Frame::ack(Some(reason.to_owned()))).await,
        }
    }
}

pub(crate) struct Protocol {
    pub label: &'static [u8],
    pub overload: OverloadReply,
    pub serve: fn(Node, Connection, Stream) -> BoxFuture<'static, Result<()>>,
}

pub(crate) static PROTOCOLS: &[Protocol] = &[
    Protocol { label: wire::CONTROL, overload: OverloadReply::Control, serve: |node, conn, stream| control::serve(node, conn, stream).boxed() },
    Protocol { label: wire::SESSION, overload: OverloadReply::Frame, serve: |node, conn, stream| session::serve(node, conn, stream).boxed() },
    Protocol { label: wire::FOLDER, overload: OverloadReply::Frame, serve: |node, conn, stream| folder::serve(node, conn, stream).boxed() },
];

pub(crate) async fn open(node: &Node, peer: NodeId, label: &[u8], opening: &impl prost::Message) -> Result<(Connection, Stream)> {
    let timeout = node.0.config.limits.handshake_idle_timeout;
    let conn = node.dial(peer, label).await?;
    node.peer_connected(peer);
    let mut stream = tokio::time::timeout(timeout, conn.open_stream())
        .await
        .map_err(|_| omgui_util_api::error::err(Errc::Timeout, "opening the stream timed out"))??;
    let handshake = async {
        wire::send_idle(&mut stream.send, opening, timeout).await?;
        tokio::time::timeout(timeout, node.0.grants.present(peer, &mut stream))
            .await
            .map_err(|_| omgui_util_api::error::err(Errc::Timeout, "presenting grants timed out"))??;
        Ok::<(), Error>(())
    };
    if let Err(error) = handshake.await {
        conn.close(0, b"handshake failed");
        return Err(error);
    }
    Ok((conn, stream))
}

pub(crate) fn handler<F>(node: Weak<Inner>, overload: OverloadReply, serve: F) -> Handler
where F: Fn(Node, Connection, Stream) -> BoxFuture<'static, Result<()>> + Send + Sync + 'static {
    let serve = Arc::new(serve);
    Arc::new(move |conn: Connection| {
        let (node, serve) = (node.clone(), Arc::clone(&serve));
        async move {
            while let Ok(mut stream) = conn.accept_stream().await {
                let Some(inner) = node.upgrade() else { return };
                let peer = conn.remote();
                let permit = match inner.protocols.streams.try_reserve(peer, 1) {
                    Ok(permit) => permit,
                    Err(error) => {
                        let timeout = inner.config.limits.overload_reply_timeout;
                        let _ = tokio::time::timeout(timeout, overload.send(&mut stream.send, &error.message)).await;
                        continue;
                    }
                };
                let (serve, conn) = (Arc::clone(&serve), conn.clone());
                tokio::spawn(async move {
                    let _permit = permit;
                    let node = Node(inner);
                    if conn.alpn() != wire::CONTROL {
                        node.peer_connected(peer);
                    }
                    if let Err(error) = serve(node, conn, stream).await {
                        tracing::debug!(%peer, %error, "peer stream ended");
                    }
                });
            }
        }
        .boxed()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_trust::NodeIdentity;

    #[test]
    fn peer_quota_bounds_per_peer_before_global_without_starving_unrelated_peers() {
        let quota = PeerQuota::new(2, 4, "stream");
        let peer_a = NodeIdentity::generate().unwrap().public_key();
        let peer_b = NodeIdentity::generate().unwrap().public_key();

        let a1 = quota.try_reserve(peer_a, 1).unwrap();
        let a2 = quota.try_reserve(peer_a, 1).unwrap();
        let err = quota.try_reserve(peer_a, 1).err().unwrap();
        assert_eq!(err.code, Errc::Busy);
        assert!(err.message.contains("peer"), "{err:?}");

        let b1 = quota.try_reserve(peer_b, 1).unwrap();
        let b2 = quota.try_reserve(peer_b, 1).unwrap();
        let err = quota.try_reserve(peer_b, 1).err().unwrap();
        assert_eq!(err.code, Errc::Busy);
        assert_eq!(quota.used(), (4, 2));

        drop((a1, a2, b1, b2));
        assert_eq!(quota.used(), (0, 0));
        assert_eq!(quota.peer_used(&peer_a), 0);
        assert_eq!(quota.peer_used(&peer_b), 0);
    }

    #[test]
    fn quota_reservation_grow_checks_per_peer_before_global_atomically() {
        let quota = PeerQuota::new(100, 150, "transfer memory");
        let peer_a = NodeIdentity::generate().unwrap().public_key();
        let peer_b = NodeIdentity::generate().unwrap().public_key();

        let mut a = quota.try_reserve(peer_a, 60).unwrap();
        let _b = quota.try_reserve(peer_b, 80).unwrap();
        assert_eq!(a.grow(20).unwrap_err().code, Errc::Busy);
        assert_eq!(quota.peer_used(&peer_a), 60);
        assert_eq!(quota.used(), (140, 2));
        a.grow(10).unwrap();
        assert_eq!(quota.peer_used(&peer_a), 70);
        assert_eq!(quota.used(), (150, 2));
    }
}
