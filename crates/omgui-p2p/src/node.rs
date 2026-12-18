use crate::auth::{Clock, GrantInfo, GrantService};
use crate::discovery::{Availability, NearbyPeer};
use crate::peers_db::{DiscoverySource, PeerDirectory, PeerInfo};
use crate::protocols::extra::{AddedProtocol, ProtocolHandler};
use crate::protocols::folder::{FolderEntry, SharedFolder};
use crate::protocols::session::{RemoteSession, RemoteView};
use crate::protocols::{OverloadReply, PROTOCOLS, ProtocolState, ResourceLimits, control, extra, folder, handler, session};
use crate::sessions::Sessions;
use crate::transport::{BindOptions, Connection, Discovery, Net, OnDiscovery, Router, Stream, TransportKind};
use crate::wire::{self, Control, GrantDelivery, GrantRevocation, Hello, ProtocolVersion};
use crate::{DEFAULT_PORT, NetdSlot, NodeId};
use futures::FutureExt;
use omgui_bus::SessionWriter;
use omgui_contracts_base::surface::SurfaceUri;
use omgui_session::library::Library;
use omgui_settings::app::{TailscaleMode, TailscaleSettings};
use omgui_trust::{Action, GrantId, GrantSpec, GrantStore, KeySource, NodeIdentity, PublicKey, Resource, Scope};
use omgui_util::LockExt;
use omgui_util::error::{Context, Errc, Error, Result, fail};
use omgui_util::exec::which;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

pub fn resource_label(resource: &Resource) -> String {
    match resource {
        Resource::FutureSessions { .. } => "Every future session".into(),
        Resource::Project { id } => format!("Project {id}"),
        Resource::Folder { path } => format!("Folder {path}"),
        Resource::Sandbox => "Sandbox on this node".into(),
        Resource::Ssh { host } => format!("SSH {host}"),
        Resource::Surface { uri } => format!("Surface {uri}"),
        Resource::Session { id } => format!("Session {id}"),
        Resource::Prompt { session, turn } => format!("Prompt {} of session {session}", turn.0),
    }
}

const CALL_TIMEOUT: Duration = Duration::from_secs(5);

pub fn local_protocols() -> Vec<String> { PROTOCOLS.iter().map(|p| String::from_utf8_lossy(p.label).into_owned()).collect() }

pub fn data_dir(app_data: &Path) -> PathBuf { app_data.join("node") }

#[derive(Clone, Debug)]
pub struct NodeConfig {
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    pub netd: NetdSlot,
    pub mdns: bool,
    pub tailscale: TailscaleSettings,
    pub tsnet_dir: PathBuf,
    pub name: String,
    pub app_version: String,
    pub presence_interval: Duration,
    pub renew_margin_ms: i64,
    pub limits: ResourceLimits,
}

