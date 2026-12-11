//! Project tool settings, MCP servers and remote tools for a native session launch.
//!
//! Everything here comes from the workspace the Tools tile already drives: one MCP registry,
//! one audited SSH service and the same host prompt queue. A launch only receives what its
//! harness declares it can consume, and the project's disabled names are applied first.
use std::sync::Arc;
use std::time::Duration;

use omgui_app::Application;
use omgui_contracts_base::tools::{CallCtx, ToolSpec};
use omgui_contracts_harness::{SessionConfig, SessionState};
use omgui_core::attr;
use omgui_settings::app::{ConfigStore, ProjectTools};
use omgui_util::error::{Errc, Error, Result};

use crate::runtime::{Lease, blocking};
use crate::tools::SessionToolsLaunch;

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
fn retain_allowed(tools: &mut Vec<ToolSpec>, disabled: &[String]) {
    tools.retain(|tool| !disabled.contains(&tool.name));
}

/// Scope execution to the bound local session and the same project policy that built its tool list.
struct ToolScope {
    app: Application,
    session: String,
    harness: String,
    project: Option<String>,
    policy: ProjectTools,
}

impl ToolScope {
    async fn check(self: Arc<Self>, ctx: &CallCtx) -> Result<()> {
        if ctx.session_id != self.session {
            return Err(Error::new(Errc::PermissionDenied, "These tools belong to a different session."));
        }
        tokio::task::spawn_blocking(move || {
            let current = self.app.config().load()?.project_tools(self.project.as_deref().unwrap_or(""));
            let binding = self.app.binding(&self.session);
            let session_matches = self.app.library().live(&self.session).is_some_and(|live| live.writer.with_dom(|dom| {
                dom.root().is_some_and(|root| {
                    root.str_attr(attr::PROJECT) == self.project.as_deref()
                        && root.str_attr(attr::NODE) == Some(self.app.node())
                        && root.attr(attr::DELEGATED_ACCESS).is_none()
                })
            }));
            if !session_matches || current != self.policy || !binding.is_some_and(|binding| {
                binding.harness() == self.harness && binding.state() != SessionState::Closed
            }) {
                return Err(Error::new(Errc::PermissionDenied,
                    "Workspace tools no longer match the session or project settings. Reconnect this session to refresh them."));
            }
            Ok(())
        }).await?
    }
}

fn scope_tools(tools: &mut [ToolSpec], scope: Arc<ToolScope>) {
    for tool in tools {
        let run = Arc::clone(&tool.run);
        let scope = Arc::clone(&scope);
        tool.run = Arc::new(move |ctx, args| {
            let scope = Arc::clone(&scope);
            let run = Arc::clone(&run);
            Box::pin(async move {
                scope.check(&ctx).await?;
                run(ctx, args).await
            })
        });
    }
}

