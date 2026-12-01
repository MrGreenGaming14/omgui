//! The Surfaces panel tab: browser tabs, documents, VMs and surfaces MCP servers declare as tabs drawn by the surface
//! renderer, a launcher that opens them, the `<surface>` record in sessions and the `surface_*` tools.

mod pixel;
mod tab;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::widget::{Button, button, column, container, row, rule, scrollable, space, svg::Svg, text};
use iced::{Center, Element, Fill, Padding, Subscription, Task, Theme};
use loa_contracts::harness::SessionConfig;
use loa_contracts::surface::{SurfaceMode, SurfaceUri};
use loa_contracts::tools::ToolSpec;
use loa_core::{TurnStatus, attr};
use loa_surfaces::docs::{DocPalette, SERVER_NAME as DOCUMENTS, raster::Color};
use loa_surfaces::{CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, SurfaceHub, dom, visible_to};
use loa_util::error::Context;

use crate::app::{App, Message, notice, task};
use crate::commands::Command;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::text::truncate_trailing;
use crate::kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole, Variant, builtin_tokens, pad_x, sp, text_size, tokens};
use crate::kit::widgets::{Tab, action, field, label, section, tab_scroll, tab_strip};
use crate::sessions::{self, Change, Target};
use crate::watch::{PtrKey, watch};
use crate::shell::PanelTab;
use crate::tools::Shared;

const TAB: &str = "surfaces";
/// Characters of a surface name shown on its tab.
const TAB_LABEL_CHARS: usize = 18;
/// Provider names of the built-in surface servers.
const BROWSER: &str = "browser";
const VM: &str = "vm";
const MCP: &str = "mcp";

