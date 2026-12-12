//! Authenticated session routes into a shared resource pool. Only the host
//! chooses the strategy, executable, launch environment and security scope.
use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use omgui_contracts_base::delegation::{AccessLevel, mode_access};
use omgui_contracts_base::tools::{CallCtx, interop_tool};
use omgui_contracts_harness::{LspBroker, SessionConfig};
use omgui_core::attr;
use omgui_mcp::lsp::{Launch, LspConnection, LspMuxStrategy, OmpLspMux};
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{self, PressureState, broker::{Lease, Pool}, pressure_status};
use omgui_util::{LockExt, fs::canonicalize};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::{Child, Runtime, caller_access};
use crate::{Application, Inner};

mod transport;
mod trust;
use trust::Scope;

const IDLE: Duration = Duration::from_secs(60);
const CAPACITY: usize = 2;

pub(super) struct Resources {
    service: Arc<LanguageServers>,
    bridge: PathBuf,
    omp: PathBuf,
    executable: PathBuf,
    scope: Scope,
    bypass: Option<&'static str>,
    clients: HashMap<String, Weak<Route>>,
}

// Each pool belongs to a single strategy. Only local, unrestricted Full
// sessions in the same project can share a launch, never a Git common dir.
#[derive(Eq, PartialEq, Hash)]
struct Key {
    project: Option<String>,
    launch: Launch,
}

type Server = Box<dyn LspConnection>;
type Connection = Lease<Arc<Key>, Server>;

struct LanguageServers {
    mux: OmpLspMux,
    sha256: Option<String>,
    failure: Mutex<Option<String>>,
    pool: Pool<Arc<Key>, Server>,
    // Serialize cold admission and startup, not requests or warm attaches.
    starting: tokio::sync::Mutex<()>,
}

struct Client {
    app: Weak<Inner>,
    id: String,
    root: PathBuf,
    project: Option<String>,
    delegated: Option<Delegation>,
    env: BTreeMap<String, String>,
}

pub(crate) struct Route {
    client: Arc<Client>,
    listener: JoinHandle<()>,
}

impl Drop for Route {
    fn drop(&mut self) { self.listener.abort(); }
}

impl Resources {
    pub(super) fn register(&mut self, app: &Application, config: &mut SessionConfig, ctx: Option<&CallCtx>, child: Option<&Child>) -> Option<Arc<Route>> {
        config.lsp_broker = None;
        self.forget(&config.session_id);
        let root = config.cwd.is_absolute().then(|| canonicalize(&config.cwd).ok()).flatten();
        if let (Scope::Desktop(grant), Some(cwd)) = (&self.scope, &root)
            && !grant.workspaces.contains(cwd) {
            // An unrelated project keeps its native settings. A sibling checkout
            // must be reviewed separately and cannot bypass the broker budget.
            let source = config.delegation_source_cwd.as_ref().and_then(|path| canonicalize(path).ok());
            let common = git_common(cwd);
            if grant.workspaces.iter().any(|path| cwd.starts_with(path) || config.cwd.starts_with(path)
                || source.as_ref().is_some_and(|s| s.starts_with(path)) || common.is_some() && git_common(path) == common) {
                self.bypass = Some("LSP disabled: review this checkout separately.");
                disable_lsp(config);
            } else {
                self.bypass = Some("Unreviewed workspace; OMP uses its normal settings.");
            }
            return None;
        }
        let (root, delegated) = match self.eligible(app, config, ctx, child, root) {
            Ok(scope) => scope,
            Err(reason) => {
                self.bypass = Some(reason);
                disable_lsp(config);
                return None;
            }
        };
        let mut route = LspBroker {
            command: self.bridge.clone(), endpoint: (Ipv4Addr::LOCALHOST, 0).into(),
            token: omgui_util::text::random_hex(32),
        };
        match self.listen(app, config, root, delegated, &mut route) {
            Ok(listener) => {
                let listener = Arc::new(listener);
                config.lsp_broker = Some(route);
                self.clients.retain(|_, route| route.strong_count() != 0);
                self.clients.insert(config.session_id.clone(), Arc::downgrade(&listener));
                Some(listener)
            }
            // Never restore a private server when an opted-in route cannot start.
            Err(error) => {
                tracing::warn!(%error, "Shared LSP route unavailable");
                self.bypass = Some("LSP disabled: could not open the local broker listener.");
                disable_lsp(config);
                None
            }
        }
    }

