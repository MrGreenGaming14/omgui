//! The Surfaces panel tab: browser tabs, documents, VMs and surfaces MCP servers declare as tabs drawn by the
//! surface renderer, a launcher that opens them, the `<surface>` record in sessions and the `surface_*` tools.

#[cfg(feature = "remote-video")]
mod video;

use std::collections::HashMap;
use std::sync::Arc;

use iced::widget::{button, column, container, row, rule, scrollable, space};
use iced::{Center, Element, Fill, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::SessionConfig;
use loa_contracts::surface::{SurfaceMode, SurfaceUri};
use loa_contracts::tools::ToolSpec;
use loa_core::{NodeId, PatchSink, TurnStatus, attr};
use loa_surfaces::{CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, SurfaceHub, dom};

use crate::area::{Area, AreaCommand, Ctx, PanelTab, Target, perform};
use crate::areas::tools::Shared;
use crate::kit::icons::{Icon, tinted};
use crate::kit::style::{self, ButtonKind, Surface, Tone};
use crate::kit::text::truncate_trailing;
use crate::kit::theme::{SpaceRole as Sp, TextRole, sp};
use crate::kit::widgets::{Tab, label, tab_strip};
use crate::runtime::session::{SessionEvent, dom_turns};
use crate::surface::theme::{self, BROWSER, MCP, VM};
use crate::surface::{picker, pixel, tab};
use crate::view::panel::ToolInfo;
use crate::watch::{PtrKey, watch};

/// Id of the Surfaces panel tab.
pub const TAB: &str = "surfaces";
/// Characters of a surface name shown on its tab.
const TAB_LABEL_CHARS: usize = 18;

#[derive(Clone, Debug)]
pub enum Message {
    /// A message of one open surface's tab.
    Tab(SurfaceUri, tab::Message),
    Select(SurfaceUri),
    /// Show the launcher.
    Launcher,
    Close(SurfaceUri),
    Url(String),
    OpenUrl,
    Picker(picker::Message),
    Address(String),
    Password(String),
    Connect,
    OpenAvailable(SurfaceUri),
    /// Turn live video encoding for peers on or off.
    #[cfg(feature = "remote-video")]
    Video(bool),
    /// Pick how browser frames are captured.
    Capture(CaptureMode),
    Opened(Result<Opened, String>),
    Closed(Result<(), String>),
    Hub(HubEvent),
    /// The hub's events were missed: take its state again.
    Resync,
    /// Available surfaces and whether the browser keeps its current capture until the tabs close.
    Listed(Vec<Listed>, bool),
    /// The MCP servers changed: read the surfaces they declare again.
    Mcp,
    /// Reading declared surfaces finished; the servers whose listing failed.
    Declared(Vec<(String, String)>),
    Endpoint(Result<Shared<McpEndpoint>, String>),
    #[cfg(feature = "remote-video")]
    Encoders(Arc<loa_surfaces::proto::video::LiveVideo>),
}

/// An open surface's tab: its server and its name cut to fit.
struct OpenTab {
    server: String,
    label: String,
    state: tab::State,
}

pub struct State {
    hub: Arc<SurfaceHub>,
    endpoint: Option<Arc<McpEndpoint>>,
    mcp: loa_mcp::Manager,
    tabs: Vec<OpenTab>,
    /// `None` shows the launcher.
    active: Option<SurfaceUri>,
    /// Surfaces the launcher lists for opening.
    available: Vec<Listed>,
    url: String,
    address: String,
    password: String,
    picker: picker::FilePicker,
    /// What is being opened right now, or why opening failed.
    pending: Option<String>,
    error: Option<String>,
    #[cfg(feature = "remote-video")]
    video: video::Status,
    capture_pending: bool,
    /// The `<surface>` elements recorded for each surface: session and node.
    recorded: HashMap<SurfaceUri, Vec<(SessionId, NodeId)>>,
    /// Surfaces opened while no session was shown; recorded in the next one shown.
    unrecorded: Vec<SurfaceUri>,
}

impl State {
    /// The tab of an open surface.
    fn surface(&self, uri: &SurfaceUri) -> Option<&tab::State> { self.tabs.iter().find(|t| t.state.uri() == uri).map(|t| &t.state) }

    fn index(&self, uri: &SurfaceUri) -> Option<usize> { self.tabs.iter().position(|t| t.state.uri() == uri) }

    /// The hub's surface list and whether the browser's capture is pending.
    fn list(&self) -> Task<Message> {
        let hub = Arc::clone(&self.hub);
        Task::perform(async move { tokio::join!(hub.list(), hub.capture_pending()) }, |(listed, pending)| Message::Listed(listed, pending))
    }

    fn refresh_declared(&self) -> Task<Message> {
        let (hub, mcp) = (Arc::clone(&self.hub), self.mcp.clone());
        Task::perform(async move { hub.refresh_declared(&mcp).await }, Message::Declared)
    }

    /// Shows `what` as pending while `open` runs.
    fn start(&mut self, what: String, open: impl Future<Output = loa_util::error::Result<Opened>> + Send + 'static) -> Task<Message> {
        (self.pending, self.error) = (Some(what), None);
        perform(open, Message::Opened)
    }

    /// Shows a surface the hub opened (by the launcher or an agent) in its tab and records it in the active session.
    fn show(&mut self, opened: &Opened, ctx: &mut Ctx) -> Task<Message> {
        let uri = opened.info.uri.clone();
        if !self.recorded.contains_key(&uri) {
            self.record(opened, ctx);
        }
        (self.pending, self.active) = (None, Some(uri.clone()));
        if self.index(&uri).is_some() {
            return Task::none();
        }
        let (state, task) = tab::State::open(Arc::clone(&opened.surface), &self.hub.config().fonts);
        self.tabs.push(OpenTab { server: opened.origin.server().to_owned(), label: truncate_trailing(&state.info.name, TAB_LABEL_CHARS), state });
        task.map(move |m| Message::Tab(uri.clone(), m))
    }

    /// Drops the tab of `uri`; its neighbour becomes active.
    fn detach(&mut self, uri: &SurfaceUri) {
        let Some(index) = self.index(uri) else { return };
        self.tabs.remove(index);
        if self.active.as_ref() == Some(uri) {
            self.active = self.tabs.get(index.saturating_sub(1)).map(|t| t.state.uri().clone());
        }
    }

    /// Records `<surface>` for `opened` in the active session, under its running turn, or keeps it for the next
    /// session shown.
    fn record(&mut self, opened: &Opened, ctx: &mut Ctx) {
        let Some(session) = ctx.runtime.sessions().active() else {
            if !self.unrecorded.contains(&opened.info.uri) {
                self.unrecorded.push(opened.info.uri.clone());
            }
            return;
        };
        let Some(root) = session.dom().root().map(|root| root.id) else { return };
        let running = dom_turns(session.dom())
            .last()
            .filter(|turn| matches!(turn.str_attr(attr::STATUS).and_then(TurnStatus::parse), Some(TurnStatus::Running | TurnStatus::Waiting)))
            .map(|turn| turn.id);
        match session.writer().commit(dom::opened(running.unwrap_or(root), &opened.info, &opened.origin)) {
            Ok(patch) => self.recorded.entry(opened.info.uri.clone()).or_default().push((session.id().clone(), patch.node)),
            Err(error) => ctx.notify(format!("Can't record {} in the session: {error}", opened.info.uri)),
        }
    }

    /// Detaches `uri` and marks its `<surface>` elements closed in the sessions still open.
    fn closed(&mut self, uri: &SurfaceUri, ctx: &mut Ctx) {
        self.detach(uri);
        self.unrecorded.retain(|open| open != uri);
        for (session, node) in self.recorded.remove(uri).unwrap_or_default() {
            let Some(session) = ctx.runtime.sessions().get(session.as_str()) else { continue };
            if let Err(error) = session.writer().commit(dom::closed(node)) {
                ctx.notify(format!("Can't record {uri} closed in the session: {error}"));
            }
        }
    }

    fn launcher(&mut self, ctx: &mut Ctx) -> Task<Message> {
        ctx.open_tab(TAB);
        self.active = None;
        Task::none()
    }

    /// The `[surfaces]` table of the central config.
    fn save(ctx: &mut Ctx, change: impl FnOnce(&mut loa_settings::app::SurfaceSettings)) {
        ctx.edit_config("surface settings", |config| change(&mut config.surfaces));
    }
}

impl Area for State {
    const ID: &'static str = "surfaces";
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("surfaces.browser", "Open browser surface", "Surfaces", |state, _, ctx| state.launcher(ctx)),
        AreaCommand::<Self>::new("surfaces.document", "Open document surface", "Surfaces", |state, _, ctx| state.launcher(ctx)),
        AreaCommand::<Self>::new("surfaces.vm", "Open VNC surface", "Surfaces", |state, _, ctx| state.launcher(ctx)),
    ];

    type Message = Message;

    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let mut config = HubConfig::discover(&ctx.services.storage.dirs.data.join("surfaces"));
        if let Some(settings) = ctx.read_config("surface settings").map(|config| config.surfaces) {
            #[cfg(feature = "remote-video")]
            {
                config.video.enabled = settings.video;
            }
            if settings.browser_capture == loa_settings::app::BrowserCapture::VirtualDisplay && config.virtual_display.is_ok() {
                config.capture = CaptureMode::VirtualDisplay;
            }
        }
        let hub = SurfaceHub::new(config);
        for spec in hub.tools() {
            ctx.set_app_tool(ToolInfo::from(&spec));
        }
        let picker = picker::FilePicker::new(ctx.runtime.cwd());
        #[cfg(feature = "remote-video")]
        let (video, encoders) = video::start(&hub);
        #[cfg(not(feature = "remote-video"))]
        let encoders = Task::none();
        let state = Self {
            endpoint: None,
            mcp: ctx.services.node.mcp.clone(),
            tabs: Vec::new(),
            active: None,
            available: Vec::new(),
            url: String::new(),
            address: String::new(),
            password: String::new(),
            picker,
            pending: None,
            error: None,
            #[cfg(feature = "remote-video")]
            video,
            capture_pending: false,
            recorded: HashMap::new(),
            unrecorded: Vec::new(),
            hub: Arc::clone(&hub),
        };
        let endpoint = perform(async move { McpEndpoint::start(hub).await.map(|endpoint| Shared(Arc::new(endpoint))) }, Message::Endpoint);
        let task = Task::batch([endpoint, state.refresh_declared(), state.list(), encoders]);
        (state, task)
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        let hub = Arc::clone(&self.hub);
        match message {
            Message::Tab(uri, message) => {
                let Some(index) = self.index(&uri) else { return Task::none() };
                let (task, unsupported) = self.tabs[index].state.update(message);
                if let Some(encoding) = unsupported {
                    let supported: Vec<&str> = loa_surfaces::pixels::STILL_ENCODINGS.iter().map(|e| pixel::encoding_name(*e)).collect();
                    ctx.notify(format!("{uri} streams {}, which the renderer can't show (it shows {})", pixel::encoding_name(encoding), supported.join(", ")));
                }
                return task.map(move |m| Message::Tab(uri.clone(), m));
            }
            Message::Select(uri) | Message::OpenAvailable(uri) if self.index(&uri).is_some() => self.active = Some(uri),
            Message::Select(_) => {}
            Message::Launcher => self.active = None,
            Message::Close(uri) => {
                self.detach(&uri);
                return perform(async move { hub.close(&uri).await }, Message::Closed);
            }
            Message::Url(url) => self.url = url,
            Message::OpenUrl => {
                let url = self.url.trim().to_owned();
                if !url.is_empty() && hub.config().browser.is_some() {
                    return self.start(format!("Opening {url}"), async move { hub.open_browser(&url).await });
                }
            }
            Message::Picker(message) => {
                if let Some(path) = self.picker.update(message) {
                    return self.start(format!("Opening {}", path.display()), async move { hub.open_document(&path).await });
                }
            }
            Message::Address(address) => self.address = address,
            Message::Password(password) => self.password = password,
            Message::Connect => {
                let address = self.address.trim().to_owned();
                if !address.is_empty() {
                    let password = Some(std::mem::take(&mut self.password)).filter(|p| !p.is_empty());
                    return self.start(format!("Connecting to {address}"), async move { hub.open_vm(&address, password).await });
                }
            }
            Message::OpenAvailable(uri) => return self.start(format!("Opening {uri}"), async move { hub.open(&uri).await }),
            #[cfg(feature = "remote-video")]
            Message::Video(enabled) => return video::set(self, enabled, ctx),
            Message::Capture(capture) => {
                if capture == hub.capture() {
                    return Task::none();
                }
                if let Err(error) = hub.set_capture(capture) {
                    ctx.notify(error.to_string());
                    return Task::none();
                }
                Self::save(ctx, |settings| {
                    settings.browser_capture = match capture {
                        CaptureMode::Screencast => loa_settings::app::BrowserCapture::Screencast,
                        CaptureMode::VirtualDisplay => loa_settings::app::BrowserCapture::VirtualDisplay,
                    };
                });
                return self.list();
            }
            Message::Opened(Ok(opened)) => return Task::batch([self.show(&opened, ctx), self.list()]),
            Message::Opened(Err(error)) => (self.pending, self.error, self.active) = (None, Some(error), None),
            Message::Closed(result) => {
                let _ = ctx.report("Closing the surface failed", result);
                return self.list();
            }
            Message::Hub(HubEvent::Opened { info, .. }) => {
                let Some(opened) = hub.opened(&info.uri) else { return Task::none() };
                if self.index(&info.uri).is_none() {
                    // Opened by an agent: show it.
                    ctx.open_tab(TAB);
                }
                return Task::batch([self.show(&opened, ctx), self.list()]);
            }
            Message::Hub(HubEvent::Closed { uri }) => {
                self.closed(&uri, ctx);
                return self.list();
            }
            Message::Hub(HubEvent::Declared) => return self.list(),
            Message::Resync => {
                let open = hub.open_surfaces();
                let gone: Vec<SurfaceUri> = self.tabs.iter().map(|t| t.state.uri().clone()).filter(|uri| !open.iter().any(|o| &o.info.uri == uri)).collect();
                gone.iter().for_each(|uri| self.closed(uri, ctx));
                let shown = Task::batch(open.iter().map(|opened| self.show(opened, ctx)));
                return Task::batch([shown, self.list()]);
            }
            Message::Listed(listed, pending) => {
                self.available = listed.into_iter().filter(|listed| !listed.open).collect();
                self.capture_pending = pending;
            }
            Message::Mcp => return self.refresh_declared(),
            Message::Declared(failed) => {
                if !failed.is_empty() {
                    let failed: Vec<String> = failed.iter().map(|(server, error)| format!("{server}: {error}")).collect();
                    ctx.notify(format!("Can't list the surfaces of MCP servers ({})", failed.join("; ")));
                }
            }
            Message::Endpoint(Ok(Shared(endpoint))) => self.endpoint = Some(endpoint),
            Message::Endpoint(Err(error)) => ctx.notify(format!("The surface MCP servers didn't start: {error}")),
            #[cfg(feature = "remote-video")]
            Message::Encoders(encoders) => self.video = video::status(self.video.enabled, &encoders),
        }
        Task::none()
    }

    fn panel_tabs(&self) -> Vec<PanelTab> { vec![PanelTab::new(TAB, "Surfaces", false).icon(Icon::Globe)] }

    fn view_tab<'a>(&'a self, id: &str, _: &'a Ctx) -> Option<Element<'a, Message>> { (id == TAB).then(|| self.view()) }

    fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, _: &Ctx) {
        if !target.capabilities.host_tools && target.capabilities.mcp_servers
            && let Some(endpoint) = &self.endpoint
        {
            config.mcp_servers.extend(endpoint.specs());
        }
    }

    fn host_tools(&self, _: &SessionConfig, target: &Target<'_>, _: &Ctx) -> Vec<ToolSpec> {
        if target.capabilities.host_tools { self.hub.tools() } else { Vec::new() }
    }

    fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        match event {
            SessionEvent::Activated(Some(_)) => {
                for uri in std::mem::take(&mut self.unrecorded) {
                    if let Some(opened) = self.hub.opened(&uri) {
                        self.record(&opened, ctx);
                    }
                }
            }
            SessionEvent::Closed(id) => self.recorded.values_mut().for_each(|nodes| nodes.retain(|(session, _)| session != id)),
            _ => {}
        }
        Task::none()
    }

    /// The hub's events, a resync after falling behind; and the MCP servers' changes, which re-read declared surfaces.
    fn subscription(&self) -> Subscription<Message> {
        let (hub, mcp) = (Arc::clone(&self.hub), self.mcp.clone());
        Subscription::batch([
            watch(PtrKey(&self.hub), move || hub.events(), |event| Some(event.map_or(Message::Resync, Message::Hub))),
            watch("surfaces.mcp", move || mcp.events(), |event| match event {
                Ok(loa_mcp::Event::Status { status: loa_mcp::Status::Starting, .. } | loa_mcp::Event::ToolsChanged { .. }) => None,
                Ok(_) | Err(_) => Some(Message::Mcp),
            }),
        ])
    }
}

