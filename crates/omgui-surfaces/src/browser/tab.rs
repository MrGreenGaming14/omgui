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
use omgui_contracts_base::surface::{Document, Frame, Input, InputEvent, Surface, SurfaceInfo, SurfaceMode, SurfaceUri};
use omgui_util::LockExt;
use omgui_util::error::{Errc, OrCode, Result};
use omgui_util::time::now_us;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{Semaphore, broadcast};
use tokio::task::JoinHandle;

// One wheel being handled plus one waiting. With deeper queues Chrome can merge
// the waiting DOM wheel events, including deltas aimed at different coordinates.
pub(super) const WHEEL_WINDOW: u32 = 2;

pub(crate) enum Capture {
    Screencast { feed: Arc<FrameFeed>, pump: JoinHandle<()>, quality: u8 },
    #[cfg(target_os = "linux")]
    Display { target: Arc<CaptureTarget>, screen: (u32, u32), thread: Mutex<Option<std::thread::JoinHandle<()>>> },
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
                target.resize(width, height);
                Ok(())
            }
        }
    }

    fn stop(&self) {
        match self {
            Self::Screencast { pump, .. } => pump.abort(),
            #[cfg(target_os = "linux")]
            Self::Display { target, .. } => target.stop(),
        }
    }
}

pub struct Tab {
    pub(crate) uri: SurfaceUri,
    pub(crate) page: Page,
    pub(crate) instance: Arc<Instance>,
    pub(crate) log: Arc<Mutex<InputLog>>,
    pub(crate) size: Arc<Mutex<(u32, u32)>>,
    pub(crate) mapper: Mutex<InputMapper>,
    pub(crate) input_slots: Semaphore,
    pub(crate) label: Mutex<String>,
    pub(crate) capture: Capture,
}

impl Tab {
    pub fn uri(&self) -> &SurfaceUri {
        &self.uri
    }

    pub async fn navigate(&self, url: &str) -> Result<PageInfo> {
        self.page.goto(url).await.map_err(cdp)?;
        self.page_info().await
    }

    pub async fn reload(&self) -> Result<()> {
        self.page.reload().await.map_err(cdp)?;
        Ok(())
    }

    pub async fn page_info(&self) -> Result<PageInfo> {
        let info = structured::page_info(&self.page).await?;
        let label = if info.title.is_empty() { &info.url } else { &info.title };
        label.clone_into(&mut self.label.locked());
        Ok(info)
    }

    pub async fn page_text(&self) -> Result<String> {
        structured::page_text(&self.page).await
    }

    /// The HTML of the current page as the browser holds it now.
    pub async fn page_source(&self) -> Result<String> {
        structured::page_source(&self.page).await
    }

    pub async fn outline(&self) -> Result<Vec<OutlineNode>> {
        structured::outline(&self.page, self.size()).await
    }

    fn size(&self) -> (u32, u32) {
        *self.size.locked()
    }

    async fn dispatch(&self, event: &InputEvent) -> Result<()> {
        // A click, drag, key or resize takes the whole window, including across viewers.
        let slots = if matches!(event.input, Input::Scroll { .. }) { 1 } else { WHEEL_WINDOW };
        let _permit = self.input_slots.acquire_many(slots).await.expect("tab input semaphore is never closed");
        let Some(command) = self.mapper.locked().map(&event.input, Instant::now()) else { return Ok(()) };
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

    pub(crate) fn stop_feed(&self) {
        self.capture.stop();
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn join_capture(&self) {
        if let Capture::Display { thread, .. } = &self.capture {
            let handle = thread.locked().take();
            if let Some(handle) = handle {
                let _ = tokio::task::spawn_blocking(move || handle.join()).await;
            }
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.stop_feed();
    }
}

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
        match &self.capture {
            Capture::Screencast { feed, .. } => {
                let receiver = feed.subscribe();
                feed.republish_keyframe();
                Ok(receiver)
            }
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.subscribe(),
        }
    }

    async fn request_keyframe(&self) -> Result<()> {
        match &self.capture {
            Capture::Screencast { feed, .. } => feed.republish_keyframe(),
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.request_keyframe()?,
        }
        Ok(())
    }

    async fn input(&self, event: InputEvent) -> Result<()> {
        self.dispatch(&event).await
    }

    fn wheel_pipeline_depth(&self) -> usize { WHEEL_WINDOW as usize }

    async fn document(&self) -> Result<Document> {
        Err(crate::mode_error(&self.uri, SurfaceMode::Pixel))
    }

    async fn screenshot(&self) -> Result<Bytes> {
        let params = CaptureScreenshotParams { format: Some(CaptureScreenshotFormat::Png), ..Default::default() };
        let shot = self.page.execute(params).await.map_err(cdp)?;
        Ok(Bytes::from(STANDARD.decode(shot.result.data.as_ref() as &str).or_code(Errc::Protocol)?))
    }
}