impl NodeConfig {
    pub fn new(data_dir: impl Into<PathBuf>, name: impl Into<String>, app_version: impl Into<String>) -> Self {
        let data_dir = data_dir.into();
        Self {
            tsnet_dir: data_dir.join("tsnet"),
            data_dir,
            bind: SocketAddr::from((Ipv4Addr::UNSPECIFIED, DEFAULT_PORT)),
            netd: NetdSlot::default(),
            mdns: true,
            tailscale: TailscaleSettings::default(),
            name: name.into(),
            app_version: app_version.into(),
            presence_interval: Duration::from_secs(30),
            renew_margin_ms: 3 * 60_000,
            limits: ResourceLimits::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    Stopped,
    Starting,
    Listening { udp: Vec<SocketAddr>, tcp: SocketAddr },
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "state")]
pub enum BuiltinTailscaleState {
    #[default]
    Stopped,
    Starting,
    NeedsLogin { auth_url: Option<String> },
    Running { ip4: Option<String>, ip6: Option<String>, dns_name: Option<String>, tailnet: Option<String> },
    Error { error: String },
}

#[derive(Clone, Debug)]
pub struct NodeStatus {
    pub key: NodeId,
    pub name: String,
    pub app_version: String,
    pub key_source: KeySource,
    pub endpoint: Endpoint,
    pub mdns: Availability,
    pub tailscale: Availability,
    pub builtin_tailscale: BuiltinTailscaleState,
}

#[derive(Clone, Debug)]
pub enum NodeEvent {
    Changed,
    TailscaleChanged,
    PromptRequested { peer: NodeId, session: String, origin: Weak<SessionWriter>, text: String },
    AnswerRequested { peer: NodeId, session: String, origin: Weak<SessionWriter>, decision: omgui_core::NodeId, values: Vec<String>, reason: Option<String> },
}

#[derive(Clone)]
pub struct Node(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
    pub(crate) config: NodeConfig,
    key: NodeId,
    pub(crate) peers: PeerDirectory,
    pub(crate) grants: GrantService,
    pub(crate) protocols: ProtocolState,
    pub(crate) sessions: Sessions,
    remote: Mutex<HashMap<NodeId, Vec<RemoteSession>>>,
    net: Mutex<Option<Arc<Net>>>,
    state: Mutex<State>,
    tailscale: tokio::sync::Mutex<TailscaleSettings>,
    events: broadcast::Sender<NodeEvent>,
    answer_guard: Mutex<Option<crate::protocols::extra::AnswerGuard>>,
}

struct State {
    status: NodeStatus,
    added: Vec<AddedProtocol>,
    tasks: Vec<JoinHandle<()>>,
}

fn timed_out(what: &str) -> Error { Error::new(Errc::Timeout, format!("{what} timed out")) }

fn not_running() -> Error { Error::new(Errc::Closed, "the peer endpoint is not running") }

fn unmapped(ip: IpAddr) -> IpAddr {
    match ip { IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4), ip => ip }
}

fn system_tailscale(mode: TailscaleMode) -> Availability {
    match (mode, which("tailscale")) {
        (TailscaleMode::System, Some(path)) => Availability::Active(format!("{} found; scan to look for nodes", path.display())),
        (TailscaleMode::System, None) => Availability::Off("tailscale is not installed".into()),
        _ => Availability::Off("turned off".into()),
    }
}

fn web_mode(mode: TailscaleMode, builtin: &BuiltinTailscaleState, system_installed: bool) -> Result<&'static str> {
    match mode {
        TailscaleMode::Off => fail(Errc::Unsupported, "Tailscale is off; choose built-in or system Tailscale in Peers to serve the web app"),
        TailscaleMode::Builtin if matches!(builtin, BuiltinTailscaleState::Running { .. }) => Ok("builtin"),
        TailscaleMode::Builtin => fail(Errc::Unsupported, "Built-in Tailscale isn't connected; sign in from Peers to serve the web app"),
        TailscaleMode::System if system_installed => Ok("system"),
        TailscaleMode::System => fail(Errc::Unsupported, "tailscale is not installed; install it or choose built-in Tailscale in Peers"),
    }
}

impl Node {
    pub fn open(config: NodeConfig, identity: &NodeIdentity, key_source: KeySource, library: Arc<Library>, grants: Arc<GrantStore>) -> Result<Self> {
        Self::open_with_clock_inner(config, identity, key_source, library, grants, Clock::system())
    }

    #[cfg(test)]
    pub(crate) fn open_with_clock(config: NodeConfig, identity: &NodeIdentity, key_source: KeySource, library: Arc<Library>, grants: Arc<GrantStore>, clock: Clock) -> Result<Self> {
        Self::open_with_clock_inner(config, identity, key_source, library, grants, clock)
    }

