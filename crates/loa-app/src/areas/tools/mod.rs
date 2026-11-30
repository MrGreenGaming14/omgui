//! Tools: the Tools panel tab (built in tools, MCP servers, Remote hosts, what each peer may use, per project
//! toggles), the tools every session gets (registered MCP servers, the app-hosted `remote` server, the omp tools
//! bridge for other harnesses) and the Remote shell tab.

mod page;
mod remote;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iced::{Element, Font, Subscription, Task};
use loa_bus::SessionId;
use loa_contracts::harness::{Answer, McpServerSpec, McpTransport, SessionConfig};
use loa_contracts::tools::ToolSpec;
use loa_core::{Dom, ElementKind, NodeId, attr};
use loa_mcp::bridge::{self, OmpBridgeConfig};
use loa_mcp::import::{self, Found, ImportReport, Outcome};
use loa_mcp::{Registry, Status};
use loa_remote::{AuditRecord, OpenSshCli, PromptView, RemoteHttp, RemoteServiceConfig};
use loa_settings::app::{ProjectSettings, RemoteHost};
use loa_trust::{Action, Resource};

use self::page::Draft;
use self::remote::Remote;
use crate::area::{Area, AreaCommand, Ctx, Listed, PanelTab, Request, Target, perform};
use crate::kit::icons::Icon;
use crate::runtime::session::SessionEvent;
use crate::terminal;
use crate::view::panel::ToolInfo;
use crate::watch::{PtrKey, watch};

/// Ids of the Tools panel tab and of the Remote shell tab (terminals on Remote hosts).
const TAB: &str = "tools";
const SHELL_TAB: &str = "remote-shell";
/// The harness whose built in tools the app can list, and which serves them to the other harnesses (the bridge).
const OMP: &str = "omp";
/// Prefix of the tools surface servers expose.
const SURFACE_TOOL: &str = "surface_";

/// Whether `decision` is a card the `remote` server raised, answered by this area rather than the harness.
pub fn is_remote_decision(dom: &Dom, decision: NodeId) -> bool {
    dom.get(decision).is_some_and(|node| {
        node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID).is_some_and(|id| id.starts_with(remote::REQUEST_PREFIX))
    })
}

/// A value moved through a message by reference.
pub struct Shared<T>(pub Arc<T>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self { Self(Arc::clone(&self.0)) }
}

impl<T> std::fmt::Debug for Shared<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(std::any::type_name::<T>()) }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Builtin,
    Servers,
    Hosts,
    Peers,
}

/// A tool for toggles and grants: `server` is empty for a harness or app tool.
pub type ToolId = (String, String);

/// A server as listed: registered ones from the manager, app hosted ones (`remote`, `omp`) built here.
#[derive(Clone, Debug)]
pub struct Server {
    pub name: String,
    pub transport: McpTransport,
    pub status: Status,
    /// App hosted: runs with the app, can't be removed and has no run controls.
    pub hosted: bool,
    /// Its tools are `surface_*` tools.
    pub surface: bool,
    pub tools: Vec<ToolInfo>,
}

/// A peer and what its live grants let it have the agent use: every built in tool, and these server tools.
#[derive(Clone, Debug)]
pub struct Peer {
    pub key: String,
    pub name: String,
    pub builtin: bool,
    pub tools: BTreeSet<ToolId>,
}

/// An import candidate: the scan entry, picked, and how importing it went.
#[derive(Clone, Debug)]
pub struct Import {
    pub found: Found,
    pub selected: bool,
    pub outcome: Option<Outcome>,
}

