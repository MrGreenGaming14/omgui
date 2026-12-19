use super::platform::{self, Capture, VirtualDisplay};
use crate::browser::chrome::{BrowserConfig, JPEG_QUALITY, TAB_SIZE};
use crate::browser::tab::{Tab, set_viewport};
use crate::browser::{FRAME_BACKLOG, SERVER_NAME, cdp, screencast};
use crate::feed::{FrameFeed, InputLog};
use chromiumoxide::Page;
use chromiumoxide::browser::Browser;
use chromiumoxide::cdp::browser_protocol::page::EventScreencastFrame;
use omgui_contracts_base::surface::SurfaceUri;
use omgui_util::LockExt;
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Error, Result};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::task::JoinHandle;

const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) struct Instance {
    browser: tokio::sync::Mutex<Browser>,
    handler: JoinHandle<()>,
    display: Mutex<Option<VirtualDisplay>>,
    _profile: TempDir,
}

fn create_profile(root: Option<&Path>) -> std::io::Result<TempDir> {
    let mut profile = tempfile::Builder::new();
    profile.prefix("omgui-chrome-");
    match root {
        Some(root) => {
            std::fs::create_dir_all(root)?;
            profile.tempdir_in(root)
        }
        None => profile.tempdir(),
    }
}

impl Instance {
    pub(super) async fn launch(config: &BrowserConfig, display: Option<VirtualDisplay>, app: bool) -> Result<Arc<Self>> {
        let profile = create_profile(config.profile_root.as_deref())?;
        let (browser, handler) = platform::launch(config, &profile, display.as_ref(), app).await?;
        Ok(Arc::new(Self { browser: tokio::sync::Mutex::new(browser), handler, display: Mutex::new(display), _profile: profile }))
    }

    pub(super) async fn new_page(&self) -> Result<Page> {
        self.browser.lock().await.new_page("about:blank").await.map_err(cdp)
    }

    pub(super) async fn shutdown(&self) -> Result<()> {
        {
            let mut browser = self.browser.lock().await;
            let exited = match tokio::time::timeout(CLOSE_TIMEOUT, browser.close()).await {
                Ok(Ok(_)) => matches!(tokio::time::timeout(CLOSE_TIMEOUT, browser.wait()).await, Ok(Ok(_))),
                _ => false,
            };
            if !exited && let Some(Err(error)) = browser.kill().await {
                tracing::warn!(%error, "killing chrome");
            }
        }
        self.handler.abort();
        let display = self.display.locked().take();
        if let Some(display) = display {
            display.stop().await?;
        }
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.handler.abort();
    }
}

fn closed() -> Error {
    omgui_util::error::err(Errc::Closed, "the browser is shut down")
}

pub struct BrowserServer {
    config: BrowserConfig,
    shared: Option<Arc<Instance>>,
    tabs: Mutex<BTreeMap<u64, Arc<Tab>>>,
    next: AtomicU64,
    closed: AtomicBool,
}

impl BrowserServer {
    pub async fn launch(config: BrowserConfig) -> Result<Self> {
        let shared = match config.xvfb {
            None => Some(Instance::launch(&config, None, false).await?),
            Some(_) => None,
        };
        Ok(Self { config, shared, tabs: Mutex::default(), next: AtomicU64::new(0), closed: AtomicBool::new(false) })
    }

    pub(super) async fn launch_app(mut config: BrowserConfig) -> Result<Self> {
        config.xvfb = None;
        config.sandbox = true;
        let shared = Some(Instance::launch(&config, None, true).await?);
        Ok(Self { config, shared, tabs: Mutex::default(), next: AtomicU64::new(0), closed: AtomicBool::new(false) })
    }

    pub fn config(&self) -> &BrowserConfig {
        &self.config
    }

    pub async fn open_tab(&self, url: &str) -> Result<Arc<Tab>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(closed());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let uri = SurfaceUri::new(SERVER_NAME, &format!("tab{id}"))?;
        let log = Arc::new(Mutex::new(InputLog::default()));
        let size = Arc::new(Mutex::new(TAB_SIZE));
        let (instance, page, capture) = match &self.config.xvfb {
            None => self.open_screencast_tab(log.clone()).await?,
            Some(xvfb) => platform::open_display_tab(&self.config, xvfb, log.clone(), size.clone()).await?,
        };
        let label = Mutex::new(uri.name().to_owned());
        let input_slots = tokio::sync::Semaphore::new(super::tab::WHEEL_WINDOW as usize);
        let tab = Arc::new(Tab { uri, page, instance, log, size, mapper: Default::default(), input_slots, label, capture });
        let opened = tab.navigate(url).await.and_then(|_| {
            let mut tabs = self.tabs.locked();
            if self.closed.load(Ordering::Acquire) {
                return Err(closed());
            }
            tabs.insert(id, tab.clone());
            Ok(())
        });
        if opened.is_err() {
            self.close(&tab).await;
        }
        opened.map(|_| tab)
    }

    async fn open_screencast_tab(&self, log: Arc<Mutex<InputLog>>) -> Result<(Arc<Instance>, Page, Capture)> {
        let instance = self.shared.clone().ok_or_else(closed)?;
        let (width, height) = TAB_SIZE;
        let page = instance.new_page().await?;
        let started = async {
            set_viewport(&page, width, height).await?;
            let events = page.event_listener::<EventScreencastFrame>().await.map_err(cdp)?;
            screencast::start(&page, width, height, JPEG_QUALITY).await?;
            Ok::<_, Error>(events)
        };
        let events = match started.await {
            Ok(events) => events,
            Err(error) => {
                let _ = page.close().await;
                return Err(error);
            }
        };
        let feed = Arc::new(FrameFeed::new(FRAME_BACKLOG));
        let pump = tokio::spawn(screencast::pump(page.clone(), events, feed.clone(), log));
        Ok((instance, page, Capture::Screencast { feed, pump }))
    }

    pub fn tab(&self, uri: &SurfaceUri) -> Result<Arc<Tab>> {
        let tab = self.tabs.locked().values().find(|t| t.uri() == uri).cloned();
        tab.ok_or_else(|| omgui_util::error::err(Errc::NotFound, format!("no tab {uri}")))
    }

    pub fn tabs(&self) -> Vec<Arc<Tab>> {
        self.tabs.locked().values().cloned().collect()
    }

    pub async fn close_tab(&self, uri: &SurfaceUri) -> Result<()> {
        let tab = {
            let mut tabs = self.tabs.locked();
            let id = tabs.iter().find(|(_, t)| t.uri() == uri).map(|(id, _)| *id);
            id.and_then(|id| tabs.remove(&id))
        };
        let Some(tab) = tab else { return fail(Errc::NotFound, format!("no tab {uri}")) };
        self.close(&tab).await;
        Ok(())
    }

    async fn shutdown_instance(tab: &Tab) -> Result<()> {
        let result = tab.instance.shutdown().await;
        tab.capture.join().await;
        result
    }

    async fn close(&self, tab: &Tab) {
        tab.stop_feed();
        let result = if self.shared.is_some() { tab.page.clone().close().await.map_err(cdp) } else { Self::shutdown_instance(tab).await };
        if let Err(error) = result {
            tracing::warn!(%error, uri = %tab.uri(), "closing tab");
        }
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.closed.store(true, Ordering::Release);
        let tabs = std::mem::take(&mut *self.tabs.locked());
        for tab in tabs.values() {
            tab.stop_feed();
            if self.shared.is_none() {
                Self::shutdown_instance(tab).await?;
            }
        }
        if let Some(shared) = &self.shared {
            shared.shutdown().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
