//! The Peers tiles: this node's P2P endpoint, discovery, grants, Tailscale, and
//! the folder or remote session a user opened from another node. The node and
//! the open screen live in the workspace, so they survive a renderer reload.

use std::path::{Component, Path};
use std::sync::Arc;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_app::{Application, remote::RemoteBinding};
use omgui_contracts_harness::{Answer, Prompt};
use omgui_core::Dom;
use omgui_p2p::{
    Availability, BuiltinTailscaleState, DiscoverySource, Endpoint, FolderEntry, GrantDirection, GrantInfo, KeySource,
    NearbySource, Node, NodeConfig, NodeId, RemoteSession, TransportKind, data_dir as p2p_data_dir, resource_label,
};
use omgui_settings::app::{ConfigStore, Relay, TailscaleMode, TailscaleSettings};
use omgui_trust::{Action, GrantId, GrantStore, NodeIdentity, Resource, Scope, load_app_identity};
use omgui_updater::model::Standing;
use omgui_updater::peers::{parse_version, standing};
use omgui_util::error::{Context as _, Errc, Error as UtilError, Result as UtilResult, fail};
use omgui_util::time::{ago, now_ms};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

use crate::{decisions, operation_error, runtime::{Lease, blocking}, transcript};

const MAX_HOURS: u64 = 24 * 365 * 10;
const MAX_PREVIEW_BYTES: usize = 16 * 1024 * 1024;
const MAX_NAME: usize = 128;
const INVALID_KEY: &str = "Invalid public key";
const OWN_KEY: &str = "This is this node's own key";
const RELAY_NOTICE: &str = "Self-hosted relays are no longer used; peers connect directly (QUIC, TCP fallback)";
/// The grant form's resource key for the folder the user picked in a host dialog.
const CHOSEN_FOLDER: &str = "folder";

#[derive(Default)]
pub(crate) struct Slot {
    inner: AsyncMutex<Inner>,
}

#[derive(Default)]
struct Inner {
    next_screen: u64,
    started: bool,
    application: Option<Application>,
    grants: Option<Arc<GrantStore>>,
    start_error: Option<String>,
    tailscale: TailscaleSettings,
    tailscale_applying: bool,
    tailscale_notice: Option<String>,
    system_tailscale: bool,
    screen: Screen,
}

#[derive(Default)]
enum Screen {
    #[default]
    Panel,
    Folder(Folder),
    Remote(Remote),
}

struct Remote {
    id: String,
    peer_name: String,
    binding: RemoteBinding,
}

struct Folder {
    id: String,
    peer: String,
    peer_name: String,
    folder: String,
    can_write: bool,
    path: String,
    entries: Vec<FolderEntry>,
    file: Option<OpenFile>,
}

struct OpenFile {
    path: String,
    size: usize,
    text: Option<String>,
}

impl Inner {
    fn screen_id(&self) -> Option<&str> {
        match &self.screen {
            Screen::Panel => None,
            Screen::Folder(folder) => Some(&folder.id),
            Screen::Remote(remote) => Some(&remote.id),
        }
    }

    fn next_screen_id(&mut self) -> String {
        self.next_screen += 1;
        self.next_screen.to_string()
    }

    /// Leave the folder or remote session screen, closing the remote binding.
    fn close_screen(&mut self) {
        if let Screen::Remote(remote) = std::mem::take(&mut self.screen)
            && let Some(app) = &self.application
        {
            app.close_remote_session(&remote.binding);
        }
    }

    fn folder(&mut self) -> Result<&mut Folder> {
        match &mut self.screen {
            Screen::Folder(folder) => Ok(folder),
            _ => Err(Error::from_reason("No shared folder is open")),
        }
    }

    fn folder_ref(&self) -> Result<&Folder> {
        match &self.screen {
            Screen::Folder(folder) => Ok(folder),
            _ => Err(Error::from_reason("No shared folder is open")),
        }
    }

    fn remote(&self) -> Result<&Remote> {
        match &self.screen {
            Screen::Remote(remote) => Ok(remote),
            _ => Err(Error::from_reason("No remote session is open")),
        }
    }
}

/// A screen operation must name the screen it was rendered from, not whichever
/// screen the workspace shows now.
fn require_screen(inner: &Inner, screen: &str) -> Result<()> {
    if screen.is_empty() || screen.len() > 20 || screen.bytes().any(|byte| !byte.is_ascii_digit()) {
        return Err(invalid("Invalid Peers screen"));
    }
    match inner.screen_id() {
        Some(current) if current == screen => Ok(()),
        _ => Err(Error::from_reason("This Peers screen is no longer open")),
    }
}

impl Slot {
    pub(crate) async fn stop(&self) {
        let mut inner = self.inner.lock().await;
        inner.close_screen();
        if let Some(app) = inner.application.take() {
            app.stop_peer_node().await;
        }
        inner.started = false;
    }

    /// Start the node once at boot. A failed start is
    /// reported in the snapshot; Restart tries again.
    async fn ensure_node(&self, lease: &Lease, app: &Application) -> Result<()> {
        let mut inner = self.inner.lock().await;
        if inner.started {
            return Ok(());
        }
        start(lease, app, &mut inner).await
    }
}

async fn start(lease: &Lease, app: &Application, inner: &mut Inner) -> Result<()> {
    let data = lease.data_dir().to_path_buf();
    let existing = inner.grants.clone();
    let (grants, identity, key_source, config, system_tailscale) = blocking(move || {
        let config = ConfigStore::in_dir(&data).load().unwrap_or_default();
        let grants = match existing {
            Some(grants) => grants,
            None => Arc::new(GrantStore::open(&data.join("grants.db")).map_err(|error| operation_error("Open the grant store", error))?),
        };
        let (identity, key_source) = match load_app_identity(&data) {
            Ok(loaded) => loaded,
            Err(error) => {
                let identity = NodeIdentity::generate().map_err(|error| operation_error("Create a node key", error))?;
                (identity, KeySource::Memory { reason: error.to_string() })
            }
        };
        Ok((grants, identity, key_source, config, omgui_util::exec::which("tailscale").is_some()))
    }).await?;

    let mut node = NodeConfig::new(p2p_data_dir(lease.data_dir()), hostname(), env!("CARGO_PKG_VERSION"));
    node.bind.set_port(config.network.port);
    node.netd = lease.netd().clone();
    node.mdns = config.network.discovery.mdns;
    node.tailscale = config.network.effective_tailscale();

    inner.grants = Some(Arc::clone(&grants));
    inner.tailscale = node.tailscale.clone();
    inner.tailscale_notice = None;
    inner.system_tailscale = system_tailscale;
    inner.application = Some(app.clone());
    inner.started = true;
    inner.start_error = app.start_peer_node(node, &identity, key_source, grants).await.err().map(|error| error.to_string());
    Ok(())
}