#[derive(Clone, Debug)]
pub enum Msg {
    Tab(SurfaceUri, tab::Message),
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
    Closed,
    Hub(HubEvent),
    /// The hub's events were missed: take its state again.
    Resync,
    /// Available surfaces and whether the browser keeps its current capture until the tabs close.
    Listed(Vec<Listed>, bool),
    /// The MCP servers changed: read the surfaces they declare again.
    Mcp,
    /// The servers whose surface listing failed.
    Declared(Vec<(String, String)>),
    Endpoint(Shared<McpEndpoint>),
    #[cfg(feature = "remote-video")]
    Encoders(Arc<loa_surfaces::proto::video::LiveVideo>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick { Up, Enter(PathBuf), Choose(PathBuf), Path(String), Submit }
struct OpenTab { server: String, label: String, owner: Option<String>, state: tab::State }
/// Live video for network viewers: on, what they get (`None` while the encoders are tried), the working hardware encoders.
#[derive(Default)]
#[cfg_attr(not(feature = "remote-video"), allow(dead_code))]
struct Video { enabled: bool, encoder: Option<loa_contracts::surface::StreamInfo>, hardware: Vec<String> }

#[derive(Default)]
pub struct State {
    hub: Option<Arc<SurfaceHub>>,
    endpoint: Option<Arc<McpEndpoint>>,
    tabs: Vec<OpenTab>,
    /// `None` shows the launcher.
    active: Option<SurfaceUri>,
    available: Vec<Listed>,
    url: String,
    address: String,
    password: String,
    /// The picker's folder, typed path, entries (path, name, folder) and error.
    dir: PathBuf,
    path: String,
    entries: Vec<(PathBuf, String, bool)>,
    pick_error: Option<String>,
    /// What is being opened right now, or why opening failed.
    pending: Option<String>,
    error: Option<String>,
    video: Video,
    capture_pending: bool,
}

fn m(msg: Msg) -> Message { Message::Surfaces(msg) }

pub const COMMANDS: &[Command] = &[
    Command::new("surfaces.browser", "Open browser surface", "Surfaces", |app, _| launcher(app)),
    Command::new("surfaces.document", "Open document surface", "Surfaces", |app, _| launcher(app)),
    Command::new("surfaces.vm", "Open VNC surface", "Surfaces", |app, _| launcher(app)),
];

fn launcher(app: &mut App) -> Task<Message> {
    app.surfaces.active = None;
    crate::shell::open_tab(app, TAB)
}

pub fn boot(app: &mut App) -> Task<Message> {
    let mut config = HubConfig::discover(&app.services.dirs.data.join("surfaces"));
    if let Some(settings) = app.read_config("surface settings").map(|config| config.surfaces) {
        #[cfg(feature = "remote-video")]
        { config.video.enabled = settings.video; }
        if settings.browser_capture == loa_settings::app::BrowserCapture::VirtualDisplay && config.virtual_display.is_ok() { config.capture = CaptureMode::VirtualDisplay; }
    }
    let hub = SurfaceHub::new(config);
    let cwd = app.cwd().clone();
    enter(&mut app.surfaces, cwd);
    app.surfaces.hub = Some(Arc::clone(&hub));
    #[cfg(feature = "remote-video")]
    let encoders = {
        app.surfaces.video.enabled = hub.video().enabled();
        let hub = Arc::clone(&hub);
        Task::perform(async move { hub.video().encoders().await }, |encoders| m(Msg::Encoders(encoders)))
    };
    #[cfg(not(feature = "remote-video"))]
    let encoders = Task::none();
    let endpoint = task(async move { McpEndpoint::start(hub).await.map(|endpoint| Shared(Arc::new(endpoint))).context("The surface MCP servers didn't start") }, |e| m(Msg::Endpoint(e)), notice);
    Task::batch([endpoint, refresh_declared(app), list(app), encoders])
}

fn list(app: &App) -> Task<Message> {
    let Some(hub) = app.surfaces.hub.clone() else { return Task::none() };
    Task::perform(async move { tokio::join!(hub.list(), hub.capture_pending()) }, |(listed, pending)| m(Msg::Listed(listed, pending)))
}

fn refresh_declared(app: &App) -> Task<Message> {
    let Some(hub) = app.surfaces.hub.clone() else { return Task::none() };
    let mcp = app.services.node.mcp.clone();
    Task::perform(async move { hub.refresh_declared(&mcp).await }, |failed| m(Msg::Declared(failed)))
}

fn start(app: &mut App, what: String, open: impl Future<Output = loa_util::error::Result<Opened>> + Send + 'static) -> Task<Message> {
    (app.surfaces.pending, app.surfaces.error) = (Some(what), None);
    Task::perform(open, |result| m(Msg::Opened(result.map_err(|e| e.to_string()))))
}

/// Shows a surface the hub opened (by the launcher or an agent) in its tab and records it in its owner session.
fn show(app: &mut App, opened: &Opened) -> Task<Message> {
    let uri = opened.info.uri.clone();
    if !app.sessions.open.values().any(|s| s.surfaces.iter().any(|(each, _)| *each == uri)) { record(app, opened) }
    let Some(hub) = app.surfaces.hub.clone() else { return Task::none() };
    let foreground = visible_to(opened.owner.as_deref(), active_id(&app.sessions));
    let s = &mut app.surfaces;
    s.pending = None;
    if foreground { s.active = Some(uri.clone()); }
    if s.tabs.iter().any(|t| t.state.uri() == &uri) { return Task::none() }
    let (state, task) = tab::State::open(Arc::clone(&opened.surface), &hub.config().fonts);
    s.tabs.push(OpenTab { server: opened.origin.server().to_owned(), label: truncate_trailing(&state.info.name, TAB_LABEL_CHARS), owner: opened.owner.clone(), state });
    task.map(move |msg| m(Msg::Tab(uri.clone(), msg)))
}

fn active_id(sessions: &sessions::State) -> Option<&str> { sessions.active.as_ref().map(|id| id.as_str()) }

fn detach(s: &mut State, uri: &SurfaceUri, active: Option<&str>) {
    let Some(index) = s.tabs.iter().position(|t| t.state.uri() == uri) else { return };
    s.tabs.remove(index);
    if s.active.as_ref() == Some(uri) {
        s.active = s.tabs.iter().filter(|t| visible_to(t.owner.as_deref(), active)).map(|t| t.state.uri().clone()).next();
    }
}

/// Records `<surface>` for `opened` in its owning session, under its running turn or root.
fn record(app: &mut App, opened: &Opened) {
    let Some(owner) = opened.owner.as_deref() else { return };
    let uri = &opened.info.uri;
    let Some(session) = app.sessions.get(owner) else { return };
    let Some(root) = session.dom.root().map(|root| root.id) else { return };
    let running = sessions::turns(&session.dom).last()
        .filter(|turn| matches!(turn.str_attr(attr::STATUS).and_then(TurnStatus::parse), Some(TurnStatus::Running | TurnStatus::Waiting)))
        .map(|turn| turn.id);
    match session.commit(dom::opened(running.unwrap_or(root), &opened.info, &opened.origin)) {
        Ok(patch) => {
            if let Some(session) = app.sessions.get_mut(owner) {
                session.surfaces.push((uri.clone(), patch.node));
            }
        }
        Err(error) => app.notify(format!("Can't record {uri} in the session: {error}")),
    }
}

/// Detaches `uri` and marks its `<surface>` elements closed in the sessions still open.
fn closed(app: &mut App, uri: &SurfaceUri) {
    detach(&mut app.surfaces, uri, active_id(&app.sessions));
    let mut failed = None;
    for session in app.sessions.open.values_mut() {
        let (mine, others) = std::mem::take(&mut session.surfaces).into_iter().partition(|(each, _)| each == uri);
        session.surfaces = others;
        for (_, node) in mine {
            if let Err(error) = session.commit(dom::closed(node)) { failed = Some(error) }
        }
    }
    if let Some(error) = failed { app.notify(format!("Can't record {uri} closed in the session: {error}")) }
}

fn save(app: &mut App, change: impl FnOnce(&mut loa_settings::app::SurfaceSettings)) { app.edit_config("surface settings", |config| change(&mut config.surfaces)); }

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
    let formats = || loa_surfaces::docs::FORMATS.iter().flat_map(|f| f.exts);
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| formats().any(|e| e.eq_ignore_ascii_case(ext)))
}

