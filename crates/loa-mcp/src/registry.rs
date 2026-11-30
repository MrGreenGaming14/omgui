//! The central config's `mcp_servers` table kept in step with the running [`Manager`].

use std::collections::BTreeMap;

use loa_contracts::harness::{McpServerSpec, McpTransport};
use loa_settings::app::{ConfigStore, McpServer, ProjectSettings};
use loa_util::error::{Context, Errc, Error, Result, fail};
use rmcp::model::Tool;

use crate::Manager;
use crate::import::{self, Found, ImportReport};
use crate::spec::{HttpSpec, ServerSpec, StdioSpec, Transport};

/// A server of the central config; one that doesn't validate is still returned and the manager refuses to run it.
fn from_config(name: &str, server: &McpServer) -> ServerSpec {
    let transport = match &server.transport {
        McpTransport::Stdio { command, args, env } => Transport::Stdio(StdioSpec { command: command.clone(), args: args.clone(), env: env.clone(), cwd: None }),
        McpTransport::Http { url, headers } => Transport::Http(HttpSpec { url: url.clone(), headers: headers.clone() }),
    };
    ServerSpec { name: name.to_owned(), enabled: server.enabled, transport }
}

/// The contract's transport for a spec; a stdio server's working directory is dropped.
pub fn transport(spec: &ServerSpec) -> McpTransport {
    match &spec.transport {
        Transport::Stdio(stdio) => McpTransport::Stdio { command: stdio.command.clone(), args: stdio.args.clone(), env: stdio.env.clone() },
        Transport::Http(http) => McpTransport::Http { url: http.url.clone(), headers: http.headers.clone() },
    }
}

/// The server as a harness is told about it in its `SessionConfig`.
pub fn session_spec(spec: &ServerSpec) -> McpServerSpec {
    McpServerSpec { name: spec.name.clone(), transport: transport(spec) }
}

/// A server typed in the Tools panel's add form.
pub fn from_session_spec(spec: &McpServerSpec) -> ServerSpec {
    from_config(&spec.name, &McpServer { transport: spec.transport.clone(), enabled: true })
}

/// A session's `disabled_tools` for a project: built in tools as they are, MCP tools as `mcp__server__tool`.
pub fn session_disabled_tools(settings: &ProjectSettings) -> Vec<String> {
    let mcp = settings.disabled_mcp_tools.iter().flat_map(|(server, tools)| tools.iter().map(move |tool| format!("mcp__{server}__{tool}")));
    settings.disabled_tools.iter().cloned().chain(mcp).collect()
}

fn position(specs: &[ServerSpec], name: &str) -> Result<usize> {
    specs.iter().position(|other| other.name == name).ok_or_else(|| Error::new(Errc::NotFound, format!("no server named `{name}`")))
}

fn free(specs: &[ServerSpec], name: &str) -> Result<()> {
    if specs.iter().any(|other| other.name == name) { fail(Errc::AlreadyExists, format!("a server named `{name}` already exists")) } else { Ok(()) }
}

/// Where `name` sits, provided renaming it to `new` collides with nothing.
fn editable(specs: &[ServerSpec], name: &str, new: &str) -> Result<usize> {
    let index = position(specs, name)?;
    if new != name {
        free(specs, new)?;
    }
    Ok(index)
}

/// The saved server list and the [`Manager`] running it.
pub struct Registry {
    store: ConfigStore,
    manager: Manager,
    /// Everything stored, including entries the manager can't run, so saving never drops them.
    specs: tokio::sync::Mutex<Vec<ServerSpec>>,
}

impl Registry {
    /// Loads the stored servers and starts the enabled ones.
    pub async fn open(store: ConfigStore, manager: Manager) -> Result<Self> {
        let loading = store.clone();
        let config = tokio::task::spawn_blocking(move || loading.load()).await?.context("server config store")?;
        let specs: Vec<_> = config.mcp_servers.iter().map(|(name, server)| from_config(name, server)).collect();
        for spec in &specs {
            if let Err(e) = manager.add(spec.clone()) {
                tracing::warn!(server = spec.name, "not starting a stored server: {e}");
            }
        }
        Ok(Self { store, manager, specs: tokio::sync::Mutex::new(specs) })
    }

    pub fn manager(&self) -> &Manager {
        &self.manager
    }

    pub async fn specs(&self) -> Vec<ServerSpec> {
        self.specs.lock().await.clone()
    }

    /// Applies `change` to a copy of the list and saves only the `mcp_servers` table; the list changes when both succeed.
    async fn commit<T>(&self, change: impl FnOnce(&mut Vec<ServerSpec>) -> Result<T>) -> Result<T> {
        let mut specs = self.specs.lock().await;
        let mut next = specs.clone();
        let out = change(&mut next)?;
        let table: BTreeMap<_, _> = next.iter().map(|spec| (spec.name.clone(), McpServer { transport: transport(spec), enabled: spec.enabled })).collect();
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.edit(|config| config.mcp_servers = table)).await?.context("server config store")?;
        *specs = next;
        Ok(out)
    }

    /// Saves and starts a new server once it answers; returns its tools.
    pub async fn add(&self, spec: ServerSpec) -> Result<Vec<Tool>> {
        spec.validate()?;
        free(&self.specs.lock().await, &spec.name)?;
        let tools = self.manager.probe(&spec).await?;
        self.commit(|specs| free(specs, &spec.name).map(|()| specs.push(spec.clone()))).await?;
        self.manager.add(spec)?;
        Ok(tools)
    }

    /// Replaces the server `name` with `spec` (which may rename it), after the same check as [`Registry::add`].
    pub async fn edit(&self, name: &str, spec: ServerSpec) -> Result<Vec<Tool>> {
        spec.validate()?;
        editable(&self.specs.lock().await, name, &spec.name)?;
        let tools = self.manager.probe(&spec).await?;
        self.commit(|specs| editable(specs, name, &spec.name).map(|index| specs[index] = spec.clone())).await?;
        self.manager.replace(name, spec).await?;
        Ok(tools)
    }

    /// Stops the server and deletes it from the store.
    pub async fn remove(&self, name: &str) -> Result<()> {
        self.commit(|specs| position(specs, name).map(|index| drop(specs.remove(index)))).await?;
        match self.manager.remove(name).await {
            Err(e) if e.code != Errc::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Turns a server on or off and saves the choice.
    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        self.commit(|specs| position(specs, name).map(|index| specs[index].enabled = enabled)).await?;
        if enabled { self.manager.start(name) } else { self.manager.stop(name).await }
    }

    /// Imports entries an [`import::scan`] found and the user picked, saving and starting the new ones.
    pub async fn import_found(&self, found: Vec<Found>) -> Result<ImportReport> {
        let report = self
            .commit(|specs| {
                let report = import::plan_found(specs, found);
                specs.extend(report.imported().cloned());
                Ok(report)
            })
            .await?;
        report.imported().try_for_each(|spec| self.manager.add(spec.clone()))?;
        Ok(report)
    }
}
