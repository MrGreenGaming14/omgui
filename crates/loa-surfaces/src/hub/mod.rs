//! [`SurfaceHub`]: browser tabs, documents, VNC endpoints and MCP declared surfaces, their events, the
//! `surface_*` tools and the loopback [`McpEndpoint`].

pub mod dom;
mod endpoint;
mod mcp_surface;
mod tools;
#[cfg(feature = "remote-video")]
mod video;

pub use endpoint::{McpEndpoint, SERVER_PREFIX};
#[cfg(feature = "remote-video")]
pub use video::{RemoteVideo, VideoConfig};

use crate::browser::{BrowserConfig, BrowserServer, Tab};
use crate::docs::{DocSurface, DocsServer, Fonts};
use crate::not_found;
use crate::vnc::RfbServer;
use loa_contracts::surface::{Surface, SurfaceInfo, SurfaceUri};
use loa_contracts::tools::ToolSpec;
use loa_mcp::{Manager, Status};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result};
use mcp_surface::{McpSurface, declared_info};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// What the hub starts with.
#[derive(Clone, Debug)]
pub struct HubConfig {
    /// `None` when no Chrome or Chromium is installed.
    pub browser: Option<BrowserConfig>,
    /// Fonts for document pages and agent screenshots.
    pub fonts: Fonts,
    /// Where `surface_screenshot` host tool results are saved.
    pub screenshot_dir: PathBuf,
    #[cfg(feature = "remote-video")]
    pub video: VideoConfig,
    pub capture: CaptureMode,
    /// What the virtual display capture runs with, or why it can't run.
    pub virtual_display: Result<VirtualDisplaySetup, String>,
}

/// How browser tabs are captured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureMode {
    /// Headless Chrome's JPEG screencast.
    #[default]
    Screencast,
    /// Headed Chrome on an Xvfb virtual display per tab, captured raw.
    VirtualDisplay,
}

/// Xvfb and a Chrome that can run headed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDisplaySetup {
    pub xvfb: PathBuf,
    pub chrome: PathBuf,
}

impl VirtualDisplaySetup {
    /// Xvfb on `path_var` and a headed Chrome, or what is missing.
    pub fn find(path_var: Option<&std::ffi::OsStr>, home: Option<&Path>) -> Result<Self, String> {
        if !cfg!(target_os = "linux") {
            return Err(crate::browser::VIRTUAL_DISPLAY_UNAVAILABLE.to_owned());
        }
        let xvfb = crate::browser::find_xvfb(path_var).ok_or("Xvfb isn't installed (install the xvfb package)")?;
        let chrome = crate::browser::find_chrome(path_var, home, true)
            .ok_or("no Chrome or Chromium that runs headed (the headless shell can't)")?;
        Ok(Self { xvfb, chrome })
    }
}

impl HubConfig {
    /// Finds Chrome, Xvfb, ffmpeg and the system fonts; profiles and screenshots go under `state_dir`.
    pub fn discover(state_dir: &Path) -> Self {
        let browser = BrowserConfig::discover().map(|mut config| {
            config.profile_root = Some(state_dir.join("browser"));
            config.sandbox = user_namespaces();
            config
        });
        let path = std::env::var_os("PATH");
        Self {
            browser,
            fonts: Fonts::system(),
            screenshot_dir: state_dir.join("screenshots"),
            #[cfg(feature = "remote-video")]
            video: VideoConfig::discover(),
            capture: CaptureMode::Screencast,
            virtual_display: VirtualDisplaySetup::find(path.as_deref(), loa_util::fs::home().as_deref()),
        }
    }
}

/// Whether unprivileged user namespaces (Chrome's Linux sandbox) are allowed.
fn user_namespaces() -> bool {
    let flag = |path: &str| std::fs::read_to_string(path).ok().map(|s| s.trim() == "1");
    let restricted = flag("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") == Some(true);
    let disabled = flag("/proc/sys/kernel/unprivileged_userns_clone") == Some(false);
    !(restricted || disabled)
}

/// Where a surface comes from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    Browser,
    Document,
    Vm,
    /// Declared by the named third party MCP server.
    Mcp(String),
}