    fn open_with_clock_inner(config: NodeConfig, identity: &NodeIdentity, key_source: KeySource, library: Arc<Library>, grants: Arc<GrantStore>, clock: Clock) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir).with_context(|| config.data_dir.display())?;
        let key = identity.public_key();
        let tailscale = system_tailscale(config.tailscale.mode);
        let mdns = Availability::Off(if config.mdns { "starts with the endpoint" } else { "turned off" }.into());
        let status = NodeStatus { key, name: config.name.clone(), app_version: config.app_version.clone(), key_source, endpoint: Endpoint::Stopped, mdns, tailscale, builtin_tailscale: BuiltinTailscaleState::Stopped };
        let protocols = ProtocolState::new(&config.limits);
        Ok(Self(Arc::new(Inner {
            peers: PeerDirectory::open(&config.data_dir.join("peers.sqlite"))?,
            grants: GrantService::with_limits(grants, identity.clone(), config.renew_margin_ms, clock, config.limits.max_inactive_grant_peers),
            protocols,
            sessions: Sessions::new(library),
            remote: Mutex::default(),
            tailscale: tokio::sync::Mutex::new(config.tailscale.clone()),
            config,
            key,
            net: Mutex::new(None),
            state: Mutex::new(State { status, added: Vec::new(), tasks: Vec::new() }),
            events: broadcast::channel(256).0,
            answer_guard: Mutex::new(None),
        })))
    }

    pub(crate) fn now_ms(&self) -> i64 { self.0.grants.access.now_ms() }

    pub(crate) fn set_answer_guard(&self, guard: Option<crate::protocols::extra::AnswerGuard>) {
        *self.0.answer_guard.locked() = guard;
    }

    pub(crate) fn answer_refusal(&self, peer: NodeId, session: &str, decision: omgui_core::NodeId, values: &[String], reason: Option<&str>) -> Option<String> {
        let guard = self.0.answer_guard.locked().clone();
        guard.and_then(|guard| guard(peer, session, decision, values, reason))
    }

    pub fn key(&self) -> NodeId { self.0.key }
    pub fn config(&self) -> &NodeConfig { &self.0.config }
    pub fn status(&self) -> NodeStatus { self.0.state.locked().status.clone() }
    pub fn authorizer(&self) -> Arc<dyn omgui_bus::Authorize> { self.0.grants.access.clone() }
    pub fn grant_store(&self) -> &Arc<GrantStore> { &self.0.grants.store }
    pub fn events(&self) -> broadcast::Receiver<NodeEvent> { self.0.events.subscribe() }
    pub(crate) fn emit(&self, event: NodeEvent) { let _ = self.0.events.send(event); }
    pub(crate) fn changed(&self) { self.emit(NodeEvent::Changed) }
    pub(crate) fn network(&self) -> Result<Arc<Net>> { self.0.net.locked().clone().ok_or_else(not_running) }

    fn status_with(&self, change: impl FnOnce(&mut NodeStatus)) {
        change(&mut self.0.state.locked().status);
        self.changed();
    }
    fn fail_start(&self, error: Error) -> Result<()> {
        self.status_with(|s| s.endpoint = Endpoint::Failed(error.to_string()));
        Err(error)
    }

    pub async fn start(&self) -> Result<()> {
        if self.0.net.locked().is_some() {
            return Ok(());
        }
        self.status_with(|s| s.endpoint = Endpoint::Starting);
        let weak = Arc::downgrade(&self.0);
        let mut router = Router::default();
        for protocol in PROTOCOLS {
            router.0.insert(protocol.label.to_vec(), handler(weak.clone(), protocol.overload, protocol.serve));
        }
        let added = self.0.state.locked().added.clone();
        for protocol in added {
            let serve = handler(weak.clone(), OverloadReply::Frame, {
                let protocol = protocol.clone();
                move |node, conn, stream| extra::serve(node, conn, stream, protocol.clone()).boxed()
            });
            router.0.insert(protocol.label(), serve);
        }
        let config = &self.0.config;
        let identity = self.0.grants.identity.clone();
        let netd = match self.0.config.netd.get_or_spawn(Arc::new(identity.clone())).await {
            Ok(client) => client,
            Err(error) => return self.fail_start(error),
        };
        let on_discovery: OnDiscovery = Arc::new({
            let weak = weak.clone();
            move |event| {
                let Some(node) = weak.upgrade().map(Node) else { return };
                match event {
                    Discovery::Nearby(found) => {
                        node.0.peers.found(found);
                        node.changed();
                    }
                    Discovery::Tailscale(status) => {
                        node.0.state.locked().status.builtin_tailscale = status;
                        node.emit(NodeEvent::TailscaleChanged);
                    }
                    Discovery::TailscalePeers => node.emit(NodeEvent::TailscaleChanged),
                    Discovery::Mdns(status) => {
                        node.0.state.locked().status.mdns = status;
                    }
                }
            }
        });
        let options = BindOptions {
            bind: config.bind,
            mdns: config.mdns,
            name: &config.name,
            limits: &config.limits,
        };
        let (net, bound) = match Net::bind(netd, &identity, options, router, on_discovery).await {
            Ok(bound) => bound,
            Err(error) => return self.fail_start(error),
        };
        *self.0.net.locked() = Some(Arc::new(net));
        self.0.state.locked().tasks = vec![tokio::spawn(background(weak, config.presence_interval))];
        self.status_with(|s| (s.endpoint, s.mdns) = (Endpoint::Listening { udp: bound.udp, tcp: bound.tcp }, bound.mdns));
        let settings = self.0.tailscale.lock().await;
        if let Err(error) = self.apply_tailscale(&settings, None).await {
            self.status_with(|s| s.builtin_tailscale = BuiltinTailscaleState::Error { error: error.to_string() });
        }
        Ok(())
    }

    pub async fn stop(&self) {
        std::mem::take(&mut self.0.state.locked().tasks).iter().for_each(JoinHandle::abort);
        let net = self.0.net.locked().take();
        if let Some(net) = net {
            net.close().await;
        }
        self.0.peers.clear_transports();
        self.status_with(|s| {
            s.endpoint = Endpoint::Stopped;
            if matches!(s.mdns, Availability::Active(_)) {
                s.mdns = Availability::Off("stopped with the endpoint".into());
            }
        });
    }

    pub fn parse_key(text: &str) -> Result<NodeId> {
        let text = text.trim();
        PublicKey::from_str(text.strip_prefix("ed25519/").unwrap_or(text)).or_else(|_| fail(Errc::InvalidArgument, format!("not a node key: {text:?}")))
    }

    pub async fn add_peer(&self, key: &str, address: Option<&str>) -> Result<()> {
        let key = Self::parse_key(key)?;
        if key == self.0.key {
            return fail(Errc::InvalidArgument, "this is this node's own key");
        }
        let addresses = match address.map(str::trim).filter(|a| !a.is_empty()) {
            Some(address) => resolve(address).await?,
            None => self.0.peers.hints(&key),
        };
        let name = self.0.peers.nearby().into_iter().find(|n| n.key == key).and_then(|n| n.name);
        self.0.peers.save(&key, name.as_deref(), &addresses, DiscoverySource::Manual)?;
        self.changed();
        self.probe(key).await;
        Ok(())
    }

    pub async fn add_nearby(&self, key: &str) -> Result<()> {
        let key = Self::parse_key(key)?;
        self.0.peers.save_nearby(&key)?;
        self.changed();
        self.probe(key).await;
        Ok(())
    }

    pub fn rename_peer(&self, key: &str, name: &str) -> Result<()> { self.known(key, |node, key| node.0.peers.rename(key, name.trim())) }

    pub fn remove_peer(&self, key: &str) -> Result<()> {
        self.known(key, |node, key| {
            node.0.remote.locked().remove(key);
            node.0.peers.remove(key)
        })
    }

    fn known(&self, key: &str, change: impl FnOnce(&Self, &NodeId) -> bool) -> Result<()> {
        let key = Self::parse_key(key)?;
        if !change(self, &key) {
            return fail(Errc::NotFound, format!("unknown peer {key}"));
        }
        self.changed();
        Ok(())
    }

    pub fn peers(&self) -> Vec<PeerInfo> { self.0.peers.list() }
    pub fn nearby(&self) -> Vec<NearbyPeer> { self.0.peers.nearby() }
    pub fn peer_name(&self, key: &NodeId) -> String { self.0.peers.name(key) }

    pub async fn refresh_presence(&self) {
        let mut probes = tokio::task::JoinSet::new();
        for peer in self.0.peers.keys() {
            let node = self.clone();
            probes.spawn(async move { node.probe(peer).await });
        }
        while probes.join_next().await.is_some() {}
    }

    async fn probe(&self, peer: NodeId) {
        if let Err(error) = self.control_call(peer, control::presence()).await {
            tracing::debug!(%peer, %error, "peer unreachable");
            self.0.peers.offline(&peer);
            return self.changed();
        }
        self.deliver_waiting(peer).await;
        if self.0.grants.holds_from(&peer) {
            if let Err(error) = self.list_remote(&peer.to_string()).await { tracing::debug!(%peer, %error, "listing shared sessions failed"); }
        } else if self.0.remote.locked().remove(&peer).is_some() {
            self.changed();
        }
    }

    pub(crate) fn observe(&self, peer: NodeId, hello: &Hello, kind: TransportKind, from: Option<SocketAddr>) {
        let dial_back = from.zip(u16::try_from(hello.port).ok().filter(|port| *port != 0)).map(|(addr, port)| SocketAddr::new(unmapped(addr.ip()), port));
        self.0.peers.observe(peer, hello, kind, dial_back);
        self.changed();
    }

    pub(crate) fn hello(&self) -> Hello {
        let protocols = local_protocols().into_iter().filter_map(|label| {
            let (name, version) = label.rsplit_once('/')?;
            Some(ProtocolVersion { name: name.to_owned(), version: version.parse().ok()? })
        });
        let port = match self.status().endpoint {
            Endpoint::Listening { tcp, .. } => u32::from(tcp.port()),
            _ => 0,
        };
        Hello { app_version: self.0.config.app_version.clone(), protocols: protocols.collect(), name: self.0.config.name.clone(), port }
    }

    pub(crate) async fn dial(&self, peer: NodeId, label: &[u8]) -> Result<Connection> {
        let (net, hints) = (self.network()?, self.0.peers.hints(&peer));
        tokio::time::timeout(CALL_TIMEOUT, net.dial(peer, &hints, label)).await.map_err(|_| timed_out("dialing the peer"))?
    }

    pub(crate) async fn control_call(&self, peer: NodeId, request: Control) -> Result<Control> {
        let conn = self.dial(peer, wire::CONTROL).await?;
        let answer = tokio::time::timeout(CALL_TIMEOUT, control::call(self, &conn, request)).await;
        conn.close(0, b"done");
        answer.map_err(|_| timed_out("the control request"))?
    }

    fn tailscale_port(&self) -> Result<u16> {
        match self.status().endpoint {
            Endpoint::Listening { tcp, .. } => Ok(tcp.port()),
            _ => Err(not_running()),
        }
    }

    async fn apply_tailscale(&self, settings: &TailscaleSettings, auth_key: Option<String>) -> Result<()> {
        let port = self.tailscale_port()?;
        let net = self.network()?;
        if settings.mode == TailscaleMode::Builtin {
            net.tsnet_start(&self.0.config.tsnet_dir, settings, auth_key, port).await?;
        } else {
            net.tsnet_stop().await?;
        }
        self.status_with(|s| s.tailscale = system_tailscale(settings.mode));
        Ok(())
    }

    pub async fn set_tailscale(&self, settings: TailscaleSettings, auth_key: Option<String>) -> Result<()> {
        let mut current = self.0.tailscale.lock().await;
        let net = self.0.net.locked().clone();
        if current.mode != settings.mode && let Some(net) = net {
            net.web_stop().await?;
        }
        if auth_key.is_some() || !matches!(self.status().endpoint, Endpoint::Stopped | Endpoint::Starting) {
            self.apply_tailscale(&settings, auth_key).await?;
        }
        *current = settings;
        Ok(())
    }

    pub async fn tsnet_logout(&self) -> Result<()> {
        let _settings = self.0.tailscale.lock().await;
        self.network()?.tsnet_logout().await
    }

    pub async fn start_web(&self, port: u16, token: &str) -> Result<String> {
        let settings = self.0.tailscale.lock().await;
        let system_installed = settings.mode == TailscaleMode::System && which("tailscale").is_some();
        let mode = web_mode(settings.mode, &self.status().builtin_tailscale, system_installed)?;
        self.network()?.web_start(mode, port, token).await
    }

    pub async fn stop_web(&self) -> Result<()> {
        let _settings = self.0.tailscale.lock().await;
        let net = self.0.net.locked().clone();
        match net {
            Some(net) => net.web_stop().await,
            None => Ok(()),
        }
    }

    pub async fn scan_tailscale(&self) -> Result<usize> {
        let mode = self.0.tailscale.lock().await.mode;
        let executable = match mode {
            TailscaleMode::System => Some(which("tailscale").ok_or_else(|| Error::new(Errc::Unsupported, "tailscale is not installed"))?),
            TailscaleMode::Builtin => None,
            TailscaleMode::Off => return fail(Errc::Unsupported, "Tailscale discovery is off"),
        };
        let port = self.tailscale_port()?;
        let found = self.network()?.scan_tailscale(executable.as_deref(), port).await.map(|found| {
            let others: Vec<NearbyPeer> = found.into_iter().filter(|peer| peer.key != self.0.key).collect();
            let count = others.len();
            others.into_iter().for_each(|peer| self.0.peers.found(peer));
            count
        });
        self.status_with(|s| {
            s.tailscale = match &found {
                Ok(count) => Availability::Active(format!("last scan found {count} node{}", if *count == 1 { "" } else { "s" })),
                Err(error) => Availability::Failed(error.to_string()),
            }
        });
        found
    }

    pub async fn issue_grant(&self, holder: &str, scopes: Vec<Scope>, until_ms: Option<i64>, reshare: bool) -> Result<GrantId> {
        let (holder, now) = (Self::parse_key(holder)?, self.now_ms());
        let ttl_ms = until_ms.map_or(omgui_trust::DEFAULT_TTL_MS, |until| (until - now).min(omgui_trust::DEFAULT_TTL_MS));
        let grants = &self.0.grants;
        let issued = grants.store.issue(&grants.identity, holder, GrantSpec { scopes, ttl_ms, reshare, until_ms }, now)?;
        self.changed();
        self.deliver(holder, &issued.id, issued.token).await;
        Ok(issued.id)
    }

    pub async fn renew_grant(&self, id: &GrantId, until_ms: Option<i64>) -> Result<()> {
        let issued = self.0.grants.store.extend(&self.0.grants.identity, id, until_ms, self.now_ms())?;
        self.changed();
        self.deliver(issued.holder, id, issued.token).await;
        Ok(())
    }

    pub async fn revoke_grant(&self, id: &GrantId) -> Result<()> {
        let grants = &self.0.grants;
        grants.store.revoke(&grants.key(), id, self.now_ms())?;
        grants.undelivered.locked().remove(id);
        self.changed();
        let holder = grants.store.issued()?.into_iter().find(|g| &g.id == id).map(|g| g.holder);
        if let Some(holder) = holder {
            let notice = Control::GrantRevocation(GrantRevocation { grant_id: id.as_str().as_bytes().to_vec() });
            if let Err(error) = self.control_call(holder, notice).await {
                tracing::debug!(%holder, %error, "revocation notice not delivered; the grant ends at its next renewal");
            }
        }
        Ok(())
    }

    async fn deliver(&self, holder: NodeId, id: &GrantId, token: Vec<u8>) {
        let delivered = self.control_call(holder, Control::GrantDelivery(GrantDelivery { token, root: Vec::new() })).await;
        let mut waiting = self.0.grants.undelivered.locked();
        match delivered {
            Ok(_) => waiting.remove(id),
            Err(error) => {
                tracing::debug!(%holder, %error, "grant delivery deferred until the holder answers");
                waiting.insert(id.clone())
            }
        };
    }

    async fn deliver_waiting(&self, peer: NodeId) {
        let grants = &self.0.grants;
        let waiting: HashSet<GrantId> = grants.undelivered.locked().clone();
        let holder = peer;
        for record in grants.store.issued().unwrap_or_default().into_iter().filter(|g| g.holder == holder && waiting.contains(&g.id) && g.revoked_ms.is_none()) {
            match grants.store.extend(&grants.identity, &record.id, record.until_ms, self.now_ms()) {
                Ok(fresh) => self.deliver(peer, &record.id, fresh.token).await,
                Err(error) => {
                    tracing::debug!(id = %record.id, %error, "waiting grant can no longer be delivered");
                    grants.undelivered.locked().remove(&record.id);
                }
            }
        }
    }

    pub async fn renew_due(&self) -> Vec<(GrantId, Result<i64>)> {
        let grants = &self.0.grants;
        let key = grants.key();
        let renew = grants.store.renew_due(&key, grants.renew_margin_ms, self.now_ms(), |issuer, id| control::renew(self.clone(), issuer, id));
        let outcomes = renew.await.unwrap_or_default();
        if !outcomes.is_empty() {
            self.changed();
        }
        outcomes
    }

    pub fn grants(&self) -> Vec<GrantInfo> { self.0.grants.infos() }

    pub fn resources(&self) -> Vec<(Resource, String)> {
        let sessions = self.0.sessions.list();
        let mut projects: Vec<&str> = sessions.iter().filter_map(|session| session.facts.project.as_deref()).collect();
        projects.sort_unstable();
        projects.dedup();
        let labelled = |resource: Resource| { let label = resource_label(&resource); (resource, label) };
        let mut out = vec![labelled(Resource::FutureSessions { after_ms: 0 })];
        out.extend(projects.into_iter().map(|id| labelled(Resource::Project { id: id.to_owned() })));
        for session in &sessions {
            let label = session.label();
            out.push((Resource::Session { id: session.facts.id.clone() }, label.clone()));
            out.extend(session.turns.iter().enumerate().map(|(i, turn)| {
                (Resource::Prompt { session: session.facts.id.clone(), turn: turn.id }, format!("{label} › prompt {}: {}", i + 1, turn.preview))
            }));
        }
        let state = self.0.state.locked();
        if state.added.iter().any(|protocol| matches!(protocol.handler, ProtocolHandler::Fixed { required: (Resource::Sandbox, _), .. })) {
            out.push(labelled(Resource::Sandbox));
        }
        let issued = self.0.grants.store.issued().unwrap_or_default().into_iter().filter(|record| record.revoked_ms.is_none());
        let mut folders: Vec<String> = issued.flat_map(|record| record.scopes.unwrap_or_default()).filter_map(|scope| match scope.resource {
            Resource::Folder { path } => Some(path),
            _ => None,
        }).collect();
        folders.sort_unstable();
        folders.dedup();
        out.extend(folders.into_iter().map(|path| labelled(Resource::Folder { path })));
        out
    }

    pub fn add_protocol(&self, protocol: AddedProtocol) {
        let added = &mut self.0.state.locked().added;
        added.retain(|known| known.label() != protocol.label());
        added.push(protocol);
    }

    pub async fn open_stream(&self, peer: NodeId, name: &'static str, version: u32) -> Result<Stream> {
        extra::open(self, peer, name, version, None).await
    }

    pub fn allows_surface_view(&self, peer: NodeId, uri: &SurfaceUri) -> bool {
        self.0.grants.covers(peer, &Resource::Surface { uri: uri.to_string() }, Action::View)
    }

    pub async fn open_surface_view(&self, peer: NodeId, name: &'static str, version: u32, uri: &SurfaceUri) -> Result<Stream> {
        extra::open(self, peer, name, version, Some(uri)).await
    }

    fn live_received(&self) -> impl Iterator<Item = (NodeId, Vec<Scope>)> {
        let now = self.now_ms();
        let grants = self.0.grants.store.received_all().unwrap_or_default();
        let store = Arc::clone(&self.0.grants.store);
        grants.into_iter().filter(move |g| g.live(now) && !store.is_revoked(&g.id)).map(|g| (g.root, g.scopes().unwrap_or_default()))
    }

    pub fn shared_surfaces(&self) -> Vec<(NodeId, SurfaceUri)> {
        let mut views: Vec<_> = self.live_received().flat_map(|(peer, scopes)| scopes.into_iter().filter_map(move |scope| {
            let Resource::Surface { uri } = scope.resource else { return None };
            if !scope.actions.contains(&Action::View) { return None; }
            Some((peer, uri.parse::<SurfaceUri>().ok()?))
        })).collect();
        views.sort_unstable_by(|(a, uri_a), (b, uri_b)| a.0.cmp(&b.0).then_with(|| uri_a.as_str().cmp(uri_b.as_str())));
        views.dedup();
        views
    }

    pub fn granting_peers(&self, (resource, action): &(Resource, Action)) -> Vec<NodeId> {
        let granting: HashSet<NodeId> = self.live_received()
            .filter(|(_, scopes)| scopes.iter().any(|scope| scope.resource == *resource && scope.actions.contains(action)))
            .map(|(root, _)| root)
            .collect();
        self.peers().into_iter().filter(|peer| peer.online && granting.contains(&peer.key)).map(|peer| peer.key).collect()
    }

    pub fn shared_folders(&self) -> Vec<SharedFolder> {
        let mut out: Vec<SharedFolder> = Vec::new();
        for (peer, scope) in self.live_received().flat_map(|(root, scopes)| scopes.into_iter().map(move |scope| (root, scope))) {
            let Resource::Folder { path } = scope.resource else { continue };
            let can_write = scope.actions.contains(&Action::Write);
            match out.iter_mut().find(|folder| folder.peer == peer && folder.path == path) {
                Some(folder) => folder.can_write |= can_write,
                None => out.push(SharedFolder { peer, path, can_write }),
            }
        }
        out.sort_by(|a, b| a.peer.to_string().cmp(&b.peer.to_string()).then_with(|| a.path.cmp(&b.path)));
        out
    }

    pub async fn list_folder(&self, peer: &str, folder: &str, path: &str) -> Result<Vec<FolderEntry>> { folder::list_remote(self, Self::parse_key(peer)?, folder, path).await }

    pub async fn read_folder_file(&self, peer: &str, folder: &str, path: &str) -> Result<Vec<u8>> { folder::read_remote(self, Self::parse_key(peer)?, folder, path).await }

    pub async fn write_folder_file(&self, peer: &str, folder: &str, path: &str, bytes: &[u8]) -> Result<()> {
        folder::write_remote(self, Self::parse_key(peer)?, folder, path, bytes).await
    }

    pub async fn list_remote(&self, peer: &str) -> Result<Vec<RemoteSession>> {
        let peer = Self::parse_key(peer)?;
        let sessions = session::list(self, peer).await?;
        self.0.remote.locked().insert(peer, sessions.clone());
        self.changed();
        Ok(sessions)
    }

    pub fn remote_sessions(&self) -> Vec<RemoteSession> {
        let mut out: Vec<_> = self.0.remote.locked().values().flatten().cloned().collect();
        out.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then_with(|| a.id.cmp(&b.id)));
        out
    }

    pub async fn open_remote(&self, peer: &str, session: &str) -> Result<RemoteView> { session::open(self, Self::parse_key(peer)?, session).await }

    pub async fn fork_remote(&self, peer: &str, session: &str) -> Result<String> {
        let peer = Self::parse_key(peer)?;
        let (conn, _, seed) = session::subscribe(self, peer, session).await?;
        conn.close(0, b"closed");
        let new_id = omgui_util::text::unique(&format!("{session}-fork"));
        seed.fork(self.0.sessions.library.store(), &new_id, peer, self.key())?;
        Ok(new_id)
    }
}

