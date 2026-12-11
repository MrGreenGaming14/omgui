//! The Tools tile: per-project tool toggles, MCP servers, Remote hosts, peer grants and harness plugins.
//!
//! The MCP registry is opened lazily, the first time the tile asks for it, and its servers stop with the
//! workspace. Nothing here sends commands, arguments, environment variables, headers or credentials to the
//! renderer: a stdio server shows its program name and an HTTP server its URL without user info or query.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use omgui_app::{host_prompts, Application};
use omgui_remote::{Prompt, PromptView};
use napi::{Error, Result, Status as NapiStatus};
use napi_derive::napi;
use omgui_contracts_account::McpTransport;
use omgui_harness::plugins::{self as harness, Action as PluginAction, ActionKind, Capability, ComponentKind, Details, Installed, Listing, Plugin, Preview};
use omgui_harness::registry::find;
use omgui_mcp::import::{self, Found, Outcome as ImportOutcome};
use omgui_mcp::{Manager, Options, Registry, ServerSpec, Status};
use omgui_sandbox::{Availability, ProviderStatus, SandboxKind};
use omgui_settings::app::{Config, ConfigStore, ProjectTools, RemoteHost};
use omgui_trust::{Action as Right, IssuedRecord, Resource};
use omgui_util::LockExt;
use omgui_util::text::first_line;
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;

use crate::operation_error;
use crate::runtime::{Lease, blocking};

const ROW_CHARS: usize = 160;
const AUDIT_ROWS: usize = 200;
const SURFACE_TOOL: &str = "surface_";
const OMP: &str = omgui_harness::omp::HARNESS;
const AGY: &str = "antigravity";
const PLUGIN_HARNESSES: [&str; 4] = ["codex", "claude", OMP, AGY];
const MAX_REQUEST: usize = 64 * 1024;
const MAX_PATHS: usize = 64;
const RELIST_AFTER: Duration = Duration::from_secs(30);
/// How long a previewed plugin action can be confirmed; stale plans are refused, not reused.
const PREVIEW_TTL: Duration = Duration::from_secs(5 * 60);
/// Pending plans kept before the oldest is dropped; the host caps each window well below this.
const MAX_PLANS: usize = 16;

#[derive(Default)]
enum OmpTools {
    #[default]
    Idle,
    Loading,
    Ready(Instant, std::result::Result<Vec<(String, String)>, String>),
}

