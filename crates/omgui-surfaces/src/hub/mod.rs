mod browser_backend;
mod catalog;
pub mod dom;
mod endpoint;
mod mcp_backend;
mod mcp_surface;
mod tools;
#[cfg(test)]
mod tests;
#[cfg(feature = "remote-video")]
mod video;

pub use endpoint::{McpEndpoint, SERVER_PREFIX};
#[cfg(feature = "remote-video")]
pub use video::{RemoteVideo, VideoConfig};

use browser_backend::BrowserBackend;
use catalog::Catalog;
use mcp_backend::McpBackend;
use crate::browser::{BrowserConfig, Tab};
use crate::docs::{DocSurface, DocsServer, Fonts};
use crate::docker::{self, Docker, PendingInput, View};
use crate::not_found;
use crate::vnc::RfbServer;
use omgui_contracts_base::surface::{Surface, SurfaceInfo, SurfaceUri};
use omgui_contracts_base::tools::ToolSpec;
use omgui_mcp::Manager;
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{Mutex as AsyncMutex, broadcast, watch};

#[derive(Clone, Debug)]
pub struct HubConfig {
    pub browser: Option<BrowserConfig>,
    pub fonts: Fonts,
    pub screenshot_dir: PathBuf,
    #[cfg(feature = "remote-video")]
    pub video: VideoConfig,
    pub capture: CaptureMode,
    pub virtual_display: Result<VirtualDisplaySetup, String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureMode {
    #[default]
    Screencast,
    VirtualDisplay,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualDisplaySetup {
    pub xvfb: PathBuf,
    pub chrome: PathBuf,
}

impl VirtualDisplaySetup {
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
            virtual_display: VirtualDisplaySetup::find(path.as_deref(), omgui_util::fs::home().as_deref()),
        }
    }
}

fn user_namespaces() -> bool {
    let flag = |path: &str| std::fs::read_to_string(path).ok().map(|s| s.trim() == "1");
    let restricted = flag("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") == Some(true);
    let disabled = flag("/proc/sys/kernel/unprivileged_userns_clone") == Some(false);
    !(restricted || disabled)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    Browser,
    Document,
    Vm,
    Mcp(String),
}

impl Origin {
    pub fn server(&self) -> &str {
        match self {
            Origin::Browser => crate::browser::SERVER_NAME,
            Origin::Document => crate::docs::SERVER_NAME,
            Origin::Vm => crate::vnc::SERVER_NAME,
            Origin::Mcp(server) => server,
        }
    }
}

#[derive(Clone)]
pub struct Opened {
    pub info: SurfaceInfo,
    docker: Option<Arc<View>>,
    pub origin: Origin,
    pub surface: Arc<dyn Surface>,
    pub owner: Option<String>,
}

impl Opened {
    pub fn new(surface: Arc<dyn Surface>, origin: Origin, owner: Option<String>) -> Self {
        Self { info: surface.info(), origin, surface, owner, docker: None }
    }

    pub async fn prepare_input(
        &self, event: omgui_contracts_base::surface::InputEvent, agent: bool,
    ) -> Result<Option<PendingInput>> {
        if let Some(view) = &self.docker {
            return view.plan_input(event, agent).await;
        }
        self.surface.input(event).await?;
        Ok(None)
    }

    pub async fn apply_approved_input(&self, pending: PendingInput) -> Result<()> {
        self.docker.as_ref().ok_or_else(docker::not_approved)?.approve(pending).await
    }
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub info: SurfaceInfo,
    pub origin: Origin,
    pub open: bool,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubEvent {
    Opened { info: SurfaceInfo, origin: Origin, owner: Option<String> },
    Closed { uri: SurfaceUri },
    Declared,
    /// An agent asks the app to show the user a local file, as a click on its chat link would.
    Show { path: PathBuf, owner: Option<String> },
}

/// Which owners may still open surfaces: retirement is final for a session, and closing
/// is final for the hub, so a late open can never resurrect a deleted or shut-down owner.
#[derive(Default)]
struct Admission {
    closed: bool,
    retired: HashSet<String>,
    /// Admitted opens per owner (`None` is a shared open), and in total.
    pending: HashMap<Option<String>, usize>,
    total: usize,
}

/// One admitted open; retiring its owner waits for this to drop.
struct Admit<'a> {
    hub: &'a SurfaceHub,
    owner: Option<String>,
}

