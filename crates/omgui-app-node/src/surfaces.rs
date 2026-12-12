//! The Surfaces tile exposes browser pages, documents and VNC desktops
//! hosted by `SurfaceHub` to Electron through narrow queries.
//!
//! One hub serves each desktop workspace and outlives renderer reloads and
//! detached windows. Every query is scoped to the session the renderer shows:
//! a surface owned by another session is neither listed nor reachable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use bytes::Bytes;
use napi::bindgen_prelude::Buffer;
use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::Application;
use omgui_contracts_base::surface::{
    Encoding, Frame, Input, InputEvent, Modifiers, MouseButton, Rect, Surface, SurfaceMode, SurfaceUri,
};
use omgui_contracts_harness::SessionConfig;
use omgui_core::attr;
use omgui_mcp::Manager;
use omgui_settings::app::BrowserCapture;
use omgui_surfaces::docs::{Format, LinkTarget, Paged, open_pages};
use omgui_surfaces::docker::{Approve, Authorize, PendingInput, not_approved};
use omgui_surfaces::pixels::{self, MAX_EDGE};
use omgui_surfaces::{CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, SurfaceHub, normalize_url, visible_to};
use omgui_util::LockExt;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{OnceCell, watch};
use tokio::task::AbortHandle;

use crate::runtime::{Lease, blocking};
use crate::{operation_error, validate_session_id};

const MAX_WAIT: Duration = Duration::from_secs(30);
/// A picture nobody asked for in this long stops following its surface.
const VIEWER_IDLE: Duration = Duration::from_secs(30);
/// How often documents opened from a file are checked for changes on disk.
const FILE_CHECK: Duration = Duration::from_secs(1);
const MAX_URI: usize = 512;
const MAX_URL: usize = 8_192;
const MAX_ADDRESS: usize = 255;
const MAX_PASSWORD: usize = 1_024;
const MAX_INPUT_JSON: usize = 16_384;
const MAX_KEY: usize = 64;
/// A tab label: page titles and file names arrive from the wide world, so keep them printable and short.
const MAX_NAME: usize = 512;
const MAX_TEXT: usize = 4_096;
const MAX_SCROLL: f32 = 100_000.0;
const MAX_PAGES: u32 = 100_000;
const MAX_LINKS: usize = 512;
/// The largest page picture rendered for the renderer, in pixels.
const MAX_PAGE_PIXELS: f64 = 32.0 * 1024.0 * 1024.0;
const SCALE_RANGE: (f64, f64) = (0.05, 8.0);

type Stamp = (SystemTime, u64);

static WORKSPACES: LazyLock<Mutex<HashMap<PathBuf, Arc<OnceCell<Arc<Surfaces>>>>>> = LazyLock::new(Mutex::default);

/// A document or HTML page opened from a local file, reloaded when the file changes.
struct File {
    path: PathBuf,
    stamp: Option<Stamp>,
    version: u32,
    problem: Option<String>,
}

/// A document's pages, parsed once per version for rendering.
struct Paper {
    version: u32,
    pages: Box<dyn Paged>,
}

struct Surfaces {
    hub: Arc<SurfaceHub>,
    data_dir: PathBuf,
    /// The app's MCP client, so surfaces declared by configured servers are listed and reachable.
    manager: Option<Manager>,
    /// The MCP servers that give harness sessions the hub's surface tools, started on first use.
    endpoint: OnceCell<Option<Arc<McpEndpoint>>>,
    docker_endpoint: OnceCell<McpEndpoint>,
    confirmations: Mutex<HashMap<SurfaceUri, Confirmation>>,
    peers: OnceLock<omgui_p2p::NodeSlot>,
    peer_offers: Mutex<Vec<(SurfaceUri, String)>>,
    revision: watch::Sender<u64>,
    viewers: Mutex<HashMap<SurfaceUri, Arc<Viewer>>>,
    files: Mutex<HashMap<SurfaceUri, File>>,
    papers: Mutex<HashMap<SurfaceUri, Arc<Paper>>>,
    pump: OnceLock<AbortHandle>,
    mcp: OnceLock<AbortHandle>,
    closed: AtomicBool,
}

