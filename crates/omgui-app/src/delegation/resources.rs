//! App-owned services. Tool arguments never select a process, a pool key or another session.
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use omgui_contracts_base::delegation::{AccessLevel, mode_access};
use omgui_contracts_base::tools::{CallCtx, ToolSpec, interop_tool};
use omgui_contracts_harness::SessionConfig;
use omgui_mcp::{CancellationToken, lsp::{LspConnection, LspMuxStrategy, OmpLspMux}};
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{PressureState, broker::Pool, pressure_status};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Runtime, caller_access, response};
use crate::{Application, Inner};

pub(super) const TOOL: &str = "rust_symbols";
const IDLE: Duration = Duration::from_secs(60);

pub(super) struct Resources {
    rust: Arc<RustOutlines>,
    clients: HashMap<String, Arc<Client>>,
}

struct RustOutlines {
    mux: Box<dyn LspMuxStrategy>,
    // One strategy and launch policy per pool. Never key by Git common dir:
    // worktrees may have different contents even at the same revision.
    pool: Pool<PathBuf, Box<dyn LspConnection>>,
}

struct Client {
    root: PathBuf,
    project: Option<String>,
    cancel: CancellationToken,
}

impl Resources {
    pub(super) fn configured() -> Option<Self> {
        let executable = PathBuf::from(std::env::var_os("OMGUI_BROKER_RUST_ANALYZER")?);
        if !executable.is_absolute() || !executable.is_file() {
            tracing::warn!("OMGUI_BROKER_RUST_ANALYZER must be an absolute executable path");
            return None;
        }
        let Some(omp) = omgui_util::exec::which("omp").filter(|path| path.is_absolute()) else {
            tracing::warn!("Shared Rust outlines require OMP on PATH");
            return None;
        };
        Some(Self::new(Box::new(OmpLspMux::new(omp, executable))))
    }

    fn new(mux: Box<dyn LspMuxStrategy>) -> Self {
        let rust = Arc::new(RustOutlines { mux, pool: Pool::new(1, IDLE) });
        Self { rust, clients: HashMap::new() }
    }

    pub(super) fn register(&mut self, config: &SessionConfig, ctx: &CallCtx) {
        self.forget(&ctx.session_id);
        if ctx.harness.as_deref() != Some(self.rust.mux.harness()) || ctx.parent.is_some()
            || config.sandbox_only || config.delegated_access.is_some() || !config.cwd.is_absolute()
            || mode_access(ctx.harness.as_deref().unwrap_or_default(), ctx.approval_mode.as_deref()) != AccessLevel::Full
            || config.disabled_tools.iter().any(|tool| disabled(tool)) { return; }
        let Ok(root) = omgui_util::fs::canonicalize(&config.cwd) else { return };
        self.clients.insert(ctx.session_id.clone(), Arc::new(Client {
            root, project: config.project.clone(), cancel: CancellationToken::new(),
        }));
    }

    pub(super) fn allows(&self, id: &str) -> bool { self.clients.contains_key(id) }

    pub(super) fn forget(&mut self, id: &str) {
        if let Some(client) = self.clients.remove(id) { client.cancel.cancel(); }
    }

    pub(super) fn shutdown(&mut self) {
        for (_, client) in self.clients.drain() { client.cancel.cancel(); }
        self.rust.pool.shutdown();
    }

    pub(super) fn status(&self) -> Value { json!({"rust_analyzer": self.rust.pool.status()}) }
}

fn disabled(tool: &str) -> bool { matches!(interop_tool(tool), Some(TOOL | "lsp" | "read")) }

fn authorize(app: &Runtime, id: &str) -> Result<(Arc<RustOutlines>, Arc<Client>)> {
    let denied = || Error::new(Errc::PermissionDenied, "Shared Rust outlines require an active local Full access session");
    let resources = app.state.interop.resources.as_ref().ok_or_else(denied)?;
    let client = resources.clients.get(id).ok_or_else(denied)?;
    let config = app.services.config.load().map_err(|_| denied())?;
    if caller_access(app, id, Some(&config)) != Ok(AccessLevel::Full) { return Err(denied()); }
    let live = app.handle.binding(id).ok_or_else(denied)?;
    if live.harness() != resources.rust.mux.harness() { return Err(denied()); }
    if let Some(mode) = live.effective_approval_mode()
        && mode_access(live.harness(), Some(&mode)) != AccessLevel::Full { return Err(denied()); }
    let project = config.project_tools(client.project.as_deref().unwrap_or_default());
    if project.disabled_tools.iter().any(|tool| disabled(tool))
        || project.disabled_mcp_tools.get("loa").is_some_and(|tools| tools.iter().any(|tool| tool == TOOL)) {
        return Err(denied());
    }
    Ok((resources.rust.clone(), client.clone()))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OutlineArgs { file: PathBuf }

pub(super) fn spec(app: Weak<Inner>) -> ToolSpec {
    ToolSpec::typed(TOOL, "List symbols in a saved Rust file using the shared analyzer. Pass a relative .rs path inside this session's folder. Use instead of a separate LSP outline request.", move |ctx, args: OutlineArgs| {
        let app = app.clone();
        async move {
            let app = app.upgrade().map(Application).ok_or_else(|| Error::new(Errc::Closed, "App closed"))?;
            let (rust, client) = app.try_orchestration(|runtime| authorize(runtime, &ctx.session_id))
                .map_err(|_| Error::new(Errc::Closed, "Interop unavailable"))??;
            let result = tokio::select! {
                biased;
                () = client.cancel.cancelled() => return fail(Errc::Cancelled, "Session closed"),
                result = rust.symbols(&client.root, &args.file) => result?,
            };
            Ok(response(result))
        }
    })
}

impl RustOutlines {
    async fn symbols(&self, root: &Path, relative: &Path) -> Result<Value> {
        let file = source_file(root, relative).await?;
        let analyzer = self.pool.acquire(root.to_owned(), || async {
            let pressure = pressure_status();
            if pressure.enforce && pressure.state == PressureState::Hold {
                return fail(Errc::Busy, "Memory pressure is high; retry after recovery");
            }
            self.mux.acquire(root).await
        }, |connection| connection.healthy()).await?;
        analyzer.symbols(&file).await
    }
}

async fn source_file(root: &Path, relative: &Path) -> Result<PathBuf> {
    let invalid = || Error::new(Errc::InvalidArgument, "Expected a relative .rs file inside the session folder");
    if relative.extension().is_none_or(|ext| ext != "rs")
        || relative.components().any(|part| !matches!(part, Component::Normal(_) | Component::CurDir)) {
        return Err(invalid());
    }
    let root = root.to_owned();
    let path = root.join(relative);
    tokio::task::spawn_blocking(move || {
        let file = omgui_util::fs::canonicalize(&path).map_err(|_| invalid())?;
        if !file.starts_with(root) || file.extension().is_none_or(|ext| ext != "rs") || !file.is_file() {
            return Err(invalid());
        }
        Ok(file)
    }).await?
}

#[cfg(test)]
mod tests;
