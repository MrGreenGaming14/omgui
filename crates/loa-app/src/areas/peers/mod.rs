//! This node on the peer network: its key and endpoint, discovery, the Peers panel tab, peers' sessions in
//! Recents, a peer's session opened in the center (watch, prompt, answer, fork) and a peer's shared folder browsed.

mod folder;
mod remote;

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use iced::{Element, Subscription, Task};
use loa_contracts::harness::{Answer, Prompt};
use loa_contracts::session::SessionSummary;
use loa_p2p::{Endpoint, FolderEntry, Node, NodeConfig, NodeEvent, RelayConfig, RemoteView};
use loa_settings::app::{NetworkSettings, Relay};
use loa_trust::{GrantId, Resource};
use loa_util::error::{Errc, Error, Result};

use crate::area::{Area, AreaCommand, Ctx, PanelTab, Request, perform};
use crate::settings::peers::{Confirm, Edit, Panel};
use crate::shell::NodeStatus;
use crate::watch::watch;

pub use folder::FolderMessage;
pub use remote::RemoteMessage;

/// Id of the Peers panel tab.
const TAB: &str = "peers";
/// Recents ids of peers' sessions: `peer:<node key>:<session id>`.
const RECENT_PREFIX: &str = "peer:";

#[derive(Clone, Debug)]
pub enum Message {
    /// Show the Peers tab (the sidebar's node row).
    Open,
    /// Re-read the node without switching the panel tab, for Settings › Peers & sharing.
    Refresh,
    Started(std::result::Result<(), String>),
    Node(NodeEvent),
    Done(std::result::Result<Outcome, String>),
    /// SSH hosts and surfaces grants can name.
    Resources(Vec<(Resource, String)>),
    /// The old endpoint stopped; open the node again with the saved settings.
    Stopped,
    OpenRecent(String),
    Remote(RemoteMessage),
    Folder(FolderMessage),
    Edit(Edit),
    AddPeer,
    AddNearby(String),
    Copy(String),
    Confirm,
    SaveRename,
    SubmitGrant,
    RenewGrant(String),
    /// Probe every peer and refresh what they share.
    Check,
    ScanTailnet,
    OpenRemote { peer: String, session: String },
    ForkRemote { peer: String, session: String },
    Browse { peer: String, folder: String },
}

/// What a node call led to, for the area to finish.
#[derive(Clone, Debug)]
pub enum Outcome {
    Done,
    Notice(String),
    Opened(Arc<RemoteView>),
    /// A fork of a peer's session, now a local session with this id.
    Forked(String),
    Folder { peer: String, folder: String, entries: Vec<FolderEntry>, can_write: bool },
}

pub struct State {
    panel: Panel,
    /// `None` when its stores couldn't be opened; the reason was shown.
    node: Option<Node>,
    /// Bumped each time the node is opened again, so its event feed restarts.
    generation: u64,
    remote: Option<remote::Remote>,
    folder: Option<folder::Browser>,
    /// Recents ids of the peers' sessions listed in the sidebar.
    listed: Vec<String>,
}

/// Whether a Recents id names a peer's session.
pub fn is_remote(id: &str) -> bool { id.starts_with(RECENT_PREFIX) }

/// The node's settings from `[network]`: the port for UDP and TCP, the relay, and which discovery runs.
pub(crate) fn node_config(ctx: &Ctx, network: &NetworkSettings) -> NodeConfig {
    let services = &ctx.services;
    let mut config = NodeConfig::new(loa_p2p::data_dir(&services.storage.dirs.data), services.node.label.clone(), env!("CARGO_PKG_VERSION"));
    config.bind = SocketAddr::from((Ipv4Addr::UNSPECIFIED, network.port));
    // loa-p2p reaches peers through relays the user runs; it has no public ones.
    config.relay = match &network.relay {
        Relay::Url(url) => RelayConfig::SelfHosted(url.clone()),
        // TODO(relay): `Relay::Default` maps to Off (no public relays); kept as is pending a product decision (#292).
        Relay::Default | Relay::Off => RelayConfig::Off,
    };
    config.mdns = network.discovery.mdns;
    if !network.discovery.tailscale {
        config.tailscale = None;
    }
    config
}

fn saved_config(ctx: &mut Ctx) -> NodeConfig {
    let network = ctx.read_config("network settings, using the defaults").unwrap_or_default().network;
    node_config(ctx, &network)
}

impl State {
    /// Opens the node over the app's library and grant store with `config`; the task starts its endpoint.
    pub(crate) fn with_config(ctx: &mut Ctx, config: NodeConfig) -> (Self, Task<Message>) {
        let mut state = Self { panel: Panel::default(), node: None, generation: 0, remote: None, folder: None, listed: Vec::new() };
        let task = state.open(ctx, config);
        (state, task)
    }

