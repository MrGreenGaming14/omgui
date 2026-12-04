mod code;
mod deck;
pub(crate) mod mcp_app;
mod pixel;
mod tab;

use crate::sessions::StateAccess as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::widget::{Button, button, column, container, row, rule, scrollable, space, svg::Svg, text};
use iced::{Center, Element, Fill, Padding, Subscription, Task, Theme};
use omgui_contracts::harness::SessionConfig;
use omgui_contracts::surface::{SurfaceMode, SurfaceUri};
use omgui_contracts::tools::ToolSpec;
use omgui_surfaces::browser::SERVER_NAME as BROWSER;
use omgui_surfaces::vnc::SERVER_NAME as VM;
use omgui_surfaces::docs::{DocPalette, SERVER_NAME as DOCUMENTS, raster::Color};
use omgui_surfaces::{CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, SurfaceHub, dom, visible_to};
use omgui_util::error::Context;

use crate::app::{App, Message, task};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole, Variant, builtin_tokens, pad_x, sp, text_size, tokens};
use crate::kit::widgets::{Tab, action, badge, field, label, plain, row_button, section, tab_scroll, tab_strip};
use crate::sessions::{self, Change, Target};
use crate::watch::{PtrKey, watch};
use crate::tools::Shared;

const TAB: &str = "surfaces";
const TAB_LABEL_CHARS: usize = 18;
const MCP: &str = "mcp";

#[derive(Clone, Debug)]
pub enum Msg {
    Tab(SurfaceUri, tab::Message),
    McpApp(mcp_app::Msg),
    Select(SurfaceUri),
    Launcher,
    Close(SurfaceUri),
    Url(String),
    OpenUrl,
    Picker(Pick),
    Address(String),
    Password(String),
    Connect,
    OpenAvailable(SurfaceUri),
    Video(bool),
    Capture(CaptureMode),
    Opened(Result<Opened, String>),
    /// A document opened from a local path, which the tab remembers so the same path is focused instead of reopened.
    Document(PathBuf, Result<Opened, String>),
    Closed,
    Hub(HubEvent),
    Resync,
    Listed(Vec<Listed>, bool),
    Mcp,
    Declared(Vec<(String, String)>),
    Endpoint(Shared<McpEndpoint>),
    #[cfg(feature = "remote-video")]
    Encoders(Arc<omgui_surfaces::proto::video::LiveVideo>),
}

impl crate::app::FeatureMsg for Msg {
    fn update(self, app: &mut crate::app::App) -> iced::Task<crate::app::Message> { update(app, self) }
}


#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick { Up, Enter(PathBuf), Choose(PathBuf), Path(String), Submit }
struct OpenTab { server: String, label: String, owner: Option<String>, path: Option<PathBuf>, stamp: Option<crate::editor::Stamp>, state: tab::State }
#[derive(Default)]
#[cfg_attr(not(feature = "remote-video"), allow(dead_code))]
struct Video { enabled: bool, encoder: Option<omgui_contracts::surface::StreamInfo>, hardware: Vec<String> }

#[derive(Default)]
pub struct State {
    hub: Option<Arc<SurfaceHub>>,
    mcp_app: mcp_app::State,
    endpoint: Option<Arc<McpEndpoint>>,
    tabs: Vec<OpenTab>,
    active: Option<SurfaceUri>,
    available: Vec<Listed>,
    url: String,
    address: String,
    password: String,
    dir: PathBuf,
    path: String,
    entries: Vec<(PathBuf, String, bool)>,
    pick_error: Option<String>,
    pending: Option<String>,
    error: Option<String>,
    video: Video,
    capture_pending: bool,
    /// Files agents of background sessions asked to show, opened when the user switches to that session.
    shows: Vec<(String, PathBuf)>,
}

/// Reaches this feature's state in [`App`](crate::app::App).
pub trait StateAccess {
    fn surfaces(&self) -> &State;
    fn surfaces_mut(&mut self) -> &mut State;
}

impl StateAccess for crate::app::App {
    fn surfaces(&self) -> &State { self.state() }
    fn surfaces_mut(&mut self) -> &mut State { self.state_mut() }
}