fn pick(s: &mut State, pick: Pick) -> Option<PathBuf> {
    match pick {
        Pick::Up => { if let Some(parent) = s.dir.parent().map(Path::to_owned) { enter(s, parent) } }
        Pick::Enter(dir) => enter(s, dir),
        Pick::Choose(file) => return Some(file),
        Pick::Path(path) => s.path = path,
        Pick::Submit => {
            let text = s.path.trim();
            let path = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")).and_then(|rest| loa_util::fs::home().map(|home| home.join(rest))).unwrap_or_else(|| PathBuf::from(text));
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
    let Some(hub) = app.surfaces.hub.clone() else { return Task::none() };
    let owner = app.sessions.active.as_ref().map(|id| id.to_string());
    let s = &mut app.surfaces;
    match msg {
        Msg::Tab(uri, msg) => {
            let Some(index) = s.tabs.iter().position(|t| t.state.uri() == &uri) else { return Task::none() };
            let (task, unsupported) = s.tabs[index].state.update(msg);
            if let Some(encoding) = unsupported {
                let supported: Vec<&str> = loa_surfaces::pixels::STILL_ENCODINGS.iter().map(|e| pixel::encoding_name(*e)).collect();
                app.notify(format!("{uri} streams {}, which the renderer can't show (it shows {})", pixel::encoding_name(encoding), supported.join(", ")));
            }
            return task.map(move |msg| m(Msg::Tab(uri.clone(), msg)));
        }
        Msg::Select(uri) | Msg::OpenAvailable(uri) if s.tabs.iter().any(|t| t.state.uri() == &uri) => s.active = Some(uri),
        Msg::Select(_) => {}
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
        Msg::Picker(p) => { if let Some(path) = pick(s, p) { return start(app, format!("Opening {}", path.display()), async move { hub.open_document(&path, owner).await }) } }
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
            use loa_settings::app::BrowserCapture;
            let stored = if capture == CaptureMode::Screencast { BrowserCapture::Screencast } else { BrowserCapture::VirtualDisplay };
            save(app, |settings| settings.browser_capture = stored);
            return list(app);
        }
        Msg::Opened(Ok(opened)) => return Task::batch([show(app, &opened), list(app)]),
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
            use loa_contracts::surface::Encoding;
            s.video.encoder = encoders.choose(&[Encoding::H264]).map(|info| loa_surfaces::proto::video::stream_info(&info));
            let works = encoders.encoders().iter().filter(|probe| probe.works() && probe.info.accel.is_hardware());
            s.video.hardware = works.map(|probe| probe.info.name.trim_start_matches("ffmpeg ").to_owned()).collect();
        }
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    if let Change::Activated(_) = change {
        let active = active_id(&app.sessions);
        let s = &mut app.surfaces;
        let keep = s.active.as_ref().is_some_and(|uri| s.tabs.iter().any(|t| t.state.uri() == uri && visible_to(t.owner.as_deref(), active)));
        if !keep {
            s.active = s.tabs.iter().find(|t| visible_to(t.owner.as_deref(), active)).map(|t| t.state.uri().clone());
        }
    }
    Task::none()
}

pub fn contribute(app: &App, config: &mut SessionConfig, target: &Target<'_>) {
    if !target.capabilities.host_tools && target.capabilities.mcp_servers && let Some(endpoint) = &app.surfaces.endpoint { config.mcp_servers.extend(endpoint.specs(Some(target.session.as_str()))); }
}

pub fn tool_specs(app: &App) -> Vec<ToolSpec> { app.surfaces.hub.as_ref().map(|hub| hub.tools()).unwrap_or_default() }
pub fn host_tools(app: &App, target: &Target<'_>) -> Vec<ToolSpec> { if target.capabilities.host_tools { tool_specs(app) } else { Vec::new() } }
pub fn subscription(app: &App) -> Subscription<Message> {
    let Some(shared) = &app.surfaces.hub else { return Subscription::none() };
    let (hub, mcp, key) = (Arc::clone(shared), app.services.node.mcp.clone(), PtrKey(shared));
    Subscription::batch([
        watch(key, move || hub.events(), |event| Some(m(event.map_or(Msg::Resync, Msg::Hub)))),
        watch("surfaces.mcp", move || mcp.events(), |event| match event {
            Ok(loa_mcp::Event::Status { status: loa_mcp::Status::Starting, .. } | loa_mcp::Event::ToolsChanged { .. }) => None,
            Ok(_) | Err(_) => Some(m(Msg::Mcp)),
        }),
    ])
}

/// The Surfaces tab is one fixed tab; open surfaces are its sub tabs.
pub fn tabs(_app: &App) -> Vec<PanelTab> { Vec::new() }

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    if id != TAB { return None }
    let (s, active) = (&app.surfaces, active_id(&app.sessions));
    let body = match s.active.as_ref().and_then(|uri| s.tabs.iter().find(|t| t.state.uri() == uri && visible_to(t.owner.as_deref(), active))) {
        Some(t) => {
            let uri = t.state.uri().clone();
            t.state.view().map(move |msg| m(Msg::Tab(uri.clone(), msg)))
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
            hint(format!("{kind} {}{sandbox}", browser_name(&browser.executable)))
        }
        None => warning("No Chrome or Chromium installed. Install one, or run `npx playwright install chromium`."),
    };
    // The virtual display is offered only where it runs.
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
        list_row(row![icon(glyph), body(name)].spacing(sp(Sp::S)).align_y(Center), m(Msg::Picker(pick))).into()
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
        let row = row![body(&info.name), chip(available.origin.server(), Tone::Faint), space::horizontal(), hint(size)];
        list_row(row.spacing(sp(Sp::S)).align_y(Center), m(Msg::OpenAvailable(info.uri.clone()))).into()
    }))
    .into()
}

