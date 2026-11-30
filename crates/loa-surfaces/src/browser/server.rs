//! The `browser` surface server: launches Chrome and keeps its tabs.

use crate::OrErr;
use crate::browser::chrome::{BrowserConfig, JPEG_QUALITY, TAB_SIZE};
use crate::browser::tab::{Capture, Tab, set_viewport};
#[cfg(target_os = "linux")]
use crate::browser::x11::{CaptureTarget, X11Capture, spawn_capture};
#[cfg(target_os = "linux")]
use crate::browser::xvfb::VirtualDisplay;
use crate::browser::{FRAME_BACKLOG, SERVER_NAME, cdp, screencast};
use crate::feed::{FrameFeed, InputLog};
use chromiumoxide::Page;
use chromiumoxide::browser::{Browser, BrowserConfig as CdpConfig};
use chromiumoxide::cdp::browser_protocol::page::EventScreencastFrame;
use futures::StreamExt;
use loa_contracts::surface::SurfaceUri;
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::task::JoinHandle;

/// Xvfb exists only on Linux; no instance of this is ever made elsewhere.
#[cfg(not(target_os = "linux"))]
enum VirtualDisplay {}

#[cfg(not(target_os = "linux"))]
impl VirtualDisplay {
    fn display(&self) -> String {
        match *self {}
    }

    async fn stop(self) -> Result<()> {
        match self {}
    }
}

/// How long Chrome gets to exit after `Browser.close` before it is killed.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound on virtual display captures per second.
#[cfg(target_os = "linux")]
const DISPLAY_FPS: u32 = 60;

/// One running Chrome process and its DevTools connection.
pub(crate) struct Instance {
    browser: tokio::sync::Mutex<Browser>,
    handler: JoinHandle<()>,
    /// The Xvfb server the browser draws on, in display mode.
    display: Mutex<Option<VirtualDisplay>>,
    _profile: TempDir,
}

/// chromiumoxide's default flags without `enable-automation`, plus switches that keep infobars off a headed window:
/// they would sit on top of the captured page, shifting it away from where input lands.
const HEADED_ARGS: [&str; 26] = [
    "disable-background-networking", "enable-features=NetworkService,NetworkServiceInProcess",
    "disable-background-timer-throttling", "disable-backgrounding-occluded-windows", "disable-breakpad",
    "disable-client-side-phishing-detection", "disable-component-extensions-with-background-pages", "disable-default-apps",
    "disable-dev-shm-usage", "disable-features=TranslateUI", "disable-hang-monitor", "disable-ipc-flooding-protection",
    "disable-popup-blocking", "disable-prompt-on-repost", "disable-renderer-backgrounding", "disable-sync",
    "force-color-profile=srgb", "metrics-recording-only", "no-first-run", "password-store=basic", "use-mock-keychain",
    "enable-blink-features=IdleDetection", "lang=en_US", "disable-infobars",
    // Hides the "unsupported command-line flag" bar `--no-sandbox` brings.
    "test-type", "noerrdialogs",
];

impl Instance {
    async fn launch(config: &BrowserConfig, display: Option<VirtualDisplay>) -> Result<Arc<Self>> {
        let mut profile = tempfile::Builder::new();
        profile.prefix("loa-chrome-");
        let profile = match &config.profile_root {
            Some(root) => profile.tempdir_in(root)?,
            None => profile.tempdir()?,
        };
        let mut builder = CdpConfig::builder()
            .chrome_executable(&config.executable)
            .user_data_dir(profile.path())
            .viewport(None)
            .window_size(TAB_SIZE.0, TAB_SIZE.1);
        if !config.sandbox {
            builder = builder.no_sandbox();
        }
        // The builder defaults to headless.
        if let Some(display) = &display {
            builder = builder.with_head().disable_default_args().env("DISPLAY", display.display()).args(HEADED_ARGS);
            builder = builder.args(["ozone-platform=x11", "kiosk", "window-position=0,0", "no-default-browser-check"]);
        }
        let (browser, mut handler) = Browser::launch(builder.build().or_err(Errc::InvalidArgument)?).await.map_err(cdp)?;
        let handler = tokio::spawn(async move {
            while let Some(event) = handler.next().await {
                if let Err(error) = event {
                    tracing::debug!(%error, "chrome devtools connection");
                }
            }
        });
        Ok(Arc::new(Self { browser: tokio::sync::Mutex::new(browser), handler, display: Mutex::new(display), _profile: profile }))
    }

    async fn new_page(&self) -> Result<Page> {
        self.browser.lock().await.new_page("about:blank").await.map_err(cdp)
    }

    /// Closes Chrome (killing it if it does not exit in time), then the display.
    async fn shutdown(&self) -> Result<()> {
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
        // The Chrome and Xvfb processes are killed on drop by their handles.
        self.handler.abort();
    }
}

fn closed() -> Error {
    Error::new(Errc::Closed, "the browser is shut down")
}

/// The `browser` surface server. Tabs are `surface://browser/tab<n>`.
pub struct BrowserServer {
    config: BrowserConfig,
    /// The one headless browser all tabs share, in screencast mode.
    shared: Option<Arc<Instance>>,
    tabs: Mutex<BTreeMap<u64, Arc<Tab>>>,
    next: AtomicU64,
    closed: AtomicBool,
}

impl BrowserServer {
    /// Starts the server: headless Chrome now in screencast mode, else a display and browser per tab when it opens.
    pub async fn launch(config: BrowserConfig) -> Result<Self> {
        let shared = match config.xvfb {
            None => Some(Instance::launch(&config, None).await?),
            Some(_) => None,
        };
        Ok(Self { config, shared, tabs: Mutex::default(), next: AtomicU64::new(0), closed: AtomicBool::new(false) })
    }

