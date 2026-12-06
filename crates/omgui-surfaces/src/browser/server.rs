use omgui_util::error::OrCode;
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
use omgui_contracts_base::surface::SurfaceUri;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
#[cfg(target_os = "linux")]
use omgui_util::workload::{self, Owner};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::task::JoinHandle;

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

const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "linux")]
const DISPLAY_FPS: u32 = 60;

#[cfg(target_os = "linux")]
const CHROMIUM_CGROUP: &str = "_OMGUI_CHROMIUM_CGROUP";
#[cfg(target_os = "linux")]
const CHROMIUM_BINARY: &str = "_OMGUI_CHROMIUM_BINARY";

#[cfg(target_os = "linux")]
pub fn bootstrap_chromium() -> std::io::Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::io;
    use std::os::unix::{ffi::OsStringExt, process::CommandExt};

    let Some(group) = std::env::var_os(CHROMIUM_CGROUP) else { return Ok(()) };
    let binary = std::env::var_os(CHROMIUM_BINARY)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing Chromium bootstrap executable"))?;
    let decode = |value: std::ffi::OsString| {
        STANDARD.decode(value.into_encoded_bytes())
            .map(std::ffi::OsString::from_vec)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    };
    let binary = decode(binary)?;
    let group = decode(group)?;
    workload::join_terminal(Path::new(&group))?;
    Err(std::process::Command::new(binary)
        .args(std::env::args_os().skip(1))
        .env_remove(CHROMIUM_CGROUP)
        .env_remove(CHROMIUM_BINARY)
        .exec())
}

pub(crate) struct Instance {
    browser: tokio::sync::Mutex<Browser>,
    handler: JoinHandle<()>,
    display: Mutex<Option<VirtualDisplay>>,
    _profile: TempDir,
}