fn m(msg: Msg) -> Message { Message::from(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("surfaces.browser", "Open browser surface", "Surfaces", |app, _| launcher(app)),
    Command::new("surfaces.document", "Open document surface", "Surfaces", |app, _| launcher(app)),
    Command::new("surfaces.vm", "Open VNC surface", "Surfaces", |app, _| launcher(app)),
];

fn launcher(app: &mut App) -> Task<Message> {
    app.surfaces_mut().active = None;
    crate::shell::open_tab(app, TAB)
}

pub fn boot(app: &mut App) -> Task<Message> {
    let mut config = HubConfig::discover(&app.services.dirs.data.join("surfaces"));
    if let Some(settings) = app.read_config("surface settings").map(|config| config.surfaces) {
        #[cfg(feature = "remote-video")]
        { config.video.enabled = settings.video; }
        if settings.browser_capture == omgui_settings::app::BrowserCapture::VirtualDisplay && config.virtual_display.is_ok() { config.capture = CaptureMode::VirtualDisplay; }
    }
    let hub = SurfaceHub::new(config);
    let cwd = app.shell.workspace.cwd.clone();
    enter(app.surfaces_mut(), cwd);
    app.surfaces_mut().hub = Some(Arc::clone(&hub));
    #[cfg(feature = "remote-video")]
    let encoders = {
        app.surfaces_mut().video.enabled = hub.video().enabled();
        let hub = Arc::clone(&hub);
        Task::perform(async move { hub.video().encoders().await }, |encoders| m(Msg::Encoders(encoders)))
    };
    #[cfg(not(feature = "remote-video"))]
    let encoders = Task::none();
    let endpoint = task(async move { McpEndpoint::start(hub).await.map(|endpoint| Shared(Arc::new(endpoint))).context("The surface MCP servers didn't start") }, |e| m(Msg::Endpoint(e)));
    Task::batch([endpoint, refresh_declared(app), list(app), encoders])
}

fn list(app: &App) -> Task<Message> {
    let Some(hub) = app.surfaces().hub.clone() else { return Task::none() };
    Task::perform(async move { tokio::join!(hub.list(), hub.capture_pending()) }, |(listed, pending)| m(Msg::Listed(listed, pending)))
}

fn refresh_declared(app: &App) -> Task<Message> {
    let Some(hub) = app.surfaces().hub.clone() else { return Task::none() };
    let mcp = app.services.node.mcp.clone();
    Task::perform(async move { hub.refresh_declared(&mcp).await }, |failed| m(Msg::Declared(failed)))
}

fn start(app: &mut App, what: String, open: impl Future<Output = omgui_util::error::Result<Opened>> + Send + 'static) -> Task<Message> {
    (app.surfaces_mut().pending, app.surfaces_mut().error) = (Some(what), None);
    Task::perform(open, |result| m(Msg::Opened(result.map_err(|e| e.to_string()))))
}

fn show(app: &mut App, opened: &Opened) -> Task<Message> {
    let uri = opened.info.uri.clone();
    if !app.sessions().open.values().any(|s| s.surfaces.iter().any(|(each, _)| *each == uri)) { record(app, opened) }
    let Some(hub) = app.surfaces().hub.clone() else { return Task::none() };
    let foreground = visible_to(opened.owner.as_deref(), active_id(&app.sessions()));
    let s = app.surfaces_mut();
    s.pending = None;
    if foreground { s.active = Some(uri.clone()); }
    if s.tabs.iter().any(|t| t.state.uri() == &uri) { return Task::none() }
    let (mut state, task) = tab::State::open(Arc::clone(&opened.surface), &hub.config().fonts);
    let rescale = state.rescale(app.shell.windows.scale_for(TAB));
    let s = app.surfaces_mut();
    if opened.origin.server() == BROWSER { state.set_source(code::Origin::Page(Arc::clone(&hub), uri.clone())) }
    let label = if state.info.name.chars().count() > TAB_LABEL_CHARS { omgui_util::text::ellipsize(&state.info.name, TAB_LABEL_CHARS - 1) } else { state.info.name.clone() };
    s.tabs.push(OpenTab { server: opened.origin.server().to_owned(), label, owner: opened.owner.clone(), path: None, stamp: None, state });
    Task::batch([task, rescale]).map(move |msg| m(Msg::Tab(uri.clone(), msg)))
}

/// Re-renders documents for the scale factor of the window showing the Surfaces tab, after it changes.
pub fn rescaled(app: &mut App) -> Task<Message> {
    let factor = app.shell.windows.scale_for(TAB);
    Task::batch(app.surfaces_mut().tabs.iter_mut().map(|tab| {
        let uri = tab.state.uri().clone();
        tab.state.rescale(factor).map(move |msg| m(Msg::Tab(uri.clone(), msg)))
    }))
}

/// Whether a layer over the tiles (the command palette, an overlay, a picker or tile menu) has the keyboard.
pub(crate) fn overlay_open(app: &App) -> bool {
    app.shell.palette.is_open() || app.shell.windows.overlay.is_some() || app.shell.picker.is_some() || app.shell.tiles.menu.is_some()
}

fn active_id(sessions: &sessions::State) -> Option<&str> { sessions.active.as_ref().map(|id| id.as_str()) }

pub(crate) fn is_html(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ["html", "htm", "xhtml"].iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

/// Whether the Surfaces tile renders `path`: a document format, or HTML when a browser is available.
pub fn renders(app: &App, path: &Path) -> bool {
    omgui_surfaces::docs::Format::from_path(path).is_some() || (is_html(path) && app.surfaces().hub.as_ref().is_some_and(|hub| hub.config().browser.is_some()))
}

/// `file://` URL for an absolute path, escaping what a URL would read as syntax.
fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for byte in path.to_string_lossy().replace('\\', "/").bytes() {
        match byte {
            b' ' | b'%' | b'#' | b'?' | b'"' | 0x80.. => url.push_str(&format!("%{byte:02X}")),
            byte => url.push(byte as char),
        }
    }
    if !url[7..].starts_with('/') { url.insert(7, '/') }
    url
}

/// Shows the file at `path` in the Surfaces tile, a document or an HTML page
/// in the browser: focuses the tab already showing it to the active session, or opens it.
pub fn open_document(app: &mut App, path: PathBuf) -> Task<Message> {
    let Some(hub) = app.surfaces().hub.clone() else { return Task::none() };
    let active = active_id(&app.sessions());
    if let Some(tab) = app.surfaces().tabs.iter().find(|tab| tab.path.as_deref() == Some(path.as_path()) && visible_to(tab.owner.as_deref(), active)) {
        app.surfaces_mut().active = Some(tab.state.uri().clone());
        return crate::shell::open_tab(app, TAB);
    }
    let owner = app.sessions().active.as_ref().map(|id| id.to_string());
    (app.surfaces_mut().pending, app.surfaces_mut().error) = (Some(format!("Opening {}", path.display())), None);
    let reveal = crate::shell::open_tab(app, TAB);
    let html = is_html(&path);
    let open = Task::perform(async move {
        let opened = if html { hub.open_browser(&file_url(&path), owner).await } else { hub.open_document(&path, owner).await };
        (opened.map_err(|e| e.to_string()), path)
    }, |(result, path)| m(Msg::Document(path, result)));
    Task::batch([reveal, open])
}

fn show_file(app: &mut App, path: PathBuf) -> Task<Message> {
    crate::editor::open_ref(app, crate::editor::FileRef { path, line: None, column: None }, false)
}

/// The profile tick: reloads a document or page opened from a file once the file changes on disk.
pub fn check(app: &mut App) -> Task<Message> {
    let Some(hub) = app.surfaces().hub.clone() else { return Task::none() };
    let reloads: Vec<_> = app.surfaces_mut().tabs.iter_mut().filter_map(|tab| {
        let now = crate::editor::stamp(tab.path.as_deref()?);
        if now.is_none() || now == tab.stamp { return None }
        tab.stamp = now;
        let (hub, uri) = (Arc::clone(&hub), tab.state.uri().clone());
        let at = uri.clone();
        Some(Task::perform(async move { hub.reload(&at).await }, move |reloaded| m(Msg::Tab(uri, reloaded.map_or_else(|e| tab::Message::Failed(e.msg), |()| tab::Message::Reload)))))
    }).collect();
    Task::batch(reloads)
}

fn detach(s: &mut State, uri: &SurfaceUri, active: Option<&str>) {
    let Some(index) = s.tabs.iter().position(|t| t.state.uri() == uri) else { return };
    s.tabs.remove(index);
    if s.active.as_ref() == Some(uri) {
        s.active = s.tabs.iter().filter(|t| visible_to(t.owner.as_deref(), active)).map(|t| t.state.uri().clone()).next();
    }
}

fn record(app: &mut App, opened: &Opened) {
    let Some(owner) = opened.owner.as_deref() else { return };
    let uri = &opened.info.uri;
    let Some(session) = app.sessions().get(owner) else { return };
    let Some(root) = session.dom.root().map(|root| root.id) else { return };
    let running = sessions::turns(&session.dom).last()
        .filter(|turn| turn.is_open_turn())
        .map(|turn| turn.id);
    match session.commit(dom::opened(running.unwrap_or(root), &opened.info, &opened.origin)) {
        Ok(patch) => {
            if let Some(session) = app.sessions_mut().get_mut(owner) {
                session.surfaces.push((uri.clone(), patch.node));
            }
        }
        Err(error) => app.notify(format!("Can't record {uri} in the session: {error}")),
    }
}

fn closed(app: &mut App, uri: &SurfaceUri) {
    let (s, sessions) = app.states_mut::<State, sessions::State>();
    detach(s, uri, active_id(sessions));
    let mut failed = None;
    for session in app.sessions_mut().open.values_mut() {
        let (mine, others) = std::mem::take(&mut session.surfaces).into_iter().partition(|(each, _)| each == uri);
        session.surfaces = others;
        for (_, node) in mine {
            if let Err(error) = session.commit(dom::closed(node)) { failed = Some(error) }
        }
    }
    if let Some(error) = failed { app.notify(format!("Can't record {uri} closed in the session: {error}")) }
}

fn save(app: &mut App, change: impl FnOnce(&mut omgui_settings::app::SurfaceSettings)) { app.edit_config("surface settings", |config| change(&mut config.surfaces)); }

fn enter(s: &mut State, dir: PathBuf) {
    match read_dir(&dir) {
        Ok(entries) => (s.path, s.dir, s.entries, s.pick_error) = (dir.display().to_string(), dir, entries, None),
        Err(e) => s.pick_error = Some(format!("{}: {e}", dir.display())),
    }
}

fn read_dir(dir: &Path) -> std::io::Result<Vec<(PathBuf, String, bool)>> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.flatten().filter_map(|entry| {
        let (name, path) = (entry.file_name().to_string_lossy().into_owned(), entry.path());
        let is_dir = path.is_dir();
        (!name.starts_with('.') && (is_dir || supported(&path))).then_some((path, name, is_dir))
    }).collect();
    entries.sort_by_cached_key(|(_, name, is_dir)| (!is_dir, name.to_lowercase()));
    Ok(entries)
}