/// Apply the project's tool settings and the workspace's shared servers to one launch.
/// Harnesses that take host tools get the filtered servers and remote tools in process.
/// MCP-only harnesses get one session-scoped localhost endpoint holding the same workspace
/// tools, so a stored server starts once and a project-disabled tool is never offered.
/// Remote calls still pass the host's limits and the application's single approval prompt.
pub(crate) async fn contribute(lease: &Lease, app: &Application, harness: &str, config: &mut SessionConfig) -> Option<SessionToolsLaunch> {
    // OpenCode's daemon registers MCP servers per directory, not per session.
    if config.delegated_access.is_some() || harness == "opencode" || app.binding(&config.session_id).is_some() { return None; }
    let capabilities = app.adapter(harness)?.capabilities();
    if !capabilities.mcp_servers && !capabilities.host_tools { return None; }

    let project = config.project.clone().unwrap_or_default();
    let runtime = lease.tools();
    let data_dir = lease.data_dir().to_path_buf();

    // Fail closed: without the project's settings no MCP server, host tool or remote tool is granted.
    let saved = blocking({
        let data_dir = data_dir.clone();
        move || ConfigStore::in_dir(&data_dir).load()
            .map(|saved| (saved.project_tools(&project), saved.remote_hosts))
            .map_err(|error| crate::operation_error("Read project tool settings", error))
    }).await;
    let (settings, hosts) = match saved {
        Ok(saved) => saved,
        Err(error) => {
            runtime.clear_hosts();
            eprintln!("Not contributing tools: the project tool settings could not be read ({})", error.reason);
            return None;
        }
    };

    let netd = lease.netd().clone();
    let service = blocking({
        let runtime = Arc::clone(&runtime);
        let app = Application::clone(app);
        let data_dir = data_dir.clone();
        let netd = netd.clone();
        move || runtime.remote_service(&data_dir, &netd, &app).map_err(napi::Error::from_reason)
    }).await;
    let service = match service {
        Ok(service) => Some(service),
        Err(error) => {
            eprintln!("Remote tools are unavailable: {}", error.reason);
            None
        }
    };
    // An unchanged config is already resolved in the shared service, so a new session does not
    // run `ssh -G` for every host again. Edits refresh through the Tools remote-host paths.
    if service.is_some() {
        let refresh = blocking({
            let runtime = Arc::clone(&runtime);
            let data_dir = data_dir.clone();
            move || Ok::<_, napi::Error>(runtime.refresh_hosts(&data_dir, &hosts, false))
        }).await;
        match refresh {
            Ok(refresh) => {
                for warning in refresh.problems { eprintln!("A Remote host is unavailable: {warning}") }
            }
            Err(error) => eprintln!("Could not refresh Remote hosts: {}", error.reason),
        }
    }

    if capabilities.host_tools {
        for name in omgui_mcp::session_disabled_tools(&settings) {
            if !config.disabled_tools.contains(&name) {
                config.disabled_tools.push(name);
            }
        }
    }

    let allowed = filter(&settings);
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
    retain_allowed(&mut tools, &config.disabled_tools);
    tools.retain(|spec| !settings.disabled_tools.contains(&spec.name));
    scope_tools(&mut tools, Arc::new(ToolScope {
        app: app.clone(), session: config.session_id.clone(), harness: harness.to_owned(), project: config.project.clone(), policy: settings,
    }));
    if capabilities.host_tools {
        // Use host tools even for adapters that also accept MCP; the app can enforce the project filter.
        config.host_tools.extend(tools);
        retain_allowed(&mut config.host_tools, &config.disabled_tools);
        return None;
    }

    // Proxy the filtered workspace tools, never forward raw stdio specs that would start another server.
    if tools.is_empty() { return None; }
    match runtime.session_tools_spec(app, &config.session_id, tools).await {
        Ok((spec, pending)) => {
            config.mcp_servers.push(spec);
            Some(pending)
        }
        Err(error) => {
            eprintln!("Session MCP tools are unavailable: {error}");
            None
        }
    }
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

    #[tokio::test]
    async fn contributed_tools_cannot_run_until_the_session_is_bound() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
        use omgui_session::library::Library;

        struct OnlyLocal;
        impl Authorize for OnlyLocal {
            fn authorize(&self, _: &SessionId, _: &NodeKey, _: &omgui_core::Draft, _: &omgui_core::Dom) -> Result<()> {
                Err(Error::new(Errc::PermissionDenied, "local only"))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("sessions"), JournalOptions::default()).unwrap();
        let library = Arc::new(Library::new(store, NodeKey([4; 32]), Arc::new(OnlyLocal)));
        let app = Application::new(library, dir.path().to_owned(), "node".into());
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tool = spec("workspace_tool");
        let count = Arc::clone(&calls);
        tool.run = Arc::new(move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok(ToolOutput { blocks: Vec::new(), is_error: false }) })
        });
        scope_tools(std::slice::from_mut(&mut tool), Arc::new(ToolScope {
            app, session: "one".into(), harness: "omp".into(), project: None, policy: ProjectTools::default(),
        }));
        for session in ["one", "other"] {
            let error = (tool.run)(CallCtx { session_id: session.into(), ..CallCtx::default() }, serde_json::json!({})).await.unwrap_err();
            assert_eq!(error.code, Errc::PermissionDenied);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn disabled_names_remove_host_tools_by_their_harness_name() {
        let mut tools = vec![spec("remote_bash"), spec("remote_file"), spec("git__push")];
        retain_allowed(&mut tools, &["remote_bash".to_owned()]);
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["remote_file", "git__push"]);
    }
}