    fn eligible(&self, app: &Application, config: &SessionConfig, ctx: Option<&CallCtx>, child: Option<&Child>,
        root: Option<PathBuf>) -> Result<(PathBuf, Option<Delegation>), &'static str> {
        let root = root.filter(|p| p.is_dir()).ok_or("LSP disabled: workspace unavailable.")?;
        if config.app_plan || config.sandbox_only { return Err("Plan and sandbox sessions have no LSP access."); }
        if config.disabled_tools.iter().any(|tool| disabled(tool)) { return Err("The project disables read or LSP."); }
        let harness = self.service.mux.harness();
        let ctx = ctx.filter(|ctx| ctx.harness.as_deref() == Some(harness) && ctx.session_id == config.session_id)
            .ok_or("LSP disabled: OMP interop is not available.")?;
        let access = "LSP disabled: a local Full access OMP session is required.";
        let delegated = if let Some(level) = config.delegated_access {
            if level != AccessLevel::Full || ctx.approval_mode.as_deref() != Some(level.as_str()) || config.delegation_source_cwd.is_none() {
                return Err(access);
            }
            Some(Delegation::from_job(child.ok_or(access)?, ctx).ok_or(access)?)
        } else {
            if mode_access(harness, ctx.approval_mode.as_deref()) != AccessLevel::Full
                || mode_access(harness, config.approval_mode.as_deref()) != AccessLevel::Full { return Err(access); }
            if ctx.parent.is_some() && !app.library().live(&ctx.session_id).is_some_and(|live| live.writer.with_dom(|dom| {
                dom.root().is_some_and(|root| root.attr(attr::FORKED_AT).is_some()
                    && root.attr(attr::PARENT_CALL).is_none() && root.attr(attr::DELEGATED_ACCESS).is_none())
            })) { return Err(access); }
            None
        };
        if let Some(reason) = self.unavailable() { return Err(reason); }
        Ok((root, delegated))
    }

    fn listen(&self, app: &Application, config: &SessionConfig, root: PathBuf, delegated: Option<Delegation>, route: &mut LspBroker) -> Result<Route> {
        let executor = tokio::runtime::Handle::current();
        let client = Arc::new(Client {
            app: Arc::downgrade(&app.0), id: config.session_id.clone(),
            root, delegated, project: config.project.clone(),
            env: config.env.iter().filter(|(key, _)| self.service.mux.launch_variable(key))
                .map(|(key, value)| (key.clone(), value.clone())).collect(),
        });
        let socket = std::net::TcpListener::bind(route.endpoint)?;
        socket.set_nonblocking(true)?;
        let socket = tokio::net::TcpListener::from_std(socket)?;
        route.endpoint = socket.local_addr()?;
        let listener = executor.spawn(transport::listen(socket, route.token.clone(), client.clone(), self.service.clone()));
        Ok(Route { client, listener })
    }

    pub(super) fn forget(&mut self, id: &str) {
        if let Some(route) = self.clients.remove(id).and_then(|route| route.upgrade()) { route.listener.abort(); }
    }

    pub(super) fn shutdown(&mut self) {
        for (_, route) in self.clients.drain() {
            if let Some(route) = route.upgrade() { route.listener.abort(); }
        }
        self.service.pool.shutdown();
    }

    pub(super) fn status(&self) -> Value { json!({"rust_analyzer": self.service.pool.status()}) }
}

fn disable_lsp(config: &mut SessionConfig) {
    if !config.disabled_tools.iter().any(|name| name == "lsp") { config.disabled_tools.push("lsp".into()); }
}

// Used only to *deny* unmanaged fallback, never to grant access or share an index.
fn git_common(path: &Path) -> Option<PathBuf> {
    let git = path.ancestors().map(|dir| dir.join(".git")).find(|entry| entry.exists())?;
    if git.is_dir() { return canonicalize(git).ok(); }
    fn pointer(path: &Path, prefix: &str) -> Option<PathBuf> {
        let meta = path.metadata().ok()?;
        if !meta.is_file() || meta.len() > 16 * 1024 { return None; }
        let text = std::fs::read_to_string(path).ok()?;
        canonicalize(path.parent()?.join(text.trim_end().strip_prefix(prefix)?)).ok()
    }
    let dir = pointer(&git, "gitdir: ")?;
    pointer(&dir.join("commondir"), "").or(Some(dir))
}

struct Delegation {
    parent: String,
    call: i64,
    graph: bool,
}

impl Delegation {
    fn from_job(child: &Child, ctx: &CallCtx) -> Option<Self> {
        if ctx.parent.as_ref() != Some(&child.parent) { return None; }
        child.writer.with_dom(|dom| {
            let job = dom.get(child.job)?;
            if job.str_attr(attr::SESSION)? != ctx.session_id || job.str_attr(attr::HARNESS)? != "omp"
                || job.str_attr(attr::DELEGATED_ACCESS)? != "full" || job.attr(attr::DELEGATION_DETACHED).is_some() { return None; }
            let graph = super::runner_job(dom, job);
            let call = if graph { i64::try_from(job.id.0).ok()? } else { job.int_attr(attr::CALL)? };
            Some(Self { parent: child.parent.clone(), call, graph })
        })
    }

    fn authorized(&self, runtime: &Runtime, id: &str, config: &omgui_settings::app::Config) -> bool {
        let interop = &runtime.state.interop;
        let Some(child) = interop.live.get(id).or_else(|| interop.idle.get(id)) else { return false; };
        if child.parent != self.parent || !config.interop.target("omp") { return false; }
        let Some(ctx) = interop.callers.get(id) else { return false; };
        if ctx.approval_mode.as_deref() != Some("full") || ctx.parent.as_ref() != Some(&self.parent) { return false; }
        if self.graph {
            if super::run_board_cap(runtime, &self.parent) != Ok(AccessLevel::Full) { return false; }
            let mode = super::run_native_mode(runtime, &self.parent, &config.interop);
            child.writer.with_dom(|dom| dom.root().is_some_and(|root|
                super::run_source_access(runtime, &self.parent, dom, root, mode.as_deref()) == AccessLevel::Full))
        } else {
            caller_access(runtime, &self.parent, Some(config)) == Ok(AccessLevel::Full)
        }
    }
}