    pub fn config(&self) -> &BrowserConfig {
        &self.config
    }

    /// Opens a tab at the configured size and loads `url` in it.
    pub async fn open_tab(&self, url: &str) -> Result<Arc<Tab>> {
        if self.closed.load(Ordering::Acquire) {
            return Err(closed());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let uri = SurfaceUri::new(SERVER_NAME, &format!("tab{id}"))?;
        let tab = Arc::new(match &self.config.xvfb {
            None => self.open_screencast_tab(uri).await?,
            Some(xvfb) => self.open_display_tab(uri, xvfb).await?,
        });
        if let Err(error) = tab.navigate(url).await {
            self.close(&tab).await;
            return Err(error);
        }
        self.tabs.locked().insert(id, tab.clone());
        Ok(tab)
    }

    fn tab_of(uri: SurfaceUri, page: Page, instance: Arc<Instance>, feed: Arc<FrameFeed>, log: Arc<Mutex<InputLog>>, size: Arc<Mutex<(u32, u32)>>, capture: Capture) -> Tab {
        let label = Mutex::new(uri.name().to_owned());
        Tab { uri, page, instance, feed, log, size, mapper: Default::default(), label, capture }
    }

    async fn open_screencast_tab(&self, uri: SurfaceUri) -> Result<Tab> {
        let instance = self.shared.clone().ok_or_else(closed)?;
        let ((width, height), quality) = (TAB_SIZE, JPEG_QUALITY);
        let page = instance.new_page().await?;
        let started = async {
            set_viewport(&page, width, height).await?;
            let events = page.event_listener::<EventScreencastFrame>().await.map_err(cdp)?;
            screencast::start(&page, width, height, quality).await?;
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
        let log = Arc::new(Mutex::new(InputLog::default()));
        let pump = tokio::spawn(screencast::pump(page.clone(), events, feed.clone(), log.clone()));
        let size = Arc::new(Mutex::new((width, height)));
        Ok(Self::tab_of(uri, page, instance, feed, log, size, Capture::Screencast { pump, quality }))
    }

    #[cfg(target_os = "linux")]
    async fn open_display_tab(&self, uri: SurfaceUri, xvfb: &Path) -> Result<Tab> {
        let (width, height) = TAB_SIZE;
        let display = VirtualDisplay::start(xvfb, width, height).await?;
        let socket = display.socket().to_owned();
        let instance = Instance::launch(&self.config, Some(display)).await?;
        let opened = async {
            let page = instance.new_page().await?;
            set_viewport(&page, width, height).await?;
            let capture = tokio::task::spawn_blocking(move || X11Capture::connect(&socket)).await??;
            Ok::<_, Error>((page, capture))
        };
        let (page, capture) = match opened.await {
            Ok(opened) => opened,
            Err(error) => {
                let _ = instance.shutdown().await;
                return Err(error);
            }
        };
        let feed = Arc::new(FrameFeed::new(FRAME_BACKLOG));
        let log = Arc::new(Mutex::new(InputLog::default()));
        let size = Arc::new(Mutex::new((width, height)));
        let screen = capture.screen_size();
        let target = Arc::new(CaptureTarget {
            feed: feed.clone(),
            log: log.clone(),
            size: size.clone(),
            stop: AtomicBool::new(false),
            keyframe: AtomicBool::new(true),
            interval: Duration::from_secs(1) / DISPLAY_FPS,
        });
        // The thread ends when the tab sets `stop` or the display goes away.
        drop(spawn_capture(capture, target.clone()));
        Ok(Self::tab_of(uri, page, instance, feed, log, size, Capture::Display { target, screen }))
    }

    #[cfg(not(target_os = "linux"))]
    async fn open_display_tab(&self, _uri: SurfaceUri, _xvfb: &Path) -> Result<Tab> {
        fail(Errc::Unsupported, format!("virtual display: {}", crate::browser::VIRTUAL_DISPLAY_UNAVAILABLE))
    }

    /// The open tab behind `uri`.
    pub fn tab(&self, uri: &SurfaceUri) -> Result<Arc<Tab>> {
        let tab = self.tabs.locked().values().find(|t| t.uri() == uri).cloned();
        tab.ok_or_else(|| Error::new(Errc::NotFound, format!("no tab {uri}")))
    }

    /// Open tabs in the order they were opened.
    pub fn tabs(&self) -> Vec<Arc<Tab>> {
        self.tabs.locked().values().cloned().collect()
    }

    /// Closes the tab behind `uri`. Its viewers' frame streams end.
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

    /// Whether `tab` runs on the headless browser all tabs share, not one of its own.
    fn shares(&self, tab: &Tab) -> bool {
        self.shared.as_ref().is_some_and(|shared| Arc::ptr_eq(shared, &tab.instance))
    }

    async fn close(&self, tab: &Tab) {
        tab.stop_feed();
        let result = if self.shares(tab) { tab.page.clone().close().await.map_err(cdp) } else { tab.instance.shutdown().await };
        if let Err(error) = result {
            tracing::warn!(%error, uri = %tab.uri(), "closing tab");
        }
    }

    /// Closes every tab and stops every browser and display; later [`open_tab`](Self::open_tab) calls fail.
    pub async fn shutdown(&self) -> Result<()> {
        self.closed.store(true, Ordering::Release);
        let tabs = std::mem::take(&mut *self.tabs.locked());
        for tab in tabs.values() {
            tab.stop_feed();
            if !self.shares(tab) {
                tab.instance.shutdown().await?;
            }
        }
        if let Some(shared) = &self.shared {
            shared.shutdown().await?;
        }
        Ok(())
    }
}