impl State {
    fn view(&self) -> Element<'_, Message> {
        let body = match self.active.as_ref().and_then(|uri| self.surface(uri)) {
            Some(state) => {
                let uri = state.uri().clone();
                state.view().map(move |m| Message::Tab(uri.clone(), m))
            }
            None => self.launcher_view(),
        };
        column![self.strip(), rule::horizontal(1).style(style::rule), body].into()
    }

    /// One tab per open surface, then the launcher button.
    fn strip(&self) -> Element<'_, Message> {
        let tabs = self.tabs.iter().map(|t| {
            let uri = t.state.uri();
            let close = button(tinted(Icon::X, TextRole::Caption, Tone::Muted)).on_press(Message::Close(uri.clone()));
            Tab {
                label: &t.label,
                icon: Some(theme::kind(&t.server, t.state.info.mode).0),
                active: self.active.as_ref() == Some(uri),
                on: Message::Select(uri.clone()),
                id: None,
                trailing: Some(close.padding(sp(Sp::Xs)).style(style::button(ButtonKind::Ghost)).into()),
            }
        });
        let thin = scrollable::Scrollbar::new().width(sp(Sp::Xs) / 2.0).scroller_width(sp(Sp::Xs) / 2.0);
        let tabs = scrollable(tab_strip(tabs)).direction(scrollable::Direction::Horizontal(thin)).style(style::scrollbar(true)).width(Fill);
        let launcher = button(tinted(Icon::Plus, TextRole::Body, Tone::Muted)).on_press(Message::Launcher).padding(sp(Sp::Xs));
        let launcher = launcher.style(style::button(ButtonKind::Tab { active: self.active.is_none() }));
        container(row![tabs, launcher].spacing(sp(Sp::Xs)).align_y(Center)).padding([sp(Sp::Xs), sp(Sp::S)]).into()
    }

    fn launcher_view(&self) -> Element<'_, Message> {
        let status: Option<Element<'_, Message>> = match (&self.error, &self.pending) {
            (Some(error), _) => {
                let error = row![tinted(Icon::TriangleAlert, TextRole::Body, Tone::Danger), label(error, TextRole::Label, Tone::Danger)].spacing(sp(Sp::S));
                Some(container(error).padding(theme::field_padding()).width(Fill).style(style::container(Surface::ErrorBox)).into())
            }
            (None, pending) => pending.as_ref().map(|pending| theme::hint(format!("{pending}…")).into()),
        };
        let content = column![].push(status).push(self.browser_section());
        #[cfg(feature = "remote-video")]
        let content = content.push(video::section_view(&self.video));
        let documents = column![
            self.picker.view().map(Message::Picker),
            theme::hint("PDF, XLSX, DOCX, PPTX, PNG, JPEG, GIF, WebP and BMP. Pages render here, so scrolling and zoom stay local."),
        ];
        let content = content.push(section(theme::kind("", SurfaceMode::Document), documents.spacing(sp(Sp::Xs)))).push(self.vm_section());
        let declared: Vec<&Listed> = self.available.iter().filter(|a| a.origin.server() != VM).collect();
        let declared = if declared.is_empty() {
            theme::hint("No MCP server declares a surface. Surface servers added in Tools show up here.").into()
        } else {
            available_rows(declared)
        };
        let content = content.push(section(theme::kind(MCP, SurfaceMode::Pixel), declared));
        scrollable(content.spacing(sp(Sp::L)).padding([sp(Sp::M), sp(Sp::L)])).height(Fill).into()
    }

    fn browser_section(&self) -> Element<'_, Message> {
        let browser = self.hub.config().browser.as_ref();
        let url = theme::field("Search or enter a URL", &self.url, Message::Url);
        let url = if browser.is_some() { url.on_submit(Message::OpenUrl) } else { url };
        let open = theme::action("Open", (browser.is_some() && !self.url.trim().is_empty()).then_some(Message::OpenUrl));
        let capture = self.hub.capture();
        let note = match browser {
            Some(browser) => {
                let sandbox = if browser.sandbox { "" } else { ", without Chrome's sandbox (this kernel restricts user namespaces)" };
                let kind = if capture == CaptureMode::VirtualDisplay { "Headed" } else { "Headless" };
                theme::hint(format!("{kind} {}{sandbox}", browser_name(&browser.executable)))
            }
            None => theme::warning("No Chrome or Chromium installed. Install one, or run `npx playwright install chromium`."),
        };
        // The two captures; the virtual display only where it runs.
        let missing = self.hub.config().virtual_display.as_ref().err();
        let choice = |label, mode, enabled: bool| theme::choice(label, capture == mode, enabled.then_some(Message::Capture(mode)));
        let choices = row![
            theme::hint("Capture"),
            choice("Headless screencast", CaptureMode::Screencast, true),
            choice("Headed on a virtual display", CaptureMode::VirtualDisplay, missing.is_none()),
        ];
        let capture_note = match (missing, capture, self.capture_pending) {
            (Some(why), _, _) => Some(theme::warning(format!("Virtual display unavailable: {why}"))),
            (None, _, true) => Some(theme::hint("The open browser tabs keep the current capture; new tabs use this one once they close.")),
            (None, CaptureMode::VirtualDisplay, false) => Some(theme::hint("Each tab runs headed Chrome on its own Xvfb display, captured raw.")),
            (None, CaptureMode::Screencast, false) => None,
        };
        let form = column![row![url, open].spacing(sp(Sp::Xs)).align_y(Center), note, choices.spacing(sp(Sp::Xs)).align_y(Center)].push(capture_note);
        section(theme::kind(BROWSER, SurfaceMode::Pixel), form.spacing(sp(Sp::Xs)))
    }

    fn vm_section(&self) -> Element<'_, Message> {
        let address = theme::field("host:port, e.g. localhost:5900", &self.address, Message::Address).on_submit(Message::Connect);
        let password = theme::field("Password (if the server asks)", &self.password, Message::Password).on_submit(Message::Connect).secure(true);
        let connect = theme::action("Connect", (!self.address.trim().is_empty()).then_some(Message::Connect));
        let vms: Vec<&Listed> = self.available.iter().filter(|a| a.origin.server() == VM).collect();
        let form = column![address, row![password, connect].spacing(sp(Sp::Xs)).align_y(Center)];
        let form = form.push((!vms.is_empty()).then(|| available_rows(vms))).spacing(sp(Sp::Xs));
        section(theme::kind(VM, SurfaceMode::Pixel), form)
    }
}