impl Origin {
    /// The server name shown and recorded with the surface.
    pub fn server(&self) -> &str {
        match self {
            Origin::Browser => crate::browser::SERVER_NAME,
            Origin::Document => crate::docs::SERVER_NAME,
            Origin::Vm => crate::vnc::SERVER_NAME,
            Origin::Mcp(server) => server,
        }
    }
}

/// An open surface; `surface` serves viewers and tools in this process.
#[derive(Clone)]
pub struct Opened {
    /// The surface as it was when opened.
    pub info: SurfaceInfo,
    pub origin: Origin,
    pub surface: Arc<dyn Surface>,
    /// The Loa session that owns this surface, or `None` when unowned.
    pub owner: Option<String>,
}

impl Opened {
    pub fn new(surface: Arc<dyn Surface>, origin: Origin, owner: Option<String>) -> Self {
        Self { info: surface.info(), origin, surface, owner }
    }
}

/// Whether `session` may see and use a surface owned by `owner` (its own or unowned).
pub fn visible_to(owner: Option<&str>, session: Option<&str>) -> bool {
    owner.is_none() || owner == session
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opened")
            .field("info", &self.info)
            .field("origin", &self.origin)
            .field("owner", &self.owner)
            .finish_non_exhaustive()
    }
}

/// A surface the Surfaces tab lists: open, or ready to be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub info: SurfaceInfo,
    pub origin: Origin,
    pub open: bool,
    pub owner: Option<String>,
}

/// What changed in the hub, for the UI and the session record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubEvent {
    Opened { info: SurfaceInfo, origin: Origin, owner: Option<String> },
    Closed { uri: SurfaceUri },
    /// The surfaces MCP servers declare changed.
    Declared,
}

/// The surface service: the servers, the open surfaces and their events.
pub struct SurfaceHub {
    config: HubConfig,
    /// Input numbering shared by every tool on this hub.
    tool_input_seq: AtomicU64,
    capture: Mutex<CaptureMode>,
    /// The running browser, launched on first use and relaunched to switch capture.
    browser: tokio::sync::Mutex<Option<Arc<BrowserServer>>>,
    docs: DocsServer,
    vnc: RfbServer,
    /// Surfaces of third party MCP servers, by server.
    declared: Mutex<BTreeMap<String, Vec<SurfaceInfo>>>,
    manager: Mutex<Option<Manager>>,
    open: Mutex<Vec<Opened>>,
    events: broadcast::Sender<HubEvent>,
    #[cfg(feature = "remote-video")]
    video: RemoteVideo,
}

impl SurfaceHub {
    pub fn new(config: HubConfig) -> Arc<Self> {
        Arc::new(Self {
            #[cfg(feature = "remote-video")]
            video: RemoteVideo::new(&config.video),
            tool_input_seq: AtomicU64::new(0),
            capture: Mutex::new(config.capture),
            browser: tokio::sync::Mutex::new(None),
            docs: DocsServer::new(config.fonts.clone()),
            vnc: RfbServer::default(),
            declared: Mutex::default(),
            manager: Mutex::new(None),
            open: Mutex::new(Vec::new()),
            events: broadcast::channel(64).0,
            config,
        })
    }

    pub fn config(&self) -> &HubConfig {
        &self.config
    }

    pub fn events(&self) -> broadcast::Receiver<HubEvent> {
        self.events.subscribe()
    }

    fn emit(&self, event: HubEvent) {
        // No receiver is fine: nobody is watching yet.
        let _ = self.events.send(event);
    }

    /// The `surface_*` tools for sessions; screenshots are also saved under the screenshot directory.
    pub fn tools(self: &Arc<Self>) -> Vec<ToolSpec> {
        tools::scoped(self, None)
    }

    /// Opens a browser tab at `url` (see [`normalize_url`]), launching the browser on first use.
    pub async fn open_browser(&self, url: &str, owner: Option<String>) -> Result<Opened> {
        let tab = self.browser_server().await?.open_tab(&normalize_url(url)).await?;
        Ok(self.register(Opened::new(tab, Origin::Browser, owner)))
    }

    /// Opens a PDF, XLSX, DOCX, PPTX or image file as a document surface.
    pub async fn open_document(&self, path: &Path, owner: Option<String>) -> Result<Opened> {
        let document = self.docs.open_file(path).await?;
        Ok(self.register(Opened::new(Arc::new(document), Origin::Document, owner)))
    }