fn hostname() -> String {
    ["/proc/sys/kernel/hostname", "/etc/hostname"]
        .into_iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .chain(["HOSTNAME", "COMPUTERNAME"].into_iter().filter_map(|key| std::env::var(key).ok()))
        .map(|name| name.trim().to_owned())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "this device".to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Permission {
    View,
    Suggest,
    Drive,
    Fork,
}

impl Permission {
    const ALL: [Self; 4] = [Self::View, Self::Suggest, Self::Drive, Self::Fork];

    fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::Suggest => "suggest",
            Self::Drive => "drive",
            Self::Fork => "fork",
        }
    }

    fn actions(self, resource: &Resource) -> Option<&'static [Action]> {
        use Action as A;
        Some(match (resource, self) {
            (Resource::Sandbox, Self::Drive) => &[A::Exec],
            (Resource::Sandbox, _) => return None,
            (Resource::Folder { .. } | Resource::Ssh { .. }, Self::View) => &[A::Read],
            (Resource::Folder { .. }, Self::Drive) => &[A::Read, A::Write],
            (Resource::Ssh { .. }, Self::Drive) => &[A::Read, A::Write, A::Exec],
            (Resource::Folder { .. } | Resource::Ssh { .. } | Resource::Surface { .. }, Self::Suggest | Self::Fork) => return None,
            (_, Self::View) => &[A::View],
            (_, Self::Suggest) => &[A::Suggest],
            (_, Self::Drive) => &[A::Drive],
            (_, Self::Fork) => &[A::Fork],
        })
    }

    /// The permission the native form selects first for a resource.
    fn initial(resource: &Resource) -> Self {
        match resource {
            Resource::Folder { .. } | Resource::Ssh { .. } | Resource::Surface { .. } => Self::View,
            Resource::Sandbox => Self::Drive,
            _ => Self::Fork,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GrantInput {
    peer: String,
    resource: String,
    permission: Permission,
    ttl_hours: u64,
    reshare: bool,
    future_sessions: bool,
    ssh_confirmed: bool,
}

fn scopes(mut resource: Resource, permission: Permission, future: bool, now: i64) -> UtilResult<Vec<Scope>> {
    match &mut resource {
        Resource::FutureSessions { after_ms } => *after_ms = now,
        Resource::Folder { path } => {
            if !Path::new(&*path).is_absolute() {
                return fail(Errc::InvalidArgument, format!("Can't share {path:?}: give the folder's full path"));
            }
            let real = omgui_util::fs::canonicalize(&*path).with_context(|| format!("Can't share {path}"))?;
            if !real.is_dir() {
                return fail(Errc::InvalidArgument, format!("Can't share {path}: not a folder"));
            }
            *path = real.into_os_string().into_string()
                .map_err(|_| UtilError::new(Errc::InvalidArgument, format!("Can't share {path}: not a UTF-8 path")))?;
        }
        _ => {}
    }
    let actions = permission.actions(&resource)
        .ok_or_else(|| UtilError::new(Errc::InvalidArgument, format!("{} does not apply to this resource", permission.as_str())))?;
    let add_future = future && matches!(resource, Resource::Prompt { .. });
    let mut out = vec![Scope::new(resource, actions.iter().copied())?];
    if add_future {
        out.push(Scope::new(Resource::FutureSessions { after_ms: now }, actions.iter().copied())?);
    }
    Ok(out)
}

fn key_problem(input: &str, own: NodeId) -> Option<&'static str> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    match Node::parse_key(input) {
        Ok(key) if key == own => Some(OWN_KEY),
        Ok(_) => None,
        Err(_) => Some(INVALID_KEY),
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(Status::InvalidArg, message.into())
}

fn parse_peer(key: &str) -> Result<NodeId> {
    Node::parse_key(key.trim()).map_err(|_| invalid(INVALID_KEY))
}

fn parse_grant_id(text: &str) -> Result<GrantId> {
    if text.is_empty() || text.len() > 128 || text.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(invalid("Invalid grant id"));
    }
    Ok(GrantId(text.to_owned()))
}

fn parse_session(session: &str) -> Result<&str> {
    if session.is_empty() || session.len() > 256 || session.chars().any(char::is_control) {
        return Err(invalid("Invalid remote session id"));
    }
    Ok(session)
}

/// A path inside a shared folder, in the protocol's `/`-separated form.
fn relative_path(raw: &str) -> Result<String> {
    if raw.is_empty() {
        return Ok(String::new());
    }
    if raw.len() > 1024 || raw.contains(['\0', '\\']) || raw.starts_with('/') {
        return Err(invalid("The path must stay inside the shared folder"));
    }
    let mut parts = Vec::new();
    for component in Path::new(raw).components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str().ok_or_else(|| invalid("The path must be UTF-8"))?),
            _ => return Err(invalid("The path must stay inside the shared folder")),
        }
    }
    Ok(parts.join("/"))
}

fn remaining(ms: i64) -> String {
    let n = u64::try_from(ms / 1000).unwrap_or(0);
    let (unit, name) = match n { 0..60 => (1, "s"), 60..3600 => (60, "m"), 3600..86400 => (3600, "h"), _ => (86400, "d") };
    format!("{}{name}", n.div_ceil(unit))
}

fn line(text: impl Into<String>, tone: &str) -> Value {
    json!({ "text": text.into(), "tone": tone })
}

fn endpoint_line(endpoint: &Endpoint) -> Value {
    match endpoint {
        Endpoint::Stopped => line("not started", "faint"),
        Endpoint::Starting => line("starting", "danger"),
        Endpoint::Listening { udp, tcp } => {
            line(format!("UDP {} · TCP {tcp}", udp.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")), "ok")
        }
        Endpoint::Failed(error) => line(format!("failed: {error}"), "danger"),
    }
}

fn availability_line(availability: &Availability) -> Value {
    match availability {
        Availability::Off(message) => line(format!("off: {message}"), "faint"),
        Availability::Active(message) => line(message.clone(), "ok"),
        Availability::Failed(message) => line(format!("failed: {message}"), "faint"),
    }
}

fn builtin_state(state: Option<&BuiltinTailscaleState>, applying: bool) -> Value {
    use BuiltinTailscaleState as State;
    let (kind, text, tone) = match state {
        Some(State::Starting) => ("starting", "Starting…".into(), "warn"),
        Some(State::NeedsLogin { .. }) => ("needs_login", "Sign in required".into(), "warn"),
        Some(State::Running { ip4, ip6, dns_name, .. }) => {
            let status = ["Connected"].into_iter().chain(ip4.as_deref().or(ip6.as_deref())).chain(dns_name.as_deref());
            ("running", status.collect::<Vec<_>>().join(" · "), "ok")
        }
        Some(State::Error { error }) => ("error", format!("Error: {error}"), "danger"),
        None | Some(State::Stopped) if applying => ("stopped", "Applying…".into(), "warn"),
        None | Some(State::Stopped) => ("stopped", "Stopped".into(), "faint"),
    };
    let has_auth_url = matches!(state, Some(State::NeedsLogin { auth_url: Some(url) }) if !url.is_empty());
    json!({ "state": kind, "text": text, "tone": tone, "hasAuthUrl": has_auth_url })
}

fn mode_str(mode: TailscaleMode) -> &'static str {
    match mode {
        TailscaleMode::Off => "off",
        TailscaleMode::System => "system",
        TailscaleMode::Builtin => "builtin",
    }
}

fn transport_label(transport: Option<TransportKind>) -> &'static str {
    match transport {
        Some(TransportKind::Quic) => "direct (QUIC)",
        Some(TransportKind::Tcp) => "TCP fallback",
        Some(TransportKind::TailscaleDirect) => "Tailscale direct",
        Some(TransportKind::TailscaleRelay) => "Tailscale relay (DERP)",
        None => "disconnected",
    }
}

