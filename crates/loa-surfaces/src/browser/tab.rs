//! One browser tab as a pixel surface.

use crate::OrErr;
use crate::browser::input::{Command, InputMapper};
use crate::browser::screencast;
use crate::browser::server::Instance;
use crate::browser::structured::{self, OutlineNode, PageInfo};
use crate::browser::cdp;
#[cfg(target_os = "linux")]
use crate::browser::x11::CaptureTarget;
use crate::feed::{FrameFeed, InputLog};
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
use chromiumoxide::cdp::browser_protocol::page::{CaptureScreenshotFormat, CaptureScreenshotParams};
use loa_contracts::surface::{Document, Frame, InputEvent, Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
use loa_util::LockExt;
use loa_util::error::{Errc, Result, fail};
use loa_util::time::now_us;
#[cfg(target_os = "linux")]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

/// Where a tab's frames come from.
pub(crate) enum Capture {
    /// Chrome's JPEG screencast, pumped into the feed by a task.
    Screencast { pump: JoinHandle<()>, quality: u8 },
    /// A virtual display grabbed on a thread; the viewport can't outgrow its `screen`.
    #[cfg(target_os = "linux")]
    Display { target: Arc<CaptureTarget>, screen: (u32, u32) },
}

impl Capture {
    fn fit(&self, width: u32, height: u32) -> (u32, u32) {
        match self {
            Self::Screencast { .. } => (width, height),
            #[cfg(target_os = "linux")]
            Self::Display { screen, .. } => (width.min(screen.0), height.min(screen.1)),
        }
    }

    async fn resize(&self, page: &Page, width: u32, height: u32) -> Result<()> {
        match self {
            Self::Screencast { quality, .. } => {
                screencast::stop(page).await?;
                set_viewport(page, width, height).await?;
                screencast::start(page, width, height, *quality).await
            }
            #[cfg(target_os = "linux")]
            Self::Display { target, .. } => {
                set_viewport(page, width, height).await?;
                *target.size.locked() = (width, height);
                target.keyframe.store(true, Ordering::Relaxed);
                Ok(())
            }
        }
    }

    /// Makes the next frame a whole picture; `subscribe` when a viewer just subscribed.
    fn keyframe(&self, feed: &FrameFeed, subscribe: bool) {
        match self {
            // Every screencast frame is a whole JPEG and a static page sends none, so the last is sent again; a new
            // viewer gets it too, as navigation can finish after the only repaint.
            Self::Screencast { .. } => feed.republish_keyframe(),
            // Grabs are diffed, so only an explicit request needs a whole picture.
            #[cfg(target_os = "linux")]
            Self::Display { target, .. } => {
                if !subscribe {
                    target.keyframe.store(true, Ordering::Relaxed);
                }
            }
        }
        let _ = subscribe;
    }

    fn stop(&self) {
        match self {
            Self::Screencast { pump, .. } => pump.abort(),
            #[cfg(target_os = "linux")]
            Self::Display { target, .. } => target.stop.store(true, Ordering::Relaxed),
        }
    }
}

/// A browser tab: `surface://browser/<tab>`.
pub struct Tab {
    pub(crate) uri: SurfaceUri,
    pub(crate) page: Page,
    /// Shared with the other tabs in screencast mode, owned in display mode.
    pub(crate) instance: Arc<Instance>,
    pub(crate) feed: Arc<FrameFeed>,
    pub(crate) log: Arc<Mutex<InputLog>>,
    pub(crate) size: Arc<Mutex<(u32, u32)>>,
    /// Held while an input is dispatched so inputs reach Chrome in order.
    pub(crate) mapper: tokio::sync::Mutex<InputMapper>,
    pub(crate) label: Mutex<String>,
    pub(crate) capture: Capture,
}

impl Tab {
    pub fn uri(&self) -> &SurfaceUri {
        &self.uri
    }

    /// Loads `url` and waits for the load event.
    pub async fn navigate(&self, url: &str) -> Result<PageInfo> {
        self.page.goto(url).await.map_err(cdp)?;
        self.page_info().await
    }

    /// Current URL and title; also updates the name shown on the surface tab.
    pub async fn page_info(&self) -> Result<PageInfo> {
        let info = structured::page_info(&self.page).await?;
        let label = if info.title.is_empty() { &info.url } else { &info.title };
        label.clone_into(&mut self.label.locked());
        Ok(info)
    }

    /// Readable text of the page, without markup, scripts or hidden elements.
    pub async fn page_text(&self) -> Result<String> {
        structured::page_text(&self.page).await
    }

    /// Interactive elements with role, name and box in surface coordinates.
    pub async fn outline(&self) -> Result<Vec<OutlineNode>> {
        structured::outline(&self.page, self.size()).await
    }

    fn size(&self) -> (u32, u32) {
        *self.size.locked()
    }

    /// Dispatches one input, logged once Chrome handled it so frames are only stamped with inputs they can show.
    async fn dispatch(&self, event: &InputEvent) -> Result<()> {
        let mut mapper = self.mapper.lock().await;
        let Some(command) = mapper.map(&event.input, Instant::now()) else { return Ok(()) };
        match command {
            Command::Mouse(params) => drop(self.page.execute(params).await.map_err(cdp)?),
            Command::Key(params) => drop(self.page.execute(params).await.map_err(cdp)?),
            Command::Text(params) => drop(self.page.execute(params).await.map_err(cdp)?),
            Command::Resize { width, height } => {
                let (width, height) = self.capture.fit(width, height);
                if (width, height) != self.size() {
                    self.capture.resize(&self.page, width, height).await?;
                    *self.size.locked() = (width, height);
                }
            }
        }
        self.log.locked().record(event.seq, now_us());
        Ok(())
    }

    /// Stops the frame feed; the page itself is closed by the server.
    pub(crate) fn stop_feed(&self) {
        self.capture.stop();
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.stop_feed();
    }
}

/// Emulates a `width` x `height` viewport at one device pixel per CSS pixel, so surface coordinates are CSS pixels.
pub(crate) async fn set_viewport(page: &Page, width: u32, height: u32) -> Result<()> {
    page.execute(SetDeviceMetricsOverrideParams::new(i64::from(width), i64::from(height), 1.0, false)).await.map_err(cdp)?;
    Ok(())
}

#[async_trait]
impl Surface for Tab {
    fn info(&self) -> SurfaceInfo {
        let (width, height) = self.size();
        let name = self.label.locked().clone();
        SurfaceInfo { uri: self.uri.clone(), name, width, height, mode: SurfaceMode::Pixel, mime: None }
    }

    fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        let receiver = self.feed.subscribe();
        self.capture.keyframe(&self.feed, true);
        Ok(receiver)
    }

    async fn request_keyframe(&self) -> Result<()> {
        self.capture.keyframe(&self.feed, false);
        Ok(())
    }

    async fn input(&self, event: InputEvent) -> Result<()> {
        self.dispatch(&event).await
    }

    async fn document(&self) -> Result<Document> {
        fail(Errc::Unsupported, format!("{} is a pixel surface", self.uri))
    }

    async fn screenshot(&self) -> Result<Bytes> {
        let params = CaptureScreenshotParams { format: Some(CaptureScreenshotFormat::Png), ..Default::default() };
        let shot = self.page.execute(params).await.map_err(cdp)?;
        Ok(Bytes::from(STANDARD.decode(shot.result.data.as_ref() as &str).or_err(Errc::Protocol)?))
    }
}