fn available_rows(available: Vec<&Listed>) -> Element<'_, Message> {
    column(available.into_iter().map(|available| {
        let info = &available.info;
        let size = if info.width > 0 { format!("{}×{}", info.width, info.height) } else { info.mode.as_str().to_owned() };
        let row = row![theme::body(&info.name), theme::chip(available.origin.server(), Tone::Faint), space::horizontal(), theme::hint(size)];
        theme::list_row(row.spacing(sp(Sp::S)).align_y(Center), Message::OpenAvailable(info.uri.clone())).into()
    }))
    .into()
}

/// A launcher section: the kind's icon and title over `body`.
pub(super) fn section<'a>((icon, title): (Icon, &'static str), body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![row![theme::icon(icon), theme::body(title)].spacing(sp(Sp::S)).align_y(Center), body.into()].spacing(sp(Sp::S)).into()
}

/// How the launcher names the browser: Playwright's builds by their kind, others by their executable name.
fn browser_name(executable: &std::path::Path) -> String {
    let path = executable.to_string_lossy();
    if path.contains("ms-playwright/chromium_headless_shell") {
        return "Chromium headless shell (Playwright)".to_owned();
    }
    if path.contains("ms-playwright/chromium") {
        return "Chromium (Playwright)".to_owned();
    }
    executable.file_name().map_or_else(|| path.into_owned(), |n| n.to_string_lossy().into_owned())
}
