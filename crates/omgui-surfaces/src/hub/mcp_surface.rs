use crate::feed::FrameFeed;
use crate::hub::tools::{CLICK, ClickArgs, ClickButton, SCREENSHOT, SCROLL, ScrollArgs, TYPE, TypeArgs, modifier_keys};
use crate::mode_error;
use crate::pixels::png_size;
use async_trait::async_trait;
use bytes::Bytes;
use omgui_contracts_base::surface::{
    Document, Encoding, Frame, Input, InputEvent, MouseButton, Rect, Surface, SurfaceInfo, SurfaceUri,
};
use omgui_core_api::SurfaceMode;
use omgui_contracts_base::tools::{OutputBlock, ToolOutput};
use omgui_mcp::Manager;
use omgui_mcp::model::{Resource, ResourceContents};
use omgui_util::LockExt;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};
use omgui_util::time::now_us;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};
use tokio::task::JoinHandle;

pub(crate) const META_KEY: &str = "omp/surface";

const POLL: Duration = Duration::from_millis(500);

#[derive(Serialize, Deserialize)]
pub(crate) struct SurfaceMeta {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) mode: String,
}

pub(crate) fn declared_info(uri: SurfaceUri, resource: &Resource) -> SurfaceInfo {
    let value = serde_json::to_value(resource).unwrap_or_default();
    let meta = value.get("_meta").and_then(|m| m.get(META_KEY)).and_then(|m| SurfaceMeta::deserialize(m).ok());
    let mime = resource.mime_type.clone();
    match meta.and_then(|m| Some((m.mode.parse().ok()?, m))) {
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
    input_done: AtomicU64,
    wake: Notify,
    press: Mutex<Option<MouseButton>>,
}

impl Shared {
    async fn call(&self, tool: &str, arguments: Value) -> Result<ToolOutput> {
        let arguments = if let Value::Object(map) = arguments { Some(map) } else { None };
        let result = self.manager.call_tool(&self.server, tool, arguments, &omgui_mcp::allow_all).await?;
        let output = omgui_mcp::to_output(result);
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
        image.ok_or_else(|| omgui_util::error::err(Errc::Protocol, format!("{SCREENSHOT} returned no image")))
    }

    async fn publish(&self) -> Result<()> {
        let input_seq = self.input_done.load(Ordering::Acquire);
        let png = self.screenshot().await?;
        let (width, height) = png_size(&png).ok_or_else(|| omgui_util::error::err(Errc::Protocol, format!("{SCREENSHOT} isn't a PNG")))?;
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
        match &event.input {
            Input::MouseButton { button, pressed: true, .. } => {
                *self.press.locked() = Some(*button);
                return Ok(());
            }
            Input::MouseButton { x, y, button, pressed: false, modifiers } => {
                if self.press.locked().take() != Some(*button) {
                    return Ok(());
                }
                let Ok(button) = ClickButton::try_from(*button) else {
                    return fail(Errc::Unsupported, format!("{CLICK} takes left, middle and right clicks"));
                };
                let args = ClickArgs { uri, x: *x, y: *y, button, count: 1, modifiers: modifier_keys(*modifiers) };
                self.call(CLICK, serde_json::to_value(args)?).await?;
            }
            Input::Scroll { x, y, dx, dy, .. } => {
                self.call(SCROLL, serde_json::to_value(ScrollArgs { uri, x: *x, y: *y, dx: *dx, dy: *dy })?).await?;
            }
            Input::Text { text } => {
                self.call(TYPE, serde_json::to_value(TypeArgs { uri, text: text.clone(), submit: false })?).await?;
            }
            Input::Key { key, pressed: true, .. } if key == "Enter" => {
                self.call(TYPE, serde_json::to_value(TypeArgs { uri, text: String::new(), submit: true })?).await?;
            }
            Input::Key { .. } | Input::MouseMove { .. } | Input::Resize { .. } => return Ok(()),
        }
        self.input_done.fetch_max(event.seq, Ordering::AcqRel);
        self.wake.notify_one();
        Ok(())
    }
}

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

    fn in_mode(&self, mode: SurfaceMode) -> Result<SurfaceInfo> {
        let info = self.info();
        if info.mode != mode {
            return Err(mode_error(&info.uri, info.mode));
        }
        Ok(info)
    }
}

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
        let (mime, data) = found.ok_or_else(|| omgui_util::error::err(Errc::Protocol, format!("{} has no contents", info.uri)))?;
        let mime = mime.or(info.mime).unwrap_or_else(|| "application/octet-stream".to_owned());
        Ok(Document { name: info.name, mime, data })
    }

    async fn screenshot(&self) -> Result<Bytes> {
        self.shared.screenshot().await
    }
}