/// The host whose limits are being edited, the add-path input and why it was refused.
#[derive(Clone, Debug)]
pub struct Limits {
    pub alias: String,
    pub host: RemoteHost,
    pub path: String,
    pub error: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerAction {
    Start,
    Stop,
    Restart,
    Remove,
}

#[derive(Clone, Debug)]
pub enum Message {
    Section(Section),
    Filter(String),
    Project(String),
    /// Turn these tools on or off in the selected project.
    Toggle(Vec<ToolId>, bool),
    ServerToggled(String),
    Server(String, ServerAction),
    /// `true` selects the server form, `false` the host form; `FormKind(true)` selects HTTP.
    FormOpen(bool),
    FormKind(bool),
    FormEdit(bool, &'static str, String),
    FormSubmit(bool),
    FormCancel(bool),
    ImportScan,
    ImportSelect(usize, bool),
    ImportSubmit,
    ImportClose,
    ImportSshHosts,
    RemoveHost(String),
    EditLimits(String),
    /// Read only, commands, auto approve.
    Limit(usize, bool),
    LimitPath(String),
    AddPath,
    RemovePath(usize),
    SaveLimits,
    CancelLimits,
    OpenShell(String),
    ShowAudit(String),
    CloseAudit,
    /// A Remote host question answered from the panel with a card option.
    AnswerPrompt(u64, &'static str),
    PeerFilter(Option<String>),
    /// Open or close a block (tool group, server tools, hosts, `<key>:all` previews) by key.
    Block(String, bool),
    Expand(ToolId),
    /// Show the Tools tab (the sidebar's Tools button).
    Open,
    /// A remote host question's card in a session was answered.
    AnswerDecision { session: SessionId, decision: NodeId, answer: Answer },
    ServersOpened(Result<Shared<Registry>, String>),
    RemoteServing(Result<Arc<RemoteHttp>, String>),
    HarnessTools(Result<Vec<ToolInfo>, String>),
    ServersChanged,
    PromptsChanged,
    /// The `.claude`, `.cursor` and `.codex` configs were read.
    Scanned { found: Vec<Found>, errors: Vec<String> },
    Imported(Result<ImportReport, String>),
    Audit { host: String, result: Result<Vec<AuditRecord>, String> },
    /// A server action finished: a notice, or the error.
    Done(Result<Option<String>, String>),
    Terminal(terminal::Message),
}

pub struct State {
    section: Section,
    filter: String,
    query: String,
    /// Project the toggles apply to, its settings, and the projects to choose from.
    project: Option<String>,
    settings: ProjectSettings,
    projects: Vec<String>,
    mcp: loa_mcp::Manager,
    /// The servers of the central config, once loaded.
    registry: Option<Arc<Registry>>,
    servers: Vec<Server>,
    pub(crate) remote: Remote,
    home: PathBuf,
    ssh: Arc<OpenSshCli>,
    omp_tools: Option<Result<Vec<ToolInfo>, String>>,
    omp_loading: bool,
    imports: Option<Vec<Import>>,
    scanning: bool,
    hosts: BTreeMap<String, RemoteHost>,
    server_form: Option<Draft>,
    host_form: Option<Draft>,
    limits: Option<Limits>,
    audit: Option<(String, Vec<AuditRecord>)>,
    prompts: Vec<PromptView>,
    peers: Vec<Peer>,
    peer_filter: Option<String>,
    open_blocks: HashMap<String, bool>,
    expanded: Option<ToolId>,
    terminal: terminal::State,
}

impl State {
    /// The harness the Built in section describes: the active session's, else the one new sessions start on.
    fn harness_id(ctx: &Ctx) -> Option<&str> {
        ctx.runtime.sessions().active().and_then(|session| session.harness_id()).or(ctx.runtime.sessions().harness.as_deref())
    }

    /// The omp executable, when omp runs here.
    fn omp(ctx: &Ctx) -> Option<PathBuf> {
        ctx.runtime.harnesses().runnable(OMP)?;
        Some(ctx.runtime.harnesses().get(OMP).and_then(|harness| harness.executable.clone()).unwrap_or_else(|| PathBuf::from(OMP)))
    }

    fn load_omp_tools(&mut self, ctx: &Ctx) -> Task<Message> {
        if self.omp_loading || self.omp_tools.is_some() || Self::harness_id(ctx) != Some(OMP) {
            return Task::none();
        }
        let Some(program) = Self::omp(ctx) else { return Task::none() };
        self.omp_loading = true;
        let mut config = OmpBridgeConfig::new(ctx.runtime.cwd(), ctx.services.storage.dirs.data.join("omp-bridge").join("tools"));
        config.program = program;
        perform(
            async move { bridge::list_omp_tools(&config).await.map(|tools| tools.into_iter().map(|(name, about)| ToolInfo::new(name, short(&about))).collect()) },
            Message::HarnessTools,
        )
    }

    /// Lists the app hosted servers (`remote`, the omp bridge) and every registered one, and what each peer may use.
    fn refresh_servers(&mut self, ctx: &mut Ctx) {
        let (status, url) = match &self.remote.http {
            Some(Ok(http)) => (Status::Running, http.url().to_owned()),
            Some(Err(error)) => (Status::Error(error.clone()), String::new()),
            None => (Status::Starting, String::new()),
        };
        let tools = self.remote.tools.iter().map(|spec| ToolInfo::new(spec.name.clone(), short(&spec.description))).collect();
        let remote = Server { name: loa_remote::SERVER_NAME.to_owned(), transport: McpTransport::Http { url, headers: Default::default() }, status, hosted: true, surface: false, tools };
        let described = self.omp_tools.as_ref().and_then(|tools| tools.as_ref().ok());
        let about = |name: &str| described.and_then(|tools| tools.iter().find(|tool| tool.name == name)).map_or_else(|| format!("omp's `{name}` tool"), |tool| tool.description.clone());
        let command = std::env::current_exe().map_or_else(|_| "loa-app".to_owned(), |exe| exe.display().to_string());
        let omp = Server {
            name: bridge::SERVER_NAME.to_owned(),
            transport: McpTransport::Stdio { command, args: vec!["omp-bridge".to_owned()], env: Default::default() },
            status: if Self::omp(ctx).is_some() { Status::Running } else { Status::Error("omp isn't installed".to_owned()) },
            hosted: true,
            surface: false,
            tools: bridge::DEFAULT_TOOLS.iter().map(|name| ToolInfo::new(*name, about(name))).collect(),
        };
        self.servers = vec![remote, omp];
        self.servers.extend(self.mcp.view(&loa_mcp::allow_all).into_iter().map(|view| Server {
            surface: view.tools.iter().any(|tool| tool.tool.name.starts_with(SURFACE_TOOL)),
            tools: view.tools.iter().map(|tool| ToolInfo::new(tool.tool.name.to_string(), short(tool.tool.description.as_deref().unwrap_or_default()))).collect(),
            name: view.spec.name.clone(),
            transport: loa_mcp::transport(&view.spec),
            status: view.status,
            hosted: false,
        }));
        match ctx.services.node.grants.issued() {
            Ok(issued) => self.peers = peers(&issued, &self.servers, &self.hosts, loa_core::now_ms()),
            Err(error) => {
                self.peers.clear();
                ctx.notify(format!("Can't read the grants: {error}"));
            }
        }
        self.peer_filter = self.peer_filter.take().filter(|key| self.peers.iter().any(|peer| &peer.key == key));
    }

    /// The project selector and the settings of the selected project.
    fn refresh_projects(&mut self, ctx: &Ctx) {
        let config = ctx.services.storage.config.load().unwrap_or_default();
        let mut ids: BTreeSet<String> = config.projects.keys().cloned().collect();
        ids.extend(ctx.runtime.project().map(str::to_owned));
        ids.remove("");
        self.project = self.project.take().filter(|id| ids.contains(id));
        self.settings = config.project(self.project.as_deref().unwrap_or_default());
        self.projects = ids.into_iter().collect();
    }

    /// Rebuilds the `remote` server's hosts from the central config and `~/.ssh/config`.
    fn reload_hosts(&mut self, ctx: &mut Ctx) {
        let Some(entries) = ctx.read_config("Remote hosts").map(|config| config.remote_hosts) else { return };
        let (hosts, failed) = loa_remote::load(&entries, &self.ssh);
        self.remote.service.hosts().replace_all(hosts);
        self.hosts = entries;
        if !failed.is_empty() {
            let failed: Vec<String> = failed.iter().map(|(name, error)| format!("{name}: {error}")).collect();
            ctx.notify(format!("Some Remote hosts can't be reached as configured: {}", failed.join("; ")));
        }
    }

    /// Changes the Remote hosts table of the central config with `change` (re-read right before saving), then
    /// reloads the hosts.
    fn edit_hosts(&mut self, ctx: &mut Ctx, change: impl FnOnce(&mut BTreeMap<String, RemoteHost>) -> Option<String>) {
        if let Some(notice) = ctx.edit_config("Remote hosts", |config| change(&mut config.remote_hosts)) {
            if let Some(notice) = notice {
                ctx.notify(notice);
            }
            self.reload_hosts(ctx);
        }
        self.refresh_servers(ctx);
    }

    /// Turns `tools` on or off in the selected project and saves it; the page shows what is stored.
    fn set_tools(&mut self, tools: &[ToolId], enabled: bool, ctx: &mut Ctx) {
        if tools.is_empty() { return }
        let project = self.project.as_deref().unwrap_or_default();
        ctx.edit_config("tool toggles", |config| {
            let settings = config.projects.entry(project.to_owned()).or_default();
            for (server, tool) in tools {
                let off = if server.is_empty() { &mut settings.disabled_tools } else { settings.disabled_mcp_tools.entry(server.clone()).or_default() };
                if enabled {
                    off.remove(tool);
                } else {
                    off.insert(tool.clone());
                }
            }
            settings.disabled_mcp_tools.retain(|_, off| !off.is_empty());
        });
        self.refresh_projects(ctx);
    }

    /// Whether `tool` is on in the selected project.
    fn enabled(&self, (server, tool): &ToolId) -> bool {
        if server.is_empty() { !self.settings.disabled_tools.contains(tool) } else { self.settings.mcp_tool_enabled(server, tool) }
    }

    /// The registry, or a notice that it is still loading.
    fn registry(&self, ctx: &mut Ctx) -> Option<Arc<Registry>> {
        if self.registry.is_none() {
            ctx.notify("The MCP servers are still loading");
        }
        self.registry.clone()
    }

    /// Opens the Tools tab on `section` with fresh lists.
    fn show(&mut self, section: Section, ctx: &mut Ctx) -> Task<Message> {
        self.section = section;
        ctx.open_tab(TAB);
        self.refresh_servers(ctx);
        self.refresh_projects(ctx);
        self.load_omp_tools(ctx)
    }

    /// Opens a shell on Remote host `host` in the Remote shell tab.
    fn open_shell(&mut self, host: String, ctx: &mut Ctx) -> Task<Message> {
        ctx.open_tab(SHELL_TAB);
        self.terminal.open(terminal::Target::Remote { host }).1.map(Message::Terminal)
    }

    fn scan(&mut self, ctx: &Ctx) -> Task<Message> {
        (self.imports, self.scanning) = (Some(Vec::new()), true);
        let files = import::defaults(&self.home, Some(ctx.runtime.cwd()));
        Task::perform(
            async move {
                let (found, errors) = match tokio::task::spawn_blocking(move || import::scan(&files)).await {
                    Ok(scan) => scan,
                    Err(error) => return (Vec::new(), vec![error.to_string()]),
                };
                let mut notes: Vec<String> = errors.iter().map(|error| format!("{}: {}", error.file.display(), error.message)).collect();
                notes.extend(found.iter().filter_map(|entry| entry.spec.as_ref().err().map(|reason| format!("{} in {}: {reason}", entry.name, entry.file.display()))));
                (found, notes)
            },
            |(found, errors)| Message::Scanned { found, errors },
        )
    }

    fn import_ssh_hosts(&mut self, ctx: &mut Ctx) -> Task<Message> {
        let ssh = Arc::clone(&self.ssh);
        self.edit_hosts(ctx, |entries| {
            Some(match loa_remote::import_aliases(entries, &ssh).len() {
                0 => "No new hosts in ~/.ssh/config".to_owned(),
                n => format!("Imported {n} hosts from ~/.ssh/config, read only until you open their limits"),
            })
        });
        Task::none()
    }

    /// The `omp` bridge for a session of another harness: omp's tools minus the ones the project switched off,
    /// with its state under the session's own directory.
    fn bridge_spec(config: &SessionConfig, settings: &ProjectSettings, ctx: &Ctx) -> Option<McpServerSpec> {
        let (program, exe) = (Self::omp(ctx)?, std::env::current_exe().ok()?);
        let mut bridge = OmpBridgeConfig::new(config.cwd.clone(), ctx.services.storage.dirs.data.join("omp-bridge").join(&config.session_id));
        bridge.program = program;
        bridge.tools.retain(|tool| settings.mcp_tool_enabled(bridge::SERVER_NAME, tool));
        (!bridge.tools.is_empty()).then(|| bridge.session_spec(&exe, &["omp-bridge"]))
    }

    /// The settings of the project a session runs in.
    fn session_settings(config: &SessionConfig, ctx: &Ctx) -> ProjectSettings {
        let project = config.project.as_deref().or_else(|| ctx.runtime.project()).unwrap_or_default();
        ctx.services.storage.config.load().unwrap_or_default().project(project)
    }
}

/// The first line of a tool's description, shortened for a list row.
fn short(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    match line.char_indices().nth(160) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

/// Per peer, the tools its live grants let it have the agent use, as the grant checks decide them: every tool needs
/// drive on a session (or a turn, project, future sessions); `remote` tools also need an SSH grant on a known host
/// (exec for `remote_bash`, read for the others); `surface_*` tools need a grant on a surface of their server (view
/// for `surface_screenshot`, drive otherwise).
fn peers(issued: &[loa_trust::IssuedRecord], servers: &[Server], hosts: &BTreeMap<String, RemoteHost>, now_ms: i64) -> Vec<Peer> {
    let mut scopes: BTreeMap<String, Vec<&loa_trust::Scope>> = BTreeMap::new();
    for record in issued {
        let live = record.revoked_ms.is_none() && record.until_ms.is_none_or(|until| until > now_ms);
        if let (true, Some(granted)) = (live, &record.scopes) {
            scopes.entry(record.holder.to_string()).or_default().extend(granted);
        }
    }
    scopes
        .into_iter()
        .map(|(key, scopes)| {
            let may = |action: Action, resource: &dyn Fn(&Resource) -> bool| scopes.iter().any(|scope| scope.actions.contains(&action) && resource(&scope.resource));
            let builtin = may(Action::Drive, &|resource| {
                matches!(resource, Resource::Session { .. } | Resource::Prompt { .. } | Resource::Project { .. } | Resource::FutureSessions { .. })
            });
            let tools = servers.iter().filter(|_| builtin).flat_map(|server| server.tools.iter().map(move |tool| (server, tool))).filter(|(server, tool)| {
                if server.name == loa_trust::REMOTE_SERVER {
                    let action = if tool.name == loa_remote::REMOTE_BASH { Action::Exec } else { Action::Read };
                    may(action, &|resource| matches!(resource, Resource::Ssh { host } if hosts.contains_key(host)))
                } else if tool.name.starts_with(SURFACE_TOOL) {
                    let action = if tool.name == "surface_screenshot" { Action::View } else { Action::Drive };
                    let prefix = format!("surface://{}/", server.name);
                    may(action, &|resource| matches!(resource, Resource::Surface { uri } if uri.starts_with(&prefix)))
                } else {
                    true
                }
            });
            let tools = tools.map(|(server, tool)| (server.name.clone(), tool.name.clone())).collect();
            Peer { name: key[..key.len().min(8)].to_owned(), key, builtin, tools }
        })
        .collect()
}

impl Area for State {
    const ID: &'static str = "tools";
    const COMMANDS: &'static [AreaCommand<Self>] = &[
        AreaCommand::<Self>::new("tools.servers", "MCP servers", "Tools", |state, _, ctx| state.show(Section::Servers, ctx)),
        AreaCommand::<Self>::new("tools.add-server", "Add MCP server", "Tools", |state, _, ctx| {
            state.server_form.get_or_insert_with(|| Draft::new(true));
            state.show(Section::Servers, ctx)
        }),
        AreaCommand::<Self>::new("tools.import-servers", "Import MCP servers from .claude, .cursor, .codex", "Tools", |state, _, ctx| {
            let task = state.show(Section::Servers, ctx);
            Task::batch([task, state.scan(ctx)])
        }),
        AreaCommand::<Self>::new("tools.hosts", "Remote hosts", "Tools", |state, _, ctx| state.show(Section::Hosts, ctx)),
        AreaCommand::<Self>::new("tools.import-hosts", "Import Remote hosts from ~/.ssh/config", "Tools", |state, _, ctx| {
            let task = state.show(Section::Hosts, ctx);
            Task::batch([task, state.import_ssh_hosts(ctx)])
        }),
        AreaCommand::<Self>::new("tools.shell.", "", "Tools", |state, host, ctx| state.open_shell(host.to_owned(), ctx)).listed(Listed::Each(|_, ctx| {
            let hosts: Vec<String> = ctx.services.storage.config.load().map(|config| config.remote_hosts.into_keys().collect()).unwrap_or_default();
            hosts.into_iter().map(|host| (host.clone(), format!("Open a shell on {host}"))).collect()
        })),
    ];

    type Message = Message;

    fn new(ctx: &mut Ctx) -> (Self, Task<Message>) {
        let home = loa_util::fs::home().unwrap_or_else(|| PathBuf::from("/"));
        let (remote, warning) = Remote::new(&ctx.services.storage.dirs.data, RemoteServiceConfig::from_home(&home));
        if let Some(warning) = warning {
            ctx.notify(warning);
        }
        let metrics = terminal::canvas::Metrics::measure(Font::MONOSPACE, crate::kit::theme::text_size(crate::kit::theme::TextRole::Mono));
        let terminal = terminal::State::new(metrics, terminal::LocalShell::login_shell(ctx.runtime.cwd())).with_remote(Arc::clone(&remote.service));
        let mut state = Self {
            section: Section::Builtin,
            query: String::new(),
            filter: String::new(),
            project: ctx.runtime.project().map(str::to_owned),
            settings: ProjectSettings::default(),
            projects: Vec::new(),
            mcp: ctx.services.node.mcp.clone(),
            registry: None,
            servers: Vec::new(),
            remote,
            ssh: Arc::new(OpenSshCli::new(home.join(".ssh").join("config"))),
            home,
            omp_tools: None,
            omp_loading: false,
            imports: None,
            scanning: false,
            hosts: BTreeMap::new(),
            server_form: None,
            host_form: None,
            limits: None,
            audit: None,
            prompts: Vec::new(),
            peers: Vec::new(),
            peer_filter: None,
            open_blocks: HashMap::new(),
            expanded: None,
            terminal,
        };
        state.reload_hosts(ctx);
        state.refresh_projects(ctx);
        let harness = state.load_omp_tools(ctx);
        state.refresh_servers(ctx);
        let (store, manager) = (ctx.services.storage.config.clone(), state.mcp.clone());
        let open = perform(async move { Registry::open(store, manager).await.map(|registry| Shared(Arc::new(registry))) }, Message::ServersOpened);
        let tools = state.remote.tools.clone();
        let serve = perform(async move { RemoteHttp::start(tools).await.map(Arc::new) }, Message::RemoteServing);
        (state, Task::batch([open, serve, harness]))
    }

    fn update(&mut self, message: Message, ctx: &mut Ctx) -> Task<Message> {
        match message {
            Message::Section(section) => {
                self.section = section;
                return self.load_omp_tools(ctx);
            }
            Message::Filter(filter) => (self.query, self.filter) = (filter.trim().to_lowercase(), filter),
            Message::Project(project) => {
                self.project = Some(project);
                self.refresh_projects(ctx);
            }
            Message::Toggle(tools, on) => self.set_tools(&tools, on, ctx),
            Message::ServerToggled(name) => {
                let Some(server) = self.servers.iter().find(|server| server.name == name) else { return Task::none() };
                let ids: Vec<ToolId> = server.tools.iter().map(|tool| (name.clone(), tool.name.clone())).collect();
                let on = !ids.iter().all(|id| self.enabled(id));
                self.set_tools(&ids, on, ctx);
            }
            Message::Server(name, action) => {
                let hosted = self.servers.iter().any(|server| server.name == name && server.hosted);
                let Some(registry) = self.registry(ctx).filter(|_| !hosted || action != ServerAction::Remove) else { return Task::none() };
                return perform(
                    async move {
                        let result = match action {
                            ServerAction::Start => registry.set_enabled(&name, true).await,
                            ServerAction::Stop => registry.set_enabled(&name, false).await,
                            ServerAction::Restart => registry.manager().restart(&name).await,
                            ServerAction::Remove => registry.remove(&name).await,
                        };
                        result.map(|()| None).map_err(|error| format!("{name}: {error}"))
                    },
                    Message::Done,
                );
            }
            Message::FormOpen(server) => {
                let form = if server { &mut self.server_form } else { &mut self.host_form };
                form.get_or_insert_with(|| Draft::new(server));
            }
            Message::FormKind(http) => self.server_form.iter_mut().for_each(|form| form.http = http),
            Message::FormEdit(server, key, value) => {
                if let Some(form) = if server { &mut self.server_form } else { &mut self.host_form } {
                    form.errors.remove(key);
                    form.values.insert(key, value);
                }
            }
            Message::FormSubmit(true) => {
                let names = self.servers.iter().map(|server| server.name.as_str());
                let Some(spec) = self.server_form.as_mut().and_then(|form| form.submit(page::server_spec(form, names))) else { return Task::none() };
                let Some(registry) = self.registry(ctx) else { return Task::none() };
                self.server_form = None;
                ctx.notify(format!("Connecting to {}…", spec.name));
                return Task::perform(
                    async move {
                        let name = spec.name.clone();
                        registry.add(spec).await
                            .map(|tools| Some(format!("Added {name} with {} tools", tools.len())))
                            .map_err(|error| format!("Can't add {name}: {error}"))
                    },
                    Message::Done,
                );
            }
            Message::FormSubmit(false) => {
                let Some((alias, host)) = self.host_form.as_mut().and_then(|form| form.submit(page::host(form, &self.hosts))) else { return Task::none() };
                self.host_form = None;
                self.edit_hosts(ctx, |entries| {
                    entries.insert(alias, host);
                    None
                });
            }
            Message::FormCancel(server) => *(if server { &mut self.server_form } else { &mut self.host_form }) = None,
            Message::ImportScan => return self.scan(ctx),
            Message::ImportSelect(index, on) => {
                if let Some(import) = self.imports.as_mut().and_then(|rows| rows.get_mut(index)) { import.selected = on; }
            }
            Message::ImportSubmit => {
                let picked: Vec<Found> = self.imports.iter().flatten().filter(|import| import.selected).map(|import| import.found.clone()).collect();
                let Some(registry) = self.registry(ctx).filter(|_| !picked.is_empty()) else { return Task::none() };
                return perform(async move { registry.import_found(picked).await }, Message::Imported);
            }
            Message::ImportClose => (self.imports, self.scanning) = (None, false),
            Message::ImportSshHosts => return self.import_ssh_hosts(ctx),
            Message::RemoveHost(alias) => {
                self.limits = self.limits.take().filter(|limits| limits.alias != alias);
                self.edit_hosts(ctx, |entries| {
                    entries.remove(&alias);
                    None
                });
                let service = Arc::clone(&self.remote.service);
                return Task::future(async move { service.disconnect(&alias).await }).discard();
            }
            Message::EditLimits(alias) => {
                self.limits = self.hosts.get(&alias).map(|host| Limits { host: host.clone(), alias, path: String::new(), error: None });
            }
            Message::Limit(index, on) => {
                if let Some(limits) = &mut self.limits {
                    *[&mut limits.host.read_only, &mut limits.host.commands, &mut limits.host.auto_approve][index.min(2)] = on;
                }
            }
            Message::LimitPath(path) => {
                if let Some(limits) = &mut self.limits { (limits.path, limits.error) = (path, None); }
            }
            Message::AddPath => self.limits.iter_mut().for_each(page::add_path),
            Message::RemovePath(index) => {
                if let Some(limits) = self.limits.as_mut().filter(|limits| index < limits.host.allowed_paths.len()) {
                    limits.host.allowed_paths.remove(index);
                }
            }
            Message::SaveLimits => {
                let Some(Limits { alias, host, .. }) = self.limits.take() else { return Task::none() };
                self.edit_hosts(ctx, |entries| match entries.get_mut(&alias) {
                    Some(entry) => {
                        (entry.allowed_paths, entry.read_only, entry.commands, entry.auto_approve) = (host.allowed_paths, host.read_only, host.commands, host.auto_approve);
                        None
                    }
                    None => Some(format!("{alias} isn't a Remote host")),
                });
            }
            Message::CancelLimits => self.limits = None,
            Message::OpenShell(host) => return self.open_shell(host, ctx),
            Message::ShowAudit(host) => {
                self.audit = Some((host.clone(), Vec::new()));
                return Task::perform(self.remote.audit(host.clone()), move |result| Message::Audit { host: host.clone(), result });
            }
            Message::CloseAudit => self.audit = None,
            Message::AnswerPrompt(id, value) => {
                self.prompts.retain(|prompt| prompt.id != id);
                if !self.remote.answer(id, value, ctx) {
                    ctx.notify("That remote host question is no longer waiting");
                }
            }
            Message::PeerFilter(key) => self.peer_filter = key,
            Message::Block(key, open) => { self.open_blocks.insert(key, open); }
            Message::Expand(tool) => self.expanded = (self.expanded.as_ref() != Some(&tool)).then_some(tool),
            Message::Open => return self.show(self.section, ctx),
            Message::AnswerDecision { session, decision, answer } => {
                let result = self.remote.answer_card(&session, decision, &answer, ctx);
                if let Err(error) = &result {
                    ctx.notify(error.clone());
                }
                let answered = crate::areas::decisions::Message::Answered { session: session.to_string(), decision, result };
                ctx.request(Request::Forward(Box::new(crate::app::Message::area(answered))));
            }
            Message::ServersOpened(Ok(Shared(registry))) => {
                self.registry = Some(registry);
                self.refresh_servers(ctx);
            }
            Message::ServersOpened(Err(error)) => ctx.notify(format!("Can't load the MCP servers: {error}")),
            Message::RemoteServing(result) => {
                if let Err(error) = &result {
                    ctx.notify(format!("The remote server can't serve MCP clients: {error}"));
                }
                self.remote.http = Some(result);
                self.refresh_servers(ctx);
            }
            Message::HarnessTools(result) => {
                self.omp_loading = false;
                self.omp_tools = Some(result);
                self.refresh_servers(ctx);
            }
            Message::ServersChanged => self.refresh_servers(ctx),
            Message::PromptsChanged => {
                const WAITING: &str = "Remote host question waiting: ";
                let (prompts, new) = self.remote.sync(ctx);
                if let Some(prompt) = prompts.last().filter(|_| new) {
                    ctx.notify(format!("{WAITING}{}", remote::title(&prompt.prompt)));
                    self.section = Section::Hosts;
                    ctx.open_tab(TAB);
                } else if prompts.is_empty() && ctx.notice().is_some_and(|notice| notice.starts_with(WAITING)) {
                    // Every question is answered or cancelled: the notice is stale.
                    ctx.clear_notice();
                }
                self.prompts = prompts;
            }
            Message::Scanned { found, errors } => {
                let names: BTreeSet<&str> = self.servers.iter().map(|server| server.name.as_str()).collect();
                let usable = found.into_iter().filter(|entry| entry.spec.is_ok());
                self.imports = Some(usable.map(|found| Import { selected: !names.contains(found.name.as_str()), found, outcome: None }).collect());
                self.scanning = false;
                if !errors.is_empty() {
                    ctx.notify(format!("Some entries can't be imported: {}", errors.join("; ")));
                }
            }
            Message::Imported(Ok(report)) => {
                for entry in report.entries {
                    let import = self.imports.iter_mut().flatten().find(|import| import.found.app == entry.app && import.found.file == entry.file && import.found.name == entry.name);
                    if let Some(import) = import {
                        import.selected &= !matches!(&entry.outcome, Outcome::Imported(_));
                        import.outcome = Some(entry.outcome);
                    }
                }
                self.refresh_servers(ctx);
            }
            Message::Imported(Err(error)) => ctx.notify(format!("Can't import the servers: {error}")),
            Message::Audit { host, result } => {
                match result {
                    Ok(rows) => self.audit = Some((host, rows)),
                    Err(error) => ctx.notify(format!("Can't read the audit log of {host}: {error}")),
                }
            }
            Message::Done(result) => {
                if let Ok(Some(notice)) | Err(notice) = result {
                    ctx.notify(notice);
                }
                self.refresh_servers(ctx);
            }
            Message::Terminal(message) => return self.terminal.update(message).map(Message::Terminal),
        }
        Task::none()
    }

    fn panel_tabs(&self) -> Vec<PanelTab> {
        vec![PanelTab::new(TAB, "Tools", true).icon(Icon::Wrench), PanelTab::new(SHELL_TAB, "Remote shell", false).icon(Icon::Terminal)]
    }

    fn view_tab<'a>(&'a self, id: &str, ctx: &'a Ctx) -> Option<Element<'a, Message>> {
        match id {
            TAB => Some(self.view(ctx)),
            SHELL_TAB => Some(self.terminal.view().map(Message::Terminal)),
            _ => None,
        }
    }

    fn contribute(&self, config: &mut SessionConfig, target: &Target<'_>, ctx: &Ctx) {
        let capabilities = target.capabilities;
        // A harness that takes neither MCP servers nor host tools runs without the app's tools (omp2 refuses any).
        if !capabilities.mcp_servers && !capabilities.host_tools {
            return;
        }
        let settings = Self::session_settings(config, ctx);
        for name in loa_mcp::session_disabled_tools(&settings) {
            if !config.disabled_tools.contains(&name) {
                config.disabled_tools.push(name);
            }
        }
        if !capabilities.mcp_servers {
            return;
        }
        config.mcp_servers.extend(self.mcp.specs().iter().filter(|spec| spec.enabled).map(loa_mcp::session_spec));
        if let Some(Ok(http)) = &self.remote.http {
            config.mcp_servers.push(http.session_spec(&config.session_id));
        }
        if target.harness != OMP
            && let Some(spec) = Self::bridge_spec(config, &settings, ctx)
        {
            config.mcp_servers.push(spec);
        }
    }

    fn host_tools(&self, config: &SessionConfig, target: &Target<'_>, ctx: &Ctx) -> Vec<ToolSpec> {
        // Harnesses with MCP support reach the same tools as servers.
        if !target.capabilities.host_tools || target.capabilities.mcp_servers {
            return Vec::new();
        }
        let settings = Self::session_settings(config, ctx);
        let filter: Arc<loa_mcp::Filter> = Arc::new(move |server, tool| settings.mcp_tool_enabled(server, tool));
        let mut tools = loa_mcp::host_tools(&self.mcp, filter.clone());
        tools.extend(self.remote.tools.iter().filter(|spec| filter(loa_remote::SERVER_NAME, &spec.name)).cloned());
        tools
    }

    fn on_session_event(&mut self, event: &SessionEvent, ctx: &mut Ctx) -> Task<Message> {
        match event {
            SessionEvent::Loaded(id) => self.remote.cancel_stale(id, ctx),
            SessionEvent::Closed(id) => self.remote.forget(id.as_str()),
            _ => {}
        }
        match event {
            SessionEvent::Activated(_) | SessionEvent::Loaded(_) | SessionEvent::Closed(_) => self.load_omp_tools(ctx),
            _ => Task::none(),
        }
    }

    fn project_activated(&mut self, project: &str, cwd: &Path, ctx: &mut Ctx) -> Task<Message> {
        self.terminal.set_new_tab(terminal::LocalShell::login_shell(cwd));
        self.project = Some(project.to_owned());
        self.refresh_projects(ctx);
        Task::none()
    }

    /// Every change of the app's MCP servers and of the remote question queue.
    fn subscription(&self) -> Subscription<Message> {
        let (mcp, queue) = (self.mcp.clone(), Arc::clone(&self.remote.queue));
        Subscription::batch([
            watch("tools.mcp", move || mcp.events(), |_| Some(Message::ServersChanged)),
            watch(PtrKey(&self.remote.queue), move || queue.subscribe(), |()| Some(Message::PromptsChanged)),
        ])
    }
}
