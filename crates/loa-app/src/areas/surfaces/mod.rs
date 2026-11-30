//! The Surfaces panel tab: browser tabs, documents, VMs and surfaces MCP servers declare as tabs drawn by the
//! surface renderer, a launcher that opens them, the `<surface>` record in sessions and the `surface_*` tools.

mod launcher;
#[cfg(test)]
mod tests;
#[cfg(feature = "remote-video")]
mod video;

use std::collections::HashMap;
use std::sync::Arc;

use iced::{Element, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::SessionConfig;
use loa_contracts::surface::SurfaceUri;
use loa_contracts::tools::ToolSpec;
use loa_core::{NodeId, PatchSink, TurnStatus, attr};
use loa_surfaces::{CaptureMode, HubConfig, HubEvent, Listed, McpEndpoint, Opened, SurfaceHub, dom};

use crate::area::{Area, AreaCommand, Ctx, PanelTab, Target, perform};
use crate::kit::icons::Icon;
use crate::kit::text::truncate_trailing;
use crate::runtime::session::{SessionEvent, dom_turns};
use crate::surface::{decode, picker, tab};
use crate::view::panel::ToolInfo;
use crate::watch::{PtrKey, watch};

/// Id of the Surfaces panel tab.
pub const TAB: &str = "surfaces";
/// Characters of a surface name shown on its tab.
const TAB_LABEL_CHARS: usize = 18;

/// The running loopback MCP endpoint, shared by the sessions that use it.
#[derive(Clone)]
pub struct Endpoint(Arc<McpEndpoint>);

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.debug_tuple("Endpoint").field(&self.0.url("")).finish() }
}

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
    Endpoint(Result<Endpoint, String>),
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
    endpoint: Option<Endpoint>,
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
    /// The area over `hub`; starts the MCP endpoint and reads the surfaces the MCP servers declare.
    fn with_hub(hub: Arc<SurfaceHub>, ctx: &mut Ctx) -> (Self, Task<Message>) {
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
        let endpoint = perform(async move { McpEndpoint::start(hub).await.map(|endpoint| Endpoint(Arc::new(endpoint))) }, Message::Endpoint);
        let task = Task::batch([endpoint, state.refresh_declared(), state.list(), encoders]);
        (state, task)
    }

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
        Self::with_hub(SurfaceHub::new(config), ctx)
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        let hub = Arc::clone(&self.hub);
        match message {
            Message::Tab(uri, message) => {
                let Some(index) = self.index(&uri) else { return Task::none() };
                let (task, unsupported) = self.tabs[index].state.update(message);
                if let Some(encoding) = unsupported {
                    let supported: Vec<&str> = loa_surfaces::pixels::STILL_ENCODINGS.iter().map(|e| decode::encoding_name(*e)).collect();
                    ctx.notify(format!("{uri} streams {}, which the renderer can't show (it shows {})", decode::encoding_name(encoding), supported.join(", ")));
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
            Message::Endpoint(Ok(endpoint)) => self.endpoint = Some(endpoint),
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
            config.mcp_servers.extend(endpoint.0.specs());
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