    fn open(&mut self, ctx: &mut Ctx, config: NodeConfig) -> Task<Message> {
        self.generation += 1;
        let services = &ctx.services;
        match Node::open(config, &services.node.identity, services.node.key_source.clone(), Arc::clone(ctx.runtime.library()), Arc::clone(&services.node.grants)) {
            Ok(node) => {
                services.node.peer_access.set(node.authorizer());
                ctx.node.set(Some(node.clone()));
                let start = node.clone();
                self.node = Some(node);
                self.refresh(ctx);
                Task::batch([perform(async move { start.start().await }, Message::Started), self.resources(ctx)])
            }
            Err(error) => {
                self.node = None;
                ctx.node.set(None);
                ctx.notify(format!("The peer node can't open its stores: {error}"));
                self.refresh(ctx);
                Task::none()
            }
        }
    }

    /// Brings the panel, the sidebar's nodes and peers' sessions in line with the node.
    fn refresh(&mut self, ctx: &mut Ctx) {
        let local = &ctx.services.node;
        let own = |online| NodeStatus { key: local.key.clone(), name: local.label.clone(), online, local: true };
        let Some(node) = &self.node else {
            ctx.shell.sidebar_mut().set_nodes(vec![own(false)]);
            return;
        };
        self.panel.refresh(node, loa_core::now_ms());
        let data = &self.panel.data;
        let mut nodes = vec![own(data.status.as_ref().is_some_and(|s| matches!(s.endpoint, Endpoint::Listening { .. })))];
        nodes.extend(data.peers.iter().map(|peer| NodeStatus { key: peer.key.to_string(), name: data.peer_name(peer.key), online: peer.online, local: false }));
        let sidebar = ctx.shell.sidebar_mut();
        sidebar.set_nodes(nodes);
        let ids: Vec<String> = data.remote.iter().map(|s| format!("{RECENT_PREFIX}{}:{}", s.peer, s.id)).collect();
        for stale in self.listed.iter().filter(|id| !ids.contains(id)) {
            sidebar.remove_session(stale);
        }
        for (session, id) in data.remote.iter().zip(&ids) {
            let title = if session.title.is_empty() { format!("Session {}", session.id) } else { session.title.clone() };
            let summary = SessionSummary { id: id.clone(), title, project: None, node: session.peer.to_string(), pinned: false, waiting: false, updated: session.created_ms };
            sidebar.upsert_session(summary);
        }
        self.listed = ids;
    }

    /// Looks up the SSH hosts (`[remote_hosts]`) and running MCP servers' surfaces that grants can name.
    fn resources(&self, ctx: &mut Ctx) -> Task<Message> {
        if self.node.is_none() {
            return Task::none();
        }
        let hosts: Vec<String> = ctx.read_config("SSH hosts").unwrap_or_default().remote_hosts.into_keys().collect();
        let mcp = ctx.services.node.mcp.clone();
        Task::perform(
            async move {
                let mut resources: Vec<(Resource, String)> = hosts.into_iter().map(|host| (Resource::Ssh { host: host.clone() }, format!("SSH {host}"))).collect();
                for spec in mcp.specs() {
                    // Servers that aren't running or declare no surfaces offer none.
                    for (uri, _) in mcp.surfaces(&spec.name).await.unwrap_or_default() {
                        resources.push((Resource::Surface { uri: uri.to_string() }, format!("Surface {uri}")));
                    }
                }
                resources
            },
            Message::Resources,
        )
    }