/// One harness listing, kept for the workspace it was read in so details and previews resolve the same rows.
type Listings = HashMap<(&'static str, bool), (PathBuf, Listing)>;

/// Tile state that outlives one request: the MCP registry, the SSH service, cached listings and the planned plugin action.
#[derive(Default)]
pub(crate) struct Runtime {
    registry: OnceCell<std::result::Result<Arc<Registry>, String>>,
    remote: std::sync::OnceLock<std::result::Result<Arc<omgui_remote::RemoteService>, String>>,
    remote_http: OnceCell<std::result::Result<Arc<omgui_remote::RemoteHttp>, String>>,
    remote_tools: std::sync::OnceLock<Vec<(String, String)>>,
    omp_tools: Mutex<OmpTools>,
    sandbox: Mutex<Option<Vec<ProviderStatus>>>,
    imports: Mutex<Option<(u64, Vec<Found>)>>,
    listings: Mutex<Listings>,
    preview: Mutex<BTreeMap<u64, (Instant, Preview)>>,
    running: AtomicBool,
    stamp: AtomicU64,
}

impl Runtime {
    /// The one MCP registry a workspace has. The Tools tile and every session launch share it,
    /// so a stored server starts once and its process is shut down once.
    pub(crate) async fn mcp_registry(&self, data_dir: &Path) -> std::result::Result<Arc<Registry>, String> {
        let store = ConfigStore::in_dir(data_dir);
        self.registry.get_or_init(|| async move {
            let manager = Manager::new(Options::default()).map_err(|e| format!("Can't set up the MCP client: {e}"))?;
            Registry::open(store, manager).await.map(Arc::new).map_err(|e| format!("Can't load the MCP servers: {e}"))
        }).await.clone()
    }

    /// The registry's client, for callers that only need to list or call its servers.
    pub(crate) async fn mcp_manager(&self, data_dir: &Path) -> std::result::Result<Manager, String> {
        self.mcp_registry(data_dir).await.map(|registry| registry.manager().clone())
    }

    /// The one audited SSH service a workspace has. It goes through the application so remote
    /// approvals use the same prompt queue and decision cards as a native harness decision.
    /// The run falls back to an in-memory audit log when the database can't be opened; it never
    /// weakens an approval or skips the audit.
    pub(crate) fn remote_service(&self, data_dir: &Path, app: &Application) -> std::result::Result<Arc<omgui_remote::RemoteService>, String> {
        self.remote.get_or_init(|| {
            let path = data_dir.join("remote-audit.db");
            let audit = omgui_remote::Audit::open(&path).unwrap_or_else(|error| {
                eprintln!("Can't open the remote audit log {} ({error}); this run logs in memory", path.display());
                omgui_remote::Audit::memory()
            });
            let home = omgui_util::fs::home().ok_or_else(|| "Can't find the home folder".to_owned())?;
            Ok(app.configure_ssh(audit, omgui_remote::RemoteServiceConfig::from_home(&home), None))
        }).clone()
    }

    /// Whether the SSH service exists yet; the first launch loads the saved hosts into it.
    pub(crate) fn has_remote_service(&self) -> bool { self.remote.get().is_some() }

    /// Teach the shared service the hosts and limits saved in the app config. Called before a
    /// session launch and after an edit, so a live session never keeps stale limits. Returns
    /// the hosts the SSH configuration can't resolve, for the caller to show or log.
    pub(crate) fn refresh_hosts(&self, entries: &BTreeMap<String, RemoteHost>) -> Vec<String> {
        match ssh() {
            Ok(ssh) => {
                let (hosts, failed) = omgui_remote::load(entries, &ssh);
                if let Some(Ok(service)) = self.remote.get() {
                    service.hosts().replace_all(hosts);
                }
                failed.into_iter().map(|(name, error)| format!("{name}: {error}")).collect()
            }
            Err(error) => vec![format!("ssh: {}", error.reason)],
        }
    }

    /// Start the localhost MCP endpoint that carries the same remote tools to harnesses that
    /// take MCP servers instead of in-process host tools. One endpoint serves every session.
    pub(crate) async fn remote_http(&self, service: &Arc<omgui_remote::RemoteService>) -> std::result::Result<Arc<omgui_remote::RemoteHttp>, String> {
        self.remote_http.get_or_init(|| async {
            omgui_remote::RemoteHttp::start(omgui_remote::tools(Arc::clone(service))).await
                .map(Arc::new).map_err(|e| format!("Can't serve remote MCP tools: {e}"))
        }).await.clone()
    }

    /// Drop a deleted session's endpoint token so it can't call remote tools afterwards.
    pub(crate) fn forget_session(&self, session: &str) {
        if let Some(Ok(http)) = self.remote_http.get() {
            http.forget(session);
        }
    }

    pub(crate) async fn shutdown(&self) {
        if let Some(Ok(registry)) = self.registry.get() {
            registry.manager().shutdown().await;
        }
    }

    fn next(&self) -> u64 { self.stamp.fetch_add(1, Ordering::Relaxed) + 1 }

    pub(crate) fn sandbox_statuses(&self) -> Option<Vec<ProviderStatus>> { self.sandbox.locked().clone() }

    pub(crate) fn set_sandbox_statuses(&self, statuses: Vec<ProviderStatus>) { *self.sandbox.locked() = Some(statuses); }
}

fn invalid(message: impl Into<String>) -> Error { Error::new(NapiStatus::InvalidArg, message.into()) }

fn encode<T: Serialize>(value: T) -> Result<String> {
    serde_json::to_string(&value).map_err(|e| operation_error("Serialize tools", e))
}

fn decode<T: for<'de> Deserialize<'de>>(json: &str) -> Result<T> {
    if json.len() > MAX_REQUEST { return Err(invalid("Tools request is too large")); }
    serde_json::from_str(json).map_err(|e| invalid(format!("Invalid tools request: {e}")))
}

fn text(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

fn word(value: &str, max: usize) -> bool {
    text(value, max) && !value.contains(char::is_whitespace) && !value.starts_with('-')
}

fn load_config(data_dir: &Path) -> Result<Config> {
    ConfigStore::in_dir(data_dir).load().map_err(|e| operation_error("Read app config", e))
}

pub(crate) fn program(config: &Config, id: &str) -> PathBuf {
    config.harness.executable(id).map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from(find(id).map_or(id, |row| row.executable)))
}

fn harness_label(id: &str) -> &str { find(id).map_or(id, |row| row.label) }

/// The project a toggle applies to: none (`""`), one with saved tool settings, or a known project.
fn tool_project(lease: &Lease, config: &Config, project: &str) -> Result<String> {
    if !project.is_empty() && !config.projects.contains_key(project) {
        crate::notes::require_project(lease, &omgui_projects::FileSettingsStore::in_data_dir(lease.data_dir()), project)?;
    }
    Ok(project.to_owned())
}

/// The folder plugin listings and actions run in: the project's folder, or the home folder.
fn plugin_cwd(lease: &Lease, project: &str) -> Result<PathBuf> {
    if !project.is_empty() {
        let store = omgui_projects::FileSettingsStore::in_data_dir(lease.data_dir());
        crate::notes::require_project(lease, &store, project)?;
        let folder = store.load(project).map_err(|e| operation_error("Read project folder", e))?.folder;
        if let Some(folder) = folder.filter(|folder| folder.is_absolute() && folder.is_dir()) { return Ok(folder); }
    }
    omgui_util::fs::home().ok_or_else(|| Error::from_reason("Can't find the home folder"))
}

// ---- Snapshot ----

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderRow { kind: &'static str, label: &'static str, availability: &'static str, detail: String }

pub(crate) fn provider_row(status: &ProviderStatus) -> ProviderRow {
    ProviderRow { kind: kind_id(status.kind), label: kind_label(status.kind), availability: availability(status.availability), detail: status.detail.clone() }
}

fn kind_id(kind: SandboxKind) -> &'static str {
    match kind {
        SandboxKind::Local => "local",
        SandboxKind::Docker => "docker",
        SandboxKind::Firecracker => "firecracker",
        SandboxKind::Vm => "vm",
        SandboxKind::Ssh => "ssh",
        SandboxKind::Peer => "peer",
    }
}

fn kind_label(kind: SandboxKind) -> &'static str {
    match kind {
        SandboxKind::Local => "Local",
        SandboxKind::Docker => "Docker",
        SandboxKind::Firecracker => "Firecracker",
        SandboxKind::Vm => "VM (qemu)",
        SandboxKind::Ssh => "SSH host",
        SandboxKind::Peer => "Peer",
    }
}

fn availability(availability: Availability) -> &'static str {
    match availability {
        Availability::Ready => "ready",
        Availability::NotConfigured => "notConfigured",
        Availability::Unavailable => "unavailable",
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolRow { name: String, description: String, enabled: bool, details: Vec<ProviderRow> }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Group { key: &'static str, title: String, tools: Vec<ToolRow>, note: Option<String> }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ServerRow {
    name: String,
    transport: String,
    status: &'static str,
    error: Option<String>,
    hosted: bool,
    surface: bool,
    note: Option<&'static str>,
    tools: Vec<ToolRow>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HostRow<'a> {
    alias: &'a str,
    host: &'a str,
    user: Option<&'a str>,
    port: Option<u16>,
    proxy_jump: Option<&'a str>,
    allowed_paths: &'a [String],
    read_only: bool,
    commands: bool,
    auto_approve: bool,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct PeerRow { key: String, name: String, builtin: bool, tools: Vec<(String, String)> }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot<'a> {
    project: String,
    projects: Vec<String>,
    groups: Vec<Group>,
    servers: Vec<ServerRow>,
    servers_error: Option<String>,
    hosts: Vec<HostRow<'a>>,
    peers: Vec<PeerRow>,
    peers_error: Option<String>,
}

/// Show a server's program or URL without arguments, environment, user info, query or fragment.
fn transport_label(transport: &McpTransport) -> String {
    match transport {
        McpTransport::Stdio { command, .. } => Path::new(command).file_name().and_then(|name| name.to_str()).unwrap_or(command).to_owned(),
        McpTransport::Http { url, .. } => {
            let url = url.split(['?', '#']).next().unwrap_or_default();
            match url.split_once("://") {
                Some((scheme, rest)) => {
                    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(authority, path)| (authority, path));
                    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
                    if path.is_empty() { format!("{scheme}://{host}") } else { format!("{scheme}://{host}/{path}") }
                }
                None => url.to_owned(),
            }
        }
    }
}

fn status(status: &Status) -> (&'static str, Option<String>) {
    match status {
        Status::Running => ("running", None),
        Status::Starting => ("starting", None),
        Status::Stopped => ("stopped", None),
        Status::Error(error) => ("error", Some(error.clone())),
    }
}