    /// Connects to the RFB server at `host:port` as `surface://vm/<host:port>`.
    pub async fn open_vm(&self, address: &str, password: Option<String>, owner: Option<String>) -> Result<Opened> {
        let uri = self.vnc.add(address, password)?;
        self.open(&uri, owner).await
    }

    /// Opens a listed surface; an open one is returned as is.
    pub async fn open(&self, uri: &SurfaceUri, owner: Option<String>) -> Result<Opened> {
        if let Some(opened) = self.opened(uri) {
            return Ok(opened);
        }
        let found = self.closed().into_iter().find(|l| &l.info.uri == uri).ok_or_else(|| not_found(uri))?;
        let surface: Arc<dyn Surface> = match &found.origin {
            Origin::Mcp(server) => {
                let manager = self.manager.locked().clone();
                let manager = manager.ok_or_else(|| Error::new(Errc::Closed, "the MCP servers aren't connected"))?;
                Arc::new(McpSurface::new(manager, server.clone(), found.info))
            }
            _ => self.vnc.open(uri).await?,
        };
        Ok(self.register(Opened::new(surface, found.origin, owner)))
    }

    #[cfg(feature = "remote-video")]
    pub fn video(&self) -> &RemoteVideo {
        &self.video
    }

    /// The open surface `uri` for a viewer across the network.
    #[cfg(feature = "remote-video")]
    pub async fn network_surface(&self, uri: &SurfaceUri) -> Result<Arc<dyn Surface>> {
        let opened = self.opened(uri).ok_or_else(|| not_found(uri))?;
        self.video.surface(opened).await
    }

    pub fn capture(&self) -> CaptureMode {
        *self.capture.locked()
    }

    /// Picks how new tabs are captured; the virtual display needs Xvfb and a headed Chrome.
    pub fn set_capture(&self, mode: CaptureMode) -> Result<()> {
        if mode == CaptureMode::VirtualDisplay {
            self.display()?;
        }
        *self.capture.locked() = mode;
        Ok(())
    }

    fn display(&self) -> Result<VirtualDisplaySetup> {
        let unavailable = |e| Error::new(Errc::Unsupported, format!("the virtual display can't run here: {e}"));
        self.config.virtual_display.clone().map_err(unavailable)
    }

    /// Whether the running browser still captures the other way (until its tabs are closed).
    pub async fn capture_pending(&self) -> bool {
        let server = self.browser.lock().await.clone();
        server.is_some_and(|s| mode_of(&s) != self.capture() && !s.tabs().is_empty())
    }

    /// The running browser, launched (or relaunched for another capture once its tabs are closed) as needed.
    async fn browser_server(&self) -> Result<Arc<BrowserServer>> {
        let mut slot = self.browser.lock().await;
        let mode = self.capture();
        if let Some(server) = &*slot {
            if mode_of(server) == mode || !server.tabs().is_empty() {
                return Ok(server.clone());
            }
            if let Err(error) = server.shutdown().await {
                tracing::warn!(%error, "stopping the browser to switch its capture");
            }
            *slot = None;
        }
        let no_browser = "no Chrome or Chromium is installed (looked on PATH, in the usual install locations and in ~/.cache/ms-playwright)";
        let mut config = self.config.browser.clone().ok_or_else(|| Error::new(Errc::NotFound, no_browser))?;
        if mode == CaptureMode::VirtualDisplay {
            let setup = self.display()?;
            (config.executable, config.xvfb) = (setup.chrome, Some(setup.xvfb));
        }
        if let Some(root) = &config.profile_root {
            std::fs::create_dir_all(root)?;
        }
        let server = Arc::new(BrowserServer::launch(config).await?);
        *slot = Some(server.clone());
        Ok(server)
    }

    /// The browser tab behind `uri`, for the structured tools.
    pub async fn tab(&self, uri: &SurfaceUri) -> Result<Arc<Tab>> {
        let server = self.browser.lock().await.clone().ok_or_else(|| not_found(uri))?;
        server.tab(uri)
    }

    pub fn document(&self, uri: &SurfaceUri) -> Result<DocSurface> {
        self.docs.surface(uri)
    }