fn relation(local: &str, version: Option<&str>) -> &'static str {
    let Ok(local) = parse_version(local) else { return "version unknown" };
    match standing(&local, version.and_then(|version| parse_version(version).ok()).as_ref()) {
        Standing::Current => "current",
        Standing::Behind { .. } => "behind",
        Standing::Ahead => "ahead",
        Standing::Unknown => "version unknown",
    }
}

fn session_title(session: &RemoteSession) -> String {
    if session.title.is_empty() { format!("Session {}", session.id) } else { session.title.clone() }
}

fn summarize_grant(grant: &GrantInfo, resources: &[(Resource, String)], remote: &[RemoteSession], now: i64) -> String {
    let future = |scope: &Scope| matches!(scope.resource, Resource::FutureSessions { .. });
    let Some(scope) = grant.scopes.iter().find(|scope| !future(scope)).or_else(|| grant.scopes.first()) else {
        return String::new();
    };
    let mut name = match resources.iter().find(|(resource, _)| resource == &scope.resource) {
        Some((_, label)) => label.clone(),
        None => match &scope.resource {
            Resource::Session { id } => remote.iter().find(|session| session.id == *id).map_or_else(|| format!("Session {id}"), session_title),
            resource => resource_label(resource),
        },
    };
    if matches!(scope.resource, Resource::Prompt { .. }) && grant.scopes.iter().any(future) {
        name.push_str(" and every session from now on");
    }
    let actions = &scope.actions;
    let permission = if [Action::Drive, Action::Exec, Action::Write].iter().any(|action| actions.contains(action)) { "drive" }
        else if actions.contains(&Action::Suggest) { "suggest" }
        else if actions.contains(&Action::Fork) { "fork" }
        else { "view" };
    let end = if grant.ended {
        if grant.direction == GrantDirection::Given { "revoked" } else { "revoked by its issuer" }.to_owned()
    } else {
        let mut end = match grant.until_ms.or(grant.expires_ms) {
            None => "no end date".to_owned(),
            Some(at) if at <= now => "expired".to_owned(),
            Some(at) => format!("expires in {}", remaining(at - now)),
        };
        match grant.renews_at_ms {
            Some(at) if at > now => end.push_str(&format!("; renews in {}", remaining(at - now))),
            Some(_) => end.push_str("; renewal due"),
            None => {}
        }
        end
    };
    format!("{name}, {permission} · {end}")
}

/// The opaque key the renderer uses to choose a resource for a grant.
fn resource_key(resource: &Resource) -> String {
    serde_json::to_string(resource).unwrap_or_default()
}

/// Grantable resources: the node's own plus configured SSH hosts, like the native panel.
fn resources(node: &Node, config: &omgui_settings::app::Config) -> Vec<(Resource, String)> {
    let mut out = node.resources();
    for host in config.remote_hosts.keys() {
        let resource = Resource::Ssh { host: host.clone() };
        if !out.iter().any(|(existing, _)| existing == &resource) {
            let label = resource_label(&resource);
            out.push((resource, label));
        }
    }
    out
}

async fn load_config(lease: &Lease) -> Result<omgui_settings::app::Config> {
    let data = lease.data_dir().to_path_buf();
    blocking(move || Ok(ConfigStore::in_dir(&data).load().unwrap_or_default())).await
}

fn screen_json(inner: &Inner) -> Value {
    match &inner.screen {
        Screen::Panel => json!({ "kind": "panel" }),
        Screen::Folder(folder) => json!({
            "kind": "folder",
            "id": folder.id,
            "peer": folder.peer,
            "peerName": folder.peer_name,
            "folder": folder.folder,
            "canWrite": folder.can_write,
            "path": folder.path,
            "entries": folder.entries.iter().map(|entry| json!({ "name": entry.name, "dir": entry.dir, "size": entry.size })).collect::<Vec<_>>(),
            "file": folder.file.as_ref().map(|file| json!({ "path": file.path, "size": file.size, "binary": file.text.is_none() })),
        }),
        Screen::Remote(remote) => {
            let binding = &remote.binding;
            let title = binding.snapshot().ok().and_then(|dom| omgui_contracts_base::session::title(&dom)).filter(|title| !title.is_empty());
            let ended = binding.ended();
            let can_drive = binding.can(Action::Drive);
            json!({
                "kind": "remote",
                "id": remote.id,
                "peer": binding.peer().to_string(),
                "peerName": remote.peer_name,
                "session": binding.session(),
                "title": title.unwrap_or_else(|| format!("Session {}", binding.session())),
                "canDrive": can_drive,
                "canFork": binding.with_actions(|actions| actions.contains(&Action::Fork)),
                "notice": match ended {
                    Some(reason) => Some(format!("No longer following {}: {reason}", remote.peer_name)),
                    None if !can_drive => Some(format!("View only: {}'s grant doesn't let this node prompt or answer", remote.peer_name)),
                    None => None,
                },
            })
        }
    }
}

