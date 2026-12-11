//! Project tool settings, MCP servers and remote tools for a native session launch.
//!
//! Everything here comes from the workspace the Tools tile already drives: one MCP registry,
//! one audited SSH service and the same host prompt queue. A launch only receives what its
//! harness declares it can consume, and the project's disabled names are applied first.
use std::sync::Arc;
use std::time::Duration;

use omgui_app::Application;
use omgui_contracts_account::McpServerSpec;
use omgui_contracts_harness::SessionConfig;
use omgui_settings::app::{ConfigStore, ProjectTools};

use crate::runtime::{Lease, blocking};

/// Give freshly started servers a moment to report their tools. A server that is slow, stopped
/// or retrying doesn't hold the launch longer than this; the session simply starts without it.
async fn await_ready(manager: &omgui_mcp::Manager) {
    let waits = manager.specs().into_iter().filter(|spec| spec.enabled).filter_map(|spec| manager.watch(&spec.name))
        .map(|mut status| async move {
            let _ = tokio::time::timeout(Duration::from_secs(3), status.wait_for(|status| {
                !matches!(status, omgui_mcp::Status::Starting | omgui_mcp::Status::Stopped)
            })).await;
        });
    futures::future::join_all(waits).await;
}

/// The project filter for MCP tool names. Applying it to in-process host tools keeps a
/// disabled server tool unreachable even if its server is still running.
fn filter(settings: &ProjectTools) -> Arc<omgui_mcp::Filter> {
    let settings = settings.clone();
    Arc::new(move |server: &str, tool: &str| settings.mcp_tool_enabled(server, tool))
}

/// Drop contributed tools the project disabled by their harness-facing name.
fn retain_allowed(tools: &mut Vec<omgui_contracts_base::tools::ToolSpec>, disabled: &[String]) {
    tools.retain(|tool| !disabled.contains(&tool.name));
}

/// Apply the project's tool settings and the workspace's shared servers to one launch.
/// MCP-capable harnesses get the stored servers and the workspace's remote MCP endpoint;
/// harnesses that take host tools get the same servers and remote tools in process. Remote
/// calls still pass the host's limits and the application's single approval prompt.
pub(crate) async fn contribute(lease: &Lease, app: &Application, harness: &str, config: &mut SessionConfig) {
    let Some(adapter) = app.adapter(harness) else { return };
    let capabilities = adapter.capabilities();
    if !capabilities.mcp_servers && !capabilities.host_tools { return }

    let project = config.project.clone().unwrap_or_default();
    let runtime = lease.tools();
    let data_dir = lease.data_dir().to_path_buf();
    // The service learns the saved hosts when it is created; later edits refresh it directly.
    let created = !runtime.has_remote_service();
    let service = blocking({
        let runtime = Arc::clone(&runtime);
        let app = Application::clone(app);
        let data_dir = data_dir.clone();
        move || runtime.remote_service(&data_dir, &app).map_err(napi::Error::from_reason)
    }).await;
    let service = match service {
        Ok(service) => Some(service),
        Err(error) => {
            eprintln!("Remote tools are unavailable: {}", error.reason);
            None
        }
    };

    let settings = blocking({
        let data_dir = data_dir.clone();
        let runtime = Arc::clone(&runtime);
        move || {
            let saved = ConfigStore::in_dir(&data_dir).load().map_err(|error| crate::operation_error("Read project tool settings", error))?;
            if created {
                for warning in runtime.refresh_hosts(&saved.remote_hosts) {
                    eprintln!("A Remote host is unavailable: {warning}");
                }
            }
            Ok::<_, napi::Error>(saved.project_tools(&project))
        }
    }).await;
    let settings = settings.unwrap_or_else(|error| {
        eprintln!("Not applying project tool settings: {}", error.reason);
        ProjectTools::default()
    });

    for name in omgui_mcp::session_disabled_tools(&settings) {
        if !config.disabled_tools.contains(&name) {
            config.disabled_tools.push(name);
        }
    }

    let allowed = filter(&settings);
    if capabilities.mcp_servers {
        match runtime.mcp_registry(&data_dir).await {
            Ok(registry) => {
                config.mcp_servers.extend(registry.specs().await.into_iter()
                    .filter(|spec| spec.enabled && spec.name != "loa")
                    .map(|spec| McpServerSpec { name: spec.name, transport: spec.transport }));
                if let Some(service) = &service {
                    match runtime.remote_http(service).await {
                        Ok(http) => config.mcp_servers.push(http.session_spec(&config.session_id)),
                        Err(error) => eprintln!("Remote MCP tools are unavailable: {error}"),
                    }
                }
            }
            Err(error) => eprintln!("MCP servers are unavailable: {error}"),
        }
        return;
    }
    if !capabilities.host_tools { return }

    let mut tools = match runtime.mcp_manager(&data_dir).await {
        Ok(manager) => {
            await_ready(&manager).await;
            omgui_mcp::host_tools(&manager, Arc::clone(&allowed))
        }
        Err(error) => {
            eprintln!("MCP tools are unavailable: {error}");
            Vec::new()
        }
    };
    if let Some(service) = &service {
        tools.extend(omgui_remote::tools(Arc::clone(service)).into_iter()
            .filter(|spec| allowed(omgui_remote::SERVER_NAME, &spec.name)));
    }
    config.host_tools.extend(tools);
    retain_allowed(&mut config.host_tools, &config.disabled_tools);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use omgui_contracts_base::tools::{CallCtx, ToolOutput};
    use omgui_util::error::{Errc, Error};

    fn spec(name: &str) -> omgui_contracts_base::tools::ToolSpec {
        omgui_contracts_base::tools::ToolSpec {
            name: name.to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({}),
            read_only: false,
            destructive: false,
            run: Arc::new(|_: CallCtx, _: serde_json::Value| Box::pin(async {
                Err::<ToolOutput, Error>(Error::new(Errc::Unsupported, "test tool"))
            })),
        }
    }

    #[test]
    fn project_disables_cover_builtin_and_mcp_names() {
        let settings = ProjectTools {
            disabled_tools: BTreeSet::from(["remote_bash".to_owned()]),
            disabled_mcp_tools: BTreeMap::from([("git".to_owned(), BTreeSet::from(["push".to_owned()]))]),
        };
        let names = omgui_mcp::session_disabled_tools(&settings);
        assert!(names.contains(&"remote_bash".to_owned()));
        assert!(names.contains(&"mcp__git__push".to_owned()));
        assert!(settings.mcp_tool_enabled("git", "pull"));
        assert!(!settings.mcp_tool_enabled("git", "push"));
    }

    #[test]
    fn disabled_names_remove_host_tools_by_their_harness_name() {
        let mut tools = vec![spec("remote_bash"), spec("remote_file"), spec("git__push")];
        retain_allowed(&mut tools, &["remote_bash".to_owned()]);
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["remote_file", "git__push"]);
    }
}
