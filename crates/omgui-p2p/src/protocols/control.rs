use crate::node::Node;
use crate::transport::{Connection, Stream};
use crate::wire::{self, Control, ControlFrame, Envelope, GrantRenewal, GrantRenewalResult, Presence};
use crate::{protocol, refused};
use omgui_bus_api::trust::GrantId;
use omgui_id::PublicKey;
use omgui_util_api::error::{Errc, Result};
use omgui_util_api::time::now_ms;

async fn hello(node: &Node, conn: &Connection, stream: &mut Stream) -> Result<()> {
    let limit = node.0.config.limits.handshake_idle_timeout;
    let Some(Control::Hello(hello)) = wire::call_idle::<_, ControlFrame>(stream, &ControlFrame::from(Control::Hello(node.hello())), limit).await?.body else {
        return Err(protocol("first control frame must be hello"));
    };
    if hello.app_version.is_empty() || hello.protocols.iter().any(|p| p.name.is_empty() || p.version == 0) {
        return Err(protocol("invalid peer hello"));
    }
    node.observe(conn.remote(), &hello, conn.kind(), conn.remote_addr());
    Ok(())
}

pub(crate) async fn call(node: &Node, conn: &Connection, request: Control) -> Result<Control> {
    let limit = node.0.config.limits.io_idle_timeout;
    let mut stream = conn.open_stream().await?;
    hello(node, conn, &mut stream).await?;
    let answer: ControlFrame = wire::call_idle(&mut stream, &ControlFrame::from(request), limit).await?;
    answer.body.ok_or_else(|| protocol("empty answer"))
}

pub(crate) fn presence() -> Control { Control::Presence(Presence { online: true, last_seen_ms: Some(now_ms()) }) }

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream) -> Result<()> {
    let mut closed = conn.closed_watch();
    tokio::select! {
        biased;
        _ = closed.wait_for(Option::is_some) => Err(omgui_util_api::error::err(Errc::Cancelled, "control stream closed")),
        result = serve_inner(&node, &conn, &mut stream) => result,
    }
}

async fn serve_inner(node: &Node, conn: &Connection, stream: &mut Stream) -> Result<()> {
    let peer = conn.remote();
    let limits = &node.0.config.limits;
    hello(node, conn, stream).await?;
    node.peer_connected(peer);
    let Some(ControlFrame { body: Some(request) }) = wire::recv_idle(&mut stream.recv, limits.handshake_idle_timeout).await? else { return Ok(()) };
    let grants = &node.0.grants;
    let id = |bytes: Vec<u8>| GrantId(String::from_utf8_lossy(&bytes).into_owned());
    let result = match request {
        Control::Presence(_) => Ok(()),
        Control::GrantDelivery(delivery) => grants.receive(peer, &delivery.token, &delivery.root),
        Control::GrantRevocation(revocation) => grants.revoked_by(peer, &id(revocation.grant_id)),
        Control::GrantRenewal(renewal) => {
            let (token, refusal) = match grants.store.renew(&id(renewal.grant_id), &peer, grants.access.now_ms()) {
                Ok(issued) => (Some(issued.token), String::new()),
                Err(error) if matches!(error.code, Errc::NotFound | Errc::PermissionDenied) => (None, error.message),
                Err(error) => return Err(error),
            };
            return wire::send_idle(&mut stream.send, &ControlFrame::from(Control::GrantRenewalResult(GrantRenewalResult { token, refusal })), limits.io_idle_timeout).await;
        }
        _ => Err(protocol("not a request")),
    };
    if result.is_ok() {
        node.changed();
    }
    wire::send_idle(&mut stream.send, &ControlFrame::ack(result.err().map(|e| e.to_string())), limits.io_idle_timeout).await?;
    let _ = tokio::time::timeout(limits.io_idle_timeout, tokio::io::AsyncWriteExt::shutdown(&mut stream.send)).await;
    Ok(())
}

pub(crate) async fn renew(node: Node, issuer: PublicKey, grant: GrantId) -> Result<Vec<u8>> {
    let request = Control::GrantRenewal(GrantRenewal { grant_id: grant.as_str().as_bytes().to_vec() });
    match node.control_call(issuer, request).await {
        Ok(Control::GrantRenewalResult(GrantRenewalResult { token: Some(token), .. })) => Ok(token),
        Ok(Control::GrantRenewalResult(result)) => Err(refused(result.refusal)),
        Ok(other) => Err(protocol(format!("unexpected answer {other:?}"))),
        Err(error) => Err(omgui_util_api::error::err(Errc::Io, error.message)),
    }
}