impl Drop for Admit<'_> {
    fn drop(&mut self) {
        let mut admission = self.hub.admission.locked();
        if let Some(count) = admission.pending.get_mut(&self.owner) {
            *count -= 1;
            if *count == 0 {
                admission.pending.remove(&self.owner);
            }
        }
        admission.total = admission.total.saturating_sub(1);
        drop(admission);
        self.hub.admission_changed();
    }
}

pub struct SurfaceHub {
    config: HubConfig,
    tool_input_seq: AtomicU64,
    browser: BrowserBackend,
    docs: DocsServer,
    vnc: RfbServer,
    mcp: McpBackend,
    docker: Docker,
    open: Mutex<Vec<Opened>>,
    admission: Mutex<Admission>,
    admission_changed: watch::Sender<u64>,
    /// Per-endpoint reservations, so one handshake at a time owns a VNC address's credentials.
    vm_slots: Mutex<HashMap<String, Weak<AsyncMutex<()>>>>,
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
            browser: BrowserBackend::new(config.capture),
            docs: DocsServer::new(config.fonts.clone()),
            vnc: RfbServer::default(),
            mcp: McpBackend::default(),
            docker: Docker::default(),
            open: Mutex::new(Vec::new()),
            admission: Mutex::default(),
            admission_changed: watch::channel(0).0,
            vm_slots: Mutex::default(),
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
        let _ = self.events.send(event);
    }

    fn admission_changed(&self) {
        self.admission_changed.send_modify(|version| *version += 1);
    }

    /// Admits one open for `owner`; the returned guard keeps retirement and shutdown waiting.
    fn admit(&self, owner: Option<&str>) -> Result<Admit<'_>> {
        let mut admission = self.admission.locked();
        if admission.closed {
            return Err(Error::new(Errc::Closed, "the surface hub is closed"));
        }
        if let Some(owner) = owner
            && admission.retired.contains(owner)
        {
            return Err(Error::new(Errc::Rejected, format!("session {owner} has no surfaces to open")));
        }
        *admission.pending.entry(owner.map(str::to_owned)).or_default() += 1;
        admission.total += 1;
        Ok(Admit { hub: self, owner: owner.map(str::to_owned) })
    }

    async fn wait_until(&self, done: impl Fn(&Admission) -> bool) {
        let mut changed = self.admission_changed.subscribe();
        while !done(&self.admission.locked()) {
            if changed.changed().await.is_err() {
                return;
            }
        }
    }

    /// Refuses later opens for a deleted session and waits for its admitted ones to settle.
    pub async fn retire_owner(&self, owner: &str) {
        self.admission.locked().retired.insert(owner.to_owned());
        self.admission_changed();
        self.wait_until(|admission| !admission.pending.get(&Some(owner.to_owned())).is_some_and(|count| *count > 0)).await;
    }

    /// Refuses every later open and waits for the admitted ones, so a shutdown sweep is final.
    pub async fn close_admission(&self) {
        self.admission.locked().closed = true;
        self.admission_changed();
        self.wait_until(|admission| admission.total == 0).await;
    }

    /// The reservation for a VNC endpoint: one handshake owns it from credential change to registration.
    fn vm_slot(&self, address: &str) -> Arc<AsyncMutex<()>> {
        let mut slots = self.vm_slots.locked();
        slots.retain(|_, slot| slot.strong_count() > 0);
        if let Some(slot) = slots.get(address).and_then(Weak::upgrade) {
            return slot;
        }
        let slot = Arc::new(AsyncMutex::new(()));
        slots.insert(address.to_owned(), Arc::downgrade(&slot));
        slot
    }

    pub fn tools(self: &Arc<Self>) -> Vec<ToolSpec> {
        tools::scoped(self, None)
    }

    fn docker_tools(self: &Arc<Self>, approval: docker::Approve) -> Option<Vec<ToolSpec>> {
        let mut specs = tools::scoped_with_approval(self, Some(docker::SERVER_NAME), Some(approval.clone()));
        specs.extend(self.docker.tools(approval)?);
        Some(specs)
    }

    pub async fn refresh_docker(&self) {
        if self.docker.refresh().await {
            self.emit(HubEvent::Declared);
        }
    }

    fn check_docker_owner(&self, owner: Option<&str>) -> Result<()> {
        let admission = self.admission.locked();
        if owner.is_none_or(|owner| admission.closed || admission.retired.contains(owner)) {
            return Err(Error::new(Errc::PermissionDenied, "Docker MCP requires an active local session"));
        }
        Ok(())
    }

    pub async fn open_browser(&self, url: &str, owner: Option<String>) -> Result<Opened> {
        let _admitted = self.admit(owner.as_deref())?;
        let tab = self.browser.open_tab(url, &self.config).await?;
        Ok(self.register(Opened::new(tab, Origin::Browser, owner)))
    }

    pub async fn open_document(&self, path: &Path, owner: Option<String>) -> Result<Opened> {
        let _admitted = self.admit(owner.as_deref())?;
        let document = self.docs.open_file(path).await?;
        Ok(self.register(Opened::new(Arc::new(document), Origin::Document, owner)))
    }

    /// Re-reads a document, or reloads a browser page, after the file behind it changed.
    pub async fn reload(&self, uri: &SurfaceUri) -> Result<()> {
        let origin = self.open.locked().iter().find(|o| &o.info.uri == uri).map(|o| o.origin.clone());
        match origin {
            Some(Origin::Browser) => self.tab(uri).await?.reload().await,
            Some(Origin::Document) => self.document(uri)?.reload().await,
            None if matches!(uri.server(), crate::browser::SERVER_NAME | crate::docs::SERVER_NAME) => Err(not_found(uri)),
            _ => Ok(()),
        }
    }

    /// The surface a VNC address would open, before any credentials are stored for it.
    pub fn vm_uri(&self, address: &str) -> Result<SurfaceUri> {
        self.vnc.uri(address)
    }

    pub async fn open_vm(&self, address: &str, password: Option<String>, owner: Option<String>) -> Result<Opened> {
        let uri = self.vnc.uri(address)?;
        // One reservation per endpoint: a pending handshake keeps its credentials until it
        // registers, so another session can't slip a password change in between.
        let slot = self.vm_slot(uri.name());
        let _handshake = slot.lock_owned().await;
        let _admitted = self.admit(owner.as_deref())?;
        // Another session's desktop keeps its credentials: refuse before `add` stores them.
        if let Some(existing) = self.opened(&uri) {
            if !visible_to(existing.owner.as_deref(), owner.as_deref()) {
                return Err(Error::new(Errc::Rejected, format!("{uri} belongs to another session")));
            }
            return Ok(existing);
        }
        let uri = self.vnc.add(address, password)?;
        self.open(&uri, owner).await
    }

    fn catalogs(&self) -> [&dyn Catalog; 2] {
        [&self.vnc, &self.mcp]
    }

    pub async fn open(&self, uri: &SurfaceUri, owner: Option<String>) -> Result<Opened> {
        let _admitted = self.admit(owner.as_deref())?;
        if let Some(opened) = self.opened(uri) {
            if uri.server() == docker::SERVER_NAME && !visible_to(opened.owner.as_deref(), owner.as_deref()) {
                return Err(Error::new(Errc::PermissionDenied, "That Docker surface belongs to another session"));
            }
            return Ok(opened);
        }
        if uri.server() == docker::SERVER_NAME {
            let view = self.docker.open(uri, self.config.fonts.clone()).await?;
            let mut opened = Opened::new(view.clone(), Origin::Mcp(docker::MCP_NAME.to_owned()), owner);
            opened.docker = Some(view);
            return Ok(self.register(opened));
        }
        let mut listed = Vec::new();
        for catalog in self.catalogs() {
            catalog.list(&mut listed);
            if let Some(found) = listed.drain(..).find(|l| &l.info.uri == uri) {
                let surface = catalog.open(found.origin.server(), found.info).await?;
                return Ok(self.register(Opened::new(surface, found.origin, owner)));
            }
        }
        Err(not_found(uri))
    }

    /// Attach an already authorized read-only picture from a peer's Docker view.
    pub fn open_peer_docker(&self, surface: Arc<dyn Surface>, owner: Option<String>) -> Result<Opened> {
        let _admitted = self.admit(owner.as_deref())?;
        if surface.info().uri.server() != docker::PEER_SERVER_NAME {
            return Err(Error::new(Errc::InvalidArgument, "Not a shared Docker view"));
        }
        let opened = self.register(Opened::new(surface, Origin::Mcp(docker::PEER_SERVER_NAME.to_owned()), owner.clone()));
        if !visible_to(opened.owner.as_deref(), owner.as_deref()) {
            return Err(Error::new(Errc::PermissionDenied, "That Docker view belongs to another session"));
        }
        Ok(opened)
    }

    #[cfg(feature = "remote-video")]
    pub fn video(&self) -> &RemoteVideo {
        &self.video
    }

    #[cfg(feature = "remote-video")]
    pub async fn network_surface(&self, uri: &SurfaceUri) -> Result<Arc<dyn Surface>> {
        let opened = self.opened(uri).ok_or_else(|| not_found(uri))?;
        self.video.surface(opened).await
    }

    pub fn capture(&self) -> CaptureMode {
        self.browser.capture()
    }

    pub fn set_capture(&self, mode: CaptureMode) -> Result<()> {
        self.browser.set_capture(mode, &self.config)
    }

    pub async fn capture_pending(&self) -> bool {
        self.browser.capture_pending().await
    }

    pub async fn tab(&self, uri: &SurfaceUri) -> Result<Arc<Tab>> {
        self.browser.tab(uri).await
    }

    /// The HTML of a browser surface's current page; other surfaces have no page source.
    pub async fn page_source(&self, uri: &SurfaceUri) -> Result<String> {
        let opened = self.opened(uri).ok_or_else(|| not_found(uri))?;
        if opened.origin != Origin::Browser {
            return Err(Error::new(Errc::Unsupported, format!("{uri} is not a browser surface, it has no page source")));
        }
        self.tab(uri).await?.page_source().await
    }

    pub fn document(&self, uri: &SurfaceUri) -> Result<DocSurface> {
        self.docs.surface(uri)
    }

    fn register(&self, opened: Opened) -> Opened {
        let opened = opened;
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

    pub fn open_surfaces(&self) -> Vec<Opened> {
        self.open.locked().clone()
    }

    pub async fn close(&self, uri: &SurfaceUri) -> Result<()> {
        let opened = {
            let mut open = self.open.locked();
            let index = open.iter().position(|o| &o.info.uri == uri).ok_or_else(|| not_found(uri))?;
            open.remove(index)
        };
        if let Some(view) = &opened.docker {
            view.close();
        }
        #[cfg(feature = "remote-video")]
        self.video.forget(uri);
        match opened.origin {
            Origin::Browser => self.browser.close(uri).await?,
            Origin::Document => self.docs.close(uri),
            Origin::Vm | Origin::Mcp(_) => {}
        }
        self.emit(HubEvent::Closed { uri: uri.clone() });
        Ok(())
    }

    pub async fn list(&self) -> Vec<Listed> {
        let open = self.open_surfaces();
        let mut listed: Vec<Listed> = open
            .iter()
            .map(|o| Listed { info: o.surface.info(), origin: o.origin.clone(), open: true, owner: o.owner.clone() })
            .collect();
        for catalog in self.catalogs() {
            catalog.list(&mut listed);
        }
        self.docker.list(&mut listed);
        listed.retain(|item| item.open || !open.iter().any(|o| o.info.uri == item.info.uri));
        listed
    }

    pub async fn refresh_declared(&self, manager: &Manager) -> Vec<(String, String)> {
        let failed = self.mcp.refresh_declared(manager).await;
        self.emit(HubEvent::Declared);
        failed
    }
}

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