fn supported(path: &Path) -> bool {
    omgui_surfaces::docs::Format::from_path(path).is_some()
}

fn pick(s: &mut State, pick: Pick) -> Option<PathBuf> {
    match pick {
        Pick::Up => { if let Some(parent) = s.dir.parent().map(Path::to_owned) { enter(s, parent) } }
        Pick::Enter(dir) => enter(s, dir),
        Pick::Choose(file) => return Some(file),
        Pick::Path(path) => s.path = path,
        Pick::Submit => {
            let text = s.path.trim();
            let path = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")).and_then(|rest| omgui_util::fs::home().map(|home| home.join(rest))).unwrap_or_else(|| PathBuf::from(text));
            match (path.is_dir(), path.is_file()) {
                (true, _) => enter(s, path),
                (_, true) if supported(&path) => return Some(path),
                (_, true) => s.pick_error = Some(format!("{} isn't a PDF, Office or image file", path.display())),
                _ => s.pick_error = Some(format!("{} doesn't exist", path.display())),
            }
        }
    }
    None
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    if let Msg::McpApp(message) = msg { return mcp_app::update(app, message) }
    let Some(hub) = app.surfaces().hub.clone() else { return Task::none() };
    let owner = app.sessions().active.as_ref().map(|id| id.to_string());
    let s = app.surfaces_mut();
    match msg {
        Msg::Tab(uri, msg) => {
            let Some(index) = s.tabs.iter().position(|t| t.state.uri() == &uri) else { return Task::none() };
            match &msg {
                tab::Message::Code(code::Message::OpenInEditor) => {
                    let Some(path) = s.tabs[index].state.code().and_then(|code| code.file()).cloned() else { return Task::none() };
                    return crate::editor::open_ref(app, crate::editor::FileRef { path, line: Some(1), column: None }, false);
                }
                tab::Message::Deck(deck::Message::Link(omgui_surfaces::docs::LinkTarget::Url(url))) => {
                    app.open_link(url);
                    return Task::none();
                }
                _ => {}
            }
            let (task, unsupported) = s.tabs[index].state.update(msg);
            if let Some(encoding) = unsupported {
                let supported: Vec<&str> = omgui_surfaces::pixels::STILL_ENCODINGS.iter().map(|e| pixel::encoding_name(*e)).collect();
                app.notify(format!("{uri} streams {}, which the renderer can't show (it shows {})", pixel::encoding_name(encoding), supported.join(", ")));
            }
            return task.map(move |msg| m(Msg::Tab(uri.clone(), msg)));
        }
        Msg::Select(uri) | Msg::OpenAvailable(uri) if s.tabs.iter().any(|t| t.state.uri() == &uri) => s.active = Some(uri),
        Msg::Select(_) | Msg::McpApp(_) => {}
        Msg::Launcher => s.active = None,
        Msg::Close(uri) => {
            detach(s, &uri, owner.as_deref());
            return Task::perform(async move { hub.close(&uri).await }, |result| match result {
                Ok(()) => m(Msg::Closed),
                Err(error) => Message::Notice(format!("Closing the surface failed: {error}")),
            });
        }
        Msg::Url(url) => s.url = url,
        Msg::OpenUrl => {
            let url = s.url.trim().to_owned();
            if !url.is_empty() && hub.config().browser.is_some() { return start(app, format!("Opening {url}"), async move { hub.open_browser(&url, owner).await }) }
        }
        Msg::Picker(p) => { if let Some(path) = pick(s, p) { return open_document(app, path) } }
        Msg::Address(address) => s.address = address,
        Msg::Password(password) => s.password = password,
        Msg::Connect => {
            let address = s.address.trim().to_owned();
            if !address.is_empty() {
                let password = Some(std::mem::take(&mut s.password)).filter(|p| !p.is_empty());
                return start(app, format!("Connecting to {address}"), async move { hub.open_vm(&address, password, owner).await });
            }
        }
        Msg::OpenAvailable(uri) => return start(app, format!("Opening {uri}"), async move { hub.open(&uri, owner).await }),
        Msg::Video(enabled) => {
            if enabled == s.video.enabled { return Task::none() }
            s.video.enabled = enabled;
            save(app, |settings| settings.video = enabled);
            #[cfg(feature = "remote-video")]
            return Task::future(async move { hub.video().set_enabled(enabled).await }).discard();
        }
        Msg::Capture(capture) => {
            if capture == hub.capture() { return Task::none() }
            if let Err(error) = hub.set_capture(capture) {
                app.notify(error.to_string());
                return Task::none();
            }
            use omgui_settings::app::BrowserCapture;
            let stored = if capture == CaptureMode::Screencast { BrowserCapture::Screencast } else { BrowserCapture::VirtualDisplay };
            save(app, |settings| settings.browser_capture = stored);
            return list(app);
        }
        Msg::Opened(Ok(opened)) => return Task::batch([show(app, &opened), list(app)]),
        Msg::Document(path, Ok(opened)) => {
            let shown = show(app, &opened);
            let s = app.surfaces_mut();
            if let Some(tab) = s.tabs.iter_mut().find(|tab| tab.state.uri() == &opened.info.uri) {
                if tab.path.is_none() && is_html(&path) { tab.state.set_source(code::Origin::File(path.clone())) }
                (tab.stamp, tab.path) = (crate::editor::stamp(&path), Some(path));
            }
            if visible_to(opened.owner.as_deref(), active_id(&app.sessions())) { app.surfaces_mut().active = Some(opened.info.uri.clone()) }
            return Task::batch([shown, list(app)]);
        }
        Msg::Document(_, Err(error)) => (s.pending, s.error, s.active) = (None, Some(error), None),
        Msg::Opened(Err(error)) => (s.pending, s.error, s.active) = (None, Some(error), None),
        Msg::Closed | Msg::Hub(HubEvent::Declared) => return list(app),
        Msg::Hub(HubEvent::Opened { info, .. }) => {
            let Some(opened) = hub.opened(&info.uri) else { return Task::none() };
            let reveal = if s.tabs.iter().any(|t| t.state.uri() == &info.uri) || !visible_to(opened.owner.as_deref(), owner.as_deref()) {
                Task::none()
            } else {
                crate::shell::open_tab(app, TAB)
            };
            return Task::batch([reveal, show(app, &opened), list(app)]);
        }
        Msg::Hub(HubEvent::Closed { uri }) => {
            closed(app, &uri);
            return list(app);
        }
        Msg::Hub(HubEvent::Show { path, owner }) => match owner {
            // The path is on this machine, so only agents of local sessions (or of none) show files.
            Some(id) if !app.sessions().get(&id).is_some_and(sessions::Session::is_local) => {}
            Some(id) if active_id(app.sessions()) != Some(id.as_str()) => {
                let s = app.surfaces_mut();
                if !s.shows.iter().any(|(o, p)| *o == id && *p == path) { s.shows.push((id, path)) }
            }
            _ => return show_file(app, path),
        },
        Msg::Resync => {
            let open = hub.open_surfaces();
            let gone: Vec<SurfaceUri> = s.tabs.iter().map(|t| t.state.uri().clone()).filter(|uri| !open.iter().any(|o| &o.info.uri == uri)).collect();
            gone.iter().for_each(|uri| closed(app, uri));
            let shown: Vec<_> = open.iter().map(|opened| show(app, opened)).collect();
            return Task::batch(shown.into_iter().chain([list(app)]));
        }
        Msg::Listed(listed, pending) => (s.available, s.capture_pending) = (listed.into_iter().filter(|listed| !listed.open).collect(), pending),
        Msg::Mcp => return refresh_declared(app),
        Msg::Declared(failed) if !failed.is_empty() => {
            let failed: Vec<String> = failed.iter().map(|(server, error)| format!("{server}: {error}")).collect();
            app.notify(format!("Can't list the surfaces of MCP servers ({})", failed.join("; ")));
        }
        Msg::Declared(_) => {}
        Msg::Endpoint(Shared(endpoint)) => s.endpoint = Some(endpoint),
        #[cfg(feature = "remote-video")]
        Msg::Encoders(encoders) => {
            use omgui_contracts::surface::Encoding;
            s.video.encoder = encoders.choose(&[Encoding::H264]).map(|info| omgui_surfaces::proto::video::stream_info(&info));
            let works = encoders.encoders().iter().filter(|probe| probe.works() && probe.info.accel.is_hardware());
            s.video.hardware = works.map(|probe| probe.info.name.trim_start_matches("ffmpeg ").to_owned()).collect();
        }
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    mcp_app::changed(app);
    if let Change::Activated(_) = change {
        let (s, sessions) = app.states_mut::<State, sessions::State>();
        let active = active_id(sessions);
        let keep = s.active.as_ref().is_some_and(|uri| s.tabs.iter().any(|t| t.state.uri() == uri && visible_to(t.owner.as_deref(), active)));
        if !keep {
            s.active = s.tabs.iter().find(|t| visible_to(t.owner.as_deref(), active)).map(|t| t.state.uri().clone());
        }
    }
    let Change::Activated(Some(id)) = change else { return Task::none() };
    let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut app.surfaces_mut().shows).into_iter().partition(|(owner, _)| owner == id.as_str());
    app.surfaces_mut().shows = later;
    Task::batch(now.into_iter().map(|(_, path)| show_file(app, path)).collect::<Vec<_>>())
}

pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    if !target.capabilities.host_tools && target.capabilities.mcp_servers && let Some(endpoint) = &app.surfaces().endpoint { config.mcp_servers.extend(endpoint.specs(Some(target.session.as_str()))); }
}

pub fn tool_specs(app: &App) -> Vec<ToolSpec> { app.surfaces().hub.as_ref().map(|hub| hub.tools()).unwrap_or_default() }
pub fn host_tools(app: &App, _base: &SessionConfig, target: &Target<'_>) -> Vec<ToolSpec> { if target.capabilities.host_tools { tool_specs(app) } else { Vec::new() } }
pub fn subscription(app: &App) -> Subscription<Message> {
    let Some(shared) = &app.surfaces().hub else { return Subscription::none() };
    let (hub, mcp, key) = (Arc::clone(shared), app.services.node.mcp.clone(), PtrKey(shared));
    Subscription::batch([
        mcp_app::subscription(app),
        watch(key, move || hub.events(), |event| Some(m(event.map_or(Msg::Resync, Msg::Hub)))),
        watch("surfaces.mcp", move || mcp.events(), |event| match event {
            Ok(omgui_mcp::Event::Status { status: omgui_mcp::Status::Starting, .. } | omgui_mcp::Event::ToolsChanged { .. }) => None,
            Ok(_) | Err(_) => Some(m(Msg::Mcp)),
        }),
    ])
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    if id != TAB { return None }
    if let Some(view) = mcp_app::view(app) { return Some(view) }
    let (s, active) = (&app.surfaces(), active_id(&app.sessions()));
    let body = match s.active.as_ref().and_then(|uri| s.tabs.iter().find(|t| t.state.uri() == uri && visible_to(t.owner.as_deref(), active))) {
        Some(t) => {
            let uri = t.state.uri().clone();
            t.state.view(overlay_open(app)).map(move |msg| m(Msg::Tab(uri.clone(), msg)))
        }
        None => launcher_view(s),
    };
    Some(column![strip(s, active), rule::horizontal(1).style(style::rule), body].into())
}

fn strip<'a>(s: &'a State, active: Option<&str>) -> Element<'a, Message> {
    let tabs = s.tabs.iter().filter(|t| visible_to(t.owner.as_deref(), active)).map(|t| {
        let uri = t.state.uri();
        let close = button(tinted(Icon::X, TextRole::Caption, Tone::Muted)).on_press(m(Msg::Close(uri.clone())));
        let trailing = Some(close.padding(sp(Sp::Xs)).style(style::button(ButtonKind::Ghost)).into());
        Tab { label: &t.label, icon: Some(kind(&t.server, t.state.info.mode).0), active: s.active.as_ref() == Some(uri), on: m(Msg::Select(uri.clone())), id: None, trailing }
    });
    let tabs = tab_scroll(tab_strip(tabs));
    let launcher = button(tinted(Icon::Plus, TextRole::Body, Tone::Muted)).on_press(m(Msg::Launcher)).padding(sp(Sp::Xs)).style(style::button(ButtonKind::Tab { active: s.active.is_none() }));
    container(row![tabs, launcher].spacing(sp(Sp::Xs)).align_y(Center)).padding([sp(Sp::Xs), sp(Sp::S)]).into()
}