fn tool_row(settings: &ProjectTools, server: &str, name: String, description: String) -> ToolRow {
    let enabled = if server.is_empty() { !settings.disabled_tools.contains(&name) } else { settings.mcp_tool_enabled(server, &name) };
    ToolRow { name, description, enabled, details: Vec::new() }
}

fn remote_tools() -> Vec<(String, String)> {
    let home = omgui_util::fs::home().unwrap_or_default();
    let service = omgui_remote::RemoteService::new(omgui_remote::Audit::memory(), Arc::new(omgui_remote::PromptQueue::new()),
        omgui_remote::RemoteServiceConfig::from_home(&home));
    omgui_remote::tools(Arc::new(service)).into_iter().map(|spec| (spec.name, first_line(&spec.description, ROW_CHARS))).collect()
}

/// Which tools each live grant lets a peer use, as the tools page's Peers section shows them.
fn peers(issued: &[IssuedRecord], servers: &[ServerRow], hosts: &BTreeMap<String, RemoteHost>, now_ms: i64) -> Vec<PeerRow> {
    let mut scopes: BTreeMap<String, (String, Vec<&omgui_trust::Scope>)> = BTreeMap::new();
    for record in issued {
        let live = record.revoked_ms.is_none() && record.until_ms.is_none_or(|until| until > now_ms);
        if let (true, Some(granted)) = (live, &record.scopes) {
            scopes.entry(record.holder.to_string()).or_insert_with(|| (record.holder.fmt_short(), Vec::new())).1.extend(granted);
        }
    }
    scopes.into_iter().map(|(key, (name, scopes))| {
        let may = |action: Right, resource: &dyn Fn(&Resource) -> bool| scopes.iter().any(|scope| scope.actions.contains(&action) && resource(&scope.resource));
        let builtin = may(Right::Drive, &|resource| matches!(resource, Resource::Session { .. } | Resource::Prompt { .. } | Resource::Project { .. } | Resource::FutureSessions { .. }));
        let tools = servers.iter().filter(|_| builtin).flat_map(|server| server.tools.iter().map(move |tool| (server, tool))).filter(|(server, tool)| {
            if server.name == omgui_remote::SERVER_NAME {
                let action = if tool.name == omgui_remote::REMOTE_BASH { Right::Exec } else { Right::Read };
                may(action, &|resource| matches!(resource, Resource::Ssh { host } if hosts.contains_key(host)))
            } else if tool.name.starts_with(SURFACE_TOOL) {
                let action = if tool.name == "surface_screenshot" { Right::View } else { Right::Drive };
                let prefix = format!("surface://{}/", server.name);
                may(action, &|resource| matches!(resource, Resource::Surface { uri } if uri.starts_with(&prefix)))
            } else { true }
        });
        let tools = tools.map(|(server, tool)| (server.name.clone(), tool.name.clone())).collect();
        PeerRow { key, name, builtin, tools }
    }).collect()
}

fn sandbox_tool(settings: &ProjectTools, statuses: Option<&[ProviderStatus]>) -> ToolRow {
    let description = format!("Runs a task as a worker agent inside a sandbox; its model calls stay on this machine. With isolation it works on a {} checkout and returns a patch.", omgui_sandbox::isolation::backend_name());
    let mut row = tool_row(settings, "", omgui_sandbox::TOOL.to_owned(), description);
    row.details = statuses.unwrap_or_default().iter().map(provider_row).collect();
    row
}

/// Start listing omp's tools once, again after a failure that is old enough to retry.
fn load_omp_tools(runtime: &Arc<Runtime>, config: &Config, data_dir: &Path) {
    let mut state = runtime.omp_tools.locked();
    match &*state {
        OmpTools::Loading | OmpTools::Ready(_, Ok(_)) => return,
        OmpTools::Ready(at, Err(_)) if at.elapsed() < RELIST_AFTER => return,
        _ => {}
    }
    *state = OmpTools::Loading;
    drop(state);
    let cwd = omgui_util::fs::home().unwrap_or_else(|| data_dir.to_path_buf());
    let mut bridge = omgui_mcp::bridge::OmpBridgeConfig::new(cwd, data_dir.join("omp-bridge").join("tools"));
    bridge.program = program(config, OMP);
    let runtime = Arc::clone(runtime);
    tokio::spawn(async move {
        let listed = omgui_mcp::bridge::list_omp_tools(&bridge).await
            .map(|tools| tools.into_iter().map(|(name, about)| (name, first_line(&about, ROW_CHARS))).collect())
            .map_err(|e| e.to_string());
        *runtime.omp_tools.locked() = OmpTools::Ready(Instant::now(), listed);
    });
}

fn harness_group(runtime: &Runtime, settings: &ProjectTools, harness: Option<&str>) -> Group {
    let title = harness.map_or_else(|| "Harness tools".to_owned(), |id| format!("Harness tools · {}", harness_label(id)));
    let (tools, note) = match harness {
        None => (Vec::new(), Some("No harness is available".to_owned())),
        Some(OMP) => match &*runtime.omp_tools.locked() {
            OmpTools::Ready(_, Ok(tools)) => (tools.iter().map(|(name, about)| tool_row(settings, "", name.clone(), about.clone())).collect(), None),
            OmpTools::Ready(_, Err(error)) => (Vec::new(), Some(format!("Can't read omp's tools: {error}"))),
            _ => (Vec::new(), Some("Reading omp's tools…".to_owned())),
        },
        Some(id) => (Vec::new(), Some(format!("{} doesn't report its built in tools to the app", harness_label(id)))),
    };
    Group { key: "harness", title, tools, note }
}