const HEADED_ARGS: [&str; 26] = [
    "disable-background-networking", "enable-features=NetworkService,NetworkServiceInProcess",
    "disable-background-timer-throttling", "disable-backgrounding-occluded-windows", "disable-breakpad",
    "disable-client-side-phishing-detection", "disable-component-extensions-with-background-pages", "disable-default-apps",
    "disable-dev-shm-usage", "disable-features=TranslateUI", "disable-hang-monitor", "disable-ipc-flooding-protection",
    "disable-popup-blocking", "disable-prompt-on-repost", "disable-renderer-backgrounding", "disable-sync",
    "force-color-profile=srgb", "metrics-recording-only", "no-first-run", "password-store=basic", "use-mock-keychain",
    "enable-blink-features=IdleDetection", "lang=en_US", "disable-infobars",
    "test-type", "noerrdialogs",
];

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
    async fn launch(config: &BrowserConfig, display: Option<VirtualDisplay>, app: bool) -> Result<Arc<Self>> {
        let profile = create_profile(config.profile_root.as_deref())?;
        let mut builder = CdpConfig::builder()
            .chrome_executable(&config.executable)
            .user_data_dir(profile.path())
            .viewport(None)
            .window_size(TAB_SIZE.0, TAB_SIZE.1);
        if !config.sandbox {
            builder = builder.no_sandbox();
        }
        if app {
            builder = builder.args([
                "proxy-server=http://omgui-mcp-app.invalid:9", "proxy-bypass-list=<-loopback>",
                "host-resolver-rules=MAP * ~NOTFOUND", "disable-quic", "disable-extensions",
                "force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            ]);
        }
        if let Some(display) = &display {
            builder = builder.with_head().disable_default_args().env("DISPLAY", display.display()).args(HEADED_ARGS);
            builder = builder.args(["ozone-platform=x11", "kiosk", "window-position=0,0", "no-default-browser-check"]);
        }
        #[cfg(target_os = "linux")]
        let enrollment = workload::enroll(Owner::Job(if app { "MCP app browser".into() } else { "Browser surface".into() }))?;
        #[cfg(target_os = "linux")]
        if let Some(group) = &enrollment {
            use base64::{Engine as _, engine::general_purpose::STANDARD};

            let canonical = tokio::fs::canonicalize(&config.executable).await?;
            let executable = if canonical.ends_with("snap") { std::path::absolute(&config.executable)? } else { canonical };
            let launcher = profile.path().join("workload-launch");
            let desktop = std::process::id();
            let script = format!("#!/bin/sh\n[ \"$PPID\" = {desktop} ] || exit 1\nexec /proc/{desktop}/exe \"$@\"\n");
            omgui_util::fs::write_atomic(&launcher, script.as_bytes(), Some(0o700))?;
            builder = builder.chrome_executable(launcher)
                .env(CHROMIUM_BINARY, STANDARD.encode(executable.as_os_str().as_encoded_bytes()))
                .env(CHROMIUM_CGROUP, STANDARD.encode(group.cgroup_procs().as_os_str().as_encoded_bytes()));
        }
        let (browser, mut handler) = Browser::launch(builder.build().or_code(Errc::InvalidArgument)?).await.map_err(cdp)?;
        #[cfg(target_os = "linux")]
        drop(enrollment);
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
        self.handler.abort();
    }
}

fn closed() -> Error {
    Error::new(Errc::Closed, "the browser is shut down")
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
        // MCP app documents always get a fresh, sandboxed headless browser.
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
        let input_slots = tokio::sync::Semaphore::new(super::tab::WHEEL_WINDOW as usize);
        Tab { uri, page, instance, feed, log, size, mapper: Default::default(), input_slots, label, capture }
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
        let capture = tokio::task::spawn_blocking(move || {
            let capture = X11Capture::connect(&socket)?;
            if let Err(error) = capture.set_refresh_rate(240) {
                tracing::warn!(%error, "keeping Xvfb's default refresh rate");
            }
            Ok::<_, Error>(capture)
        }).await??;
        let instance = Instance::launch(&self.config, Some(display), false).await?;
        let opened = async {
            let page = instance.new_page().await?;
            set_viewport(&page, width, height).await?;
            Ok::<_, Error>(page)
        };
        let page = match opened.await {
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
        drop(spawn_capture(capture, target.clone()));
        Ok(Self::tab_of(uri, page, instance, feed, log, size, Capture::Display { target, screen }))
    }

    #[cfg(not(target_os = "linux"))]
    async fn open_display_tab(&self, _uri: SurfaceUri, _xvfb: &Path) -> Result<Tab> {
        fail(Errc::Unsupported, format!("virtual display: {}", crate::browser::VIRTUAL_DISPLAY_UNAVAILABLE))
    }

    pub fn tab(&self, uri: &SurfaceUri) -> Result<Arc<Tab>> {
        let tab = self.tabs.locked().values().find(|t| t.uri() == uri).cloned();
        tab.ok_or_else(|| Error::new(Errc::NotFound, format!("no tab {uri}")))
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

#[cfg(test)]
mod tests {
    use super::create_profile;

    #[test]
    fn first_launch_creates_independent_profiles_under_the_configured_root() {
        let state = tempfile::tempdir().unwrap();
        let root = state.path().join("surfaces").join("browser");
        let first = create_profile(Some(&root)).unwrap();
        let second = create_profile(Some(&root)).unwrap();
        assert_eq!(first.path().parent(), Some(root.as_path()));
        assert_eq!(second.path().parent(), Some(root.as_path()));
        assert_ne!(first.path(), second.path());
        drop(first);
        assert!(second.path().is_dir());
        drop(second);
        assert_eq!(root.read_dir().unwrap().count(), 0);
    }

    #[test]
    fn a_file_at_the_configured_profile_root_returns_an_error() {
        let state = tempfile::tempdir().unwrap();
        let root = state.path().join("browser");
        std::fs::write(&root, b"existing file").unwrap();
        assert!(create_profile(Some(&root)).is_err());
        assert_eq!(std::fs::read(root).unwrap(), b"existing file");
    }
}