async fn background(weak: Weak<Inner>, every: Duration) {
    let mut tick = tokio::time::interval(every);
    loop {
        tick.tick().await;
        let Some(node) = weak.upgrade().map(Node) else { break };
        node.refresh_presence().await;
        node.renew_due().await;
    }
}

async fn resolve(address: &str) -> Result<Vec<SocketAddr>> {
    if let Ok(addr) = address.parse::<SocketAddr>() {
        return Ok(vec![addr]);
    }
    let has_port = address.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());
    let target = if has_port { address.to_owned() } else { format!("{address}:{DEFAULT_PORT}") };
    let invalid = |reason: String| Error::new(Errc::InvalidArgument, format!("invalid address {address:?}: {reason}"));
    let found: Vec<SocketAddr> = tokio::net::lookup_host(&target).await.map_err(|e| invalid(e.to_string()))?.collect();
    if found.is_empty() { Err(invalid("no addresses".into())) } else { Ok(found) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_mode_needs_a_ready_tailscale() {
        let running = BuiltinTailscaleState::Running { ip4: None, ip6: None, dns_name: None, tailnet: None };
        let login = BuiltinTailscaleState::NeedsLogin { auth_url: None };
        assert!(web_mode(TailscaleMode::Off, &running, true).is_err());
        assert!(web_mode(TailscaleMode::Builtin, &login, true).is_err());
        assert_eq!(web_mode(TailscaleMode::Builtin, &running, false).ok(), Some("builtin"));
        assert!(web_mode(TailscaleMode::System, &running, false).is_err());
        assert_eq!(web_mode(TailscaleMode::System, &BuiltinTailscaleState::Stopped, true).ok(), Some("system"));
    }
}
