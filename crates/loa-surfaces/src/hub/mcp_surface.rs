//! A surface a third party MCP server declares, driven through its own `surface_*` tools: pictures from
//! `surface_screenshot` (on subscribe, after input, twice a second while watched), input as click, type and
//! scroll calls (moves, drags and keys other than Enter have no tool), documents read once with `resources/read`.

use crate::feed::FrameFeed;
use crate::hub::tools::{CLICK, SCREENSHOT, SCROLL, TYPE};
use crate::mode_error;
use crate::pixels::png_size;
use async_trait::async_trait;
use bytes::Bytes;
use loa_contracts::surface::{
    Document, Encoding, Frame, Input, InputEvent, Modifiers, MouseButton, Rect, Surface, SurfaceInfo, SurfaceMode, SurfaceUri,
};
use loa_contracts::tools::{OutputBlock, ToolOutput};
use loa_mcp::Manager;
use loa_mcp::model::{Resource, ResourceContents};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::time::now_us;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};
use tokio::task::JoinHandle;

/// `_meta` key of the surface fields on a resource.
pub(crate) const META_KEY: &str = "omp/surface";

/// Time between screenshots while a viewer watches.
const POLL: Duration = Duration::from_millis(500);

#[derive(Deserialize)]
struct SurfaceMeta {
    width: u32,
    height: u32,
    mode: String,
}

/// What a declared resource says about itself; without valid `_meta["omp/surface"]` it is a pixel surface
/// (a document when it has a MIME type) of unknown size.
pub(crate) fn declared_info(uri: SurfaceUri, resource: &Resource) -> SurfaceInfo {
    let value = serde_json::to_value(resource).unwrap_or_default();
    let meta = value.get("_meta").and_then(|m| m.get(META_KEY)).and_then(|m| SurfaceMeta::deserialize(m).ok());
    let mime = resource.mime_type.clone();
    match meta.and_then(|m| Some((SurfaceMode::parse(&m.mode)?, m))) {
        Some((mode, m)) => SurfaceInfo { uri, name: resource.name.clone(), width: m.width, height: m.height, mode, mime },
        None => SurfaceInfo {
            uri,
            name: resource.title.clone().unwrap_or_else(|| resource.name.clone()),
            width: 0,
            height: 0,
            mode: if mime.is_some() { SurfaceMode::Document } else { SurfaceMode::Pixel },
            mime,
        },
    }
}

struct Shared {
    manager: Manager,
    server: String,
    info: Mutex<SurfaceInfo>,
    feed: FrameFeed,
    /// Highest input whose tool call returned.
    input_done: AtomicU64,
    wake: Notify,
    /// Button press waiting for its release to become a click.
    press: Mutex<Option<MouseButton>>,
}

impl Shared {
    async fn call(&self, tool: &str, arguments: Value) -> Result<ToolOutput> {
        let arguments = if let Value::Object(map) = arguments { Some(map) } else { None };
        let result = self.manager.call_tool(&self.server, tool, arguments, &loa_mcp::allow_all).await?;
        let output = loa_mcp::to_output(result);
        if output.is_error {
            return fail(Errc::Rejected, format!("{tool} on {}: {}", self.server, output.joined_text()));
        }
        Ok(output)
    }

    fn uri(&self) -> String {
        self.info.locked().uri.as_str().to_owned()
    }

    async fn screenshot(&self) -> Result<Bytes> {
        let output = self.call(SCREENSHOT, json!({ "uri": self.uri() })).await?;
        let image = output.blocks.into_iter().find_map(|b| if let OutputBlock::Image { data, .. } = b { Some(data) } else { None });
        image.ok_or_else(|| Error::new(Errc::Protocol, format!("{SCREENSHOT} returned no image")))
    }

    /// Takes a screenshot and publishes it as a PNG keyframe.
    async fn publish(&self) -> Result<()> {
        let input_seq = self.input_done.load(Ordering::Acquire);
        let png = self.screenshot().await?;
        let (width, height) = png_size(&png).ok_or_else(|| Error::new(Errc::Protocol, format!("{SCREENSHOT} isn't a PNG")))?;
        {
            let mut info = self.info.locked();
            (info.width, info.height) = (width, height);
        }
        let region = Rect { x: 0, y: 0, width, height };
        let frame = Frame { seq: 0, captured_us: now_us(), input_seq, width, height, region, encoding: Encoding::Png, keyframe: true, data: png };
        self.feed.publish(frame);
        Ok(())
    }