fn hosted_servers(runtime: &Runtime, settings: &ProjectTools) -> Vec<ServerRow> {
    const BRIDGE_NOTE: Option<&str> = Some("The app serves this to its own sessions; desktop sessions don't use it yet.");
    let remote = runtime.remote_tools.get_or_init(remote_tools).iter()
        .map(|(name, about)| tool_row(settings, omgui_remote::SERVER_NAME, name.clone(), about.clone())).collect();
    let (transport, status, error) = match runtime.remote_http.get() {
        Some(Ok(http)) => (http.url(), "running", None),
        Some(Err(error)) => (String::new(), "error", Some(error.clone())),
        // Without the MCP endpoint the service still reaches harnesses that take host tools.
        None => match runtime.remote.get() {
            Some(Ok(_)) => (String::new(), "running", None),
            Some(Err(error)) => (String::new(), "error", Some(error.clone())),
            None => (String::new(), "stopped", None),
        },
    };
    let (omp_status, omp_error, described) = match &*runtime.omp_tools.locked() {
        OmpTools::Ready(_, Ok(tools)) => ("running", None, tools.clone()),
        OmpTools::Ready(_, Err(error)) => ("error", Some(error.clone()), Vec::new()),
        _ => ("stopped", None, Vec::new()),
    };
    let bridge = omgui_mcp::bridge::SERVER_NAME;
    let omp_tools = omgui_mcp::bridge::DEFAULT_TOOLS.iter().map(|name| {
        let about = described.iter().find(|(tool, _)| tool == name).map_or_else(|| format!("omp's `{name}` tool"), |(_, about)| about.clone());
        tool_row(settings, bridge, (*name).to_owned(), about)
    }).collect();
    vec![
        ServerRow {
            name: omgui_remote::SERVER_NAME.to_owned(), transport, status, error, hosted: true, surface: false,
            note: Some("Served to sessions that can take remote tools; every call still follows the host's limits and asks you."),
            tools: remote,
        },
        ServerRow { name: bridge.to_owned(), transport: "omgui omp-bridge".to_owned(), status: omp_status, error: omp_error, hosted: true, surface: false, note: BRIDGE_NOTE, tools: omp_tools },
    ]
}

fn issued_grants(data_dir: &Path) -> std::result::Result<Vec<IssuedRecord>, String> {
    let path = data_dir.join("grants.db");
    if !path.try_exists().map_err(|e| e.to_string())? { return Ok(Vec::new()); }
    omgui_trust::GrantStore::open_read_only(&path).and_then(|store| store.issued()).map_err(|e| e.to_string())
}

#[napi]
pub(crate) async fn tools_snapshot(data_dir: String, project: String, harness: Option<String>) -> Result<String> {
    if let Some(id) = &harness && find(id).is_none() { return Err(invalid("Unknown harness")); }
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let registry = runtime.mcp_registry(lease.data_dir()).await;
    if harness.as_deref() == Some(OMP) {
        let config = load_config(lease.data_dir())?;
        load_omp_tools(&runtime, &config, lease.data_dir());
    }
    blocking(move || {
        let config = load_config(lease.data_dir())?;
        let project = tool_project(&lease, &config, &project)?;
        let settings = config.project_tools(&project);
        let mut projects: BTreeSet<String> = config.projects.keys().cloned().collect();
        projects.insert(project.clone());
        projects.remove("");
        let statuses = runtime.sandbox_statuses();
        let groups = vec![
            harness_group(&runtime, &settings, harness.as_deref()),
            Group { key: "app", title: "App tools".to_owned(), tools: vec![sandbox_tool(&settings, statuses.as_deref())], note: None },
        ];
        let mut servers = hosted_servers(&runtime, &settings);
        let servers_error = match &registry {
            Ok(registry) => {
                servers.extend(registry.manager().view(&omgui_mcp::allow_all).into_iter().map(|view| {
                    let (status, error) = status(&view.status);
                    let name = view.spec.name;
                    ServerRow {
                        surface: view.tools.iter().any(|tool| tool.tool.name.starts_with(SURFACE_TOOL)),
                        tools: view.tools.iter().map(|tool| tool_row(&settings, &name, tool.tool.name.to_string(),
                            first_line(tool.tool.description.as_deref().unwrap_or_default(), ROW_CHARS))).collect(),
                        transport: transport_label(&view.spec.transport), status, error, hosted: false, note: None, name,
                    }
                }));
                None
            }
            Err(error) => Some(error.clone()),
        };
        let (peers, peers_error) = match issued_grants(lease.data_dir()) {
            Ok(issued) => (peers(&issued, &servers, &config.remote_hosts, omgui_util::time::now_ms()), None),
            Err(error) => (Vec::new(), Some(format!("Can't read the grants: {error}"))),
        };
        let hosts = config.remote_hosts.iter().map(|(alias, host)| HostRow {
            alias, host: &host.host, user: host.user.as_deref(), port: host.port, proxy_jump: host.proxy_jump.as_deref(),
            allowed_paths: &host.allowed_paths, read_only: host.read_only, commands: host.commands, auto_approve: host.auto_approve,
        }).collect();
        encode(Snapshot { project, projects: projects.into_iter().collect(), groups, servers, servers_error, hosts, peers, peers_error })
    }).await
}

// ---- Tool toggles ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolId { server: String, tool: String }

fn set_tools(config: &mut Config, project: String, tools: Vec<ToolId>, enabled: bool) {
    let settings = config.projects.entry(project).or_default();
    for ToolId { server, tool } in tools {
        let off = if server.is_empty() { &mut settings.disabled_tools } else { settings.disabled_mcp_tools.entry(server).or_default() };
        if enabled { off.remove(&tool); } else { off.insert(tool); }
    }
    settings.disabled_mcp_tools.retain(|_, off| !off.is_empty());
}

#[napi]
pub(crate) async fn tools_set_enabled(data_dir: String, project: String, tools: String, enabled: bool) -> Result<()> {
    let tools: Vec<ToolId> = decode(&tools)?;
    if tools.is_empty() || tools.len() > 1024 { return Err(invalid("Choose between 1 and 1024 tools")); }
    if tools.iter().any(|id| !(id.server.is_empty() || text(&id.server, 255)) || !text(&id.tool, 255)) { return Err(invalid("Invalid tool name")); }
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let project = tool_project(&lease, &load_config(lease.data_dir())?, &project)?;
        crate::preferences::edit_app_config(lease.data_dir(), |config| set_tools(config, project, tools, enabled))
    }).await
}

// ---- MCP servers ----