fn launcher_view(s: &State) -> Element<'_, Message> {
    let status: Option<Element<'_, Message>> = match (&s.error, &s.pending) {
        (Some(error), _) => {
            let error = row![tinted(Icon::TriangleAlert, TextRole::Body, Tone::Danger), label(error, TextRole::Label, Tone::Danger)].spacing(sp(Sp::S));
            Some(container(error).padding(field_padding()).width(Fill).style(style::container(Surface::ErrorBox)).into())
        }
        (None, pending) => pending.as_ref().map(|pending| hint(format!("{pending}…")).into()),
    };
    let content = column![].push(status).push(s.hub.as_ref().map(|hub| browser_section(s, hub)));
    #[cfg(feature = "remote-video")]
    let content = content.push(video_section(&s.video));
    let documents = column![picker_view(s), hint("PDF, XLSX, DOCX, PPTX, PNG, JPEG, GIF, WebP and BMP. Pages render here, so scrolling and zoom stay local.")];
    let (glyph, title) = kind("", SurfaceMode::Document);
    let content = content.push(section(Some(glyph), title, documents.spacing(sp(Sp::Xs)))).push(vm_section(s));
    let declared: Vec<&Listed> = s.available.iter().filter(|a| a.origin.server() != VM).collect();
    let declared = if declared.is_empty() { hint("No MCP server declares a surface. Surface servers added in Tools show up here.").into() } else { available_rows(declared) };
    let (glyph, title) = kind(MCP, SurfaceMode::Pixel);
    let content = content.push(section(Some(glyph), title, declared));
    scrollable(content.spacing(sp(Sp::L)).padding([sp(Sp::M), sp(Sp::L)])).height(Fill).into()
}

fn browser_section<'a>(s: &'a State, hub: &'a SurfaceHub) -> Element<'a, Message> {
    let browser = hub.config().browser.as_ref();
    let url = field("Search or enter a URL", &s.url, |url| m(Msg::Url(url))).size(text_size(TextRole::Label)).padding(field_padding());
    let url = if browser.is_some() { url.on_submit(m(Msg::OpenUrl)) } else { url };
    let open = action("Open", ButtonKind::Accent, (browser.is_some() && !s.url.trim().is_empty()).then_some(m(Msg::OpenUrl))).padding([sp(Sp::Xs), sp(Sp::M)]);
    let capture = hub.capture();
    let note = match browser {
        Some(browser) => {
            let sandbox = if browser.sandbox { "" } else { ", without Chrome's sandbox (this kernel restricts user namespaces)" };
            let kind = if capture == CaptureMode::VirtualDisplay { "Headed" } else { "Headless" };
            hint(format!("{kind} {}{sandbox}", omgui_surfaces::browser::browser_label(&browser.executable)))
        }
        None => warning("No Chrome or Chromium installed. Install one, or run `npx playwright install chromium`."),
    };
    let missing = hub.config().virtual_display.as_ref().err();
    let choice = |name, mode, enabled: bool| choice(name, capture == mode, enabled.then_some(m(Msg::Capture(mode))));
    let choices = row![hint("Capture"), choice("Headless screencast", CaptureMode::Screencast, true), choice("Headed on a virtual display", CaptureMode::VirtualDisplay, missing.is_none())];
    let capture_note = match (missing, capture, s.capture_pending) {
        (Some(why), _, _) => Some(warning(format!("Virtual display unavailable: {why}"))),
        (None, _, true) => Some(hint("The open browser tabs keep the current capture; new tabs use this one once they close.")),
        (None, CaptureMode::VirtualDisplay, false) => Some(hint("Each tab runs headed Chrome on its own Xvfb display, captured raw.")),
        (None, CaptureMode::Screencast, false) => None,
    };
    let form = column![row![url, open].spacing(sp(Sp::Xs)).align_y(Center), note, choices.spacing(sp(Sp::Xs)).align_y(Center)].push(capture_note);
    let (glyph, title) = kind(BROWSER, SurfaceMode::Pixel);
    section(Some(glyph), title, form.spacing(sp(Sp::Xs)))
}