    fn register(&self, opened: Opened) -> Opened {
        {
            let mut open = self.open.locked();
            if let Some(existing) = open.iter().find(|o| o.info.uri == opened.info.uri) {
                return existing.clone();
            }
            open.push(opened.clone());
        }
        self.emit(HubEvent::Opened { info: opened.info.clone(), origin: opened.origin.clone(), owner: opened.owner.clone() });
        opened
    }

    pub fn opened(&self, uri: &SurfaceUri) -> Option<Opened> {
        self.open.locked().iter().find(|o| &o.info.uri == uri).cloned()
    }

    /// Open surfaces in the order they were opened.
    pub fn open_surfaces(&self) -> Vec<Opened> {
        self.open.locked().clone()
    }

    /// Closes `uri`; VM endpoints and declared surfaces stay listed.
    pub async fn close(&self, uri: &SurfaceUri) -> Result<()> {
        let opened = {
            let mut open = self.open.locked();
            let index = open.iter().position(|o| &o.info.uri == uri).ok_or_else(|| not_found(uri))?;
            open.remove(index)
        };
        #[cfg(feature = "remote-video")]
        self.video.forget(uri);
        match opened.origin {
            Origin::Browser => {
                let server = self.browser.lock().await.clone();
                if let Some(server) = server {
                    server.close_tab(uri).await?;
                }
            }
            Origin::Document => self.docs.close(uri),
            Origin::Vm | Origin::Mcp(_) => {}
        }
        self.emit(HubEvent::Closed { uri: uri.clone() });
        Ok(())
    }

    /// VM endpoints and declared surfaces, whether open or not.
    fn closed(&self) -> Vec<Listed> {
        let vms = self.vnc.list().into_iter().map(|info| Listed { info, origin: Origin::Vm, open: false, owner: None });
        let declared = self.declared.locked();
        let all = declared.iter().flat_map(|(server, infos)| infos.iter().map(move |i| (server, i)));
        let mcp = all.map(|(server, info)| Listed { info: info.clone(), origin: Origin::Mcp(server.clone()), open: false, owner: None });
        vms.chain(mcp).collect()
    }

    /// Open surfaces first, then the closed ones that can be opened by uri.
    pub async fn list(&self) -> Vec<Listed> {
        let open = self.open_surfaces();
        let mut listed: Vec<Listed> = open
            .iter()
            .map(|o| Listed { info: o.surface.info(), origin: o.origin.clone(), open: true, owner: o.owner.clone() })
            .collect();
        listed.extend(self.closed().into_iter().filter(|l| !open.iter().any(|o| o.info.uri == l.info.uri)));
        listed
    }

    /// Reads the `surface://` resources of every running server of `manager`; returns the failed listings.
    pub async fn refresh_declared(&self, manager: &Manager) -> Vec<(String, String)> {
        *self.manager.locked() = Some(manager.clone());
        let (mut declared, mut failed) = (BTreeMap::new(), Vec::new());
        for view in manager.view(&loa_mcp::allow_all).into_iter().filter(|v| v.status == Status::Running) {
            let name = view.spec.name;
            match manager.surfaces(&name).await {
                Ok(surfaces) => {
                    let infos: Vec<SurfaceInfo> = surfaces.into_iter().map(|(uri, r)| declared_info(uri, &r)).collect();
                    if !infos.is_empty() {
                        declared.insert(name, infos);
                    }
                }
                Err(error) => failed.push((name, error.to_string())),
            }
        }
        *self.declared.locked() = declared;
        self.emit(HubEvent::Declared);
        failed
    }
}

fn mode_of(server: &BrowserServer) -> CaptureMode {
    if server.config().xvfb.is_some() { CaptureMode::VirtualDisplay } else { CaptureMode::Screencast }
}

/// Adds `https://` (or `http://` for localhost) to an address typed without a scheme.
pub fn normalize_url(url: &str) -> String {
    let url = url.trim();
    let has_scheme = url.contains("://") || ["about:", "data:", "file:", "chrome:"].iter().any(|s| url.starts_with(s));
    if has_scheme || url.is_empty() {
        url.to_owned()
    } else if url.starts_with("localhost") || url.starts_with("127.") {
        format!("http://{url}")
    } else {
        format!("https://{url}")
    }
}
