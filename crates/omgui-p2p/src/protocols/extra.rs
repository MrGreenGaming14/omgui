use crate::node::Node;
use crate::transport::{Connection, Stream};
use crate::{NodeId, refused};
use crate::wire::{self, Ack, Body, Envelope, Frame};
use futures::future::BoxFuture;
use omgui_bus::Authorize;
use omgui_contracts_base::surface::SurfaceUri;
use omgui_trust::{Action, Resource};
use omgui_util::RwLockExt;
use omgui_util::error::{Errc, Error, Result};
use std::pin::Pin;
use std::sync::{Arc, RwLock, Weak};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub type PeerHandler = Arc<dyn Fn(NodeId, Stream) -> BoxFuture<'static, ()> + Send + Sync>;
pub type SurfaceViewer = Arc<dyn Fn(NodeId, SurfaceUri, Stream) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Clone)]
pub enum ProtocolHandler {
    Fixed { required: (Resource, Action), serve: PeerHandler },
    SurfaceView { server: &'static str, serve: SurfaceViewer },
}

#[derive(Clone)]
pub struct AddedProtocol {
    pub name: &'static str,
    pub version: u32,
    pub handler: ProtocolHandler,
}

impl AddedProtocol {
    pub fn label(&self) -> Vec<u8> { label(self.name, self.version) }
}

fn label(name: &str, version: u32) -> Vec<u8> { format!("{name}/{version}").into_bytes() }

#[derive(Clone, Default)]
pub struct NodeSlot(Arc<RwLock<(Option<Node>, Vec<AddedProtocol>)>>);

impl NodeSlot {
    pub fn get(&self) -> Option<Node> { self.0.read_ok().0.clone() }

    pub fn set(&self, node: Option<Node>) {
        let mut slot = self.0.write_ok();
        if let Some(node) = &node {
            slot.1.iter().for_each(|added| node.add_protocol(added.clone()));
        }
        slot.0 = node;
    }

    pub fn add_protocol(&self, protocol: AddedProtocol) {
        let mut slot = self.0.write_ok();
        if let Some(node) = &slot.0 {
            node.add_protocol(protocol.clone());
        }
        slot.1.retain(|added| added.label() != protocol.label());
        slot.1.push(protocol);
    }

    pub fn authorizer(&self) -> WeakSlot { WeakSlot(Arc::downgrade(&self.0)) }
}

pub struct WeakSlot(Weak<RwLock<(Option<Node>, Vec<AddedProtocol>)>>);

impl Authorize for WeakSlot {
    fn authorize(&self, session: &omgui_bus::SessionId, requester: &omgui_bus::NodeKey, draft: &omgui_core::Draft, dom: &omgui_core::Dom) -> Result<()> {
        match self.0.upgrade().and_then(|slot| slot.read_ok().0.clone()) {
            Some(node) => node.authorizer().authorize(session, requester, draft, dom),
            None => Err(Error::new(Errc::PermissionDenied, "this node has issued no grants")),
        }
    }
}

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream, protocol: AddedProtocol) -> Result<()> {
    let peer = conn.remote();
    let opening = wire::expect::<Frame>(&mut stream.recv).await?;
    node.0.grants.challenge(peer, &mut stream).await?;
    let uri = match &protocol.handler {
        ProtocolHandler::SurfaceView { server, .. } => match opening.body {
            Some(Body::ViewSurface(request)) if request.uri.len() <= 512 => {
                request.uri.parse::<SurfaceUri>().ok().filter(|uri| uri.server() == *server)
            }
            _ => None,
        },
        _ => None,
    };
    let allowed = match &protocol.handler {
        ProtocolHandler::Fixed { required: (resource, action), .. } => node.0.grants.covers(peer, resource, *action),
        ProtocolHandler::SurfaceView { .. } => uri.as_ref().is_some_and(|uri| node.allows_surface_view(peer, uri)),
    };
    let error = (!allowed).then(|| format!("no grant for {} on this node", protocol.name));
    wire::send(&mut stream.send, &Frame::ack(error.clone())).await?;
    if let Some(error) = error {
        return Err(refused(error));
    }
    match protocol.handler {
        ProtocolHandler::Fixed { serve, .. } => serve(peer, stream).await,
        ProtocolHandler::SurfaceView { serve, .. } => serve(peer, uri.ok_or_else(|| crate::protocol("invalid surface scope"))?, stream).await,
    }
    Ok(())
}

pub(crate) async fn open(node: &Node, peer: NodeId, name: &str, version: u32, uri: Option<&SurfaceUri>) -> Result<Stream> {
    let opening = uri.map_or_else(|| Body::Ack(Ack::default()), |uri| Body::ViewSurface(wire::ViewSurface { uri: uri.to_string() }));
    let (conn, mut stream) = super::open(node, peer, &label(name, version), &Frame::from(opening)).await?;
    wire::expect::<Frame>(&mut stream.recv).await?;
    Ok(Stream { send: Box::new(Held(stream.send, conn.clone())), recv: Box::new(Held(stream.recv, conn)) })
}

struct Held<H>(H, #[allow(dead_code)] Connection);

impl<H: AsyncRead + Unpin> AsyncRead for Held<H> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> { Pin::new(&mut self.0).poll_read(cx, buf) }
}

impl<H: AsyncWrite + Unpin> AsyncWrite for Held<H> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> { Pin::new(&mut self.0).poll_write(cx, buf) }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> { Pin::new(&mut self.0).poll_flush(cx) }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> { Pin::new(&mut self.0).poll_shutdown(cx) }
}
