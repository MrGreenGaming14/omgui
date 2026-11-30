//! `omp/control/1`: hellos both ways, then one request (presence, grant delivery, renewal or
//! revocation) from the dialer and its answer. Any node may open it; it never makes a peer.

use crate::node::Node;
use crate::transport::{Connection, Stream};
use crate::wire::{self, Control, ControlFrame, Envelope, GrantRenewal, GrantRenewalResult, Presence};
use crate::{NodeId, protocol, refused};
use loa_trust::{GrantId, PublicKey};
use loa_util::error::{Errc, Error, Result};
use loa_util::time::now_ms;
use std::net::SocketAddr;
use std::time::Duration;

async fn hello(node: &Node, conn: &Connection, stream: &mut Stream) -> Result<()> {
    let Some(Control::Hello(hello)) = wire::call::<_, ControlFrame>(stream, &ControlFrame::from(Control::Hello(node.hello()))).await?.body else {
        return Err(protocol("first control frame must be hello"));
    };
    if hello.app_version.is_empty() || hello.protocols.iter().any(|p| p.name.is_empty() || p.version == 0) {
        return Err(protocol("invalid peer hello"));
    }
    node.observe(conn.remote(), &hello, conn.kind());
    Ok(())
}

/// The dialer's side of one request on an open connection.
pub(crate) async fn call(node: &Node, conn: &Connection, request: Control) -> Result<Control> {
    let mut stream = conn.open_stream().await?;
    hello(node, conn, &mut stream).await?;
    let answer: ControlFrame = wire::call(&mut stream, &ControlFrame::from(request)).await?;
    answer.body.ok_or_else(|| protocol("empty answer"))
}

pub(crate) fn presence() -> Control { Control::Presence(Presence { online: true, last_seen_ms: Some(now_ms()) }) }

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream) -> Result<()> {
    let peer = conn.remote();
    hello(&node, &conn, &mut stream).await?;
    let Some(ControlFrame { body: Some(request) }) = wire::recv(&mut stream.recv).await? else { return Ok(()) };
    let grants = &node.0.grants;
    let id = |bytes: Vec<u8>| GrantId(String::from_utf8_lossy(&bytes).into_owned());
    let result = match request {
        // The hello already marked a saved peer online.
        Control::Presence(_) => Ok(()),
        Control::GrantDelivery(delivery) => grants.receive(peer, &delivery.token, &delivery.root),
        Control::GrantRevocation(revocation) => grants.revoked_by(peer, &id(revocation.grant_id)),
        Control::GrantRenewal(renewal) => {
            // Only a final answer is a refusal; any other failure ends the stream so the holder retries.
            let (token, refusal) = match grants.store.renew(&grants.identity, &id(renewal.grant_id), &PublicKey::from(peer), now_ms()) {
                Ok(issued) => (Some(issued.token), String::new()),
                Err(error) if matches!(error.code, Errc::NotFound | Errc::PermissionDenied) => (None, error.msg),
                Err(error) => return Err(error),
            };
            return wire::send(&mut stream.send, &ControlFrame::from(Control::GrantRenewalResult(GrantRenewalResult { token, refusal }))).await;
        }
        _ => Err(protocol("not a request")),
    };
    if result.is_ok() {
        node.changed();
    }
    wire::send(&mut stream.send, &ControlFrame::ack(result.err().map(|e| e.to_string()))).await?;
    Ok(tokio::io::AsyncWriteExt::shutdown(&mut stream.send).await?)
}

/// The node that answers the control handshake over TCP at `address`; a bare connect proves nothing.
pub(crate) async fn probe(node: &Node, address: SocketAddr) -> Option<NodeId> {
    let net = node.network().ok()?;
    let wait = Duration::from_secs(3);
    let conn = tokio::time::timeout(wait, net.dial_any(address, wire::CONTROL)).await.ok()?.ok()?;
    let answered = tokio::time::timeout(wait, call(node, &conn, presence())).await;
    conn.close(0, b"done");
    matches!(answered, Ok(Ok(_))).then(|| conn.remote())
}

/// A fresh token for a held grant from its issuer; the issuer's refusal is [`Errc::Rejected`], anything else retries.
pub(crate) async fn renew(node: Node, issuer: PublicKey, grant: GrantId) -> Result<Vec<u8>> {
    let issuer = NodeId::try_from(issuer).map_err(|e| refused(format!("issuer key: {e}")))?;
    let request = Control::GrantRenewal(GrantRenewal { grant_id: grant.as_str().as_bytes().to_vec() });
    match node.control_call(issuer, request).await {
        Ok(Control::GrantRenewalResult(GrantRenewalResult { token: Some(token), .. })) => Ok(token),
        Ok(Control::GrantRenewalResult(result)) => Err(refused(result.refusal)),
        Ok(other) => Err(protocol(format!("unexpected answer {other:?}"))),
        Err(error) => Err(Error::new(Errc::Io, error.msg)),
    }
}