    /// Runs `work` on the node and finishes with its outcome.
    fn call<F: Future<Output = Result<Outcome>> + Send + 'static>(&self, ctx: &mut Ctx, work: impl FnOnce(Node) -> F) -> Task<Message> {
        let Some(node) = self.node.clone() else {
            ctx.notify("The peer node isn't running; see the notice from startup");
            return Task::none();
        };
        perform(work(node), Message::Done)
    }

    fn done(&mut self, outcome: Outcome, ctx: &mut Ctx) {
        match outcome {
            Outcome::Done => {}
            Outcome::Notice(notice) => ctx.notify(notice),
            Outcome::Opened(view) => {
                let name = self.panel.data.peer_name(view.peer());
                self.remote = Some(remote::Remote::new(view, name, ctx.services.node.key.clone(), &ctx.shell.theme()));
                self.folder = None;
                ctx.show_screen(State::ID);
            }
            Outcome::Forked(id) => {
                ctx.request(Request::OpenSession(id));
                ctx.notify("Forked into a session on this node; it runs on this node's harness and keys");
            }
            Outcome::Folder { peer, folder, entries, can_write } => {
                if let Some(node) = &self.node {
                    let name = Node::parse_key(&peer).map_or_else(|_| peer.clone(), |key| self.panel.data.peer_name(key));
                    self.folder = Some(folder::Browser::new(node.clone(), peer, name, folder, entries, can_write));
                    self.remote = None;
                    ctx.show_screen(State::ID);
                }
            }
        }
        self.refresh(ctx);
    }

    /// A peer asks this node to run a prompt or answer a decision.
    fn node_event(&mut self, event: NodeEvent, ctx: &mut Ctx) {
        match event {
            NodeEvent::Changed => self.refresh(ctx),
            NodeEvent::PromptRequested { peer, session, text } => {
                ctx.request(Request::OpenSession(session));
                ctx.request(Request::Prompt(Prompt { text, attachments: Vec::new(), by: peer.to_string() }));
                ctx.notify(format!("{} sent a prompt to this session", self.panel.data.peer_name(peer)));
            }
            NodeEvent::AnswerRequested { peer, session, decision, values, reason } => {
                let answer = Answer { values, reason, by: peer.to_string() };
                let message = crate::areas::decisions::Message::Answer { session, decision, answer };
                ctx.request(Request::Forward(Box::new(crate::app::Message::area(message))));
            }
        }
    }

    /// Opens the node again with the saved `[network]` settings.
    fn restart(&mut self, ctx: &mut Ctx) -> Task<Message> {
        (self.remote, self.folder) = (None, None);
        if ctx.screen() == Some(State::ID) {
            ctx.close_screen();
        }
        match self.node.take() {
            Some(node) => Task::perform(async move { node.stop().await }, |()| Message::Stopped),
            None => Task::done(Message::Stopped),
        }
    }

    fn open_remote(&self, peer: String, session: String, ctx: &mut Ctx) -> Task<Message> {
        self.call(ctx, |node| async move { Ok(Outcome::Opened(Arc::new(node.open_remote(&peer, &session).await?))) })
    }
}

