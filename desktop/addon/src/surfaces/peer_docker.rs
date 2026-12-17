use super::{Frame, InputEvent, Rect, Surface, SurfaceMode, SurfaceUri};
use bytes::Bytes;
use futures::FutureExt;
use omgui_app::Application;
use omgui_contracts_base::surface::{Document, Encoding, SurfaceInfo};
use omgui_p2p::{AddedProtocol, Node, NodeId, ProtocolHandler, Stream};
use omgui_surfaces::{docker, pixels};
use omgui_trust::Resource;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::broadcast;

const PROTOCOL: &str = "omgui-docker-view";
const VERSION: u32 = 1;
const MAX_PNG: usize = 6 * 1024 * 1024;
pub(super) const SERVER: &str = docker::PEER_SERVER_NAME;
const DEADLINE: Duration = Duration::from_secs(5);

pub(crate) fn register(app: &Application, data_dir: &Path) {
    let data_dir = data_dir.to_path_buf();
    app.peer_slot().add_protocol(AddedProtocol {
        name: PROTOCOL, version: VERSION,
        handler: ProtocolHandler::SurfaceView { server: docker::SERVER_NAME, serve: Arc::new(move |_, uri, allowed, stream| {
            let surfaces = super::existing_workspace(&data_dir);
            async move {
                let _ = tokio::time::timeout(DEADLINE, async {
                    let opened = surfaces.and_then(|s| s.hub.opened(&uri)).ok_or_else(closed)?;
                    let png = opened.surface.screenshot().await?;
                    if !allowed() {
                        return Err(closed());
                    }
                    send(stream, &png).await
                }).await;
            }.boxed()
        }) },
    });
}

pub(crate) fn resources(data_dir: &Path) -> Vec<(Resource, String)> {
    super::existing_workspace(data_dir).map_or_else(Vec::new, |surfaces| {
        surfaces.hub.open_surfaces().into_iter().filter(|opened| opened.info.uri.server() == docker::SERVER_NAME)
            .map(|opened| (Resource::Surface { uri: opened.info.uri.to_string() }, opened.info.name)).collect()
    })
}

pub(super) fn offers(node: &Node) -> impl Iterator<Item = (SurfaceUri, String)> {
    node.shared_surfaces().into_iter().filter(|(_, uri)| uri.server() == docker::SERVER_NAME).filter_map(|(peer, uri)| {
        let proxy = SurfaceUri::new(SERVER, &format!("{peer}/{}", uri.name())).ok()?;
        Some((proxy, format!("Docker {} · {} (view only)", uri.name().split('/').next()?, node.peer_name(&peer))))
    })
}

fn closed() -> Error { Error::new(Errc::Closed, "That Docker view is closed or is no longer shared") }

async fn send(mut stream: Stream, png: &[u8]) -> Result<()> {
    if png.len() > MAX_PNG {
        return fail(Errc::Rejected, "The Docker picture is too large to share");
    }
    stream.send.write_u32(png.len() as u32).await?;
    stream.send.write_all(png).await?;
    stream.send.shutdown().await?;
    Ok(())
}

async fn picture(node: &Node, peer: NodeId, source: &SurfaceUri) -> Result<Bytes> {
    tokio::time::timeout(DEADLINE, async {
        let mut stream = node.open_surface_view(peer, PROTOCOL, VERSION, source).await?;
        let len = stream.recv.read_u32().await? as usize;
        if !(1..=MAX_PNG).contains(&len) {
            return fail(Errc::Protocol, "Invalid Docker picture size");
        }
        let mut png = vec![0; len];
        stream.recv.read_exact(&mut png).await?;
        let (w, h) = pixels::png_size(&png).ok_or_else(|| Error::new(Errc::Protocol, "Invalid Docker picture"))?;
        if !(1..=pixels::MAX_EDGE).contains(&w) || !(1..=pixels::MAX_EDGE).contains(&h) {
            return fail(Errc::Protocol, "Invalid Docker picture dimensions");
        }
        Ok(Bytes::from(png))
    }).await.map_err(|_| Error::new(Errc::Io, "The shared Docker view did not respond"))?
}

pub(super) async fn open(node: Node, uri: SurfaceUri) -> Result<Arc<dyn Surface>> {
    let label = offers(&node).find_map(|(item, label)| (item == uri).then_some(label)).ok_or_else(closed)?;
    let (peer, name) = uri.name().split_once('/').ok_or_else(closed)?;
    let peer = Node::parse_key(peer)?;
    let source = SurfaceUri::new(docker::SERVER_NAME, name)?;
    let png = picture(&node, peer, &source).await?;
    let (width, height) = pixels::png_size(&png).ok_or_else(closed)?;
    let tx = broadcast::channel(2).0;
    let view = Arc::new(PeerView {
        info: SurfaceInfo { uri, name: label, width, height, mode: SurfaceMode::Pixel, mime: Some("image/png".into()) },
        current: Mutex::new(Some((tx, frame(1, width, height, png)))),
    });
    let weak = Arc::downgrade(&view);
    tokio::spawn(async move {
        let mut seq = 1;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Some(view) = weak.upgrade() else { return };
            if !node.shared_surfaces().into_iter().any(|(owner, shared)| owner == peer && shared == source) {
                *view.current.locked() = None;
                return;
            }
            let active = view.current.locked().as_ref().is_some_and(|(tx, _)| tx.receiver_count() != 0);
            if !active { continue; }
            drop(view);
            let png = picture(&node, peer, &source).await;
            let Some(view) = weak.upgrade() else { return };
            let mut current = view.current.locked();
            let Ok(png) = png else { *current = None; return };
            let Some((w, h)) = pixels::png_size(&png) else { *current = None; return };
            if let Some((tx, last)) = current.as_mut() && last.data != png {
                seq += 1;
                *last = frame(seq, w, h, png);
                let _ = tx.send(last.clone());
            }
        }
    });
    Ok(view)
}

fn frame(seq: u64, width: u32, height: u32, data: Bytes) -> Arc<Frame> {
    Arc::new(Frame { seq, captured_us: 0, input_seq: 0, width, height, region: Rect { x: 0, y: 0, width, height }, encoding: Encoding::Png, keyframe: true, data })
}

type Live = (broadcast::Sender<Arc<Frame>>, Arc<Frame>);

struct PeerView {
    info: SurfaceInfo,
    current: Mutex<Option<Live>>,
}

#[async_trait::async_trait]
impl Surface for PeerView {
    fn info(&self) -> SurfaceInfo { self.info.clone() }
    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        self.current.locked().as_ref().map(|(tx, _)| tx.subscribe()).ok_or_else(closed)
    }
    async fn request_keyframe(&self) -> Result<()> {
        let current = self.current.locked();
        let (tx, frame) = current.as_ref().ok_or_else(closed)?;
        let _ = tx.send(frame.clone());
        Ok(())
    }
    async fn input(&self, _: InputEvent) -> Result<()> {
        fail(Errc::PermissionDenied, "Shared Docker surfaces are view only")
    }
    async fn document(&self) -> Result<Document> { fail(Errc::Unsupported, "A Docker view has no document") }
    async fn screenshot(&self) -> Result<Bytes> {
        self.current.locked().as_ref().map(|(_, frame)| frame.data.clone()).ok_or_else(closed)
    }
}
