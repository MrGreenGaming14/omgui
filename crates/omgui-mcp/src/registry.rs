use std::collections::BTreeMap;

use std::sync::Arc;
use omgui_settings_api::mcp::{McpServer, McpStore};
use omgui_settings_api::ProjectTools;
use omgui_util_api::error::{Context, Errc, Result, fail};
use rmcp::model::Tool;

use crate::Manager;
use crate::import::{self, Found, ImportReport};
use crate::spec::ServerSpec;

pub fn session_disabled_tools(settings: &ProjectTools) -> Vec<String> {
    let mcp = settings.disabled_mcp_tools.iter().flat_map(|(server, tools)| tools.iter().map(move |tool| format!("mcp__{server}__{tool}")));
    settings.disabled_tools.iter().cloned().chain(mcp).collect()
}

fn position(specs: &[ServerSpec], name: &str) -> Result<usize> {
    specs.iter().position(|other| other.name == name).ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, format!("no server named `{name}`")))
}

fn free(specs: &[ServerSpec], name: &str) -> Result<()> {
    if specs.iter().any(|other| other.name == name) { fail(Errc::AlreadyExists, format!("a server named `{name}` already exists")) } else { Ok(()) }
}

fn editable(specs: &[ServerSpec], name: &str, new: &str) -> Result<usize> {
    let index = position(specs, name)?;
    if new != name {
        free(specs, new)?;
    }
    Ok(index)
}

pub struct Registry {
    store: Arc<dyn McpStore>,
    manager: Manager,
    specs: tokio::sync::Mutex<Vec<ServerSpec>>,
}

impl Registry {
    pub async fn open(store: impl McpStore + 'static, manager: Manager) -> Result<Self> {
        let store = Arc::new(store);
        let loading = store.clone();
        let servers = tokio::task::spawn_blocking(move || loading.load_servers()).await.map_err(omgui_task::join_error)?.context("server config store")?;
        let specs: Vec<_> = servers.into_iter().map(|(name, server)| ServerSpec { name, enabled: server.enabled, transport: server.transport }).collect();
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

    async fn commit<T>(&self, change: impl FnOnce(&mut Vec<ServerSpec>) -> Result<T>) -> Result<T> {
        let mut specs = self.specs.lock().await;
        let mut next = specs.clone();
        let out = change(&mut next)?;
        let table: BTreeMap<_, _> = next.iter().map(|spec| (spec.name.clone(), McpServer { transport: spec.transport.clone(), enabled: spec.enabled })).collect();
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.save_servers(table)).await.map_err(omgui_task::join_error)?.context("server config store")?;
        *specs = next;
        Ok(out)
    }

    pub async fn add(&self, spec: ServerSpec) -> Result<Vec<Tool>> {
        spec.validate()?;
        free(&self.specs.lock().await, &spec.name)?;
        let tools = self.manager.probe(&spec).await?;
        self.commit(|specs| free(specs, &spec.name).map(|()| specs.push(spec.clone()))).await?;
        self.manager.add(spec)?;
        Ok(tools)
    }

    pub async fn edit(&self, name: &str, spec: ServerSpec) -> Result<Vec<Tool>> {
        spec.validate()?;
        editable(&self.specs.lock().await, name, &spec.name)?;
        let tools = self.manager.probe(&spec).await?;
        self.commit(|specs| editable(specs, name, &spec.name).map(|index| specs[index] = spec.clone())).await?;
        self.manager.replace(name, spec).await?;
        Ok(tools)
    }

    pub async fn remove(&self, name: &str) -> Result<()> {
        self.commit(|specs| position(specs, name).map(|index| drop(specs.remove(index)))).await?;
        match self.manager.remove(name).await {
            Err(e) if e.code != Errc::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    pub async fn set_enabled(&self, name: &str, enabled: bool) -> Result<()> {
        self.commit(|specs| position(specs, name).map(|index| specs[index].enabled = enabled)).await?;
        if enabled { self.manager.start(name) } else { self.manager.stop(name).await }
    }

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