fn vm_section(s: &State) -> Element<'_, Message> {
    let address = field("host:port, e.g. localhost:5900", &s.address, |a| m(Msg::Address(a))).size(text_size(TextRole::Label)).padding(field_padding()).on_submit(m(Msg::Connect));
    let password = field("Password (if the server asks)", &s.password, |p| m(Msg::Password(p))).size(text_size(TextRole::Label)).padding(field_padding()).on_submit(m(Msg::Connect)).secure(true);
    let connect = action("Connect", ButtonKind::Accent, (!s.address.trim().is_empty()).then_some(m(Msg::Connect))).padding([sp(Sp::Xs), sp(Sp::M)]);
    let vms: Vec<&Listed> = s.available.iter().filter(|a| a.origin.server() == VM).collect();
    let form = column![address, row![password, connect].spacing(sp(Sp::Xs)).align_y(Center)].push((!vms.is_empty()).then(|| available_rows(vms))).spacing(sp(Sp::Xs));
    let (glyph, title) = kind(VM, SurfaceMode::Pixel);
    section(Some(glyph), title, form)
}

fn picker_view(s: &State) -> Element<'_, Message> {
    let up = button(icon(Icon::ChevronUp)).on_press_maybe(s.dir.parent().map(|_| m(Msg::Picker(Pick::Up)))).padding(sp(Sp::Xs)).style(style::button(ButtonKind::Row { selected: false }));
    let path = field("Folder or file path", &s.path, |p| m(Msg::Picker(Pick::Path(p)))).size(text_size(TextRole::Label)).padding(field_padding()).on_submit(m(Msg::Picker(Pick::Submit)));
    let rows = s.entries.iter().map(|(path, name, is_dir)| {
        let (glyph, pick) = if *is_dir { (Icon::Folder, Pick::Enter(path.clone())) } else { (Icon::FileText, Pick::Choose(path.clone())) };
        row_button(row![icon(glyph), body(name)].spacing(sp(Sp::S)).align_y(Center), false, m(Msg::Picker(pick)))
    });
    let empty = s.entries.is_empty().then(|| container(hint("No folders or documents here")).padding(field_padding()));
    let height = 7.0 * (text_size(TextRole::Label) + 3.0 * sp(Sp::Xs));
    let list = container(scrollable(column![empty].extend(rows)).height(height)).padding(sp(Sp::Xs) / 2.0).style(style::container(Surface::Card));
    column![row![up, path].spacing(sp(Sp::Xs)).align_y(Center), list, s.pick_error.as_deref().map(warning)].spacing(sp(Sp::Xs)).into()
}

#[cfg(feature = "remote-video")]
fn video_section(video: &Video) -> Element<'_, Message> {
    let toggle = |name, on| choice(name, video.enabled == on, Some(m(Msg::Video(on))));
    let choices = row![hint("Encode browser and VM frames as video for peers"), space::horizontal(), toggle("On", true), toggle("Off", false)];
    let encoder = match &video.encoder {
        _ if !video.enabled => "Off: peers get frames as their source makes them (raw pixels, JPEG screencast)".to_owned(),
        None => "Trying this machine's encoders…".to_owned(),
        Some(s) if s.hardware => format!("{} with {}, hardware encoded", pixel::encoding_name(s.encoding), s.encoder),
        Some(s) => format!("No hardware encoder works here: {} with {}, software encoded", pixel::encoding_name(s.encoding), s.encoder),
    };
    let hardware = (video.hardware.len() > 1).then(|| Element::from(hint(format!("Hardware encoders: {}", video.hardware.join(", ")))));
    let status = column![choices.spacing(sp(Sp::Xs)).align_y(Center), hint(encoder), hint("Tabs here show the source frames: no encode or decode in the way")];
    section(Some(Icon::Monitor), "Live video", status.push(hardware).spacing(sp(Sp::Xs)))
}

fn available_rows(available: Vec<&Listed>) -> Element<'_, Message> {
    column(available.into_iter().map(|available| {
        let info = &available.info;
        let size = if info.width > 0 { format!("{}×{}", info.width, info.height) } else { info.mode.as_str().to_owned() };
        let row = row![body(&info.name), badge(available.origin.server(), Tone::Faint), space::horizontal(), hint(size)];
        row_button(row.spacing(sp(Sp::S)).align_y(Center), false, m(Msg::OpenAvailable(info.uri.clone())))
    }))
    .into()
}

fn kind(provider: &str, mode: SurfaceMode) -> (Icon, &'static str) {
    match (provider, mode) {
        (BROWSER, _) => (Icon::Globe, "Browser"),
        (DOCUMENTS, _) | (_, SurfaceMode::Document) => (Icon::FileText, "Document"),
        (VM, _) => (Icon::Monitor, "VM or desktop (VNC)"),
        (MCP, _) => (Icon::Wrench, "From MCP servers"),
        _ => (Icon::Square, ""),
    }
}

fn body<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> { label(s, TextRole::Label, Tone::Normal) }
fn hint<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> { label(s, TextRole::Caption, Tone::Muted) }
fn warning<'a>(s: impl text::IntoFragment<'a>) -> text::Text<'a> { label(s, TextRole::Caption, Tone::Warn) }
fn icon<'a>(icon: Icon) -> Svg<'a, Theme> { tinted(icon, TextRole::Body, Tone::Muted) }
fn field_padding() -> Padding { Padding::from([sp(Sp::Xs), sp(Sp::S)]) }
fn choice(s: &str, selected: bool, on: Option<Message>) -> Button<'_, Message> {
    button(plain(s, TextRole::Caption)).on_press_maybe(on).padding(pad_x(Sp::S)).style(style::button(ButtonKind::Row { selected }))
}