fn disabled(tool: &str) -> bool { matches!(interop_tool(tool), Some("lsp" | "read")) }

fn denied() -> Error { Error::new(Errc::PermissionDenied, "Shared LSP requires a live local Full access session") }

impl Client {
    fn authorize(&self) -> Result<()> {
        let app = self.app.upgrade().map(Application).ok_or_else(denied)?;
        app.try_orchestration(|runtime| {
            let resources = runtime.state.interop.resources.as_ref().ok_or_else(denied)?;
            let route = resources.clients.get(&self.id).and_then(Weak::upgrade).ok_or_else(denied)?;
            if !std::ptr::eq(route.client.as_ref(), self) { return Err(denied()); }
            let config = runtime.services.config.load().map_err(|_| denied())?;
            if caller_access(runtime, &self.id, Some(&config)) != Ok(AccessLevel::Full) { return Err(denied()); }
            let session = app.library().live(&self.id).ok_or_else(denied)?;
            if let Some(delegation) = &self.delegated
                && !delegation.authorized(runtime, &self.id, &config) { return Err(denied()); }
            if !session.writer.with_dom(|dom| dom.root().is_some_and(|root| {
                root.str_attr(attr::PROJECT) == self.project.as_deref()
                    && root.str_attr(attr::CWD).is_some_and(|cwd| canonicalize(cwd).is_ok_and(|path| path == self.root))
                    && match &self.delegated {
                        Some(worker) => root.str_attr(attr::PARENT_SESSION) == Some(worker.parent.as_str())
                            && root.int_attr(attr::PARENT_CALL) == Some(worker.call)
                            && root.str_attr(attr::DELEGATED_ACCESS) == Some("full")
                            && root.attr(attr::DELEGATION_DETACHED).is_none(),
                        None => root.attr(attr::DELEGATED_ACCESS).is_none(),
                    }
            })) { return Err(denied()); }
            let live = runtime.handle.binding(&self.id).ok_or_else(denied)?;
            if live.plan_only() || live.harness() != resources.service.mux.harness() { return Err(denied()); }
            if let Some(mode) = live.effective_approval_mode()
                && mode_access(live.harness(), Some(&mode)) != AccessLevel::Full { return Err(denied()); }
            let project = config.project_tools(self.project.as_deref().unwrap_or_default());
            if project.disabled_tools.iter().any(|tool| disabled(tool)) { return Err(denied()); }
            Ok(())
        }).map_err(|_| denied())?
    }
}

impl LanguageServers {
    fn key(&self, client: &Client, params: Value) -> Result<Arc<Key>> {
        client.authorize()?;
        let launch = self.mux.launch(&client.root, &client.env, params)?;
        if self.sha256.is_some() && launch.root != client.root {
            return fail(Errc::PermissionDenied, "Rust sharing requires the exact reviewed workspace root");
        }
        Ok(Arc::new(Key { launch, project: client.project.clone() }))
    }

    async fn acquire(&self, key: Arc<Key>, admission: impl Fn() -> Result<()>) -> Result<Connection> {
        let result = self.pool.acquire(key.clone(), || async {
            let _starting = self.starting.lock().await;
            let file = if let Some(sha256) = &self.sha256 {
                let (sha256, key) = (sha256.clone(), key.clone());
                Some(tokio::task::spawn_blocking(move || trust::verified_file(&key.launch.executable, &sha256)).await??)
            } else { None };
            if let Err(error) = admission() {
                self.pool.evict_idle();
                return Err(error);
            }
            let started = match file {
                Some(file) => self.mux.acquire_verified(&key.launch, file).await,
                None => self.mux.acquire(&key.launch).await,
            }?;
            *self.failure.locked() = None;
            Ok(started)
        }, |server| server.healthy()).await;
        if let Err(error) = &result {
            *self.failure.locked() = Some(format!("Last Rust server start refused: {}", error.msg));
        }
        result
    }
}

fn admit() -> Result<()> {
    let pressure = pressure_status();
    check_budget(pressure.enforce && pressure.state == PressureState::Hold, workload::task_budget())?;
    workload::analyzer_admission().map_err(|error| Error::new(Errc::Busy, format!("Rust analyzer memory budget: {error}")))
}

fn check_budget(hold: bool, tasks: Option<workload::TaskBudget>) -> Result<()> {
    if hold {
        return fail(Errc::Busy, "Memory pressure is high; retry after recovery");
    }
    if tasks.is_some_and(|b| b.limit.saturating_sub(b.current) < 64) {
        return fail(Errc::Busy, "Not enough task headroom for a language server");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
