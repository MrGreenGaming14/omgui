//! Structured Docker MCP tools. The Engine transport has no approval policy;
//! every tool applies the policy before making any sensitive Engine request.

use super::engine::{ContainerId, Engine, INVENTORY_LIMIT, Lifecycle, Logs};
use super::{Approve, not_approved};
use omgui_contracts_base::tools::{ToolOutput, ToolSpec};
use omgui_util::error::{Errc, Result, fail};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[derive(Clone)]
struct Tools {
    engine: Engine,
    approval: Option<Approve>,
}

impl Tools {
    fn spec<A, F, Fut>(&self, name: &str, description: &str, run: F) -> ToolSpec
    where
        A: DeserializeOwned + JsonSchema + Send + 'static,
        F: Fn(Tools, String, A) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<ToolOutput>> + Send + 'static,
    {
        let tools = self.clone();
        ToolSpec::typed(name, description, move |ctx, args| {
            let call = (!ctx.session_id.trim().is_empty()).then(|| run(tools.clone(), ctx.session_id, args));
            async move {
                match call {
                    Some(call) => call.await,
                    None => fail(Errc::PermissionDenied, "Docker tools require a local owning session"),
                }
            }
        })
    }

    async fn approve(&self, owner: String, title: &str, detail: String) -> Result<()> {
        let ask = self.approval.as_ref().ok_or_else(not_approved)?;
        ask(owner, title.to_owned(), detail).await
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ContainerArgs {
    /// Full 64-character lowercase container ID from docker_list_containers.
    container: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LogArgs {
    /// Full 64-character lowercase container ID from docker_list_containers.
    container: String,
    /// Last N lines (default 100, maximum 1000).
    tail: Option<u32>,
    /// Only return logs since this Unix timestamp in seconds.
    since: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExecArgs {
    /// Full 64-character lowercase container ID from docker_list_containers.
    container: String,
    /// Executable and arguments. Docker runs these as argv, not a shell script.
    argv: Vec<String>,
}

fn validate_argv(argv: &[String]) -> Result<()> {
    if argv.first().is_none_or(String::is_empty) || argv.len() > 64 {
        return fail(Errc::InvalidArgument, "Docker exec requires a nonempty executable and at most 64 argv entries");
    }
    let mut remaining = 4096;
    for arg in argv {
        if arg.len() > remaining || arg.contains('\0') {
            return fail(Errc::InvalidArgument, "Docker exec argv must not contain NUL or exceed 4096 UTF-8 bytes");
        }
        remaining -= arg.len();
    }
    Ok(())
}

fn output(value: impl Serialize) -> Result<ToolOutput> {
    Ok(ToolOutput::text(serde_json::to_string(&value)?))
}

pub(super) fn specs(engine: Engine, approval: Option<Approve>) -> Vec<ToolSpec> {
    let tools = Tools { engine, approval };
    let limit = |what: &str| format!("List up to {INVENTORY_LIMIT} {what} on the selected local Docker Engine.");
    let mut specs = vec![
        tools.spec("docker_list_containers", &limit("containers (including stopped containers) and their status and ports"), |t, _, _: NoArgs| async move {
            output(t.engine.containers().await?)
        }).read_only(),
        tools.spec("docker_list_images", &limit("images with tags, digests and size"), |t, _, _: NoArgs| async move {
            output(t.engine.images().await?)
        }).read_only(),
        tools.spec("docker_list_volumes", &limit("volumes with drivers and scope"), |t, _, _: NoArgs| async move {
            output(t.engine.volumes().await?)
        }).read_only(),
        tools.spec("docker_list_networks", &limit("networks with drivers, scope and attachment properties"), |t, _, _: NoArgs| async move {
            output(t.engine.networks().await?)
        }).read_only(),
        tools.spec("docker_inspect", "With local approval, inspect container state, health summary, ports, mounts and environment variable names (not values).", |t, owner, a: ContainerArgs| async move {
            let id: ContainerId = a.container.parse()?;
            t.approve(owner, "Docker: inspect container", format!("Read metadata for local container {id}.")).await?;
            output(t.engine.inspect(&id).await?)
        }).read_only(),
        tools.spec("docker_logs", "With local approval, read a bounded tail of container logs. Logs may contain secrets.", |t, owner, a: LogArgs| async move {
            let id = a.container.parse()?;
            let options = Logs { tail: a.tail, since: a.since }.validate()?;
            t.approve(owner, "Docker: read container logs", format!("Share logs from local container {id} with this session. The logs may contain secrets.")).await?;
            output(t.engine.read_logs(&id, options).await?)
        }).read_only(),
        tools.spec("docker_exec", "With local approval, run argv noninteractively as the container's default user. Returns bounded stdout/stderr and exit code. Disconnecting or timing out does not guarantee the command stopped.", |t, owner, a: ExecArgs| async move {
            let id = a.container.parse()?;
            validate_argv(&a.argv)?;
            t.approve(owner, "Docker: execute a command in a container", format!("Run this argv as the default user in local container {id}:\n{:?}", a.argv)).await?;
            output(t.engine.run_command(&id, &a.argv).await?)
        }).destructive(),
    ];
    for (name, title, action) in [
        ("docker_start_container", "Start a local Docker container with approval.", Lifecycle::Start),
        ("docker_stop_container", "Stop a local Docker container with approval.", Lifecycle::Stop),
        ("docker_restart_container", "Restart a local Docker container with approval.", Lifecycle::Restart),
        ("docker_remove_container", "Remove a stopped local Docker container with approval without removing its volumes.", Lifecycle::Remove),
    ] {
        let spec = tools.spec(name, title, move |t, owner, a: ContainerArgs| async move {
            let id = a.container.parse()?;
            let verb = action.name();
            t.approve(owner, "Docker: modify container", format!("{verb} local container {id}.")).await?;
            t.engine.lifecycle(&id, action).await?;
            output(serde_json::json!({"container": id, "action": action}))
        });
        specs.push(if matches!(action, Lifecycle::Start) { spec } else { spec.destructive() });
    }
    specs
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