async fn snapshot(lease: &Lease, app: &Application, slot: &Slot) -> Result<Value> {
    let config = load_config(lease).await?;
    let inner = slot.inner.lock().await;
    let now = now_ms();
    let notice = matches!(config.network.relay, Relay::Url(_)).then_some(RELAY_NOTICE);
    let applying = inner.tailscale_applying;
    let mut tailscale = json!({
        "mode": mode_str(inner.tailscale.mode),
        "hostname": inner.tailscale.hostname,
        "sshRouting": inner.tailscale.ssh_routing,
        "applying": applying,
        "notice": inner.tailscale_notice,
        "systemDetected": inner.system_tailscale,
        "ready": false,
        "builtin": builtin_state(None, applying),
        "system": line("off: the peer node isn't running", "faint"),
    });
    let Some(node) = app.peer_slot().get() else {
        return Ok(json!({
            "now": now,
            "node": { "running": false, "startError": inner.start_error, "notice": notice },
            "tailscale": tailscale,
            "peers": [], "nearby": [], "remoteSessions": [], "sharedFolders": [], "grants": [], "resources": [],
            "screen": screen_json(&inner),
        }));
    };
    let status = node.status();
    let listening = matches!(status.endpoint, Endpoint::Listening { .. });
    tailscale["ready"] = Value::Bool(listening && !applying);
    tailscale["builtin"] = builtin_state(Some(&status.builtin_tailscale), applying);
    tailscale["system"] = availability_line(&status.tailscale);
    tailscale["systemOff"] = Value::Bool(matches!(status.tailscale, Availability::Off(_)));

    let remote = app.cached_remote_sessions();
    let peers = node.peers();
    let online = |key: NodeId| peers.iter().any(|peer| peer.key == key && peer.online);
    let resources = resources(&node, &config);
    let key_source = match &status.key_source {
        KeySource::Keychain => "OS keychain".to_owned(),
        KeySource::File { path, keychain_error } => format!("{} (keychain unavailable: {keychain_error})", path.display()),
        KeySource::Memory { reason } => format!("in memory only ({reason})"),
    };
    let peer_rows: Vec<Value> = peers.iter().map(|peer| json!({
        "key": peer.key.to_string(),
        "name": node.peer_name(&peer.key),
        "source": match peer.source {
            DiscoverySource::Mdns => "LAN (mDNS)",
            DiscoverySource::Tailscale => "Tailscale",
            DiscoverySource::Manual => "Added by key",
        },
        "online": peer.online,
        "lastSeenMs": peer.last_seen_ms,
        "lastSeen": if peer.online { "now".to_owned() } else { peer.last_seen_ms.map_or_else(|| "never".to_owned(), |at| ago(now, at)) },
        "appVersion": peer.app_version.clone().unwrap_or_default(),
        "relation": relation(&status.app_version, peer.app_version.as_deref()),
        "transport": transport_label(peer.transport),
        "protocol": match peer.shared_protocol { Some(true) => "Shared protocol available", Some(false) => "No shared protocol", None => "Not contacted yet" },
        "hasAddress": !peer.addresses.is_empty(),
    })).collect();
    let nearby_rows: Vec<Value> = node.nearby().iter().filter(|nearby| !peers.iter().any(|peer| peer.key == nearby.key)).map(|nearby| json!({
        "key": nearby.key.to_string(),
        "name": node.peer_name(&nearby.key),
        "source": match nearby.source {
            NearbySource::Mdns => "LAN (mDNS)",
            NearbySource::Tailscale => "Tailscale",
            NearbySource::Incoming => "Connected to this node",
        },
        "seenMs": nearby.seen_ms,
        "lastSeen": "now",
        "appVersion": nearby.app_version.clone().unwrap_or_default(),
        "relation": relation(&status.app_version, nearby.app_version.as_deref()),
    })).collect();
    let session_rows: Vec<Value> = remote.iter().map(|session| json!({
        "peer": session.peer.to_string(),
        "peerName": node.peer_name(&session.peer),
        "id": session.id,
        "title": session_title(session),
        "harness": session.harness,
        "access": if session.actions.is_empty() { "some prompts".to_owned() } else { session.actions.iter().map(|action| action.as_str()).collect::<Vec<_>>().join(", ") },
        "canDrive": session.actions.contains(&Action::Drive),
        "canFork": session.actions.contains(&Action::Fork),
        "online": online(session.peer),
    })).collect();
    let folder_rows: Vec<Value> = node.shared_folders().iter().map(|folder| json!({
        "peer": folder.peer.to_string(),
        "peerName": node.peer_name(&folder.peer),
        "path": folder.path,
        "canWrite": folder.can_write,
        "online": online(folder.peer),
    })).collect();
    let grant_rows: Vec<Value> = node.grants().iter().filter(|grant| !grant.scopes.is_empty()).map(|grant| json!({
        "id": grant.id.0,
        "peer": grant.peer.to_string(),
        "peerName": node.peer_name(&grant.peer),
        "direction": if grant.direction == GrantDirection::Given { "given" } else { "received" },
        "summary": summarize_grant(grant, &resources, &remote, now),
        "reshare": grant.reshare,
        "ended": grant.ended,
    })).collect();
    let resource_rows: Vec<Value> = resources.iter().map(|(resource, label)| json!({
        "key": resource_key(resource),
        "label": label,
        "permissions": Permission::ALL.iter().filter(|permission| permission.actions(resource).is_some()).map(|permission| permission.as_str()).collect::<Vec<_>>(),
        "initial": Permission::initial(resource).as_str(),
        "prompt": matches!(resource, Resource::Prompt { .. }),
        "ssh": matches!(resource, Resource::Ssh { .. }),
    })).collect();
    Ok(json!({
        "now": now,
        "node": {
            "running": true,
            "startError": inner.start_error,
            "notice": notice,
            "key": status.key.to_string(),
            "name": status.name,
            "appVersion": status.app_version,
            "keySource": key_source,
            "endpoint": endpoint_line(&status.endpoint),
            "lan": availability_line(&status.mdns),
            "listening": listening,
        },
        "tailscale": tailscale,
        "peers": peer_rows,
        "nearby": nearby_rows,
        "remoteSessions": session_rows,
        "sharedFolders": folder_rows,
        "grants": grant_rows,
        "resources": resource_rows,
        "screen": screen_json(&inner),
    }))
}

fn to_string(value: &Value) -> Result<String> {
    serde_json::to_string(value).map_err(|error| operation_error("Serialize peers", error))
}

async fn reply(lease: &Lease, app: &Application, slot: &Slot) -> Result<String> {
    to_string(&snapshot(lease, app, slot).await?)
}

/// Load the application and start its peer node if it hasn't started yet.
async fn loaded(lease: &Lease) -> Result<(Application, Arc<Slot>)> {
    let app = lease.load().await?.clone();
    let slot = Arc::clone(lease.peers());
    slot.ensure_node(lease, &app).await?;
    Ok((app, slot))
}

async fn with_node(lease: &Lease) -> Result<(Application, Arc<Slot>, Node)> {
    let (app, slot) = loaded(lease).await?;
    let node = app.peer_slot().get().ok_or_else(|| Error::from_reason("The peer node isn't running; see the notice from startup"))?;
    Ok((app, slot, node))
}

fn failed(operation: &'static str) -> impl FnOnce(UtilError) -> Error {
    move |error| operation_error(operation, error)
}

/// Starts the node on first use, then reports its state.
#[napi]
async fn peers_snapshot(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot) = loaded(&lease).await?;
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_check_presence(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    node.refresh_presence().await;
    reply(&lease, &app, &slot).await
}