    async fn input(&self, event: &InputEvent) -> Result<()> {
        let uri = self.uri();
        let modifier_names = |m: &Modifiers| {
            let all = [(m.shift, "shift"), (m.ctrl, "ctrl"), (m.alt, "alt"), (m.meta, "meta")];
            all.into_iter().filter_map(|(on, name)| on.then_some(name)).collect::<Vec<_>>()
        };
        match &event.input {
            Input::MouseButton { button, pressed: true, .. } => {
                *self.press.locked() = Some(*button);
                return Ok(());
            }
            Input::MouseButton { x, y, button, pressed: false, modifiers } => {
                if self.press.locked().take() != Some(*button) {
                    return Ok(());
                }
                let name = match button {
                    MouseButton::Left => "left",
                    MouseButton::Middle => "middle",
                    MouseButton::Right => "right",
                    MouseButton::Back | MouseButton::Forward => return fail(Errc::Unsupported, format!("{CLICK} takes left, middle and right clicks")),
                };
                self.call(CLICK, json!({ "uri": uri, "x": x, "y": y, "button": name, "modifiers": modifier_names(modifiers) })).await?;
            }
            Input::Scroll { x, y, dx, dy, .. } => {
                self.call(SCROLL, json!({ "uri": uri, "x": x, "y": y, "dx": dx, "dy": dy })).await?;
            }
            Input::Text { text } => {
                self.call(TYPE, json!({ "uri": uri, "text": text })).await?;
            }
            Input::Key { key, pressed: true, .. } if key == "Enter" => {
                self.call(TYPE, json!({ "uri": uri, "text": "", "submit": true })).await?;
            }
            Input::Key { .. } | Input::MouseMove { .. } | Input::Resize { .. } => return Ok(()),
        }
        self.input_done.fetch_max(event.seq, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(())
    }
}

/// A declared surface of a third party MCP server.
pub(crate) struct McpSurface {
    shared: Arc<Shared>,
    poll: Option<JoinHandle<()>>,
}

impl Drop for McpSurface {
    fn drop(&mut self) {
        if let Some(poll) = &self.poll {
            poll.abort();
        }
    }
}

impl McpSurface {
    /// `info` as the server declared it; `server` is its name in `manager`.
    pub(crate) fn new(manager: Manager, server: String, info: SurfaceInfo) -> Self {
        let pixel = info.mode == SurfaceMode::Pixel;
        let shared = Arc::new(Shared {
            manager,
            server,
            info: Mutex::new(info),
            feed: FrameFeed::new(4),
            input_done: AtomicU64::new(0),
            wake: Notify::new(),
            press: Mutex::new(None),
        });
        let poll = pixel.then(|| tokio::spawn(poll(Arc::downgrade(&shared))));
        Self { shared, poll }
    }

    /// The surface's info, or a mode error unless it is in `mode`.
    fn in_mode(&self, mode: SurfaceMode) -> Result<SurfaceInfo> {
        let info = self.info();
        if info.mode != mode {
            return Err(mode_error(&info.uri, info.mode));
        }
        Ok(info)
    }
}

/// Publishes screenshots while someone watches: right away when woken, else every [`POLL`].
async fn poll(shared: std::sync::Weak<Shared>) {
    loop {
        let Some(strong) = shared.upgrade() else { return };
        if strong.feed.viewers() > 0
            && let Err(error) = strong.publish().await
        {
            tracing::debug!(%error, server = strong.server, "mcp surface screenshot");
        }
        let _ = tokio::time::timeout(POLL, strong.wake.notified()).await;
    }
}

#[async_trait]
impl Surface for McpSurface {
    fn info(&self) -> SurfaceInfo {
        self.shared.info.locked().clone()
    }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        self.in_mode(SurfaceMode::Pixel)?;
        let receiver = self.shared.feed.subscribe();
        self.shared.wake.notify_one();
        Ok(receiver)
    }

    async fn request_keyframe(&self) -> Result<()> {
        self.shared.wake.notify_one();
        Ok(())
    }

    async fn input(&self, event: InputEvent) -> Result<()> {
        self.in_mode(SurfaceMode::Pixel)?;
        self.shared.input(&event).await
    }

    async fn document(&self) -> Result<Document> {
        use base64::Engine;
        let info = self.in_mode(SurfaceMode::Document)?;
        let contents = self.shared.manager.read_resource(&self.shared.server, info.uri.as_str()).await?;
        let found = contents.into_iter().find_map(|c| match c {
            ResourceContents::BlobResourceContents { blob, mime_type, .. } => {
                let data = base64::engine::general_purpose::STANDARD.decode(blob).ok()?;
                Some((mime_type, Bytes::from(data)))
            }
            ResourceContents::TextResourceContents { text, mime_type, .. } => Some((mime_type, Bytes::from(text))),
            _ => None,
        });
        let (mime, data) = found.ok_or_else(|| Error::new(Errc::Protocol, format!("{} has no contents", info.uri)))?;
        let mime = mime.or(info.mime).unwrap_or_else(|| "application/octet-stream".to_owned());
        Ok(Document { name: info.name, mime, data })
    }

    async fn screenshot(&self) -> Result<Bytes> {
        self.shared.screenshot().await
    }
}