struct Confirmation {
    ticket: String,
    deadline: Instant,
    opened: Opened,
    input: PendingInput,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    uri: String,
    name: String,
    server: String,
    mode: &'static str,
    width: u32,
    height: u32,
    /// Open to every session rather than owned by the one asking.
    shared: bool,
    version: u32,
    problem: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Offer {
    uri: String,
    name: String,
    server: String,
    mode: &'static str,
    width: u32,
    height: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Browser {
    label: String,
    sandbox: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    revision: String,
    browser: Option<Browser>,
    capture: &'static str,
    virtual_display_unavailable: Option<String>,
    capture_pending: bool,
    open: Vec<Entry>,
    available: Vec<Offer>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentView {
    version: u32,
    format: Format,
    pages: Vec<PageView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PageView {
    width: f32,
    height: f32,
    links: Vec<LinkView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LinkView {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    page: Option<usize>,
    url: Option<String>,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(Status::InvalidArg, message.into())
}

fn session_arg(session: Option<String>) -> Result<Option<String>> {
    if let Some(id) = &session {
        validate_session_id(id)?;
    }
    Ok(session)
}

fn plain_text(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

fn uri_arg(uri: &str) -> Result<SurfaceUri> {
    if uri.len() > MAX_URI || !plain_text(uri) {
        return Err(invalid("Invalid surface"));
    }
    uri.parse().map_err(|_| invalid("Invalid surface"))
}

/// A page the renderer may open: the browser normalizes what was typed, and only web pages pass.
fn web_url(url: &str) -> Result<String> {
    if url.len() > MAX_URL || !plain_text(url) {
        return Err(invalid("Invalid page address"));
    }
    let url = normalize_url(url);
    let scheme = url.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
    match scheme.as_deref() {
        Some(scheme @ ("http" | "https")) => {
            // The scheme matched, so the prefix is ASCII and the rest is the host and path.
            if url[scheme.len() + 3..].trim().is_empty() {
                return Err(invalid("Only http and https pages open in a browser surface"));
            }
            Ok(url)
        }
        _ => Err(invalid("Only http and https pages open in a browser surface")),
    }
}

fn wait(wait_ms: Option<u32>) -> Duration {
    Duration::from_millis(u64::from(wait_ms.unwrap_or(0))).min(MAX_WAIT)
}

fn is_html(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ["html", "htm", "xhtml"].iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

/// `file://` URL for an absolute path, escaping what a URL would read as syntax.
fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.to_string_lossy().replace('\\', "/").bytes() {
        match byte {
            b' ' | b'%' | b'#' | b'?' | b'"' | 0x00..=0x1F | 0x7F | 0x80.. => url.push_str(&format!("%{byte:02X}")),
            byte => url.push(byte as char),
        }
    }
    if !url[7..].starts_with('/') {
        url.insert(7, '/');
    }
    url
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn display_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(MAX_NAME).collect()
}

fn capture_name(capture: CaptureMode) -> &'static str {
    match capture {
        CaptureMode::Screencast => "screencast",
        CaptureMode::VirtualDisplay => "virtualDisplay",
    }
}

fn surface_error(operation: &str) -> impl Fn(omgui_util::error::Error) -> Error + '_ {
    move |error| operation_error(operation, error)
}

async fn surfaces(data_dir: String) -> Result<Arc<Surfaces>> {
    let lease = Lease::acquire(data_dir).await?;
    let path = lease.data_dir().to_owned();
    // The tile and every session launch share the workspace's one MCP manager.
    let manager = lease.tools().mcp_manager(&path).await.ok();
    let surfaces = workspace_with(&path, manager).await?;
    if let Some(app) = lease.app() {
        let _ = surfaces.peers.set(app.peer_slot().clone());
    }
    // The hub outlives this call; holding the lease while waiting would stall workspace shutdown.
    drop(lease);
    if surfaces.closed.load(Ordering::Acquire) {
        return Err(Error::from_reason("The desktop workspace has shut down"));
    }
    Ok(surfaces)
}

fn existing_workspace(path: &Path) -> Option<Arc<Surfaces>> {
    WORKSPACES.locked().get(path).and_then(|cell| cell.get().cloned())
}

/// The workspace's hub, started on first use. Runs under a caller's lease, never its own.
/// Tests start it without a launch hook, so it gets no shared MCP manager.
#[cfg(test)]
async fn workspace(path: &Path) -> Result<Arc<Surfaces>> {
    workspace_with(path, None).await
}

/// Start the hub with the workspace's one MCP manager, so declared servers are not opened twice.
async fn workspace_with(path: &Path, manager: Option<Manager>) -> Result<Arc<Surfaces>> {
    let cell = WORKSPACES.locked().entry(path.to_owned()).or_default().clone();
    Ok(cell.get_or_try_init(move || Surfaces::start(path.to_owned(), manager)).await?.clone())
}

/// Gives a local harness session the same hub tools as the Rust workbench:
/// in-process host tools when available, otherwise a session-scoped MCP endpoint.
pub(crate) async fn contribute_config(
    app: &Application,
    data_dir: &Path,
    harness: &str,
    session: &str,
    config: &mut SessionConfig,
    manager: Option<Manager>,
) {
    let Some(adapter) = app.adapter(harness) else { return };
    if config.delegated_access.is_some() || config.sandbox_only || config.app_plan {
        return;
    }
    let capabilities = adapter.capabilities();
    if !capabilities.host_tools && (!capabilities.mcp_servers || harness == "opencode") {
        return;
    }
    let Ok(surfaces) = workspace_with(data_dir, manager).await else { return };
    if capabilities.host_tools {
        config.host_tools.extend(surfaces.hub.tools());
    } else if let Some(endpoint) = surfaces.endpoint().await {
        config.mcp_servers.extend(endpoint.specs(Some(session)));
    }
    // OpenCode shares registrations by directory; never give it a session bearer.
    if (capabilities.mcp_servers || capabilities.has(omgui_contracts_harness::Feature::McpPluginDirs))
        && harness != "opencode"
        && !config.mcp_servers.iter().any(|server| server.name == omgui_surfaces::docker::MCP_NAME)
        && let Some(endpoint) = surfaces.docker_endpoint(app).await
    {
        config.mcp_servers.extend(endpoint.specs(Some(session)));
    }
}

fn authorize_docker(app: &Application, session: &str, tool: &str) -> omgui_util::error::Result<()> {
    use omgui_contracts_harness::SessionState;
    use omgui_util::error::{Errc, Error, fail};
    let denied = || Error::new(Errc::PermissionDenied, "Docker MCP requires a live local session");
    let _binding = app.binding(session).filter(|binding| binding.state() != SessionState::Closed).ok_or_else(denied)?;
    let live = app.library().live(session).ok_or_else(denied)?;
    let project = live.writer.with_dom(|dom| {
        dom.root().filter(|root| root.str_attr(attr::NODE) == Some(app.node())
            && root.attr(attr::DELEGATED_ACCESS).is_none())
            .map(|root| root.str_attr(attr::PROJECT).unwrap_or_default().to_owned())
    }).ok_or_else(denied)?;
    let policy = app.config().load()?.project_tools(&project);
    if !policy.mcp_tool_enabled(omgui_surfaces::docker::MCP_NAME, tool) || policy.disabled_tools.contains(tool) {
        return fail(Errc::PermissionDenied, "This project disables that Docker MCP tool");
    }
    Ok(())
}

/// Closes the surfaces a deleted session owned, so no browser or VNC desktop outlives it.
pub(crate) async fn close_owned(data_dir: &Path, session: &str) {
    let Some(surfaces) = WORKSPACES.locked().get(data_dir).and_then(|cell| cell.get().cloned()) else { return };
    // Fence admission first: a handshake that is still connecting settles before the sweep,
    // and a late one is refused rather than resurrecting the deleted owner.
    surfaces.hub.retire_owner(session).await;
    for endpoint in [surfaces.endpoint.get().and_then(Option::as_deref), surfaces.docker_endpoint.get()].into_iter().flatten() {
        endpoint.forget(session);
    }
    let owned: Vec<_> = surfaces.hub.open_surfaces().into_iter()
        .filter(|opened| opened.owner.as_deref() == Some(session))
        .collect();
    for opened in owned {
        // Deletion continues past a surface that fails to close.
        let _ = surfaces.hub.close(&opened.info.uri).await;
    }
    surfaces.prune();
    surfaces.bump();
}

/// Closes every surface of a workspace that is shutting down, so no browser outlives it.
pub(crate) async fn shutdown(data_dir: &Path) {
    let cell = WORKSPACES.locked().remove(data_dir);
    let Some(surfaces) = cell.and_then(|cell| cell.get().cloned()) else { return };
    surfaces.closed.store(true, Ordering::Release);
    for task in [surfaces.pump.get(), surfaces.mcp.get()].into_iter().flatten() {
        task.abort();
    }
    // Waits for admitted opens and refuses later ones (tools included), so the sweep is final.
    surfaces.hub.close_admission().await;
    surfaces.viewers.locked().clear();
    surfaces.confirmations.locked().clear();
    for opened in surfaces.hub.open_surfaces() {
        // Quitting continues past a surface that fails to close.
        let _ = surfaces.hub.close(&opened.info.uri).await;
    }
    // The MCP manager belongs to the workspace, not this hub; the runtime shuts it down last.
}

impl Surfaces {
    async fn start(data_dir: PathBuf, manager: Option<Manager>) -> Result<Arc<Self>> {
        let dir = data_dir.clone();
        let config = blocking(move || {
            let mut config = HubConfig::discover(&dir.join("surfaces"));
            // An unreadable config keeps the default capture.
            let stored = crate::preferences::browser_capture(&dir).ok();
            if stored == Some(BrowserCapture::VirtualDisplay) && config.virtual_display.is_ok() {
                config.capture = CaptureMode::VirtualDisplay;
            }
            Ok(config)
        }).await?;
        let surfaces = Self::new(SurfaceHub::new(config), data_dir, manager);
        if let Some(manager) = &surfaces.manager {
            let _ = surfaces.hub.refresh_declared(manager).await;
            let events = tokio::spawn(mcp_refresh(Arc::downgrade(&surfaces), manager.clone()));
            let _ = surfaces.mcp.set(events.abort_handle());
        }
        let pump = tokio::spawn(pump(Arc::downgrade(&surfaces), surfaces.hub.events()));
        let _ = surfaces.pump.set(pump.abort_handle());
        Ok(surfaces)
    }

    fn new(hub: Arc<SurfaceHub>, data_dir: PathBuf, manager: Option<Manager>) -> Arc<Self> {
        Arc::new(Self {
            hub,
            data_dir,
            manager,
            endpoint: OnceCell::new(),
            docker_endpoint: OnceCell::new(),
            confirmations: Mutex::default(),
            peers: OnceLock::new(),
            peer_offers: Mutex::default(),
            revision: watch::channel(0).0,
            viewers: Mutex::default(),
            files: Mutex::default(),
            papers: Mutex::default(),
            pump: OnceLock::new(),
            mcp: OnceLock::new(),
            closed: AtomicBool::new(false),
        })
    }

    /// The hub's MCP servers, so harness sessions can open and drive surfaces.
    async fn endpoint(&self) -> Option<Arc<McpEndpoint>> {
        let hub = Arc::clone(&self.hub);
        self.endpoint.get_or_init(|| async move {
            match McpEndpoint::start(hub).await {
                Ok(endpoint) => Some(Arc::new(endpoint)),
                Err(error) => {
                    eprintln!("Could not start the surface MCP servers: {error}");
                    None
                }
            }
        }).await.clone()
    }

    async fn docker_endpoint(&self, app: &Application) -> Option<&McpEndpoint> {
        let auth_app = app.clone();
        let app = app.clone();
        let approve: Approve = Arc::new(move |session, title, detail| {
            let app = app.clone();
            Box::pin(async move {
                if app.confirm_local_operation(session, title, detail).await { Ok(()) } else { Err(not_approved()) }
            })
        });
        let authorize: Authorize = Arc::new(move |session, tool| {
            let app = auth_app.clone();
            Box::pin(async move { tokio::task::spawn_blocking(move || authorize_docker(&app, &session, &tool)).await? })
        });
        self.docker_endpoint.get_or_try_init(|| async {
            McpEndpoint::start_docker(self.hub.clone(), approve, authorize).await?.ok_or_else(not_approved)
        }).await.ok()
    }

    /// An agent of a desktop session asked to show a local file: open it as the tile's dialog
    /// would. Only documents the tile can render become surfaces; the desktop has no editor
    /// tab, so other formats are left for the caller's own preview.
    async fn show_agent_file(&self, path: PathBuf, owner: Option<String>) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        // Sessions here are launched by this app, so their ids are the ones our endpoint minted.
        if owner.as_deref().is_some_and(|owner| validate_session_id(owner).is_err()) {
            return;
        }
        if let Err(error) = open_file_surface(self, owner.as_deref(), &path).await {
            eprintln!("Could not show {}: {error}", path.display());
        }
    }

    fn bump(&self) {
        self.revision.send_modify(|revision| *revision += 1);
    }

    fn ensure_running(&self) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(Error::from_reason("The desktop workspace has shut down"));
        }
        Ok(())
    }

    /// Drops what this bridge keeps for surfaces the hub no longer has open.
    fn prune(&self) {
        let open = self.hub.open_surfaces();
        let is_open = |uri: &SurfaceUri| open.iter().any(|opened| &opened.info.uri == uri);
        self.viewers.locked().retain(|uri, _| is_open(uri));
        self.files.locked().retain(|uri, _| is_open(uri));
        self.papers.locked().retain(|uri, _| is_open(uri));
        self.confirmations.locked().retain(|uri, _| is_open(uri));
    }

    /// The surface, if it is open and the session may see it.
    fn visible(&self, uri: &SurfaceUri, session: Option<&str>) -> Result<Opened> {
        self.hub.opened(uri)
            .filter(|opened| visible_to(opened.owner.as_deref(), session))
            .ok_or_else(|| invalid(format!("No surface {uri} is open for this session")))
    }

    fn pixel(&self, uri: &SurfaceUri, session: Option<&str>) -> Result<Opened> {
        let opened = self.visible(uri, session)?;
        if opened.surface.info().mode != SurfaceMode::Pixel {
            return Err(invalid(format!("{uri} is a document, it has no live picture")));
        }
        Ok(opened)
    }

    fn document(&self, uri: &SurfaceUri, session: Option<&str>) -> Result<Opened> {
        let opened = self.visible(uri, session)?;
        if opened.surface.info().mode != SurfaceMode::Document {
            return Err(invalid(format!("{uri} is a live surface, it has no pages")));
        }
        Ok(opened)
    }

    fn entry(&self, opened: &Opened) -> Entry {
        let info = opened.surface.info();
        let files = self.files.locked();
        let file = files.get(&info.uri);
        Entry {
            uri: info.uri.to_string(),
            name: display_name(&info.name),
            server: opened.origin.server().to_owned(),
            mode: info.mode.as_str(),
            width: info.width,
            height: info.height,
            shared: opened.owner.is_none(),
            version: file.map_or(0, |file| file.version),
            problem: file.and_then(|file| file.problem.clone()),
        }
    }

    fn entry_json(&self, opened: &Opened) -> Result<String> {
        serde_json::to_string(&self.entry(opened)).map_err(|error| operation_error("Serialize surface", error))
    }

    /// The entry for a surface a call just opened: a file or VNC desktop another session
    /// already has open stays with that session instead of appearing in this one.
    fn opened_entry(&self, opened: Opened, session: Option<&str>) -> Result<String> {
        if !visible_to(opened.owner.as_deref(), session) {
            return Err(Error::from_reason("That surface is open for another session"));
        }
        self.entry_json(&opened)
    }

    fn refresh_peer_offers(&self) {
        let next = self.peers.get().and_then(omgui_p2p::NodeSlot::get)
            .map_or_else(Vec::new, |node| peer_docker::offers(&node).collect());
        let mut offers = self.peer_offers.locked();
        if *offers != next {
            *offers = next;
            self.bump();
        }
    }

    async fn snapshot(&self, revision: u64, session: Option<&str>) -> Result<String> {
        let hub = &self.hub;
        let (listed, capture_pending) = tokio::join!(hub.list(), hub.capture_pending());
        let mut open = Vec::new();
        let mut available = Vec::new();
        for Listed { info, origin, open: is_open, owner } in listed {
            if !is_open {
                available.push(Offer {
                    uri: info.uri.to_string(), name: display_name(&info.name), server: origin.server().to_owned(),
                    mode: info.mode.as_str(), width: info.width, height: info.height,
                });
            } else if visible_to(owner.as_deref(), session) && let Some(opened) = hub.opened(&info.uri) {
                open.push(self.entry(&opened));
            }
        }
        available.extend(self.peer_offers.locked().iter().filter(|(uri, _)| hub.opened(uri).is_none()).map(|(uri, name)| Offer {
            uri: uri.to_string(), name: display_name(name), server: peer_docker::SERVER.to_owned(),
            mode: SurfaceMode::Pixel.as_str(), width: 1, height: 1,
        }));
        let config = hub.config();
        serde_json::to_string(&Snapshot {
            revision: revision.to_string(),
            browser: config.browser.as_ref().map(|browser| Browser {
                label: omgui_surfaces::browser::browser_label(&browser.executable),
                sandbox: browser.sandbox,
            }),
            capture: capture_name(hub.capture()),
            virtual_display_unavailable: config.virtual_display.as_ref().err().cloned(),
            capture_pending,
            open,
            available,
        }).map_err(|error| operation_error("Serialize surfaces", error))
    }

    /// Reloads documents and pages whose file changed on disk.
    async fn check_files(&self) {
        let tracked: Vec<(SurfaceUri, PathBuf, Option<Stamp>)> = self.files.locked().iter()
            .map(|(uri, file)| (uri.clone(), file.path.clone(), file.stamp))
            .collect();
        if tracked.is_empty() {
            return;
        }
        let Ok(stamps) = tokio::task::spawn_blocking(move || {
            tracked.into_iter().map(|(uri, path, old)| (uri, old, stamp(&path))).collect::<Vec<_>>()
        }).await else { return };
        for (uri, old, now) in stamps {
            if now.is_none() || now == old {
                continue;
            }
            let reloaded = self.hub.reload(&uri).await;
            if let Some(file) = self.files.locked().get_mut(&uri) {
                file.stamp = now;
                match reloaded {
                    Ok(()) => (file.version, file.problem) = (file.version.wrapping_add(1), None),
                    Err(error) => file.problem = Some(format!("Reloading the changed file failed: {error}")),
                }
            }
            self.papers.locked().remove(&uri);
            self.bump();
        }
    }

    fn expire_viewers(&self) {
        self.viewers.locked().retain(|_, viewer| viewer.polled.locked().elapsed() < VIEWER_IDLE);
    }

    fn viewer(&self, opened: &Opened) -> Result<Arc<Viewer>> {
        let uri = &opened.info.uri;
        let mut viewers = self.viewers.locked();
        if let Some(viewer) = viewers.get(uri) {
            viewer.touch();
            return Ok(Arc::clone(viewer));
        }
        let frames = opened.surface.frames().map_err(surface_error("Follow the surface"))?;
        let viewer = Arc::new(Viewer::new());
        let task = tokio::spawn(follow(Arc::downgrade(&viewer), Arc::clone(&opened.surface), frames));
        let _ = viewer.task.set(task.abort_handle());
        viewers.insert(uri.clone(), Arc::clone(&viewer));
        Ok(viewer)
    }

    fn version(&self, uri: &SurfaceUri) -> u32 {
        self.files.locked().get(uri).map_or(0, |file| file.version)
    }

    async fn paper(&self, opened: &Opened) -> Result<Arc<Paper>> {
        let uri = &opened.info.uri;
        let version = self.version(uri);
        if let Some(paper) = self.papers.locked().get(uri).filter(|paper| paper.version == version) {
            return Ok(Arc::clone(paper));
        }
        let document = opened.surface.document().await.map_err(surface_error("Read the document"))?;
        let format = Format::from_mime(&document.mime)
            .ok_or_else(|| Error::from_reason(format!("{uri} is a {} document, which has no pages", document.mime)))?;
        let pages = blocking(move || open_pages(format, &document.data).map_err(surface_error("Open the document"))).await?;
        let paper = Arc::new(Paper { version, pages });
        self.papers.locked().insert(uri.clone(), Arc::clone(&paper));
        Ok(paper)
    }

    async fn current_paper(&self, opened: &Opened, version: u32) -> Result<Arc<Paper>> {
        if version != self.version(&opened.info.uri) {
            return Err(Error::from_reason("The document changed on disk; it is reloading"));
        }
        self.paper(opened).await
    }
}

/// Refreshes the surfaces configured MCP servers declare, as their tools come and go.
async fn mcp_refresh(surfaces: Weak<Surfaces>, manager: Manager) {
    let mut events = manager.events();
    loop {
        match events.recv().await {
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
        let Some(surfaces) = surfaces.upgrade() else { return };
        let _ = surfaces.hub.refresh_declared(&manager).await;
        surfaces.bump();
    }
}

async fn pump(surfaces: Weak<Surfaces>, mut events: broadcast::Receiver<HubEvent>) {
    let mut files = tokio::time::interval(FILE_CHECK);
    files.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(surfaces) = surfaces.upgrade() else { return };
                match event {
                    Ok(HubEvent::Closed { .. }) | Err(RecvError::Lagged(_)) => surfaces.prune(),
                    // An agent asked to show the user a file: the same dispatch as the Open file action.
                    Ok(HubEvent::Show { path, owner }) => surfaces.show_agent_file(path, owner).await,
                    Ok(_) => {}
                    Err(RecvError::Closed) => return,
                }
                surfaces.bump();
            }
            _ = files.tick() => {
                let Some(surfaces) = surfaces.upgrade() else { return };
                surfaces.confirmations.locked().retain(|_, pending| pending.deadline > Instant::now());
                surfaces.expire_viewers();
                surfaces.check_files().await;
            }
        }
    }
}