/// Restart the endpoint with the saved network settings.
#[napi]
async fn peers_restart_node(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load().await?.clone();
    let slot = Arc::clone(lease.peers());
    slot.stop().await;
    slot.ensure_node(&lease, &app).await?;
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_add_peer(data_dir: String, key: String, address: String) -> Result<String> {
    let address = address.trim();
    if address.len() > 512 || address.chars().any(char::is_control) {
        return Err(invalid("Invalid address"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    let key = key.trim();
    if key.is_empty() {
        return Err(invalid("Enter a peer's public key"));
    }
    if let Some(problem) = key_problem(key, node.key()) {
        return Err(invalid(problem));
    }
    node.add_peer(key, Some(address).filter(|address| !address.is_empty())).await.map_err(failed("Add peer"))?;
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_add_nearby(data_dir: String, key: String) -> Result<String> {
    let key = parse_peer(&key)?.to_string();
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    node.add_nearby(&key).await.map_err(failed("Add peer"))?;
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_rename_peer(data_dir: String, key: String, name: String) -> Result<String> {
    let key = parse_peer(&key)?.to_string();
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(invalid("Enter a peer name of at most 128 characters"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    node.rename_peer(&key, name).map_err(failed("Rename peer"))?;
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_remove_peer(data_dir: String, key: String) -> Result<String> {
    let peer = parse_peer(&key)?;
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    node.remove_peer(&peer.to_string()).map_err(failed("Remove peer"))?;
    reply(&lease, &app, &slot).await
}

/// Issue a grant to a saved peer. The resource must be one this node offers, or
/// the folder the host's folder dialog returned (`chosen_folder`).
#[napi]
async fn peers_issue_grant(data_dir: String, input: String, chosen_folder: Option<String>) -> Result<String> {
    if input.len() > 16 * 1024 {
        return Err(invalid("The grant is too large"));
    }
    let input: GrantInput = serde_json::from_str(&input).map_err(|error| invalid(format!("Invalid grant: {error}")))?;
    if input.ttl_hours == 0 || input.ttl_hours > MAX_HOURS {
        return Err(invalid("A grant lasts between 1 and 87600 hours"));
    }
    let peer = parse_peer(&input.peer)?;
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    if !node.peers().iter().any(|known| known.key == peer) {
        return Err(Error::from_reason("Add this peer before granting it access"));
    }
    let resource = if input.resource == CHOSEN_FOLDER {
        Resource::Folder { path: chosen_folder.ok_or_else(|| invalid("Choose a folder to share first"))? }
    } else {
        let config = load_config(&lease).await?;
        resources(&node, &config).into_iter().map(|(resource, _)| resource).find(|resource| resource_key(resource) == input.resource)
            .ok_or_else(|| Error::from_reason("This resource is no longer available"))?
    };
    if matches!(resource, Resource::Ssh { .. }) && !input.ssh_confirmed {
        return Err(invalid("Confirm SSH access before granting it"));
    }
    let now = now_ms();
    let ttl = i64::try_from(input.ttl_hours * 3_600_000).unwrap_or(i64::MAX);
    let scopes = blocking(move || scopes(resource, input.permission, input.future_sessions, now).map_err(failed("Create grant"))).await?;
    node.issue_grant(&peer.to_string(), scopes, Some(now.saturating_add(ttl)), input.reshare).await.map_err(failed("Create grant"))?;
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_renew_grant(data_dir: String, grant: String) -> Result<String> {
    let id = parse_grant_id(&grant)?;
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    let record = node.grant_store().issued().map_err(failed("Renew grant"))?.into_iter().find(|record| record.id == id)
        .ok_or_else(|| Error::from_reason("Renew grant: unknown grant"))?;
    let until = record.until_ms.map(|until| now_ms().saturating_add((until - record.created_ms).max(60_000)));
    node.renew_grant(&id, until).await.map_err(failed("Renew grant"))?;
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_revoke_grant(data_dir: String, grant: String) -> Result<String> {
    let id = parse_grant_id(&grant)?;
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    node.revoke_grant(&id).await.map_err(failed("Revoke grant"))?;
    reply(&lease, &app, &slot).await
}

/// Returns `{found, snapshot}`.
#[napi]
async fn peers_scan_tailnet(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    let found = node.scan_tailscale().await.map_err(failed("Scan the tailnet"))?;
    to_string(&json!({ "found": found, "snapshot": snapshot(&lease, &app, &slot).await? }))
}

/// Save a Tailscale change and apply it to the running node, as the native panel does.
async fn apply_tailscale(lease: &Lease, change: impl FnOnce(&mut TailscaleSettings) + Send + 'static, auth_key: Option<String>, logout: bool) -> Result<String> {
    let (app, slot, node) = with_node(lease).await?;
    let settings = {
        let mut inner = slot.inner.lock().await;
        if inner.tailscale_applying {
            return Err(Error::from_reason("A Tailscale change is still being applied"));
        }
        if (auth_key.is_some() || logout) && inner.tailscale.mode != TailscaleMode::Builtin {
            return Err(Error::from_reason("Built-in Tailscale is not selected"));
        }
        inner.tailscale_applying = true;
        inner.tailscale_notice = None;
        inner.tailscale.clone()
    };
    let saved = if auth_key.is_some() || logout {
        Ok(Ok(settings))
    } else {
        let data = lease.data_dir().to_path_buf();
        blocking(move || {
            ConfigStore::in_dir(&data).edit(|config| {
                let previous = config.network.tailscale.take();
                let mut settings = previous.clone().unwrap_or_else(|| config.network.effective_tailscale());
                change(&mut settings);
                config.network.tailscale = Some(settings.clone());
                if let Err(error) = config.validate() {
                    config.network.tailscale = previous;
                    return Err(error.to_string());
                }
                Ok(settings)
            }).map_err(|error| operation_error("Save Tailscale settings", error))
        }).await
    };
    let applied: std::result::Result<(), String> = match saved {
        Err(error) => Err(error.to_string()),
        Ok(Err(error)) => Err(error),
        Ok(Ok(settings)) => {
            slot.inner.lock().await.tailscale = settings.clone();
            let result = if logout { node.tsnet_logout().await } else { node.set_tailscale(settings, auth_key).await };
            result.map_err(|error| error.to_string())
        }
    };
    {
        let mut inner = slot.inner.lock().await;
        inner.tailscale_applying = false;
        inner.tailscale_notice = applied.err();
    }
    reply(lease, &app, &slot).await
}

#[napi]
async fn peers_set_tailscale_mode(data_dir: String, mode: String) -> Result<String> {
    let mode = match mode.as_str() {
        "off" => TailscaleMode::Off,
        "system" => TailscaleMode::System,
        "builtin" => TailscaleMode::Builtin,
        _ => return Err(invalid("Invalid Tailscale mode")),
    };
    let lease = Lease::acquire(data_dir).await?;
    apply_tailscale(&lease, move |settings| settings.mode = mode, None, false).await
}

#[napi]
async fn peers_save_tailscale_settings(data_dir: String, hostname: String, ssh_routing: bool) -> Result<String> {
    let hostname = hostname.trim().to_owned();
    if hostname.len() > 63 || hostname.chars().any(char::is_control) {
        return Err(invalid("The Tailscale hostname must be at most 63 characters"));
    }
    let lease = Lease::acquire(data_dir).await?;
    apply_tailscale(&lease, move |settings| {
        settings.hostname = hostname;
        settings.ssh_routing = ssh_routing;
    }, None, false).await
}

#[napi]
async fn peers_submit_tailscale_auth_key(data_dir: String, auth_key: String) -> Result<String> {
    let auth_key = auth_key.trim().to_owned();
    if auth_key.is_empty() || auth_key.len() > 512 || auth_key.chars().any(char::is_control) {
        return Err(invalid("Enter a Tailscale auth key"));
    }
    let lease = Lease::acquire(data_dir).await?;
    apply_tailscale(&lease, |_| {}, Some(auth_key), false).await
}

#[napi]
async fn peers_tailscale_logout(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    apply_tailscale(&lease, |_| {}, None, true).await
}

/// The built-in Tailscale login URL, for the host to open or copy. Never sent to the renderer.
#[napi]
async fn peers_tailscale_auth_url(data_dir: String) -> Result<Option<String>> {
    let lease = Lease::acquire(data_dir).await?;
    let (_, _, node) = with_node(&lease).await?;
    Ok(match node.status().builtin_tailscale {
        BuiltinTailscaleState::NeedsLogin { auth_url } => auth_url.filter(|url| !url.is_empty()),
        _ => None,
    })
}

#[napi]
async fn web_start(data_dir: String, port: u32, token: String) -> Result<String> {
    let port = u16::try_from(port).ok().filter(|port| *port != 0).ok_or_else(|| invalid("Invalid web app port"))?;
    if token.len() != 64 || !token.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(invalid("Invalid web app token"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let (_, _, node) = with_node(&lease).await?;
    node.start_web(port, &token).await.map_err(failed("Start the web app"))
}

#[napi]
async fn web_stop(data_dir: String) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let Some(node) = lease.load().await?.peer_slot().get() else { return Ok(()) };
    node.stop_web().await.map_err(failed("Stop the web app"))
}

#[napi]
async fn peers_open_folder(data_dir: String, peer: String, folder: String) -> Result<String> {
    let peer = parse_peer(&peer)?;
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    let share = node.shared_folders().into_iter().find(|share| share.peer == peer && share.path == folder)
        .ok_or_else(|| Error::from_reason("This folder is no longer shared with this node"))?;
    let entries = node.list_folder(&peer.to_string(), &share.path, "").await
        .map_err(|error| Error::from_reason(format!("{} didn't list the folder: {error}", node.peer_name(&peer))))?;
    {
        let mut inner = slot.inner.lock().await;
        inner.close_screen();
        let id = inner.next_screen_id();
        inner.screen = Screen::Folder(Folder {
            id,
            peer: peer.to_string(),
            peer_name: node.peer_name(&peer),
            folder: share.path,
            can_write: share.can_write,
            path: String::new(),
            entries,
            file: None,
        });
    }
    reply(&lease, &app, &slot).await
}

/// The open folder's identity, peer and share, to call the peer without holding the lock.
async fn open_folder(slot: &Slot, screen: &str) -> Result<(String, String, String, String, bool)> {
    let inner = slot.inner.lock().await;
    require_screen(&inner, screen)?;
    let folder = inner.folder_ref()?;
    Ok((folder.id.clone(), folder.peer.clone(), folder.peer_name.clone(), folder.folder.clone(), folder.can_write))
}

#[napi]
async fn peers_list_folder(data_dir: String, screen: String, path: String) -> Result<String> {
    let path = relative_path(&path)?;
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    let (id, peer, name, share, _) = open_folder(&slot, &screen).await?;
    let entries = node.list_folder(&peer, &share, &path).await
        .map_err(|error| Error::from_reason(format!("{name} didn't list the folder: {error}")))?;
    if let Screen::Folder(folder) = &mut slot.inner.lock().await.screen
        && folder.id == id && folder.peer == peer && folder.folder == share
    {
        (folder.path, folder.entries) = (path, entries);
    }
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_open_folder_file(data_dir: String, screen: String, path: String) -> Result<String> {
    let path = relative_path(&path)?;
    if path.is_empty() {
        return Err(invalid("Choose a file in the shared folder"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    let (id, peer, name, share, _) = open_folder(&slot, &screen).await?;
    let bytes = node.read_folder_file(&peer, &share, &path).await
        .map_err(|error| Error::from_reason(format!("{name} didn't open {path}: {error}")))?;
    let size = bytes.len();
    let text = (size <= MAX_PREVIEW_BYTES).then(|| String::from_utf8(bytes).ok().filter(|text| !text.contains('\0'))).flatten();
    if let Screen::Folder(folder) = &mut slot.inner.lock().await.screen
        && folder.id == id && folder.peer == peer && folder.folder == share
    {
        folder.file = Some(OpenFile { path, size, text });
    }
    reply(&lease, &app, &slot).await
}

/// The open file's text, kept out of the polled snapshot.
#[napi]
async fn peers_folder_file_text(data_dir: String, screen: String, path: String) -> Result<Option<String>> {
    let lease = Lease::acquire(data_dir).await?;
    let slot = Arc::clone(lease.peers());
    let inner = slot.inner.lock().await;
    require_screen(&inner, &screen)?;
    let folder = inner.folder_ref()?;
    Ok(folder.file.as_ref().filter(|file| file.path == path).and_then(|file| file.text.clone()))
}

#[napi]
async fn peers_save_folder_file(data_dir: String, screen: String, path: String, content: String) -> Result<String> {
    let path = relative_path(&path)?;
    if path.is_empty() {
        return Err(invalid("Choose a file in the shared folder"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    let (id, peer, name, share, can_write) = open_folder(&slot, &screen).await?;
    if !can_write {
        return Err(Error::from_reason(format!("{name} shared this folder read only")));
    }
    let shown = {
        let inner = slot.inner.lock().await;
        require_screen(&inner, &id)?;
        inner.folder_ref()?.path.clone()
    };
    node.write_folder_file(&peer, &share, &path, content.as_bytes()).await
        .map_err(|error| Error::from_reason(format!("{name} didn't save {path}: {error}")))?;
    let entries = node.list_folder(&peer, &share, &shown).await.ok();
    if let Screen::Folder(folder) = &mut slot.inner.lock().await.screen
        && folder.id == id && folder.peer == peer && folder.folder == share
    {
        if let Some(entries) = entries.filter(|_| folder.path == shown) {
            folder.entries = entries;
        }
        if let Some(file) = folder.file.as_mut().filter(|file| file.path == path) {
            file.size = content.len();
            file.text = Some(content);
        }
    }
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_close_folder_file(data_dir: String, screen: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot) = loaded(&lease).await?;
    {
        let mut inner = slot.inner.lock().await;
        require_screen(&inner, &screen)?;
        inner.folder()?.file = None;
    }
    reply(&lease, &app, &slot).await
}

/// Return the Peers screen to the management panel.
#[napi]
async fn peers_close_screen(data_dir: String, screen: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot) = loaded(&lease).await?;
    {
        let mut inner = slot.inner.lock().await;
        require_screen(&inner, &screen)?;
        inner.close_screen();
    }
    reply(&lease, &app, &slot).await
}

#[napi]
async fn peers_open_remote_session(data_dir: String, peer: String, session: String) -> Result<String> {
    let peer = parse_peer(&peer)?;
    let session = parse_session(&session)?;
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, node) = with_node(&lease).await?;
    let binding = app.open_remote_session(&peer.to_string(), session).await.map_err(failed("Open the remote session"))?;
    {
        let mut inner = slot.inner.lock().await;
        let same = matches!(&inner.screen, Screen::Remote(open) if open.binding.same_binding(&binding));
        if !same {
            inner.close_screen();
            let id = inner.next_screen_id();
            inner.screen = Screen::Remote(Remote { id, peer_name: node.peer_name(&peer), binding });
        }
    }
    reply(&lease, &app, &slot).await
}

async fn remote_binding(lease: &Lease, screen: &str) -> Result<RemoteBinding> {
    let inner = lease.peers().inner.lock().await;
    require_screen(&inner, screen)?;
    Ok(inner.remote()?.binding.clone())
}

/// The open remote session's replicated transcript, in the local transcript shape.
#[napi]
async fn peers_remote_transcript(data_dir: String, screen: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let binding = remote_binding(&lease, &screen).await?;
    let dom = binding.snapshot().unwrap_or_else(|_| Dom::new());
    to_string(&transcript::project(&dom))
}

fn require_drive(binding: &RemoteBinding) -> Result<()> {
    match binding.ended() {
        Some(reason) => Err(Error::from_reason(format!("No longer following this session: {reason}"))),
        None if !binding.can(Action::Drive) => Err(Error::from_reason("View only: the peer's grant doesn't let this node prompt or answer")),
        None => Ok(()),
    }
}

#[napi]
async fn peers_send_remote_prompt(data_dir: String, screen: String, text: String) -> Result<()> {
    let text = text.trim().to_owned();
    if text.is_empty() || text.len() > 256 * 1024 {
        return Err(invalid("Enter a message to send"));
    }
    let lease = Lease::acquire(data_dir).await?;
    let binding = remote_binding(&lease, &screen).await?;
    require_drive(&binding)?;
    binding.send(Prompt { text, ..Default::default() }).await.map_err(failed("Send to the remote session"))
}

#[napi]
async fn peers_answer_remote_decision(data_dir: String, screen: String, decision: String, values: Vec<String>, reason: String) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    let binding = remote_binding(&lease, &screen).await?;
    require_drive(&binding)?;
    let dom = binding.snapshot().map_err(failed("Read the remote session"))?;
    let (id, reply) = decisions::validate_in(&dom, &decision, values, reason)?;
    binding.answer(id, Answer { by: String::new(), ..reply }).await.map_err(failed("Answer the remote session"))
}

/// Fork a shared session into this node's library. Returns `{sessionId, snapshot}`.
#[napi]
async fn peers_fork_remote_session(data_dir: String, peer: String, session: String) -> Result<String> {
    let peer = parse_peer(&peer)?;
    let session = parse_session(&session)?;
    let lease = Lease::acquire(data_dir).await?;
    let (app, slot, _) = with_node(&lease).await?;
    let id = app.fork_remote_session(&peer.to_string(), session).await.map_err(failed("Fork the remote session"))?;
    to_string(&json!({ "sessionId": id, "snapshot": snapshot(&lease, &app, &slot).await? }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::{install_local, response, with_workspace};

    // Open the actual directory and grant store, but never start netd, discovery or a listener.
    async fn offline_node(dir: &str) {
        let identity = NodeIdentity::generate().unwrap();
        let app = install_local(dir, &identity).await;
        let grants = Arc::new(GrantStore::open(&app.data_dir().join("grants.db")).unwrap());
        let config = NodeConfig::new(p2p_data_dir(app.data_dir()), "local", env!("CARGO_PKG_VERSION"));
        let node = Node::open(config, &identity, KeySource::Memory { reason: "test".into() },
            Arc::clone(app.library()), Arc::clone(&grants)).unwrap();
        app.peer_slot().set(Some(node));
        let lease = Lease::acquire(dir.into()).await.unwrap();
        let mut inner = lease.peers().inner.lock().await;
        inner.application = Some(app);
        inner.grants = Some(grants);
        inner.started = true;
    }

    #[tokio::test]
    async fn offline_peer_edits_round_trip_without_adding_this_node() {
        with_workspace(async |dir| {
            offline_node(dir).await;
            let initial = response(peers_snapshot(dir.into()).await);
            assert_eq!(initial["node"]["listening"], false);
            let own = initial["node"]["key"].as_str().unwrap();
            let error = peers_add_peer(dir.into(), own.into(), String::new()).await.unwrap_err();
            assert_eq!(error.reason, OWN_KEY);

            let key = NodeIdentity::generate().unwrap().public_key().to_string();
            let added = response(peers_add_peer(dir.into(), key.clone(), String::new()).await);
            assert_eq!(added["peers"].as_array().unwrap().len(), 1);
            assert_eq!(added["peers"][0]["key"], key);
            assert_eq!(added["peers"][0]["online"], false);
            let renamed = response(peers_rename_peer(dir.into(), key.clone(), "  Studio  ".into()).await);
            assert_eq!(renamed["peers"][0]["name"], "Studio");
            assert_eq!(response(peers_snapshot(dir.into()).await)["peers"][0]["name"], "Studio");
            let removed = response(peers_remove_peer(dir.into(), key).await);
            assert_eq!(removed["peers"], json!([]));
        }).await;
    }

    #[tokio::test]
    async fn offline_grants_require_a_saved_peer_and_revocation_survives_refresh() {
        with_workspace(async |dir| {
            offline_node(dir).await;
            let key = NodeIdentity::generate().unwrap().public_key().to_string();
            let input = json!({
                "peer":key, "resource":"folder", "permission":"view", "ttlHours":1,
                "reshare":false, "futureSessions":false, "sshConfirmed":false
            }).to_string();
            let error = peers_issue_grant(dir.into(), input.clone(), Some(dir.into())).await.unwrap_err();
            assert_eq!(error.reason, "Add this peer before granting it access");
            let error = peers_add_nearby(dir.into(), "not-a-key".into()).await.unwrap_err();
            assert_eq!(error.reason, INVALID_KEY);
            peers_add_peer(dir.into(), key.clone(), String::new()).await.unwrap();
            let issued = response(peers_issue_grant(dir.into(), input, Some(dir.into())).await);
            let grant = &issued["grants"][0];
            assert_eq!(grant["peer"], key);
            assert_eq!(grant["direction"], "given");
            assert_eq!(grant["ended"], false);
            let id = grant["id"].as_str().unwrap().to_owned();
            let renewed = response(peers_renew_grant(dir.into(), id.clone()).await);
            assert_eq!(renewed["grants"][0]["id"], id);
            assert_eq!(renewed["grants"][0]["ended"], false);
            peers_revoke_grant(dir.into(), id).await.unwrap();
            let refreshed = response(peers_check_presence(dir.into()).await);
            assert_eq!(refreshed["peers"][0]["online"], false);
            assert_eq!(refreshed["grants"][0]["ended"], true);
        }).await;
    }

    #[tokio::test]
    async fn disabled_tailscale_keeps_settings_without_discovery_or_login() {
        with_workspace(async |dir| {
            offline_node(dir).await;
            let disabled = response(peers_set_tailscale_mode(dir.into(), "off".into()).await);
            assert_eq!(disabled["tailscale"]["mode"], "off");
            let saved = response(peers_save_tailscale_settings(dir.into(), "  studio  ".into(), false).await);
            assert_eq!(saved["tailscale"]["hostname"], "studio");
            assert_eq!(saved["tailscale"]["ready"], false);
            let error = peers_scan_tailnet(dir.into()).await.unwrap_err();
            assert!(error.reason.contains("Tailscale discovery is off"));
            assert_eq!(peers_tailscale_auth_url(dir.into()).await.unwrap(), None);
            let error = peers_submit_tailscale_auth_key(dir.into(), "  ".into()).await.unwrap_err();
            assert_eq!(error.reason, "Enter a Tailscale auth key");
            let error = peers_tailscale_logout(dir.into()).await.unwrap_err();
            assert_eq!(error.reason, "Built-in Tailscale is not selected");

            crate::shutdown(dir.into()).await.unwrap();
            let error = peers_restart_node(dir.into()).await.unwrap_err();
            assert_eq!(error.reason, "The desktop workspace has shut down");
        }).await;
    }

    #[tokio::test]
    async fn folder_preview_is_private_to_the_current_screen_and_read_only() {
        with_workspace(async |dir| {
            offline_node(dir).await;
            let peer = NodeIdentity::generate().unwrap().public_key().to_string();
            let error = peers_open_folder(dir.into(), peer.clone(), "/srv".into()).await.unwrap_err();
            assert_eq!(error.reason, "This folder is no longer shared with this node");
            let lease = Lease::acquire(dir.into()).await.unwrap();
            lease.peers().inner.lock().await.screen = Screen::Folder(Folder {
                id: "2".into(), peer, peer_name: "Studio".into(), folder: "/srv".into(),
                can_write: false, path: String::new(), entries: Vec::new(),
                file: Some(OpenFile { path: "a".into(), size: 6, text: Some("secret".into()) }),
            });
            drop(lease);
            let view = response(peers_snapshot(dir.into()).await);
            assert_eq!(view["screen"]["file"], json!({"path":"a","size":6,"binary":false}));
            assert_eq!(peers_folder_file_text(dir.into(), "2".into(), "b".into()).await.unwrap(), None);
            let error = peers_save_folder_file(dir.into(), "2".into(), "a".into(), "edit".into()).await.unwrap_err();
            assert_eq!(error.reason, "Studio shared this folder read only");
            assert_eq!(peers_folder_file_text(dir.into(), "2".into(), "a".into()).await.unwrap().as_deref(), Some("secret"));
            let closed = response(peers_close_folder_file(dir.into(), "2".into()).await);
            assert!(closed["screen"]["file"].is_null());
            let panel = response(peers_close_screen(dir.into(), "2".into()).await);
            assert_eq!(panel["screen"]["kind"], "panel");
            let stale = "This Peers screen is no longer open";
            assert_eq!(peers_list_folder(dir.into(), "2".into(), String::new()).await.unwrap_err().reason, stale);
            assert_eq!(peers_open_folder_file(dir.into(), "2".into(), "a".into()).await.unwrap_err().reason, stale);
        }).await;
    }

    #[tokio::test]
    async fn remote_session_actions_reject_invalid_ids_and_stale_screens() {
        with_workspace(async |dir| {
            offline_node(dir).await;
            let peer = NodeIdentity::generate().unwrap().public_key().to_string();
            let error = peers_open_remote_session(dir.into(), peer.clone(), String::new()).await.unwrap_err();
            assert_eq!(error.reason, "Invalid remote session id");
            let error = peers_fork_remote_session(dir.into(), peer, "s".repeat(257)).await.unwrap_err();
            assert_eq!(error.reason, "Invalid remote session id");
            let stale = "This Peers screen is no longer open";
            assert_eq!(peers_remote_transcript(dir.into(), "1".into()).await.unwrap_err().reason, stale);
            assert_eq!(peers_send_remote_prompt(dir.into(), "1".into(), "hello".into()).await.unwrap_err().reason, stale);
            let error = peers_answer_remote_decision(dir.into(), "1".into(), "7".into(), vec!["Allow".into()], String::new()).await.unwrap_err();
            assert_eq!(error.reason, stale);
        }).await;
    }

    #[test]
    fn grant_scopes_use_issue_time_and_resolve_folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap().to_owned();
        let folder = Resource::Folder { path: path.clone() };
        let now = 55;
        assert!(scopes(folder.clone(), Permission::Suggest, false, now).is_err());
        assert!(scopes(Resource::Sandbox, Permission::View, false, now).is_err());
        assert!(scopes(Resource::Folder { path: "relative".into() }, Permission::View, false, now).is_err());

        let future = scopes(Resource::FutureSessions { after_ms: 0 }, Permission::View, false, now).unwrap();
        assert_eq!(future[0].resource, Resource::FutureSessions { after_ms: now });

        let resolved = scopes(folder, Permission::Drive, false, now).unwrap();
        let real = omgui_util::fs::canonicalize(&path).unwrap().into_os_string().into_string().unwrap();
        assert_eq!(resolved[0].resource, Resource::Folder { path: real });
        assert_eq!(resolved[0].actions, [Action::Read, Action::Write].into());
    }

    #[test]
    fn prompt_grants_can_cover_future_sessions() {
        let prompt = Resource::Prompt { session: "s".into(), turn: omgui_core::NodeId(4) };
        let both = scopes(prompt.clone(), Permission::Suggest, true, 9).unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!(both[1].resource, Resource::FutureSessions { after_ms: 9 });
        assert_eq!(scopes(Resource::Session { id: "s".into() }, Permission::Fork, true, 9).unwrap().len(), 1);
    }

    #[test]
    fn folder_paths_stay_inside_the_share() {
        assert_eq!(relative_path("").unwrap(), "");
        assert_eq!(relative_path("a/b/c.txt").unwrap(), "a/b/c.txt");
        for bad in ["../secret", "a/../../b", "/etc/passwd", "a\\b", "a\0b", "./a"] {
            assert!(relative_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn keys_are_checked_against_this_node() {
        let own = NodeIdentity::generate().unwrap().public_key();
        let other = NodeIdentity::generate().unwrap().public_key();
        assert_eq!(key_problem(&own.to_string(), own), Some(OWN_KEY));
        assert_eq!(key_problem(&format!("  {own} "), own), Some(OWN_KEY));
        assert_eq!(key_problem("not-a-key", own), Some(INVALID_KEY));
        assert_eq!(key_problem("", own), None);
        assert_eq!(key_problem(&other.to_string(), own), None);
    }

    #[test]
    fn permissions_match_the_native_form() {
        assert_eq!(Permission::initial(&Resource::Ssh { host: "h".into() }), Permission::View);
        assert_eq!(Permission::initial(&Resource::Sandbox), Permission::Drive);
        assert_eq!(Permission::initial(&Resource::Session { id: "s".into() }), Permission::Fork);
        assert!(Permission::Fork.actions(&Resource::Folder { path: "/".into() }).is_none());
        assert_eq!(Permission::Drive.actions(&Resource::Ssh { host: "h".into() }), Some(&[Action::Read, Action::Write, Action::Exec][..]));
    }

    #[test]
    fn screen_operations_reject_another_or_closed_screen() {
        let mut inner = Inner::default();
        assert!(require_screen(&inner, "1").is_err());
        inner.screen = Screen::Folder(Folder {
            id: "2".into(), peer: String::new(), peer_name: String::new(), folder: "/srv".into(),
            can_write: false, path: String::new(), entries: Vec::new(), file: None,
        });
        assert!(require_screen(&inner, "2").is_ok());
        assert!(require_screen(&inner, "1").is_err());
        assert!(require_screen(&inner, "").is_err());
        assert!(require_screen(&inner, "2a").is_err());
        inner.close_screen();
        assert!(require_screen(&inner, "2").is_err());
    }

    #[test]
    fn remaining_rounds_up_to_the_unit() {
        assert_eq!(remaining(30_000), "30s");
        assert_eq!(remaining(61_000), "2m");
        assert_eq!(remaining(3_600_000), "1h");
        assert_eq!(remaining(90_000_000), "2d");
    }
}