impl Area for State {
    const ID: &'static str = "peers";
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("peers.copy_key", "Copy this node's key", "Peers", |_, _, ctx| {
            ctx.notify("Key copied");
            iced::clipboard::write(ctx.services.node.key.clone())
        }),
        AreaCommand::<Self>::new("peers.refresh", "Check peers now", "Peers", |state, _, ctx| state.update(Message::Check, ctx)),
        AreaCommand::<Self>::new("peers.scan_tailnet", "Scan the tailnet for nodes", "Peers", |state, _, ctx| state.update(Message::ScanTailnet, ctx)),
        AreaCommand::<Self>::new("peers.restart", "Restart the peer endpoint with the network settings", "Peers", |state, _, ctx| state.restart(ctx)),
    ];

    type Message = Message;

    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let config = saved_config(ctx);
        Self::with_config(ctx, config)
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        use Message as M;
        match message {
            M::Open | M::Refresh => {
                if matches!(message, M::Open) { ctx.open_tab(TAB); }
                self.refresh(ctx);
                self.resources(ctx)
            }
            M::Started(result) => {
                let _ = ctx.report("The peer endpoint didn't start", result);
                self.refresh(ctx);
                Task::none()
            }
            M::Node(event) => { self.node_event(event, ctx); Task::none() }
            M::Done(result) => {
                match result {
                    Ok(outcome) => self.done(outcome, ctx),
                    Err(error) => { ctx.notify(error); self.refresh(ctx); }
                }
                Task::none()
            }
            M::Resources(resources) => {
                if let Some(node) = &self.node { node.set_resources(resources); }
                self.refresh(ctx);
                Task::none()
            }
            M::Stopped => { let config = saved_config(ctx); self.open(ctx, config) }
            M::OpenRecent(id) => {
                let Some((peer, session)) = id.strip_prefix(RECENT_PREFIX).and_then(|rest| rest.split_once(':')) else { return Task::none() };
                if self.remote.as_ref().is_some_and(|r| r.is(peer, session) && r.ended.is_none()) {
                    self.folder = None;
                    ctx.show_screen(Self::ID);
                    return Task::none();
                }
                self.open_remote(peer.to_owned(), session.to_owned(), ctx)
            }
            M::Remote(message) => self.remote_update(message, ctx),
            M::Folder(message) => self.folder_update(message, ctx),
            M::Edit(edit) => { self.panel.edit(edit); Task::none() }
            M::AddPeer if self.panel.valid_key() => {
                let (key, address) = (std::mem::take(&mut self.panel.add_key), std::mem::take(&mut self.panel.add_address));
                self.call(ctx, |node| async move {
                    node.add_peer(key.trim(), Some(address.trim()).filter(|a| !a.is_empty())).await.map(|()| Outcome::Done)
                })
            }
            M::AddPeer => Task::none(),
            M::AddNearby(key) => self.call(ctx, |node| async move { node.add_nearby(&key).await.map(|()| Outcome::Done) }),
            M::Copy(text) => { ctx.notify("Key copied"); iced::clipboard::write(text) }
            M::Confirm => match self.panel.take_confirm() {
                Some(Confirm::RemovePeer(key)) => self.call(ctx, |node| async move { node.remove_peer(&key.to_string()).map(|()| Outcome::Done) }),
                Some(Confirm::RevokeGrant(id)) => self.call(ctx, |node| async move {
                    node.revoke_grant(&id).await.map(|()| Outcome::Notice("Grant revoked".into()))
                }),
                Some(Confirm::Ssh) | None => Task::none(),
            },
            M::SaveRename => match self.panel.rename.take() {
                Some((key, name)) if !name.trim().is_empty() => self.call(ctx, |node| async move { node.rename_peer(&key.to_string(), name.trim()).map(|()| Outcome::Done) }),
                _ => Task::none(),
            },
            M::SubmitGrant => {
                let Some(grant) = self.node.clone().and_then(|node| self.panel.grant(node)) else { return Task::none() };
                perform(async move { grant.await.map(|()| Outcome::Notice("Grant created".into())) }, M::Done)
            }
            M::RenewGrant(id) => self.call(ctx, |node| async move {
                let id = GrantId(id);
                let record = node.grant_store().issued()?.into_iter().find(|g| g.id == id).ok_or_else(|| Error::new(Errc::NotFound, "unknown grant"))?;
                let until = record.until_ms.map(|until| loa_util::time::now_ms().saturating_add((until - record.created_ms).max(60_000)));
                node.renew_grant(&id, until).await.map(|()| Outcome::Notice("Grant renewed".into()))
            }),
            M::Check => self.call(ctx, |node| async move { node.refresh_presence().await; Ok(Outcome::Done) }),
            M::ScanTailnet => self.call(ctx, |node| async move {
                let found = node.scan_tailscale().await?;
                Ok(Outcome::Notice(format!("Tailnet scan found {found} node{}", if found == 1 { "" } else { "s" })))
            }),
            M::OpenRemote { peer, session } => self.open_remote(peer, session, ctx),
            M::ForkRemote { peer, session } => self.call(ctx, |node| async move { node.fork_remote(&peer, &session).await.map(Outcome::Forked) }),
            M::Browse { peer, folder } => self.call(ctx, |node| async move {
                let entries = node.list_folder(&peer, &folder, "").await?;
                let can_write = node.shared_folders().iter().any(|f| f.peer.to_string() == peer && f.path == folder && f.can_write);
                Ok(Outcome::Folder { peer, folder, entries, can_write })
            }),
        }
    }

    fn panel_tabs(&self) -> Vec<PanelTab> { vec![PanelTab::new(TAB, "Peers", false)] }

    fn view_tab<'a>(&'a self, id: &str, _: &'a Ctx) -> Option<Element<'a, Message>> { (id == TAB).then(|| self.panel.view()) }

    fn view_screen<'a>(&'a self, _: &'a Ctx) -> Option<Element<'a, Message>> {
        if let Some(browser) = &self.folder {
            return Some(browser.view().map(Message::Folder));
        }
        self.remote.as_ref().map(|remote| remote.view().map(Message::Remote))
    }

    fn on_session_event(&mut self, event: &crate::runtime::session::SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        use crate::runtime::session::SessionEvent;
        // New sessions and prompts become resources grants can name.
        if matches!(event, SessionEvent::Loaded(_) | SessionEvent::TurnStarted { .. } | SessionEvent::Closed(_)) {
            self.refresh(ctx);
        }
        Task::none()
    }

    /// The node's events (a feed that fell behind reports a change) and the open remote session's feed.
    fn subscription(&self) -> Subscription<Message> {
        let events = self.node.as_ref().map_or_else(Subscription::none, |node| {
            let opened = node.clone();
            watch((node.key(), self.generation), move || opened.events(), |event| Some(Message::Node(event.unwrap_or(NodeEvent::Changed))))
        });
        let remote = self.remote.as_ref().map_or_else(Subscription::none, |remote| remote.subscription().map(Message::Remote));
        Subscription::batch([events, remote])
    }
}