/// The latest picture of a pixel surface, composed from its frames.
#[derive(Default)]
struct Picture {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    /// The newest frame when it was a whole JPEG: shown as sent, never decoded unless a region follows.
    jpeg: Option<Bytes>,
    seq: u64,
    encoded: Option<Encoded>,
}

#[derive(Clone)]
struct Encoded {
    seq: u64,
    width: u32,
    height: u32,
    mime: &'static str,
    data: Bytes,
}

fn full_jpeg(frame: &Frame) -> bool {
    frame.encoding == Encoding::Jpeg
        && frame.region == (Rect { x: 0, y: 0, width: frame.width, height: frame.height })
}

impl Picture {
    fn apply(&mut self, frame: &Frame) -> omgui_util::error::Result<()> {
        use omgui_util::error::{Errc, fail};
        if !(1..=MAX_EDGE).contains(&frame.width) || !(1..=MAX_EDGE).contains(&frame.height) {
            return fail(Errc::InvalidArgument, format!("a {}x{} frame is too large to show", frame.width, frame.height));
        }
        if frame.encoding.is_video() {
            return fail(Errc::Unsupported, format!("the surface streams {:?} video, which this tile can't show", frame.encoding));
        }
        let resized = (frame.width, frame.height) != (self.width, self.height);
        if full_jpeg(frame) {
            (self.width, self.height, self.jpeg) = (frame.width, frame.height, Some(frame.data.clone()));
            if resized {
                self.rgba = Vec::new();
            }
        } else {
            let len = pixels::rgba_len(frame.width, frame.height).unwrap_or(usize::MAX);
            match self.jpeg.take() {
                Some(jpeg) if !resized => self.rgba = pixels::decode_jpeg(&jpeg)?.data,
                _ => {}
            }
            if resized || self.rgba.len() != len {
                (self.width, self.height, self.rgba) = (frame.width, frame.height, vec![0; len]);
            }
            pixels::apply_still(&mut self.rgba, self.width, self.height, frame)?;
        }
        self.seq += 1;
        Ok(())
    }
}

