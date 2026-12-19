use napi::Result;
use omgui_node_runtime::SessionHandle;
use omgui_contracts_harness::SessionConfig;
use omgui_core_api::attr;
use omgui_node_updates::updates::{installation, launch};
use omgui_node_surfaces::surfaces;
use omgui_node_tools::{Tools, sandbox, session_tools, tools};

use omgui_node_runtime::Lease;
use omgui_node_workspace::{blocking, operation_error};

async fn contribute_tools(lease: &Lease, app: &SessionHandle, harness: &str, config: &mut SessionConfig) -> Option<tools::SessionToolsLaunch> {
    if config.delegated_access.is_some() || app.binding(&config.session_id).is_some() { return None; }
    let capabilities = app.adapter(harness)?.capabilities();
    let session = config.session_id.clone();
    let manager = lease.tools().mcp_manager(lease.data_dir()).await.ok();
    surfaces::contribute_config(&capabilities, lease, harness, &session, config, manager).await;
    session_tools::contribute(lease, app, harness, &capabilities, config).await
}

pub(crate) async fn start(lease: &Lease, harness: &str, config: SessionConfig) -> Result<()> {
    let app = lease.load().await?;
    launch(installation(lease, harness).await?, config, |mut config| async move {
        let tools = contribute_tools(lease, app, harness, &mut config).await;
        sandbox::contribute(app, harness, None, &mut config).await;
        let result = app.start(harness, config).await;
        if let (Ok(_), Some(tools)) = (&result, tools) { tools.commit(); }
        result
    }).await
        .map(drop).map_err(|e| operation_error("Start session", e))
}

pub(crate) async fn resume(lease: &Lease, id: &str, config: SessionConfig) -> Result<()> {
    let app = lease.load().await?;
    let target = blocking({
        let id = id.to_owned();
        let app = app.clone();
        move || Ok(app.snapshot(&id).ok().and_then(|dom| {
            let root = dom.root()?;
            Some((
                root.str_attr(attr::HARNESS).map(str::to_owned)?,
                root.str_attr(attr::PROJECT).map(str::to_owned),
                root.attr(attr::DELEGATED_ACCESS).is_some(),
            ))
        }))
    }).await?;
    let managed = match target.as_ref() {
        Some((harness, _, _)) => installation(lease, harness).await?,
        None => None,
    };
    launch(managed, config, |mut config| async move {
        let tools = if let Some((harness, project, false)) = target {
            config.session_id = id.to_owned();
            config.project = project;
            let tools = contribute_tools(lease, app, &harness, &mut config).await;
            sandbox::contribute(app, &harness, Some(id), &mut config).await;
            tools
        } else {
            None
        };
        let result = app.resume(id, config).await;
        if let (Ok(_), Some(tools)) = (&result, tools) { tools.commit(); }
        result
    }).await
        .map(drop).map_err(|e| operation_error("Resume session", e))
}