#[napi]
pub(crate) async fn tools_server_action(data_dir: String, name: String, action: String) -> Result<()> {
    omgui_mcp::validate_name(&name).map_err(|e| invalid(e.msg))?;
    let lease = Lease::acquire(data_dir).await?;
    let registry = lease.tools().mcp_registry(lease.data_dir()).await.map_err(Error::from_reason)?;
    drop(lease);
    let result = match action.as_str() {
        "start" => registry.set_enabled(&name, true).await,
        "stop" => registry.set_enabled(&name, false).await,
        "restart" => registry.manager().restart(&name).await,
        "remove" => registry.remove(&name).await,
        _ => return Err(invalid("Invalid server action")),
    };
    result.map_err(|e| Error::from_reason(format!("{name}: {e}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerForm { name: String, http: bool, command: String, url: String }

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct FormResult {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    errors: BTreeMap<&'static str, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

fn server_spec(form: &ServerForm, existing: &[ServerSpec]) -> std::result::Result<ServerSpec, BTreeMap<&'static str, String>> {
    let name = form.name.trim();
    let reserved = name == omgui_remote::SERVER_NAME || name == omgui_mcp::bridge::SERVER_NAME;
    let name_error = if reserved || existing.iter().any(|other| other.name == name) { Some("a server with this name already exists".to_owned()) }
        else { omgui_mcp::validate_name(name).err().map(|e| e.msg) };
    let transport = if form.http { omgui_mcp::http(form.url.trim(), []).map_err(|e| ("url", e.msg)) }
        else { omgui_mcp::parse_command(form.command.trim()).map_err(|e| ("command", e.msg)) };
    match (name_error, transport) {
        (None, Ok(transport)) => Ok(ServerSpec { name: name.into(), enabled: true, transport }),
        (name, transport) => Err(name.map(|e| ("name", e)).into_iter().chain(transport.err()).collect()),
    }
}

/// Validate a server; with `apply`, also add it, which starts it. The host confirms a stdio command first.
#[napi]
pub(crate) async fn tools_add_server(data_dir: String, form: String, apply: bool) -> Result<String> {
    let form: ServerForm = decode(&form)?;
    if form.name.len() > 255 || form.command.len() > 16 * 1024 || form.url.len() > 4096 { return Err(invalid("Server fields are too long")); }
    let lease = Lease::acquire(data_dir).await?;
    let registry = lease.tools().mcp_registry(lease.data_dir()).await.map_err(Error::from_reason)?;
    drop(lease);
    let spec = match server_spec(&form, &registry.specs().await) {
        Ok(spec) => spec,
        Err(errors) => return encode(FormResult { errors, ..FormResult::default() }),
    };
    if !apply { return encode(FormResult::default()); }
    let name = spec.name.clone();
    let notice = match registry.add(spec).await {
        Ok(tools) => format!("Added {name} with {} tools", tools.len()),
        Err(error) => return Err(Error::from_reason(format!("Can't add {name}: {error}"))),
    };
    encode(FormResult { notice: Some(notice), ..FormResult::default() })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportRow { index: usize, app: &'static str, file: String, name: String, exists: bool }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Scanned { scan: u64, entries: Vec<ImportRow>, errors: Vec<String> }

fn app_label(app: import::App) -> &'static str {
    match app { import::App::Claude => ".claude", import::App::Cursor => ".cursor", import::App::Codex => ".codex" }
}

#[napi]
pub(crate) async fn tools_import_scan(data_dir: String, project: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let registry = runtime.mcp_registry(lease.data_dir()).await.map_err(Error::from_reason)?;
    let names: BTreeSet<String> = registry.specs().await.into_iter().map(|spec| spec.name).collect();
    let (found, errors) = blocking(move || {
        let home = omgui_util::fs::home().ok_or_else(|| Error::from_reason("Can't find the home folder"))?;
        let project = (!project.is_empty()).then(|| plugin_cwd(&lease, &project)).transpose()?.filter(|folder| folder != &home);
        let (found, errors) = import::scan(&import::defaults(&home, project.as_deref()));
        let mut notes: Vec<String> = errors.iter().map(|error| format!("{}: {}", error.file.display(), error.message)).collect();
        notes.extend(found.iter().filter_map(|entry| entry.spec.as_ref().err().map(|reason| format!("{} in {}: {reason}", entry.name, entry.file.display()))));
        Ok((found.into_iter().filter(|entry| entry.spec.is_ok()).collect::<Vec<_>>(), notes))
    }).await?;
    let scan = runtime.next();
    let entries = found.iter().enumerate().map(|(index, entry)| ImportRow {
        index, app: app_label(entry.app), file: entry.file.display().to_string(), name: entry.name.clone(), exists: names.contains(&entry.name),
    }).collect();
    *runtime.imports.locked() = Some((scan, found));
    encode(Scanned { scan, entries, errors })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImportResult { index: usize, outcome: &'static str, detail: String }

#[napi]
pub(crate) async fn tools_import_submit(data_dir: String, scan: u32, indices: Vec<u32>) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let registry = runtime.mcp_registry(lease.data_dir()).await.map_err(Error::from_reason)?;
    drop(lease);
    let picked: Vec<(usize, Found)> = {
        let imports = runtime.imports.locked();
        let Some((_, found)) = imports.as_ref().filter(|(current, _)| *current == u64::from(scan)) else {
            return Err(Error::from_reason("Scan for servers again"));
        };
        let wanted: BTreeSet<usize> = indices.into_iter().map(|index| index as usize).collect();
        if wanted.is_empty() || wanted.iter().any(|index| *index >= found.len()) { return Err(invalid("Invalid import selection")); }
        wanted.into_iter().map(|index| (index, found[index].clone())).collect()
    };
    // Imports register stopped: the user reviews a server and starts it from the list, so a
    // discovered stdio command never runs without that explicit step.
    let disabled: Vec<Found> = picked.iter().map(|(_, found)| {
        let mut found = found.clone();
        if let Ok(spec) = &mut found.spec { spec.enabled = false; }
        found
    }).collect();
    let report = registry.import_found(disabled).await
        .map_err(|e| Error::from_reason(format!("Can't import the servers: {e}")))?;
    let rows: Vec<ImportResult> = report.entries.into_iter().filter_map(|entry| {
        let (index, _) = picked.iter().find(|(_, found)| found.app == entry.app && found.file == entry.file && found.name == entry.name)?;
        let (outcome, detail) = match entry.outcome {
            ImportOutcome::Imported(_) => ("imported", "imported, disabled".to_owned()),
            ImportOutcome::Duplicate { existing } => ("duplicate", existing),
            ImportOutcome::Unsupported { reason } => ("unsupported", reason),
        };
        Some(ImportResult { index: *index, outcome, detail })
    }).collect();
    encode(rows)
}

// ---- Remote hosts ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostForm { alias: String, hostname: String, user: String, port: String }

const EMPTY: &str = "required";
const WHITESPACE: &str = "must not contain spaces";
const BAD_PORT: &str = "port must be a number from 1 to 65535";

fn host_entry(form: &HostForm, existing: &BTreeMap<String, RemoteHost>) -> std::result::Result<(String, RemoteHost), BTreeMap<&'static str, String>> {
    let [alias, hostname, user, port] = [&form.alias, &form.hostname, &form.user, &form.port].map(|value| value.trim());
    let check = |value: &str| if value.is_empty() { Some(EMPTY) } else if value.contains(char::is_whitespace) { Some(WHITESPACE) }
        else if !word(value, 255) { Some("must be a plain name") } else { None };
    let port = (!port.is_empty()).then(|| port.parse::<u16>().ok().filter(|&port| port != 0).ok_or(BAD_PORT)).transpose();
    let alias_error = check(alias).or_else(|| existing.contains_key(alias).then_some("a host with this alias already exists"));
    let errors: BTreeMap<&'static str, String> = [("alias", alias_error), ("hostname", check(hostname)), ("user", check(user).filter(|_| !user.is_empty())), ("port", port.err())]
        .into_iter().filter_map(|(key, error)| Some((key, error?.to_owned()))).collect();
    if !errors.is_empty() { return Err(errors); }
    let host = RemoteHost {
        host: hostname.into(), user: (!user.is_empty()).then(|| user.to_owned()), port: port.ok().flatten(), proxy_jump: None,
        allowed_paths: Vec::new(), read_only: true, commands: false, auto_approve: false,
    };
    Ok((alias.to_owned(), host))
}

/// The workspace's shared MCP registry, for launch hooks that hold only a data directory.
/// They must add or call servers here so a stored server never starts twice.
#[allow(dead_code)] // The surfaces launch hook is integrated separately.
pub(crate) async fn mcp_registry(data_dir: &Path) -> Result<Arc<Registry>> {
    crate::runtime::tools_runtime(data_dir).await?.mcp_registry(data_dir).await.map_err(Error::from_reason)
}

/// The registry's client for a launch hook that only needs to list or call servers.
#[allow(dead_code)] // The surfaces launch hook is integrated separately.
pub(crate) async fn mcp_manager(data_dir: &Path) -> Result<Manager> {
    crate::runtime::tools_runtime(data_dir).await?.mcp_manager(data_dir).await.map_err(Error::from_reason)
}

pub(crate) fn ssh() -> Result<omgui_remote::OpenSshCli> {
    let home = omgui_util::fs::home().ok_or_else(|| Error::from_reason("Can't find the home folder"))?;
    Ok(omgui_remote::OpenSshCli::new(home.join(".ssh").join("config")))
}

/// Edit the hosts, then report any that the SSH config can't resolve, as the app does after each edit.
fn edit_hosts(runtime: &Runtime, data_dir: &Path, change: impl FnOnce(&mut BTreeMap<String, RemoteHost>) -> std::result::Result<Option<String>, String>) -> Result<Option<String>> {
    let notice = crate::preferences::edit_app_config(data_dir, |config| change(&mut config.remote_hosts))?.map_err(Error::from_reason)?;
    let entries = load_config(data_dir)?.remote_hosts;
    let failed = runtime.refresh_hosts(&entries);
    let failed = (!failed.is_empty()).then(|| format!("Some Remote hosts can't be reached as configured: {}", failed.join("; ")));
    Ok(match (notice, failed) {
        (Some(notice), Some(failed)) => Some(format!("{notice}. {failed}")),
        (notice, failed) => notice.or(failed),
    })
}

#[napi]
pub(crate) async fn tools_add_host(data_dir: String, form: String) -> Result<String> {
    let form: HostForm = decode(&form)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    blocking(move || {
        if let Err(errors) = host_entry(&form, &load_config(lease.data_dir())?.remote_hosts) {
            return encode(FormResult { errors, ..FormResult::default() });
        }
        let notice = edit_hosts(&runtime, lease.data_dir(), |hosts| {
            let (alias, host) = host_entry(&form, hosts).map_err(|errors| errors.into_values().collect::<Vec<_>>().join("; "))?;
            hosts.insert(alias, host);
            Ok(None)
        })?;
        encode(FormResult { notice, ..FormResult::default() })
    }).await
}

#[napi]
pub(crate) async fn tools_import_ssh_hosts(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    blocking(move || {
        let ssh = ssh()?;
        let notice = edit_hosts(&runtime, lease.data_dir(), |hosts| Ok(Some(match omgui_remote::import_aliases(hosts, &ssh).len() {
            0 => "No new hosts in ~/.ssh/config".to_owned(),
            n => format!("Imported {n} hosts from ~/.ssh/config, read only until you open their limits"),
        })))?;
        encode(notice)
    }).await
}

fn valid_alias(alias: &str) -> Result<()> { if word(alias, 255) { Ok(()) } else { Err(invalid("Invalid host alias")) } }

#[napi]
pub(crate) async fn tools_remove_host(data_dir: String, alias: String) -> Result<()> {
    valid_alias(&alias)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    blocking(move || {
        crate::preferences::edit_app_config(lease.data_dir(), |config| config.remote_hosts.remove(&alias))?
            .map(drop).ok_or_else(|| Error::from_reason(format!("{alias} isn't a Remote host")))?;
        for warning in runtime.refresh_hosts(&load_config(lease.data_dir())?.remote_hosts) {
            eprintln!("A Remote host is unavailable: {warning}");
        }
        Ok(())
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Limits { read_only: bool, commands: bool, auto_approve: bool, allowed_paths: Vec<String> }

fn check_paths(paths: &[String]) -> std::result::Result<(), &'static str> {
    if paths.len() > MAX_PATHS { return Err("Too many allowed paths"); }
    let mut seen = BTreeSet::new();
    for path in paths {
        if !text(path, 1024) || path.trim() != path { return Err("Invalid allowed path"); }
        if !(path.starts_with('/') || path.starts_with('~')) { return Err("path must start with '/' or '~'"); }
        if !seen.insert(path) { return Err("path is already allowed"); }
    }
    Ok(())
}

#[napi]
pub(crate) async fn tools_save_limits(data_dir: String, alias: String, limits: String) -> Result<Option<String>> {
    valid_alias(&alias)?;
    let limits: Limits = decode(&limits)?;
    check_paths(&limits.allowed_paths).map_err(invalid)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    blocking(move || edit_hosts(&runtime, lease.data_dir(), |hosts| {
        let entry = hosts.get_mut(&alias).ok_or_else(|| format!("{alias} isn't a Remote host"))?;
        (entry.allowed_paths, entry.read_only, entry.commands, entry.auto_approve) = (limits.allowed_paths, limits.read_only, limits.commands, limits.auto_approve);
        Ok(None)
    })).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditRow { id: i64, at_ms: i64, session_id: String, action: &'static str, target: String, outcome: &'static str, detail: String }

#[napi]
pub(crate) async fn tools_audit(data_dir: String, alias: String) -> Result<String> {
    valid_alias(&alias)?;
    let lease = Lease::acquire(data_dir).await?;
    blocking(move || {
        let audit = omgui_remote::Audit::open(&lease.data_dir().join("remote-audit.db")).map_err(|e| operation_error("Open the audit log", e))?;
        let rows = audit.query(Some(&alias), AUDIT_ROWS).map_err(|e| operation_error(&format!("Read the audit log of {alias}"), e))?;
        encode(rows.into_iter().map(|row| AuditRow {
            id: row.id, at_ms: row.at_ms, session_id: row.session_id, action: row.action.as_str(), target: row.target,
            outcome: row.outcome.as_str(), detail: row.detail,
        }).collect::<Vec<_>>())
    }).await
}

// ---- SSH host key trust ----

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PromptCard { id: u64, title: String, body: String, options: Vec<&'static str> }

/// Only host-key questions become cards here. Approving a command, write or edit stays in the
/// session's own decision card, where the requesting session is known.
fn host_prompt_cards(prompts: Vec<PromptView>) -> Vec<PromptCard> {
    prompts.into_iter().filter(|entry| matches!(&entry.prompt, Prompt::HostKey(_))).map(|entry| PromptCard {
        id: entry.id,
        title: prompt_text(host_prompts::title(&entry.prompt)),
        body: prompt_text(host_prompts::body(&entry.prompt)),
        options: host_prompts::options(&entry.prompt).to_vec(),
    }).collect()
}

/// Keep line breaks but drop controls, bidi overrides and other invisible characters, so a
/// hostile key comment can't disguise the host or fingerprint on the trust card.
fn prompt_text(value: String) -> String {
    value.chars().filter(|c| *c == '\n'
        || !(c.is_control() || matches!(*c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{2028}' | '\u{2029}')))
        .collect()
}

/// SSH host-key questions waiting for the operator. Listing never answers one.
#[napi]
pub(crate) async fn tools_host_prompts(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    encode(lease.app().map_or_else(Vec::new, |app| host_prompt_cards(app.pending_host_prompts())))
}

/// Answer one live host-key question. The caller has to name the exact choice; anything else,
/// and any prompt that is no longer waiting, is refused.
#[napi]
pub(crate) async fn tools_answer_host_prompt(data_dir: String, id: String, value: String) -> Result<()> {
    let id: u64 = id.parse().ok().filter(|id| *id > 0).ok_or_else(|| invalid("Invalid host question"))?;
    if value != host_prompts::TRUST && value != host_prompts::REJECT { return Err(invalid("Invalid host question answer")); }
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.app().ok_or_else(|| Error::from_reason("This host question is no longer waiting"))?;
    if !app.pending_host_prompts().iter().any(|entry| entry.id == id && matches!(&entry.prompt, Prompt::HostKey(_))) {
        return Err(Error::from_reason("This host question is no longer waiting"));
    }
    app.answer_host_prompt(id, &value).await.map_err(|error| operation_error("Answer host question", error))
}

// ---- Plugins ----

fn plugin_harness(id: &str) -> Result<&'static str> {
    PLUGIN_HARNESSES.into_iter().find(|harness| *harness == id).ok_or_else(|| invalid("Unknown plugin harness"))
}

fn action_id(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::AddMarketplace => "addMarketplace",
        ActionKind::Install => "install",
        ActionKind::Update => "update",
        ActionKind::Remove => "remove",
        ActionKind::Enable => "enable",
        ActionKind::Disable => "disable",
    }
}

fn component_id(kind: ComponentKind) -> &'static str {
    match kind {
        ComponentKind::Skill => "skill",
        ComponentKind::Command => "command",
        ComponentKind::Agent => "agent",
        ComponentKind::Rule => "rule",
        ComponentKind::McpServer => "mcpServer",
        ComponentKind::Hook => "hook",
        ComponentKind::Lsp => "lsp",
        ComponentKind::Extension => "extension",
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CapabilityView { kind: &'static str, label: &'static str, mode: &'static str, text: Option<String> }

fn capabilities(id: &str, plugin: Option<&Plugin>) -> Vec<CapabilityView> {
    harness::capabilities(id, plugin).into_iter().map(|capability| match capability {
        Capability::Native(kind) => CapabilityView { kind: action_id(kind), label: kind.label(), mode: "native", text: None },
        Capability::Handoff(kind, text) => CapabilityView { kind: action_id(kind), label: kind.label(), mode: "handoff", text: Some(text) },
        Capability::Unavailable(kind, text) => CapabilityView { kind: action_id(kind), label: kind.label(), mode: "unavailable", text: Some(text) },
    }).collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ComponentView { kind: &'static str, label: &'static str, name: String }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DetailsView { components: Option<Vec<ComponentView>>, components_error: Option<String>, facts: Vec<(&'static str, String)>, warnings: Vec<String> }

fn details_view(details: &Details) -> DetailsView {
    let (components, components_error) = match &details.components {
        Ok(components) => (Some(components.iter().map(|c| ComponentView { kind: component_id(c.kind), label: c.kind.label(), name: c.name.clone() }).collect()), None),
        Err(error) => (None, Some(error.clone())),
    };
    DetailsView { components, components_error, facts: details.facts.clone(), warnings: details.warnings.clone() }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginView {
    id: String,
    name: String,
    catalog: Option<String>,
    version: Option<String>,
    scope: Option<String>,
    description: Option<String>,
    publisher: Option<String>,
    homepage: Option<String>,
    source: Option<String>,
    installed: &'static str,
    details: Option<DetailsView>,
    capabilities: Vec<CapabilityView>,
}

fn plugin_view(id: &str, plugin: &Plugin) -> PluginView {
    PluginView {
        id: plugin.id.clone(), name: plugin.name.clone(), catalog: plugin.catalog.clone(), version: plugin.version.clone(), scope: plugin.scope.clone(),
        description: plugin.description.clone(), publisher: plugin.publisher.clone(), homepage: plugin.homepage.clone(),
        source: plugin.source.as_ref().map(ToString::to_string),
        installed: match plugin.installed {
            Installed::No => "no",
            Installed::Yes { enabled: Some(true) } => "enabled",
            Installed::Yes { enabled: Some(false) } => "disabled",
            Installed::Yes { enabled: None } => "installed",
        },
        details: plugin.native_details.as_ref().map(details_view),
        capabilities: capabilities(id, Some(plugin)),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListingView { harness: &'static str, label: String, cwd: String, rows: Vec<PluginView>, notices: Vec<String>, capabilities: Vec<CapabilityView> }

/// Read one harness's installed plugins or its available catalogs for the project's folder.
#[napi]
pub(crate) async fn tools_plugins(data_dir: String, harness: String, project: String, available: bool) -> Result<String> {
    let id = plugin_harness(&harness)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let (cwd, program) = blocking(move || {
        let cwd = plugin_cwd(&lease, &project)?;
        Ok((cwd, program(&load_config(lease.data_dir())?, id)))
    }).await?;
    let listing = if available { harness::available(id, &program, &cwd).await } else { harness::installed(id, &program, &cwd).await };
    let view = ListingView {
        harness: id, label: harness_label(id).to_owned(), cwd: cwd.display().to_string(),
        rows: listing.rows.iter().map(|plugin| plugin_view(id, plugin)).collect(), notices: listing.notices.clone(),
        capabilities: capabilities(id, None),
    };
    runtime.listings.locked().insert((id, available), (cwd, listing));
    encode(view)
}

fn find_plugin(listings: &Listings, id: &'static str, cwd: &Path, plugin: &str, scope: Option<&str>) -> Option<Plugin> {
    [false, true].into_iter().filter_map(|available| listings.get(&(id, available)).filter(|(at, _)| at == cwd))
        .flat_map(|(_, listing)| listing.rows.iter())
        .find(|row| row.id == plugin && row.scope.as_deref() == scope).cloned()
}

fn plugin_text(value: &str) -> Result<()> { if text(value, 1024) { Ok(()) } else { Err(invalid("Invalid plugin name")) } }

#[napi]
pub(crate) async fn tools_plugin_details(data_dir: String, harness: String, project: String, plugin: String, scope: Option<String>) -> Result<String> {
    let id = plugin_harness(&harness)?;
    plugin_text(&plugin)?;
    if let Some(scope) = &scope { plugin_text(scope)?; }
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let cwd = blocking(move || plugin_cwd(&lease, &project)).await?;
    let row = find_plugin(&runtime.listings.locked(), id, &cwd, &plugin, scope.as_deref()).ok_or_else(|| Error::from_reason("Refresh the plugins and try again"))?;
    let details = match &row.native_details { Some(details) => details.clone(), None => harness::details(id, &row).await };
    encode(details_view(&details))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionRequest { harness: String, kind: String, target: String, scope: Option<String> }

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewView { id: u64, harness: String, label: String, kind: &'static str, title: &'static str, command: String, cwd: String, effects: Vec<String>, warnings: Vec<String> }

fn plugin_action(request: ActionRequest) -> Result<PluginAction> {
    let harness = plugin_harness(&request.harness)?;
    let kind = match request.kind.as_str() {
        "addMarketplace" => ActionKind::AddMarketplace,
        "install" => ActionKind::Install,
        "update" => ActionKind::Update,
        "remove" => ActionKind::Remove,
        "enable" => ActionKind::Enable,
        "disable" => ActionKind::Disable,
        _ => return Err(invalid("Invalid plugin action")),
    };
    let target = request.target.trim().to_owned();
    plugin_text(&target)?;
    if let Some(scope) = &request.scope { plugin_text(scope)?; }
    Ok(PluginAction { harness: harness.to_owned(), kind, target, scope: request.scope })
}

/// Plan a native plugin action without running it. The plan replaces any earlier one.
#[napi]
pub(crate) async fn tools_plugin_preview(data_dir: String, project: String, action: String) -> Result<String> {
    let action = plugin_action(decode(&action)?)?;
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    if runtime.running.load(Ordering::Acquire) { return Err(Error::from_reason("Another plugin action is running")); }
    let acting = action.harness.clone();
    let (cwd, program) = blocking(move || {
        let cwd = plugin_cwd(&lease, &project)?;
        Ok((cwd, program(&load_config(lease.data_dir())?, &acting)))
    }).await?;
    let row = (action.harness == AGY && action.kind != ActionKind::Install)
        .then(|| find_plugin(&runtime.listings.locked(), AGY, &cwd, &action.target, action.scope.as_deref())).flatten();
    let preview = harness::preview_with_row(action, &program, &cwd, row).map_err(Error::from_reason)?;
    let id = runtime.next();
    let planned = preview.action();
    let view = PreviewView {
        id, harness: planned.harness.clone(), label: harness_label(&planned.harness).to_owned(), kind: action_id(planned.kind), title: planned.kind.label(),
        command: preview.command(), cwd: preview.cwd().display().to_string(), effects: preview.effects().to_vec(), warnings: preview.warnings().to_vec(),
    };
    let mut plans = runtime.preview.locked();
    let now = Instant::now();
    plans.retain(|_, (at, _)| now.duration_since(*at) < PREVIEW_TTL);
    plans.insert(id, (now, preview));
    while plans.len() > MAX_PLANS {
        let Some(oldest) = plans.keys().next().copied() else { break };
        plans.remove(&oldest);
    }
    drop(plans);
    encode(view)
}

#[napi]
pub(crate) async fn tools_plugin_cancel(data_dir: String, id: u32) -> Result<()> {
    let lease = Lease::acquire(data_dir).await?;
    lease.tools().preview.locked().remove(&u64::from(id));
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OutcomeView { harness: String, ok: bool, summary: String, code: Option<i32>, stderr: String, reload: Option<String> }

struct Running<'a>(&'a AtomicBool);
impl Drop for Running<'_> { fn drop(&mut self) { self.0.store(false, Ordering::Release); } }

/// Run the planned action (no shell). The host has already asked the user to confirm its command.
#[napi]
pub(crate) async fn tools_plugin_run(data_dir: String, id: u32) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let runtime = lease.tools();
    let config = load_config(lease.data_dir())?;
    drop(lease);
    let preview = {
        if runtime.running.load(Ordering::Acquire) { return Err(Error::from_reason("Another plugin action is running")); }
        let planned = runtime.preview.locked().remove(&u64::from(id));
        match planned {
            Some((at, preview)) if at.elapsed() < PREVIEW_TTL => preview,
            Some(_) => return Err(Error::from_reason("Plan the plugin action again")),
            None => return Err(Error::from_reason("Plan the plugin action again")),
        }
    };
    if runtime.running.swap(true, Ordering::AcqRel) { return Err(Error::from_reason("Another plugin action is running")); }
    let _running = Running(&runtime.running);
    if preview.action().harness == AGY && harness::agy_executable(&program(&config, AGY)).as_deref() != Ok(preview.program()) {
        return Err(Error::from_reason("The Antigravity executable changed. Plan the action again."));
    }
    let outcome = harness::run(preview).await;
    runtime.listings.locked().retain(|(harness, _), _| *harness != outcome.action.harness);
    encode(OutcomeView { harness: outcome.action.harness, ok: outcome.ok, summary: outcome.summary, code: outcome.code, stderr: outcome.stderr, reload: outcome.reload })
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