/// Generation numbers come from one counter, so a viewer created after an expired one always
/// offers a picture the renderer has not seen instead of waiting for a number that never comes.
static GENERATIONS: AtomicU64 = AtomicU64::new(0);

fn next_generation() -> u64 {
    GENERATIONS.fetch_add(1, Ordering::Relaxed) + 1
}

/// Follows one pixel surface for the renderer: composes its frames and serializes its input.
struct Viewer {
    started: Instant,
    picture: Mutex<Picture>,
    problem: Mutex<Option<String>>,
    /// Bumped on every new picture or problem; renderers wait on it.
    generation: watch::Sender<u64>,
    polled: Mutex<Instant>,
    next_input: tokio::sync::Mutex<u64>,
    task: OnceLock<AbortHandle>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(task) = self.task.get() {
            task.abort();
        }
    }
}

impl Viewer {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            picture: Mutex::default(),
            problem: Mutex::default(),
            generation: watch::channel(next_generation()).0,
            polled: Mutex::new(Instant::now()),
            next_input: tokio::sync::Mutex::new(1),
            task: OnceLock::new(),
        }
    }

    fn touch(&self) {
        *self.polled.locked() = Instant::now();
    }

    fn show(&self, frame: &Frame) {
        let applied = self.picture.locked().apply(frame);
        *self.problem.locked() = applied.err().map(|error| error.to_string());
        self.bump();
    }

    fn fail(&self, problem: &str) {
        *self.problem.locked() = Some(problem.to_owned());
        self.bump();
    }

    fn bump(&self) {
        self.generation.send_replace(next_generation());
    }

    /// The current picture, encoded once per frame for the renderer.
    fn encoded(&self) -> omgui_util::error::Result<Option<Encoded>> {
        let (seq, width, height, rgba) = {
            let picture = self.picture.locked();
            if picture.seq == 0 {
                return Ok(None);
            }
            if let Some(encoded) = picture.encoded.as_ref().filter(|encoded| encoded.seq == picture.seq) {
                return Ok(Some(encoded.clone()));
            }
            if let Some(jpeg) = &picture.jpeg {
                let (seq, width, height) = (picture.seq, picture.width, picture.height);
                return Ok(Some(Encoded { seq, width, height, mime: "image/jpeg", data: jpeg.clone() }));
            }
            (picture.seq, picture.width, picture.height, picture.rgba.clone())
        };
        let encoded = Encoded { seq, width, height, mime: "image/png", data: Bytes::from(png(width, height, &rgba)?) };
        let mut picture = self.picture.locked();
        if picture.seq == seq {
            picture.encoded = Some(encoded.clone());
        }
        Ok(Some(encoded))
    }
}

