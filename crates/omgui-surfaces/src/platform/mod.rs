mod discovery;
#[cfg(target_os = "linux")]
mod x11;
#[cfg(target_os = "linux")]
mod xvfb;

pub(super) use discovery::{PLAYWRIGHT, installed_browsers};
pub(crate) use discovery::user_namespaces;
use super::chrome::{BrowserConfig, JPEG_QUALITY, TAB_SIZE};
use super::server::Instance;
use super::tab::{Tab, set_viewport};
use super::{cdp, screencast};
use crate::feed::{FrameFeed, InputLog};
use chromiumoxide::Page;
use chromiumoxide::browser::{Browser, BrowserConfig as CdpConfig};
use futures::StreamExt;
use omgui_contracts_base::surface::Frame;
use omgui_util::LockExt;
use omgui_util::error::OrCode;
use omgui_util_api::error::{Errc, Result};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

#[cfg(target_os = "linux")]
use {
    super::FRAME_BACKLOG,
    omgui_util::workload::{self, Owner},
    omgui_util_api::error::Error,
    std::time::Duration,
    x11::{CaptureTarget, X11Capture, spawn_capture},
};
#[cfg(target_os = "linux")]
pub(super) use xvfb::VirtualDisplay;

pub(crate) const VIRTUAL_DISPLAY_SUPPORTED: bool = cfg!(target_os = "linux");
pub const VIRTUAL_DISPLAY_UNAVAILABLE: &str = "needs Linux (Xvfb)";

#[cfg(target_os = "linux")]
fn display_error(e: impl std::fmt::Display) -> Error {
    omgui_util::error::err(Errc::Io, format!("virtual display: {e}"))
}


#[cfg(not(target_os = "linux"))]
pub(super) enum VirtualDisplay {}

#[cfg(not(target_os = "linux"))]
impl VirtualDisplay {
    pub(super) fn display(&self) -> String {
        match *self {}
    }

    pub(super) async fn stop(self) -> Result<()> {
        match self {}
    }
}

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

pub(super) async fn launch(config: &BrowserConfig, profile: &TempDir, display: Option<&VirtualDisplay>, app: bool) -> Result<(Browser, JoinHandle<()>)> {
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
    if let Some(display) = display {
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
    Ok((browser, handler))
}

#[cfg(target_os = "linux")]
pub(super) async fn open_display_tab(config: &BrowserConfig, xvfb: &Path, log: Arc<Mutex<InputLog>>, size: Arc<Mutex<(u32, u32)>>) -> Result<(Arc<Instance>, Page, Capture)> {
    let (width, height) = TAB_SIZE;
    let display = VirtualDisplay::start(xvfb, width, height).await?;
    let socket = display.socket().to_owned();
    let capture = tokio::task::spawn_blocking(move || {
        let capture = X11Capture::connect(&socket)?;
        if let Err(error) = capture.set_refresh_rate(240) {
            tracing::warn!(%error, "keeping Xvfb's default refresh rate");
        }
        Ok::<_, Error>(capture)
    }).await.map_err(omgui_util::error::join_error)??;
    let instance = Instance::launch(config, Some(display), false).await?;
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
    let screen = capture.screen_size();
    let target = Arc::new(CaptureTarget::new(FrameFeed::new(FRAME_BACKLOG), size));
    let thread = spawn_capture(capture, target.clone(), log, Duration::from_secs(1) / DISPLAY_FPS);
    let capture = Capture::Display { target, screen, thread: Mutex::new(Some(thread)) };
    Ok((instance, page, capture))
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn open_display_tab(_: &BrowserConfig, _: &Path, _: Arc<Mutex<InputLog>>, _: Arc<Mutex<(u32, u32)>>) -> Result<(Arc<Instance>, Page, Capture)> {
    omgui_util::error::fail(Errc::Unsupported, format!("virtual display: {VIRTUAL_DISPLAY_UNAVAILABLE}"))
}

pub(crate) enum Capture {
    Screencast { feed: Arc<FrameFeed>, pump: JoinHandle<()> },
    #[cfg(target_os = "linux")]
    Display { target: Arc<CaptureTarget>, screen: (u32, u32), thread: Mutex<Option<std::thread::JoinHandle<()>>> },
}

impl Capture {
    pub(super) async fn join(&self) {
        #[cfg(target_os = "linux")]
        if let Capture::Display { thread, .. } = self {
            let handle = thread.locked().take();
            if let Some(handle) = handle {
                let _ = tokio::task::spawn_blocking(move || handle.join()).await;
            }
        }
    }

    pub(super) fn frames(&self) -> Result<broadcast::Receiver<Arc<Frame>>> {
        match self {
            Capture::Screencast { feed, .. } => {
                let receiver = feed.subscribe();
                feed.republish_keyframe();
                Ok(receiver)
            }
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.subscribe(),
        }
    }

    pub(super) fn request_keyframe(&self) -> Result<()> {
        match self {
            Capture::Screencast { feed, .. } => feed.republish_keyframe(),
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.request_keyframe()?,
        }
        Ok(())
    }
}

impl Tab {
    pub(super) async fn resize(&self, width: u32, height: u32) -> Result<()> {
        #[cfg(target_os = "linux")]
        let (width, height) = match &self.capture {
            Capture::Display { screen, .. } => (width.min(screen.0), height.min(screen.1)),
            Capture::Screencast { .. } => (width, height),
        };
        if (width, height) == self.size() {
            return Ok(());
        }
        match &self.capture {
            Capture::Screencast { .. } => {
                screencast::stop(&self.page).await?;
                set_viewport(&self.page, width, height).await?;
                screencast::start(&self.page, width, height, JPEG_QUALITY).await?;
                *self.size.locked() = (width, height);
            }
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => {
                set_viewport(&self.page, width, height).await?;
                target.resize(width, height);
            }
        }
        Ok(())
    }

    pub(crate) fn stop_feed(&self) {
        match &self.capture {
            Capture::Screencast { pump, .. } => pump.abort(),
            #[cfg(target_os = "linux")]
            Capture::Display { target, .. } => target.stop(),
        }
    }
}