/// How the launcher names the browser: Playwright's builds by their kind, others by their executable name.
fn browser_name(executable: &Path) -> String {
    let path = executable.to_string_lossy();
    if path.contains("ms-playwright/chromium_headless_shell") { return "Chromium headless shell (Playwright)".to_owned() }
    if path.contains("ms-playwright/chromium") { return "Chromium (Playwright)".to_owned() }
    executable.file_name().map_or_else(|| path.into_owned(), |n| n.to_string_lossy().into_owned())
}

/// The icon and launcher title of `provider`'s surfaces; providers without one (MCP servers) go by `mode`.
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
fn chip<'a, M: 'a>(s: impl text::IntoFragment<'a>, tone: Tone) -> Element<'a, M> {
    container(label(s, TextRole::Caption, tone).wrapping(text::Wrapping::None)).padding(pad_x(Sp::Xs)).style(style::container(Surface::Badge)).into()
}

fn choice(s: &str, selected: bool, on: Option<Message>) -> Button<'_, Message> {
    button(text(s).size(text_size(TextRole::Caption))).on_press_maybe(on).padding(pad_x(Sp::S)).style(style::button(ButtonKind::Row { selected }))
}

fn list_row<'a>(content: impl Into<Element<'a, Message>>, on: Message) -> Button<'a, Message> {
    button(content).on_press(on).width(Fill).padding(field_padding()).style(style::button(ButtonKind::Row { selected: false }))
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
        let mut test = App::test("fake");
        let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
        (config.fonts, config.browser) = (loa_surfaces::docs::Fonts::none(), None);
        let hub = SurfaceHub::new(config);
        test.app.surfaces.hub = Some(Arc::clone(&hub));

        let s1 = test.session("one");
        let s2 = test.session("two");
        assert_ne!(s1, s2);
        assert_eq!(active_id(&test.app.sessions), Some(s2.as_str()));

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let img = |name: &str| {
            let path = test.app.services.dirs.data.join(name);
            std::fs::write(&path, loa_surfaces::pixels::RgbaImage::filled(4, 4, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
            path
        };
        let owned_s1 = rt.block_on(hub.open_document(&img("s1.png"), Some(s1.to_string()))).unwrap();
        let unowned = rt.block_on(hub.open_document(&img("u.png"), None)).unwrap();

        // Background session open records into s1 (not active s2) and does not switch active tab.
        let _ = update(&mut test.app, Msg::Hub(HubEvent::Opened { info: owned_s1.info.clone(), origin: owned_s1.origin.clone(), owner: owned_s1.owner.clone() }));
        assert!(test.app.sessions.get(s1.as_str()).unwrap().surfaces.iter().any(|(u, _)| u == &owned_s1.info.uri));
        assert!(test.app.sessions.get(s2.as_str()).unwrap().surfaces.is_empty());
        assert_eq!(test.app.surfaces.active, None);

        // Unowned surface is never recorded into any session, and is visible in every session.
        let _ = update(&mut test.app, Msg::Hub(HubEvent::Opened { info: unowned.info.clone(), origin: unowned.origin.clone(), owner: None }));
        assert!(test.app.sessions.get(s2.as_str()).unwrap().surfaces.is_empty());

        let shown = |app: &App, session: Option<&str>| -> Vec<SurfaceUri> {
            app.surfaces.tabs.iter().filter(|t| visible_to(t.owner.as_deref(), session)).map(|t| t.state.uri().clone()).collect()
        };
        for (session, expected) in [
            (Some(s1.as_str()), vec![owned_s1.info.uri.clone(), unowned.info.uri.clone()]),
            (Some(s2.as_str()), vec![unowned.info.uri.clone()]),
            (None, vec![unowned.info.uri.clone()]),
        ] {
            assert_eq!(shown(&test.app, session), expected);
        }

        // Switching back to s1 makes s1's tab selectable; switching away hides it.
        test.app.surfaces.active = Some(owned_s1.info.uri.clone());
        test.app.sessions.active = Some(s2.clone().into());
        let _ = changed(&mut test.app, &Change::Activated(Some(s2.into())));
        assert_eq!(test.app.surfaces.active, Some(unowned.info.uri.clone()));
        test.app.surfaces.active = None;
        test.app.sessions.active = Some(s1.clone().into());
        let _ = changed(&mut test.app, &Change::Activated(Some(s1.into())));
        assert_eq!(test.app.surfaces.active, Some(owned_s1.info.uri));
    }
}