/// PNG tuned for live pictures: fast to write, still lossless for text on a desktop.
fn png(width: u32, height: u32, rgba: &[u8]) -> omgui_util::error::Result<Vec<u8>> {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|error| omgui_util::error::Error::new(omgui_util::error::Errc::Parse, format!("PNG: {error}")))?;
    Ok(out)
}

async fn follow(viewer: Weak<Viewer>, surface: Arc<dyn Surface>, mut frames: broadcast::Receiver<Arc<Frame>>) {
    // The tile shows still pictures; a surface that can stream video keeps to stills here.
    let _ = surface.negotiate(&pixels::STILL_ENCODINGS).await;
    let _ = surface.request_keyframe().await;
    loop {
        let received = frames.recv().await;
        let Some(viewer) = viewer.upgrade() else { return };
        match received {
            Ok(frame) => viewer.show(&frame),
            Err(RecvError::Lagged(_)) => {
                drop(viewer);
                let _ = surface.request_keyframe().await;
            }
            Err(RecvError::Closed) => {
                if surface.info().uri.server() == peer_docker::SERVER {
                    *viewer.picture.locked() = Picture::default();
                }
                viewer.fail("The surface closed");
                return;
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModifiersArg {
    shift: bool,
    ctrl: bool,
    alt: bool,
    meta: bool,
}

impl From<ModifiersArg> for Modifiers {
    fn from(ModifiersArg { shift, ctrl, alt, meta }: ModifiersArg) -> Self {
        Self { shift, ctrl, alt, meta }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum ButtonArg {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

impl From<ButtonArg> for MouseButton {
    fn from(button: ButtonArg) -> Self {
        match button {
            ButtonArg::Left => Self::Left,
            ButtonArg::Middle => Self::Middle,
            ButtonArg::Right => Self::Right,
            ButtonArg::Back => Self::Back,
            ButtonArg::Forward => Self::Forward,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase", deny_unknown_fields)]
enum InputArg {
    MouseMove { x: f32, y: f32 },
    MouseButton { x: f32, y: f32, button: ButtonArg, pressed: bool, modifiers: ModifiersArg },
    Scroll { x: f32, y: f32, dx: f32, dy: f32, modifiers: ModifiersArg },
    Key { key: String, code: String, pressed: bool, modifiers: ModifiersArg },
    Text { text: String },
    Resize { width: u32, height: u32 },
}

fn parse_input(json: &str) -> Result<Input> {
    let bad = || invalid("Invalid surface input");
    if json.len() > MAX_INPUT_JSON {
        return Err(bad());
    }
    let point = |x: f32, y: f32| {
        let edge = MAX_EDGE as f32;
        (x.is_finite() && y.is_finite() && (0.0..=edge).contains(&x) && (0.0..=edge).contains(&y)).then_some((x, y))
    };
    let delta = |d: f32| (d.is_finite() && d.abs() <= MAX_SCROLL).then_some(d);
    let key = |text: String| Some(text).filter(|text| text.len() <= MAX_KEY && plain_text(text));
    let input = match serde_json::from_str(json).map_err(|_| bad())? {
        InputArg::MouseMove { x, y } => {
            let (x, y) = point(x, y).ok_or_else(bad)?;
            Input::MouseMove { x, y }
        }
        InputArg::MouseButton { x, y, button, pressed, modifiers } => {
            let (x, y) = point(x, y).ok_or_else(bad)?;
            Input::MouseButton { x, y, button: button.into(), pressed, modifiers: modifiers.into() }
        }
        InputArg::Scroll { x, y, dx, dy, modifiers } => {
            let (x, y) = point(x, y).ok_or_else(bad)?;
            Input::Scroll { x, y, dx: delta(dx).ok_or_else(bad)?, dy: delta(dy).ok_or_else(bad)?, modifiers: modifiers.into() }
        }
        InputArg::Key { key: name, code, pressed, modifiers } => {
            let name = key(name).filter(|name| !name.is_empty()).ok_or_else(bad)?;
            Input::Key { key: name, code: key(code).ok_or_else(bad)?, pressed, modifiers: modifiers.into() }
        }
        InputArg::Text { text } if !text.is_empty() && text.len() <= MAX_TEXT && plain_text(&text) => Input::Text { text },
        InputArg::Text { .. } => return Err(bad()),
        InputArg::Resize { width, height } if (1..=MAX_EDGE).contains(&width) && (1..=MAX_EDGE).contains(&height) => {
            Input::Resize { width, height }
        }
        InputArg::Resize { .. } => return Err(bad()),
    };
    Ok(input)
}

/// The scale for a page picture, kept inside the renderer's limits.
fn page_scale(width: f32, height: f32, scale: f64) -> Result<f32> {
    if !scale.is_finite() || !(SCALE_RANGE.0..=SCALE_RANGE.1).contains(&scale) {
        return Err(invalid("Invalid page scale"));
    }
    let (width, height) = (f64::from(width.max(1.0)), f64::from(height.max(1.0)));
    let edge = f64::from(MAX_EDGE);
    let fit = (edge / width).min(edge / height).min((MAX_PAGE_PIXELS / (width * height)).sqrt());
    Ok(scale.min(fit) as f32)
}

#[napi]
pub(crate) async fn surfaces_snapshot(
    data_dir: String,
    session: Option<String>,
    known: Option<String>,
    wait_ms: Option<u32>,
) -> Result<Option<String>> {
    let session = session_arg(session)?;
    let surfaces = surfaces(data_dir).await?;
    surfaces.hub.refresh_docker().await;
    surfaces.refresh_peer_offers();
    let mut revision = surfaces.revision.subscribe();
    let current = *revision.borrow_and_update();
    if known.as_deref() == Some(current.to_string().as_str()) {
        let wait = wait(wait_ms);
        if wait.is_zero() || tokio::time::timeout(wait, revision.changed()).await.is_err() {
            return Ok(None);
        }
    }
    let current = *surfaces.revision.borrow();
    surfaces.snapshot(current, session.as_deref()).await.map(Some)
}

#[napi]
pub(crate) async fn surfaces_open_url(data_dir: String, session: Option<String>, url: String) -> Result<String> {
    let session = session_arg(session)?;
    let url = web_url(&url)?;
    let surfaces = surfaces(data_dir).await?;
    surfaces.ensure_running()?;
    let opened = surfaces.hub.open_browser(&url, session.clone()).await.map_err(surface_error("Open the page"))?;
    surfaces.opened_entry(opened, session.as_deref())
}

/// Native host only: `path` comes from the host's open dialog, never from the renderer.
#[napi]
pub(crate) async fn surfaces_open_file(data_dir: String, session: Option<String>, path: String) -> Result<String> {
    let session = session_arg(session)?;
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(invalid("Choose the file to open"));
    }
    let surfaces = surfaces(data_dir).await?;
    surfaces.ensure_running()?;
    open_file_surface(&surfaces, session.as_deref(), &path).await
}

/// Opens a file for a session exactly as the Open file action does; an agent's Show reuses it.
async fn open_file_surface(surfaces: &Surfaces, session: Option<&str>, path: &Path) -> Result<String> {
    if !path.is_absolute() || !path.is_file() {
        return Err(invalid(format!("{} isn't an absolute path to a file", path.display())));
    }
    let html = is_html(path);
    if html && surfaces.hub.config().browser.is_none() {
        return Err(Error::from_reason("HTML pages open in the browser, and no Chrome or Chromium is installed"));
    }
    if !html && Format::from_path(path).is_none() {
        return Err(invalid(format!("{} isn't a PDF, Office, image or HTML file", path.display())));
    }
    let showing = surfaces.files.locked().iter().find(|(_, file)| file.path == path).map(|(uri, _)| uri.clone());
    if let Some(opened) = showing.and_then(|uri| surfaces.visible(&uri, session).ok()) {
        return surfaces.entry_json(&opened);
    }
    let opened = if html {
        surfaces.hub.open_browser(&file_url(path), session.map(str::to_owned)).await
    } else {
        surfaces.hub.open_document(path, session.map(str::to_owned)).await
    }.map_err(surface_error("Open the file"))?;
    // Refuse a file another session already has open before recording it as watched here.
    let entry = surfaces.opened_entry(opened.clone(), session)?;
    let watched = path.to_owned();
    let stamp = blocking(move || Ok(stamp(&watched))).await?;
    surfaces.files.locked().insert(opened.info.uri.clone(), File { path: path.to_owned(), stamp, version: 0, problem: None });
    surfaces.bump();
    Ok(entry)
}

#[napi]
pub(crate) async fn surfaces_connect(
    data_dir: String,
    session: Option<String>,
    address: String,
    password: Option<String>,
) -> Result<String> {
    let session = session_arg(session)?;
    let address = address.trim().to_owned();
    if address.is_empty() || address.len() > MAX_ADDRESS || address.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(invalid("Enter the VNC server as host:port"));
    }
    if password.as_ref().is_some_and(|password| password.len() > MAX_PASSWORD || password.contains('\0')) {
        return Err(invalid("Invalid VNC password"));
    }
    let password = password.filter(|password| !password.is_empty());
    let surfaces = surfaces(data_dir).await?;
    surfaces.ensure_running()?;
    let opened = surfaces.hub.open_vm(&address, password, session.clone()).await
        .map_err(surface_error(&format!("Connect to {address}")))?;
    surfaces.opened_entry(opened, session.as_deref())
}

#[napi]
pub(crate) async fn surfaces_open_available(data_dir: String, session: Option<String>, uri: String) -> Result<String> {
    let session = session_arg(session)?;
    let uri = uri_arg(&uri)?;
    let surfaces = surfaces(data_dir).await?;
    surfaces.ensure_running()?;
    // An open surface is offered only to the sessions that may see it.
    if surfaces.hub.opened(&uri).is_some() {
        return surfaces.entry_json(&surfaces.visible(&uri, session.as_deref())?);
    }
    if uri.server() == peer_docker::SERVER {
        let node = surfaces.peers.get().and_then(omgui_p2p::NodeSlot::get).ok_or_else(|| invalid("The peer node is not running"))?;
        let view = peer_docker::open(node, uri).await.map_err(surface_error("Open the shared Docker view"))?;
        let opened = surfaces.hub.open_peer_docker(view, session.clone()).map_err(surface_error("Open the shared Docker view"))?;
        return surfaces.opened_entry(opened, session.as_deref());
    }
    let opened = surfaces.hub.open(&uri, session.clone()).await.map_err(surface_error("Open the surface"))?;
    surfaces.opened_entry(opened, session.as_deref())
}

#[napi]
pub(crate) async fn surfaces_close(data_dir: String, session: Option<String>, uri: String) -> Result<()> {
    let session = session_arg(session)?;
    let uri = uri_arg(&uri)?;
    let surfaces = surfaces(data_dir).await?;
    surfaces.visible(&uri, session.as_deref())?;
    surfaces.hub.close(&uri).await.map_err(surface_error("Close the surface"))?;
    surfaces.prune();
    Ok(())
}

#[napi]
pub(crate) async fn surfaces_set_capture(data_dir: String, capture: String) -> Result<()> {
    let (mode, stored) = match capture.as_str() {
        "screencast" => (CaptureMode::Screencast, BrowserCapture::Screencast),
        "virtualDisplay" => (CaptureMode::VirtualDisplay, BrowserCapture::VirtualDisplay),
        _ => return Err(invalid("Invalid browser capture")),
    };
    let surfaces = surfaces(data_dir).await?;
    if surfaces.hub.capture() == mode {
        return Ok(());
    }
    surfaces.hub.set_capture(mode).map_err(surface_error("Change the browser capture"))?;
    surfaces.bump();
    let dir = surfaces.data_dir.clone();
    blocking(move || crate::preferences::set_browser_capture(&dir, stored)).await
}

#[napi(object)]
pub struct SurfaceFrame {
    /// Changes whenever the picture or its problem does; pass it back to wait for the next.
    pub generation: i64,
    pub width: u32,
    pub height: u32,
    pub mime: String,
    pub data: Option<Buffer>,
    pub problem: Option<String>,
}

#[napi]
pub(crate) async fn surfaces_frame(
    data_dir: String,
    session: Option<String>,
    uri: String,
    known: Option<i64>,
    wait_ms: Option<u32>,
) -> Result<Option<SurfaceFrame>> {
    let session = session_arg(session)?;
    let uri = uri_arg(&uri)?;
    let surfaces = surfaces(data_dir).await?;
    let opened = surfaces.pixel(&uri, session.as_deref())?;
    let viewer = surfaces.viewer(&opened)?;
    drop(surfaces);
    let mut generation = viewer.generation.subscribe();
    let newer = |current: &u64| known.is_none_or(|known| i64::try_from(*current).unwrap_or(i64::MAX) > known);
    if !newer(&*generation.borrow_and_update()) {
        let wait = wait(wait_ms);
        if wait.is_zero() || tokio::time::timeout(wait, generation.wait_for(newer)).await.is_err() {
            return Ok(None);
        }
    }
    let current = *viewer.generation.borrow();
    let problem = viewer.problem.locked().clone();
    let reader = Arc::clone(&viewer);
    let encoded = blocking(move || reader.encoded().map_err(surface_error("Show the surface"))).await?;
    viewer.touch();
    Ok(Some(match encoded {
        Some(Encoded { width, height, mime, data, .. }) => SurfaceFrame {
            generation: i64::try_from(current).unwrap_or(i64::MAX),
            width, height, mime: mime.to_owned(), data: Some(data.to_vec().into()), problem,
        },
        None => SurfaceFrame {
            generation: i64::try_from(current).unwrap_or(i64::MAX),
            width: 0, height: 0, mime: String::new(), data: None, problem,
        },
    }))
}

/// The tile stopped showing the surface: stop composing its frames until asked again.
#[napi]
pub(crate) async fn surfaces_release(data_dir: String, session: Option<String>, uri: String) -> Result<()> {
    let session = session_arg(session)?;
    let uri = uri_arg(&uri)?;
    let surfaces = surfaces(data_dir).await?;
    // Only a session that can see the surface stops its pictures for the tile.
    surfaces.visible(&uri, session.as_deref())?;
    surfaces.viewers.locked().remove(&uri);
    Ok(())
}

#[napi(object)]
pub struct SurfaceConfirmation {
    pub ticket: String,
    pub title: String,
    pub detail: String,
}

#[napi]
pub(crate) async fn surfaces_input(data_dir: String, session: Option<String>, uri: String, input: String) -> Result<Option<SurfaceConfirmation>> {
    let session = session_arg(session)?;
    let uri = uri_arg(&uri)?;
    let input = parse_input(&input)?;
    let surfaces = surfaces(data_dir).await?;
    // Owner and visibility decide whose surface this is; the surface's own mode decides
    // whether it takes input at all. A shared (unowned) view grants no control a view-only
    // surface wouldn't accept: documents and other view-only surfaces refuse in `input`.
    let opened = surfaces.pixel(&uri, session.as_deref())?;
    let viewer = surfaces.viewer(&opened)?;
    // Input reaches the surface in the order the renderer sent it.
    let mut next = viewer.next_input.lock().await;
    let sent_us = u64::try_from(viewer.started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let event = InputEvent { seq: *next, sent_us, input };
    *next += 1;
    let Some(input) = opened.prepare_input(event, false).await.map_err(surface_error("Send input to the surface"))? else {
        return Ok(None);
    };
    let mut confirmations = surfaces.confirmations.locked();
    if confirmations.get(&uri).is_some_and(|pending| pending.deadline > Instant::now()) {
        return Err(invalid("This Docker surface is already awaiting confirmation"));
    }
    let ticket = omgui_util::text::random_hex(24);
    let response = SurfaceConfirmation { ticket: ticket.clone(), title: input.title().to_owned(), detail: input.detail().to_owned() };
    confirmations.insert(uri, Confirmation { ticket, deadline: Instant::now() + Duration::from_secs(60), opened, input });
    Ok(Some(response))
}

/// Called only by the Electron main process, never exposed as renderer IPC.
#[napi]
pub(crate) async fn surfaces_finish_input(data_dir: String, ticket: String, allowed: bool) -> Result<()> {
    let surfaces = surfaces(data_dir).await?;
    let pending = {
        let mut confirmations = surfaces.confirmations.locked();
        let uri = confirmations.iter().find(|(_, pending)| pending.ticket == ticket)
            .map(|(uri, _)| uri.clone()).ok_or_else(|| invalid("That Docker confirmation is no longer waiting"))?;
        confirmations.remove(&uri).expect("registered confirmation")
    };
    if !allowed {
        return Ok(());
    }
    if pending.deadline <= Instant::now() {
        return Err(invalid("That Docker confirmation expired"));
    }
    pending.opened.apply_approved_input(pending.input).await.map_err(surface_error("Apply the Docker operation"))
}

#[napi]
pub(crate) async fn surfaces_document(data_dir: String, session: Option<String>, uri: String) -> Result<String> {
    let session = session_arg(session)?;
    let uri = uri_arg(&uri)?;
    let surfaces = surfaces(data_dir).await?;
    let opened = surfaces.document(&uri, session.as_deref())?;
    let paper = surfaces.paper(&opened).await?;
    let format = Format::from_mime(opened.surface.info().mime.as_deref().unwrap_or_default());
    blocking(move || {
        let pages = (0..paper.pages.page_count()).map(|index| {
            let size = paper.pages.page_size(index).map_err(surface_error("Read the page size"))?;
            let links = paper.pages.links(index).into_iter().take(MAX_LINKS).map(|link| {
                let (page, url) = match link.target {
                    LinkTarget::Page(page) => (Some(page), None),
                    // A document's link is as untrusted as its pages: the host re-reads it to open one.
                    LinkTarget::Url(url) if plain_text(&url) && url.len() <= MAX_URL => (None, Some(url)),
                    LinkTarget::Url(_) => (None, None),
                };
                LinkView { x: link.x, y: link.y, width: link.width, height: link.height, page, url }
            }).collect();
            Ok(PageView { width: size.width, height: size.height, links })
        }).collect::<Result<_>>()?;
        let format = format.ok_or_else(|| Error::from_reason("The document has no known format"))?;
        serde_json::to_string(&DocumentView { version: paper.version, format, pages })
            .map_err(|error| operation_error("Serialize document", error))
    }).await
}

#[napi]
pub(crate) async fn surfaces_page(
    data_dir: String,
    session: Option<String>,
    uri: String,
    version: u32,
    page: u32,
    scale: f64,
) -> Result<Buffer> {
    let session = session_arg(session)?;
    let uri = uri_arg(&uri)?;
    if page >= MAX_PAGES {
        return Err(invalid("Invalid page"));
    }
    let surfaces = surfaces(data_dir).await?;
    let opened = surfaces.document(&uri, session.as_deref())?;
    let paper = surfaces.current_paper(&opened, version).await?;
    let fonts = surfaces.hub.config().fonts.clone();
    drop(surfaces);
    let png = blocking(move || {
        let index = page as usize;
        if index >= paper.pages.page_count() {
            return Err(invalid("Invalid page"));
        }
        let size = paper.pages.page_size(index).map_err(surface_error("Read the page size"))?;
        let scale = page_scale(size.width, size.height, scale)?;
        let picture = paper.pages.render_page(index, scale, &fonts).map_err(surface_error("Render the page"))?;
        picture.to_png().map_err(surface_error("Encode the page"))
    }).await?;
    Ok(png.into())
}

/// Native host only: the web address behind a document link, for the host to open in the user's browser.
#[napi]
pub(crate) async fn surfaces_link_url(
    data_dir: String,
    session: Option<String>,
    uri: String,
    version: u32,
    page: u32,
    link: u32,
) -> Result<Option<String>> {
    let session = session_arg(session)?;
    let uri = uri_arg(&uri)?;
    let surfaces = surfaces(data_dir).await?;
    let opened = surfaces.document(&uri, session.as_deref())?;
    let paper = surfaces.current_paper(&opened, version).await?;
    blocking(move || {
        let index = page as usize;
        if index >= paper.pages.page_count() {
            return Err(invalid("Invalid page"));
        }
        Ok(paper.pages.links(index).into_iter().nth(link as usize).and_then(|link| match link.target {
            LinkTarget::Url(url) => Some(url),
            LinkTarget::Page(_) => None,
        }))
    }).await
}

pub(crate) mod peer_docker;

#[cfg(test)]
mod tests;
