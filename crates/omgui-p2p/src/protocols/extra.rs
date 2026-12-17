use crate::node::Node;
use crate::transport::{Connection, Stream};
use crate::{NodeId, refused};
use crate::wire::{self, Ack, Body, Envelope, Frame};
use futures::future::BoxFuture;
use omgui_bus::Authorize;
use omgui_contracts_base::surface::SurfaceUri;
use omgui_trust::{Action, Request, Resource};
use omgui_util::RwLockExt;
use omgui_util::error::{Errc, Error, Result};
use std::pin::Pin;
use std::sync::{Arc, RwLock, Weak};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub type PeerHandler = Arc<dyn Fn(NodeId, Stream) -> BoxFuture<'static, ()> + Send + Sync>;
pub type SurfaceAuth = Arc<dyn Fn() -> bool + Send + Sync>;
pub type SurfaceViewer = Arc<dyn Fn(NodeId, SurfaceUri, SurfaceAuth, Stream) -> BoxFuture<'static, ()> + Send + Sync>;
pub type AnswerGuard = Arc<dyn Fn(NodeId, &str, omgui_core::NodeId, &[String], Option<&str>) -> Option<String> + Send + Sync>;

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

type SlotState = (Option<Node>, Vec<AddedProtocol>, Option<AnswerGuard>);


#[derive(Clone, Default)]
pub struct NodeSlot(Arc<RwLock<SlotState>>);

impl NodeSlot {
    pub fn get(&self) -> Option<Node> { self.0.read_ok().0.clone() }

    pub fn set(&self, node: Option<Node>) {
        let mut slot = self.0.write_ok();
        if let Some(old) = &slot.0 {
            old.set_answer_guard(None);
        }
        if let Some(node) = &node {
            slot.1.iter().for_each(|added| node.add_protocol(added.clone()));
            node.set_answer_guard(slot.2.clone());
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

    pub fn set_answer_guard(&self, guard: AnswerGuard) {
        let mut slot = self.0.write_ok();
        if let Some(node) = &slot.0 {
            node.set_answer_guard(Some(Arc::clone(&guard)));
        }
        slot.2 = Some(guard);
    }

    pub fn authorizer(&self) -> WeakSlot { WeakSlot(Arc::downgrade(&self.0)) }
}

pub struct WeakSlot(Weak<RwLock<SlotState>>);

impl Authorize for WeakSlot {
    fn authorize(&self, session: &omgui_bus::SessionId, requester: &omgui_bus::NodeKey, draft: &omgui_core::Draft, dom: &omgui_core::Dom) -> Result<()> {
        match self.0.upgrade().and_then(|slot| slot.read_ok().0.clone()) {
            Some(node) => node.authorizer().authorize(session, requester, draft, dom),
            None => Err(Error::new(Errc::PermissionDenied, "this node has issued no grants")),
        }
    }
}

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream, protocol: AddedProtocol) -> Result<()> {
    let mut closed = conn.closed_watch();
    let peer = conn.remote();
    let limits = node.0.config.limits.clone();
    tokio::select! {
        biased;
        _ = closed.wait_for(Option::is_some) => Err(Error::new(Errc::Cancelled, "protocol stream closed")),
        result = async {
            let opening = wire::expect_idle::<Frame>(&mut stream.recv, limits.handshake_idle_timeout).await?;
            let (proven, _lease) = tokio::time::timeout(
                limits.handshake_idle_timeout,
                node.0.grants.challenge_proven_leased(peer, &mut stream),
            )
            .await
            .map_err(|_| Error::new(Errc::Timeout, "protocol challenge timed out"))??;
            let proven = Arc::new(proven);
            let uri = match &protocol.handler {
                ProtocolHandler::SurfaceView { server, .. } => match opening.body {
                    Some(Body::ViewSurface(request)) if request.uri.len() <= 512 => {
                        request.uri.parse::<SurfaceUri>().ok().filter(|uri| uri.server() == *server)
                    }
                    _ => None,
                },
                _ => None,
            };
            let surface_auth = |uri: &SurfaceUri| -> SurfaceAuth {
                let access = Arc::clone(&node.0.grants.access);
                let proven = Arc::clone(&proven);
                let request_uri = uri.to_string();
                Arc::new(move || access.allows_grants(&proven, &Request::surface(Action::View, &request_uri), access.now_ms()))
            };
            let auth = match &protocol.handler {
                ProtocolHandler::Fixed { required: (resource, action), .. } => {
                    node.0.grants.covers(peer, resource, *action).then_some(None)
                }
                ProtocolHandler::SurfaceView { .. } => uri.as_ref().map(surface_auth).filter(|check| check()).map(Some),
            };
            let error = auth.is_none().then(|| format!("no grant for {} on this node", protocol.name));
            wire::send_idle(&mut stream.send, &Frame::ack(error.clone()), limits.io_idle_timeout).await?;
            if let Some(error) = error {
                return Err(refused(error));
            }
            match protocol.handler {
                ProtocolHandler::Fixed { serve, .. } => serve(peer, stream).await,
                ProtocolHandler::SurfaceView { serve, .. } => {
                    let uri = uri.ok_or_else(|| crate::protocol("invalid surface scope"))?;
                    let check = auth.flatten().ok_or_else(|| crate::protocol("invalid surface scope"))?;
                    serve(peer, uri, check, stream).await;
                }
            }
            Ok(())
        } => result,
    }
}

pub(crate) async fn open(node: &Node, peer: NodeId, name: &str, version: u32, uri: Option<&SurfaceUri>) -> Result<Stream> {
    let opening = uri.map_or_else(|| Body::Ack(Ack::default()), |uri| Body::ViewSurface(wire::ViewSurface { uri: uri.to_string() }));
    let (conn, mut stream) = super::open(node, peer, &label(name, version), &Frame::from(opening)).await?;
    if let Err(error) = wire::expect_idle::<Frame>(&mut stream.recv, node.0.config.limits.io_idle_timeout).await {
        conn.close(0, b"handshake failed");
        return Err(error);
    }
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
