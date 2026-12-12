//! Authenticated session routes into a shared resource pool. Only the host
//! chooses the strategy, executable, launch environment and security scope.
use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;

use omgui_contracts_base::delegation::{AccessLevel, mode_access};
use omgui_contracts_base::tools::{CallCtx, interop_tool};
use omgui_contracts_harness::{LspBroker, SessionConfig};
use omgui_mcp::lsp::{Launch, LspConnection, LspMuxStrategy, OmpLspMux};
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{self, PressureState, broker::{Lease, Pool}, pressure_status};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::caller_access;
use crate::{Application, Inner};

mod transport;

const IDLE: Duration = Duration::from_secs(60);
const CAPACITY: usize = 2;

pub(super) struct Resources {
    service: Arc<LanguageServers>,
    bridge: PathBuf,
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
    mux: Box<dyn LspMuxStrategy>,
    pool: Pool<Arc<Key>, Server>,
    // Serialize cold admission and startup, not requests or warm attaches.
    starting: tokio::sync::Mutex<()>,
}

struct Client {
    app: Weak<Inner>,
    id: String,
    root: PathBuf,
    project: Option<String>,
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
    pub(super) fn configured() -> Option<Self> {
        let executable = PathBuf::from(std::env::var_os("OMGUI_BROKER_RUST_ANALYZER")?);
        let omp = omgui_util::exec::which("omp").unwrap_or_default();
        Some(Self::new(Box::new(OmpLspMux::new(omp, executable))))
    }

    fn new(mux: Box<dyn LspMuxStrategy>) -> Self {
        let bridge = std::env::var_os("OMGUI_LSP_BRIDGE").map(PathBuf::from).or_else(|| {
            std::env::current_exe().ok().map(|exe| exe.with_file_name(if cfg!(windows) { "omgui-bridge.exe" } else { "omgui-bridge" }))
        }).unwrap_or_default();
        let service = Arc::new(LanguageServers { mux, pool: Pool::new(CAPACITY, IDLE), starting: Default::default() });
        Self { service, bridge, clients: HashMap::new() }
    }

    pub(super) fn register(&mut self, app: &Application, config: &mut SessionConfig, ctx: &CallCtx) -> Option<Arc<Route>> {
        config.lsp_broker = None;
        self.forget(&ctx.session_id);
        let harness = self.service.mux.harness();
        if ctx.harness.as_deref() != Some(harness) || config.sandbox_only || config.delegated_access.is_some()
            || mode_access(harness, ctx.approval_mode.as_deref()) != AccessLevel::Full { return None; }
        if ctx.parent.is_some() && !app.library().live(&ctx.session_id).is_some_and(|live| live.writer.with_dom(|dom| {
            dom.root().is_some_and(|root| root.attr(omgui_core::attr::FORKED_AT).is_some()
                && root.attr(omgui_core::attr::PARENT_CALL).is_none() && root.attr(omgui_core::attr::DELEGATED_ACCESS).is_none())
        })) { return None; }
        if config.disabled_tools.iter().any(|tool| disabled(tool)) {
            if !config.disabled_tools.iter().any(|name| name == "lsp") { config.disabled_tools.push("lsp".into()); }
            return None;
        }
        let mut route = LspBroker {
            command: self.bridge.clone(), endpoint: (Ipv4Addr::LOCALHOST, 0).into(),
            token: omgui_util::text::random_hex(32),
        };
        let listener = self.listen(app, config, &mut route);
        config.lsp_broker = Some(route);
        match listener {
            Ok(listener) => {
                let listener = Arc::new(listener);
                self.clients.retain(|_, route| route.strong_count() != 0);
                self.clients.insert(ctx.session_id.clone(), Arc::downgrade(&listener));
                Some(listener)
            }
            // Leave port zero: OMP must fail configuration rather than silently
            // restoring its private server when an opted-in route cannot start.
            Err(error) => {
                tracing::warn!(%error, "Shared LSP route unavailable");
                None
            }
        }
    }

    fn listen(&self, app: &Application, config: &SessionConfig, route: &mut LspBroker) -> Result<Route> {
        let executor = tokio::runtime::Handle::current();
        if !config.cwd.is_absolute() { return fail(Errc::InvalidArgument, "Expected an absolute session folder"); }
        let client = Arc::new(Client {
            app: Arc::downgrade(&app.0), id: config.session_id.clone(),
            root: omgui_util::fs::canonicalize(&config.cwd)?, project: config.project.clone(),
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
            if !session.writer.with_dom(|dom| dom.root().is_some_and(|root|
                root.str_attr(omgui_core::attr::PROJECT) == self.project.as_deref())) { return Err(denied()); }
            let live = runtime.handle.binding(&self.id).ok_or_else(denied)?;
            if live.harness() != resources.service.mux.harness() { return Err(denied()); }
            if let Some(mode) = live.effective_approval_mode()
                && mode_access(live.harness(), Some(&mode)) != AccessLevel::Full { return Err(denied()); }
            let project = config.project_tools(self.project.as_deref().unwrap_or_default());
            if project.disabled_tools.iter().any(|tool| disabled(tool)) { return Err(denied()); }
            Ok(())
        }).map_err(|_| denied())?
    }
}

impl LanguageServers {
    async fn acquire(&self, key: Arc<Key>, admission: impl Fn() -> Result<()>) -> Result<Connection> {
        self.pool.acquire(key.clone(), || async {
            let _starting = self.starting.lock().await;
            if let Err(error) = admission() {
                if self.pool.evict_idle() == 0 { return Err(error); }
                admission()?;
            }
            self.mux.acquire(&key.launch).await
        }, |server| server.healthy()).await
    }
}

fn admit() -> Result<()> {
    let pressure = pressure_status();
    check_budget(pressure.enforce && pressure.state == PressureState::Hold, workload::snapshot(), workload::task_budget())
}

fn check_budget(hold: bool, snapshot: workload::Snapshot, tasks: Option<workload::TaskBudget>) -> Result<()> {
    if hold {
        return fail(Errc::Busy, "Memory pressure is high; retry after recovery");
    }
    if let workload::Protection::Active(limits) = snapshot.protection {
        // Keep room for analysis and interactive work even before the pressure
        // sampler has accumulated a sustained shortage. Never preempt a chat.
        let ceiling = [limits.memory_high, limits.memory_max].into_iter().filter(|&v| v != 0).min();
        if ceiling.is_some_and(|limit| limit.saturating_sub(snapshot.total.memory) < 512 * 1024 * 1024) {
            return fail(Errc::Busy, "Less than 512 MiB of workload memory headroom");
        }
    }
    if tasks.is_some_and(|b| b.limit.saturating_sub(b.current) < 64) {
        return fail(Errc::Busy, "Not enough task headroom for a language server");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