fn document_palette() -> DocPalette {
    let active = tokens();
    let t = if active.is_dark() { builtin_tokens(Variant::Light) } else { active };
    let [page, text, rule, grid, header, header_text] = [C::Card, C::Text, C::Text3, C::Line, C::Hover, C::Text2].map(|role| Color(t.color(role).into_rgba8()));
    DocPalette { page, text, rule, grid, header, header_text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_files_open_as_escaped_file_urls() {
        assert_eq!(file_url(Path::new("/home/me/my page#1?.html")), "file:///home/me/my%20page%231%3F.html");
        assert_eq!(file_url(Path::new("C:\\docs\\a.html")), "file:///C:/docs/a.html");
    }

    #[test]
    fn picker_sorts_visible_folders_and_documents() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["reports", ".hidden"] { std::fs::create_dir(dir.path().join(folder)).unwrap(); }
        for file in ["b.PDF", "a.xlsx", "notes.txt", "reports/q1.docx"] { std::fs::write(dir.path().join(file), b"").unwrap(); }
        let mut s = State::default();
        enter(&mut s, dir.path().to_owned());
        assert_eq!(s.entries.iter().map(|e| e.1.as_str()).collect::<Vec<_>>(), ["reports", "a.xlsx", "b.PDF"]);
        pick(&mut s, Pick::Enter(dir.path().join("reports")));
        assert_eq!(s.dir, dir.path().join("reports"));
        pick(&mut s, Pick::Up);
        for (file, usable) in [("b.PDF", true), ("notes.txt", false)] {
            let path = dir.path().join(file);
            pick(&mut s, Pick::Path(path.display().to_string()));
            assert_eq!(pick(&mut s, Pick::Submit), usable.then_some(path));
        }
    }

    #[test]
    fn surfaces_record_into_owner_and_filter_panel_tabs_by_session() {
        let mut test = crate::app::tests::TestApp::test("fake");
        let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
        (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
        let hub = SurfaceHub::new(config);
        test.app.surfaces_mut().hub = Some(Arc::clone(&hub));

        let s1 = test.session("one");
        let s2 = test.session("two");
        assert_ne!(s1, s2);
        assert_eq!(active_id(&test.app.sessions()), Some(s2.as_str()));

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let img = |name: &str| {
            let path = test.app.services.dirs.data.join(name);
            std::fs::write(&path, omgui_surfaces::pixels::RgbaImage::filled(4, 4, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
            path
        };
        let owned_s1 = rt.block_on(hub.open_document(&img("s1.png"), Some(s1.to_string()))).unwrap();
        let unowned = rt.block_on(hub.open_document(&img("u.png"), None)).unwrap();

        let _ = update(&mut test.app, Msg::Hub(HubEvent::Opened { info: owned_s1.info.clone(), origin: owned_s1.origin.clone(), owner: owned_s1.owner.clone() }));
        assert!(test.app.sessions().get(s1.as_str()).unwrap().surfaces.iter().any(|(u, _)| u == &owned_s1.info.uri));
        assert!(test.app.sessions().get(s2.as_str()).unwrap().surfaces.is_empty());
        assert_eq!(test.app.surfaces().active, None);

        let _ = update(&mut test.app, Msg::Hub(HubEvent::Opened { info: unowned.info.clone(), origin: unowned.origin.clone(), owner: None }));
        assert!(test.app.sessions().get(s2.as_str()).unwrap().surfaces.is_empty());

        let shown = |app: &App, session: Option<&str>| -> Vec<SurfaceUri> {
            app.surfaces().tabs.iter().filter(|t| visible_to(t.owner.as_deref(), session)).map(|t| t.state.uri().clone()).collect()
        };
        for (session, expected) in [
            (Some(s1.as_str()), vec![owned_s1.info.uri.clone(), unowned.info.uri.clone()]),
            (Some(s2.as_str()), vec![unowned.info.uri.clone()]),
            (None, vec![unowned.info.uri.clone()]),
        ] {
            assert_eq!(shown(&test.app, session), expected);
        }

        test.app.surfaces_mut().active = Some(owned_s1.info.uri.clone());
        test.app.sessions_mut().active = Some(s2.clone().into());
        let _ = changed(&mut test.app, &Change::Activated(Some(s2.into())));
        assert_eq!(test.app.surfaces().active, Some(unowned.info.uri.clone()));
        test.app.surfaces_mut().active = None;
        test.app.sessions_mut().active = Some(s1.clone().into());
        let _ = changed(&mut test.app, &Change::Activated(Some(s1.into())));
        assert_eq!(test.app.surfaces().active, Some(owned_s1.info.uri));
    }

    fn deck() -> Vec<u8> {
        use std::io::Write;
        const NS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";
        let slide = |title: &str| format!(r#"<p:sld {NS}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="9144000" cy="1270000"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#);
        let parts = [
            ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#.to_owned()),
            ("_rels/.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#.to_owned()),
            ("ppt/presentation.xml", format!(r#"<p:presentation {NS}><p:sldIdLst><p:sldId id="256" r:id="rId1"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#)),
            ("ppt/_rels/presentation.xml.rels", format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="{rel}" Target="slides/slide2.xml"/></Relationships>"#)),
            ("ppt/slides/slide1.xml", slide("First")),
            ("ppt/slides/slide2.xml", slide("Second")),
        ];
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in parts {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn tab_state<'a>(test: &'a crate::app::tests::TestApp, uri: &SurfaceUri) -> &'a tab::State {
        &test.app.surfaces().tabs.iter().find(|t| t.state.uri() == uri).unwrap().state
    }

    fn rendered(test: &crate::app::tests::TestApp) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), view_tab(&test.app, TAB).unwrap())
    }

    #[test]
    fn code_toggle_maps_pages_to_parts_and_stays_read_only() {
        use iced::widget::text_editor::{Action, Edit};
        let mut test = crate::app::tests::TestApp::test("fake");
        let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
        (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
        test.app.surfaces_mut().hub = Some(SurfaceHub::new(config));
        let open = |test: &mut crate::app::tests::TestApp, name: &str, bytes: Vec<u8>| -> SurfaceUri {
            let path = test.app.services.dirs.data.join(name);
            std::fs::write(&path, bytes).unwrap();
            let task = { let _entered = test.runtime.enter(); open_document(&mut test.app, path) };
            test.run(task);
            test.app.surfaces().active.clone().expect("the document tab is active")
        };

        let png = open(&mut test, "pixel.png", omgui_surfaces::pixels::RgbaImage::filled(4, 4, [1, 2, 3, 255]).to_png().unwrap());
        assert!(tab_state(&test, &png).code().is_none());
        assert!(rendered(&test).find("Code").is_err(), "an image has nothing behind its pixels");

        let pptx = open(&mut test, "deck.pptx", deck());
        assert!(rendered(&test).find("Code").is_ok(), "a deck shows the Rendered / Code toggle");
        let send = |test: &mut crate::app::tests::TestApp, msg: tab::Message| test.send(m(Msg::Tab(pptx.clone(), msg)));
        send(&mut test, tab::Message::DocumentScrolled { top: 560.0, viewport: iced::Size::new(800.0, 100.0) });
        assert_eq!(tab_state(&test, &pptx).page(), 1);

        let clicks = {
            let mut ui = rendered(&test);
            ui.click("Code").unwrap();
            ui.into_messages().collect::<Vec<_>>()
        };
        clicks.into_iter().for_each(|msg| test.send(msg));
        let state = tab_state(&test, &pptx);
        assert!(state.showing_code());
        assert_eq!(state.code().unwrap().part(), Some("ppt/slides/slide2.xml"));
        let shown = state.code().unwrap().shown().unwrap();
        assert!(shown.contains("Second"), "{shown}");

        send(&mut test, tab::Message::Code(code::Message::Action(Action::Edit(Edit::Insert('x')))));
        send(&mut test, tab::Message::Code(code::Message::Action(Action::Edit(Edit::Paste(Arc::new("pasted".into()))))));
        assert_eq!(tab_state(&test, &pptx).code().unwrap().shown().unwrap(), shown, "edits are dropped");

        send(&mut test, tab::Message::ToggleCode);
        assert!(!tab_state(&test, &pptx).showing_code());
        assert_eq!(tab_state(&test, &pptx).page(), 1, "switching back keeps the slide");

        send(&mut test, tab::Message::ToggleCode);
        send(&mut test, tab::Message::Code(code::Message::Pick("ppt/slides/slide1.xml".into())));
        assert!(tab_state(&test, &pptx).code().unwrap().shown().unwrap().contains("First"));
        send(&mut test, tab::Message::ToggleCode);
        assert_eq!(tab_state(&test, &pptx).page(), 0, "switching back shows the picked part's slide");

        // Back to Code on slide 2 and straight back to Rendered before its source lands: the slide stays, not the last part's.
        send(&mut test, tab::Message::DocumentScrolled { top: 560.0, viewport: iced::Size::new(800.0, 100.0) });
        let state = &mut test.app.surfaces_mut().tabs.iter_mut().find(|t| t.state.uri() == &pptx).unwrap().state;
        drop(state.update(tab::Message::ToggleCode));
        drop(state.update(tab::Message::ToggleCode));
        assert_eq!(tab_state(&test, &pptx).page(), 1, "a load in flight doesn't move the rendered view");

        send(&mut test, tab::Message::ToggleCode);
        test.send(m(Msg::Select(png.clone())));
        test.send(m(Msg::Select(pptx.clone())));
        assert!(tab_state(&test, &pptx).showing_code(), "the toggle is kept per tab across tab switches");
    }

    #[test]
    fn decks_show_a_rail_notes_and_follow_links() {
        use omgui_surfaces::docs::LinkTarget;
        let mut test = crate::app::tests::TestApp::test("fake");
        let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
        (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
        test.app.surfaces_mut().hub = Some(SurfaceHub::new(config));
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../omgui-surfaces/tests/fixtures/pptx/pictures-links.pptx");
        let task = { let _entered = test.runtime.enter(); open_document(&mut test.app, fixture) };
        test.run(task);
        let uri = test.app.surfaces().active.clone().expect("the deck tab is active");
        {
            let mut ui = rendered(&test);
            // The deck lists slide3.xml (hidden) second.
            for shown in ["1", "2 (hidden)", "3", "Speaker notes for the first slide.\nSecond line.", "1 / 3", "Play"] {
                assert!(ui.find(shown).is_ok(), "{shown} is shown");
            }
        }
        let send = |test: &mut crate::app::tests::TestApp, msg: deck::Message| test.send(m(Msg::Tab(uri.clone(), tab::Message::Deck(msg))));
        send(&mut test, deck::Message::Key(deck::Key::End));
        assert_eq!(tab_state(&test, &uri).page(), 2);
        send(&mut test, deck::Message::Key(deck::Key::Home));
        let links = tab_state(&test, &uri).deck().expect("a deck").links(0).to_vec();
        let jump = links.iter().find(|l| l.target == LinkTarget::Page(2)).expect("the first slide links to the third");
        send(&mut test, deck::Message::Link(jump.target.clone()));
        assert_eq!(tab_state(&test, &uri).page(), 2, "the link jumps to its slide");
        assert!(rendered(&test).find("Notes on the target.").is_ok(), "the notes follow the slide");
        let web = links.iter().find(|l| matches!(&l.target, LinkTarget::Url(url) if url.contains("example.com"))).expect("a web link");
        send(&mut test, deck::Message::Link(web.target.clone()));
        assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.contains("https://example.com/omgui")), "web links go to the browser: {:?}", test.app.shell.notice);

        // The deck has the keyboard, then the command palette opens over it.
        send(&mut test, deck::Message::Go(0));
        let keys = |test: &crate::app::tests::TestApp| {
            let mut ui = rendered(test);
            ui.tap_key(iced::keyboard::key::Named::PageDown);
            ui.into_messages().filter(|msg| matches!(msg.feature::<Msg>(), Some(Msg::Tab(_, tab::Message::Deck(deck::Message::Key(_)))))).count()
        };
        assert_eq!(keys(&test), 1);
        drop(test.app.shell.palette.update(crate::shell::palette::Message::Open));
        assert!(test.app.shell.palette.is_open());
        assert_eq!(keys(&test), 0, "deck keys don't act while the palette is open");
    }

    #[test]
    fn agents_show_files_now_or_when_their_session_activates_and_changed_files_reload() {
        let mut test = crate::app::tests::TestApp::test("fake");
        let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
        (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
        let hub = SurfaceHub::new(config);
        test.app.surfaces_mut().hub = Some(Arc::clone(&hub));
        let (s1, s2) = (test.session("one"), test.session("two"));
        let png = |path: &Path, width| std::fs::write(path, omgui_surfaces::pixels::RgbaImage::filled(width, 4, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
        let [now, later] = ["now.png", "later.png"].map(|name| test.dir.path().join(name));
        png(&now, 4);
        png(&later, 4);
        let [now, later] = [now, later].map(|path| omgui_util::fs::canonicalize(path).unwrap());
        let show = |path: &Path, owner: &str| Message::from(Msg::Hub(HubEvent::Show { path: path.to_owned(), owner: Some(owner.to_owned()) }));
        let shown = |app: &App, path: &Path| app.surfaces().tabs.iter().find(|t| t.path.as_deref() == Some(path)).map(|t| t.state.uri().clone());

        test.send(show(&later, &s1));
        test.send(show(&later, &s1));
        test.send(show(&now, &s2));
        let uri = shown(&test.app, &now).expect("the active session's file opens right away");
        assert!(shown(&test.app, &later).is_none(), "a background session's file waits");

        png(&now, 9);
        test.send(Message::Shell(crate::shell::Msg::CheckProfile));
        assert_eq!(hub.opened(&uri).unwrap().surface.info().width, 9, "the tick reloads a changed file");

        test.app.sessions_mut().active = Some(s1.clone().into());
        let task = { let _e = test.runtime.enter(); changed(&mut test.app, &Change::Activated(Some(s1.into()))) };
        test.run(task);
        assert!(shown(&test.app, &later).is_some(), "switching to the session shows its file");
        assert_eq!(test.app.surfaces().tabs.len(), 2, "asked twice, shown once");
    }
}
