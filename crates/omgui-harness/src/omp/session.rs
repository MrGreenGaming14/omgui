use super::audio;
use super::mapper::{COMMANDS_SINCE, Input, Mapper, RENAME, Reply};
use super::native::{self, X_SESSION_FILE};
use omgui_settings::models::rpc::ModelInfo;
use super::rpc::{self, BashResult, CancellationResult, Command, CompactionResult, Event, ImageContent, Incoming, PromoteQueuedResult, PromptAck, QueuedQueue, RemoveQueuedResult, RestoredQueue, RpcClient, RpcModelPickerResult, RpcModelPickerRow, SpawnOptions, StartFailure, WeakRpcClient, WordPrediction};
use super::{GOAL_CONTINUATION, HARNESS, MEMORY_OFF};
use super::todo::{self, CurrentTodos};
use crate::kit::proc::ExitCause;
use crate::kit::rpc::RpcError;
use crate::kit::insert_root;
use async_trait::async_trait;
use omgui_contracts_account::{McpServerSpec, McpTransport};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Adapter, Answer, AudioCommand, AudioEvent, AudioRequest, BtwRecord, Availability, Capabilities, ContextDelivery, DeliveryError, DraftAttachments, Feature, GoalInfo, GoalOp, HarnessModel, HarnessSession, ModelSelection, ModelSwitch, OMP_REWIND_TODOS_ATTR, OmpRewindTodo, ProbeFlights, Prompt, QueueKind, RecoveredInput, RewindBinding, RewindOutcome, RewindReceipt, RewindRecorder, SessionConfig, SessionEvent, SessionOption, SessionState, SessionStats, SubagentTranscript, mention, unsupported};
use omgui_contracts_harness::{AvailabilityStatus, NativeWorkerConfig, NativeWorkerStatus};
use omgui_contracts_base::tools::{CallCtx, ToolSpec};
use omgui_core::{DecisionKind, Dom, DomWriter, ElementKind, JobKind, JobStatus, MemorySink, NodeId, PatchSink, SCHEMA_VERSION, Value, attr};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{Owner, track_tokio};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, watch};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum MemoryMode {
    #[default]
    AppDigests,
    OmpMemory,
}

#[derive(Clone, Debug)]
pub struct OmpAdapterConfig {
    pub node: String,
    pub executable: PathBuf,
    pub memory: MemoryMode,
    pub state_dir: PathBuf,
    pub approval_mode: Option<String>,
    pub session_dir: Option<PathBuf>,
    pub ready_timeout: Duration,
    pub shutdown_grace: Duration,
}

impl OmpAdapterConfig {
    pub fn new(node: impl Into<String>, state_dir: impl Into<PathBuf>) -> Self {
        let (node, state_dir, executable) = (node.into(), state_dir.into(), PathBuf::from("omp"));
        let (ready_timeout, shutdown_grace) = (Duration::from_secs(60), Duration::from_secs(10));
        Self { node, executable, memory: MemoryMode::AppDigests, state_dir, approval_mode: None, session_dir: None, ready_timeout, shutdown_grace }
    }

    fn spawn_options(&self, session: &SessionConfig, resume: Option<&str>) -> Result<SpawnOptions> {
        let mut opts = SpawnOptions::new(session.executable.clone().unwrap_or_else(|| self.executable.clone()));
        opts.rpc_ui = true;
        opts.ready_timeout = self.ready_timeout;
        opts.cwd = Some(session.cwd.clone());
        opts.env = session.env.iter().map(|(k, v)| (k.into(), v.into())).collect();
        opts.host_tools = session.host_tools.clone();
        opts.ctx = CallCtx { session_id: session.session_id.clone(), ..Default::default() };
        if session.app_plan {
            // Plan mode is enforced by the process, not by prompt text: the launch flags are the
            // policy and the startup roster check proves the installed OMP applied it.
            opts.args.extend(SANDBOX_FLAGS.map(OsString::from));
            opts.host_tools.clear();
        }
        let mut arg = |flag: &str, value: OsString| opts.args.extend([flag.into(), value]);
        let digests = self.memory == MemoryMode::AppDigests;
        if digests {
            arg("--config", write_state_file(&self.state_dir, "memory-off.yml", MEMORY_OFF)?.into());
        }
        let id: String = session.session_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let id = if id.is_empty() { "session" } else { id.as_str() };
        if session.delegated_access.is_none() {
            let approvals = host_approvals(&session.host_tools, None);
            if !approvals.is_empty() {
                arg("--config", write_state_file(&self.state_dir, &format!("tool-approvals-{id}.yml"), &json!({"tools": {"approval": approvals}}).to_string())?.into());
            }
        }
        let context = session.context.as_deref().filter(|s| digests && !s.trim().is_empty());
        let instructions = session.instructions.as_deref().filter(|s| !s.trim().is_empty());
        let native_subagents = match session.delegated_access {
            None | Some(AccessLevel::Full) => session.mcp_servers.iter().any(|server| server.name == "loa")
                || session.host_tools.iter().any(|tool| tool.name == "delegate"),
            _ => false,
        };
        let prompt: Vec<&str> = context.into_iter().chain(instructions)
            .chain(native_subagents.then_some(NATIVE_SUBAGENT_ROUTING)).collect();
        if !prompt.is_empty() {
            arg("--append-system-prompt", write_state_file(&self.state_dir, &format!("context-{id}.md"), &prompt.join("\n\n"))?.into());
        }
        if let Some(dir) = &self.session_dir {
            arg("--session-dir", dir.into());
        }
        if session.app_plan || session.sandbox_only {
            // The sandbox runner pre-approves a worker's own tool calls and refuses everything
            // else; a plan launch asks for everything and never inherits yolo.
            arg("--approval-mode", "always-ask".into());
        } else if session.delegated_access == Some(AccessLevel::Full) {
            // The board and lead granted Full. OMP still honors per-tool policies in yolo.
            arg("--approval-mode", "yolo".into());
        } else if let Some(mode) = self.ordinary_approval(session) {
            arg("--approval-mode", mode.into());
        }
        if let Some(model) = &session.model {
            arg("--model", model.into());
        }
        if let Some(file) = resume {
            arg("--resume", file.into());
        }
        if session.sandbox_only {
            // The worker harness runs on this host, so it must not reach any host tool source:
            // no native tools, extensions, LSP, skills, rules, project context or memory. Its
            // only tools are the host tools the app registers explicitly below.
            opts.args.extend(SANDBOX_FLAGS.map(OsString::from));
        } else if session.delegated_access == Some(AccessLevel::ReadOnly) {
            opts.args.extend(["--no-tools", "--no-extensions", "--no-lsp", "--no-skills", "--no-prewalk", "--no-rules", "--no-context-files", "--no-title"].map(OsString::from));
        } else if !session.app_plan && !session.disabled_tools.is_empty() {
            // A plan launch selects its own read roster after the help probe; never widen it with
            // the ordinary default tool set.
            opts.args.push(tools_arg(&enabled_builtins(&session.disabled_tools)));
            // Removing the visible tool alone still permits automatic diagnostics.
            if tool_disabled(&session.disabled_tools, "lsp") { opts.args.push("--no-lsp".into()); }
        }
        if let Some(effort) = &session.effort {
            opts.args.push(format!("--thinking={effort}").into());
        }
        Ok(opts)
    }

    fn ordinary_approval<'a>(&'a self, session: &'a SessionConfig) -> Option<&'a str> {
        if session.delegated_access.is_some() { return None; }
        [session.approval_mode.as_deref(), self.approval_mode.as_deref()].into_iter().flatten()
            .find(|mode| crate::registry::OMP_APPROVAL_MODES.contains(mode))
    }

    fn spawn_options_with_mcp(&self, session: &SessionConfig, resume: Option<&str>) -> Result<(SpawnOptions, Option<PluginDir>)> {
        let mut options = self.spawn_options(session, resume)?;
        let route = session.lsp_broker.as_ref().filter(|_| {
            !session.app_plan && !session.sandbox_only
                && !session.disabled_tools.iter().any(|name| matches!(name.as_str(), "read" | "lsp"))
                && match session.delegated_access {
                    Some(AccessLevel::Full) => session.delegation_source_cwd.is_some(),
                    None => self.ordinary_approval(session) == Some("yolo"),
                    _ => false,
                }
        });
        if route.is_none() {
            super::lsp_broker::clear_route(&mut options);
            if session.lsp_broker.is_some() && !options.args.iter().any(|arg| arg == "--no-lsp") {
                options.args.push("--no-lsp".into());
            }
            if session.mcp_servers.is_empty() { return Ok((options, None)); }
        }
        let plugin = PluginDir::create(&self.state_dir, &session.mcp_servers)?;
        if let Some(route) = route {
            super::configure_lsp_broker(route, &session.cwd, plugin.path(), &mut options)?;
        } else {
            options.args.extend(["--plugin-dir".into(), plugin.path().as_os_str().to_os_string()]);
        }
        if session.mcp_servers.iter().any(|server| server.name == "loa") {
            // OMGUI binds a delegation to the exact running tool call and its typed input. OMP's
            // command and eval presentations journal only the outer bash/eval call (#852).
            let direct_tools = plugin.path().join("direct-tools.yml");
            omgui_util::fs::write_atomic(&direct_tools, br#"{"tools":{"commands":false},"mcp":{"evalNamespaces":false}}"#, Some(0o600))?;
            options.args.extend(["--config".into(), direct_tools.into_os_string()]);
        }
        Ok((options, Some(plugin)))
    }

    async fn add_goal_default(&self, session: &SessionConfig, options: &mut SpawnOptions) -> Result<()> {
        for scope in ["global", "project"] {
            let command = crate::kit::proc::session_command(session, &self.executable);
            let Ok(output) = access_probe(command, "config", &["list", "--scope", scope, "--json"]).await else {
                return Ok(());
            };
            let Ok(settings) = serde_json::from_slice::<serde_json::Map<String, Json>>(&output) else {
                return Ok(());
            };
            if settings.contains_key("goal.continuationModes") {
                return Ok(());
            }
        }

        // OMP loads PI_CONFIG_FILES in order, before --config. The generated
        // default must precede any user overlays, not replace them.
        const KEY: &str = "PI_CONFIG_FILES";
        let path = write_state_file(&self.state_dir, "goal-continuation.yml", GOAL_CONTINUATION)?;
        let Ok(mut files) = std::env::join_paths([std::path::absolute(path)?]) else { return Ok(()) };
        let existing = options.env.iter_mut().find(|(key, _)| {
            key == KEY || cfg!(windows) && key.to_str().is_some_and(|key| key.eq_ignore_ascii_case(KEY))
        });
        let inherited = existing.is_none().then(|| std::env::var_os(KEY)).flatten();
        let user_files = existing.as_ref().map(|(_, value)| value.as_os_str()).or(inherited.as_deref());
        if let Some(user_files) = user_files.filter(|files| !files.is_empty()) {
            files.push(if cfg!(windows) { ";" } else { ":" });
            files.push(user_files);
        }
        if let Some((_, value)) = existing {
            *value = files;
        } else {
            options.env.push((KEY.into(), files));
        }
        Ok(())
    }
}

const DEFAULT_TOOLS: &[&str] = &["read", "edit", "write", "bash", "grep", "glob", "find", "eval", "task", "wait", "todo", "ask", "web_search", "lsp", "ast_edit", "debug"];
const READ_TOOLS: &[&str] = &["read", "grep", "glob", "find"];
/// The built-ins an app-enforced plan session may keep. `find` is excluded: installed OMP needs
/// its native judge model for it and refuses a session whose only tools include it, so asking for
/// it would make every Plan launch fail closed.
const PLAN_READ_TOOLS: &[&str] = &["read", "grep", "glob"];
/// Every source of host-side tools and startup configuration a sandbox-only worker must not load.
const SANDBOX_FLAGS: [&str; 8] = ["--no-tools", "--no-extensions", "--no-lsp", "--no-skills", "--no-prewalk", "--no-rules", "--no-context-files", "--no-title"];
const ACCESS_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

// OMP does not alias built-ins; its native task tool is the only wire spelling.
const NATIVE_SUBAGENT_ROUTING: &str = "For ordinary subagent work, use OMP's built-in `task` tool when available. \
    Use LOA `delegate` only for an explicitly requested separate CLI session or another harness, \
    not as a fallback when native subagents are unavailable.";

fn tool_disabled(disabled: &[String], tool: &str) -> bool {
    disabled.iter().any(|off| off == tool || tool == "task" && off == "subagent")
}

fn enabled_builtins(disabled: &[String]) -> Vec<&'static str> {
    DEFAULT_TOOLS.iter().copied().filter(|tool| !tool_disabled(disabled, tool)).collect()
}

fn tools_arg(tools: &[&str]) -> OsString {
    if tools.is_empty() { "--no-tools".into() } else { format!("--tools={}", tools.join(",")).into() }
}

fn drop_unavailable_tools(opts: &mut SpawnOptions, stderr: &str) -> bool {
    const MARKER: &str = " unavailable in this session: ";
    let Some((_, list)) = stderr.lines().filter(|line| line.contains("Built-in tool")).find_map(|line| line.split_once(MARKER)) else { return false };
    let unavailable: Vec<&str> = list.trim_end_matches('.').split(',').map(str::trim).filter(|tool| !tool.is_empty()).collect();
    let Some(index) = opts.args.iter().position(|arg| arg.to_str().is_some_and(|arg| arg.starts_with("--tools="))) else { return false };
    let current = &opts.args[index];
    let next = tools_arg(&current.to_string_lossy()["--tools=".len()..].split(',').filter(|tool| !unavailable.contains(tool)).collect::<Vec<_>>());
    if next == *current { return false; }
    if next == "--no-tools" && opts.args.iter().any(|arg| arg == "--no-tools") {
        opts.args.remove(index);
    } else {
        opts.args[index] = next;
    }
    true
}

/// Host tools are exec-tier to OMP; grant only app-verified reads that
/// don't shadow an operator policy or a default built-in.
fn host_approvals(tools: &[ToolSpec], inherited: Option<&serde_json::Map<String, Json>>) -> serde_json::Map<String, Json> {
    tools.iter().filter_map(|tool| {
        let name = tool.name.as_str();
        (tool.read_only && !tool.destructive && !DEFAULT_TOOLS.contains(&name)
            && !inherited.is_some_and(|policies| policies.contains_key(name)))
            .then(|| (tool.name.clone(), json!("allow")))
    }).collect()
}

fn flag_help<'a>(help: &'a str, flag: &str) -> Option<&'a str> {
    let (start, found) = help.match_indices(flag).find(|(start, found)| {
        help[..*start].rsplit('\n').next().is_some_and(|prefix| prefix.trim().is_empty())
            && help[*start + found.len()..].chars().next().is_none_or(|c| c == '=' || c.is_whitespace())
    })?;
    let description = &help[start + found.len()..];
    let end = description.match_indices('\n')
        .find(|(start, _)| description[*start + 1..].trim_start_matches([' ', '\t']).starts_with('-'))
        .map_or(description.len(), |(start, _)| start);
    Some(&description[..end])
}

fn no_tools_help(help: &str) -> Option<String> {
    Some(flag_help(help, "--no-tools")?.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Whether this installed OMP can launch a sandbox-only session. `--no-tools` must promise that it
/// loads no MCP, extensions or custom tools, every disabling flag must exist, and the session must
/// be able to force ask-before-run so no unknown tool executes unattended.
fn sandbox_support(help: &str) -> bool {
    let strict_no_tools = no_tools_help(help).is_some_and(|description| {
        ["load no MCP", "extensions", "custom tools"].iter().all(|word| description.contains(word))
    });
    let flags = SANDBOX_FLAGS[1..].iter().all(|flag| flag_help(help, flag).is_some());
    let approval = flag_help(help, "--approval-mode").is_some_and(|approval| approval.contains("always-ask"));
    strict_no_tools && flags && approval
}

/// The sandbox-only launch overlay: no extension roots, no project MCP startup, and no tool that
/// isn't an explicitly registered host tool.
fn sandbox_policy(host_tools: &[ToolSpec]) -> Json {
    let approvals: serde_json::Map<String, Json> =
        host_tools.iter().map(|tool| (tool.name.clone(), json!("allow"))).collect();
    json!({"extensions": [], "mcp": {"enableProjectConfig": false}, "tools": {"approval": approvals}})
}

/// The first active tool in OMP's reported roster that isn't an explicitly registered host tool.
fn unexpected_tool<'a>(dumped: &'a [Json], host_tools: &[ToolSpec]) -> Option<&'a str> {
    let registered: BTreeSet<&str> = host_tools.iter().map(|tool| tool.name.as_str()).collect();
    dumped.iter().filter_map(|tool| tool.get("name").and_then(Json::as_str))
        .find(|name| !registered.contains(name))
}

/// The built-in tools an app-enforced plan launch may keep: read-only investigation only.
fn plan_read_tools(disabled: &[String]) -> Vec<&'static str> {
    PLAN_READ_TOOLS.iter().copied().filter(|name| !disabled.iter().any(|off| off.as_str() == *name)).collect()
}

/// The first reported tool outside the verified plan roster, or an unnamed entry.
fn unexpected_roster_tool(dumped: &[Json], permitted: &[&str]) -> Option<String> {
    for tool in dumped {
        match tool.get("name").and_then(Json::as_str) {
            Some(name) if permitted.contains(&name) => {}
            Some(name) => return Some(name.to_owned()),
            None => return Some("an unnamed tool".to_owned()),
        }
    }
    None
}

const READ_ONLY: u8 = 1;
const CAPPED_WRITES: u8 = 2;
const FULL: u8 = 4;

fn delegation_support(help: &str, no_tools: Option<&str>) -> u8 {
    let mut supported = 0;
    if no_tools.is_some_and(|description| description.contains("load no MCP")
        && description.contains("extensions") && description.contains("custom tools")) {
        supported |= READ_ONLY;
    }
    if let Some(approval) = flag_help(help, "--approval-mode") {
        if approval.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').any(|word| word == "yolo") {
            supported |= FULL;
        }
        if approval.contains("always-ask|always-ask-cached|write|yolo") && help.contains("--no-extensions") {
            supported |= CAPPED_WRITES;
        }
    }
    supported
}

fn same_effective_policy(source: &Json, target: &Json) -> bool {
    // Compare effective values, not config-list provenance or unrelated preferences.
    const KEYS: &[&str] = &[
        "tools.approval", "tools.approvalMode", "tools.restrictedFolders", "tools.commands",
        "toolInterceptor.enabled", "toolInterceptor.rules", "workspace.additionalDirectories",
        "bash.enabled", "bash.patterns", "bash.allowedEnvVars", "bash.allowCompoundCommands",
        "bash.gitGuard", "bashInterceptor.enabled", "bashInterceptor.patterns", "bash.direnv",
        "shellPath", "shellCommandPrefix",
        "extensions", "disabledExtensions", "extensionHandlers.modeControl",
        "mcp.enableProjectConfig", "mcp.evalNamespaces", "mcp.builtinTransforms",
        "skills.enabled", "skills.enableSkillCommands", "skills.customDirectories",
        "skills.ignoredSkills", "skills.includeSkills", "skills.manualSkills",
        "skills.enableClaudeProject", "skills.enablePiUser", "skills.enablePiProject",
        "skills.enableAgentsUser", "skills.enableAgentsProject",
        "commands.enableClaudeProject", "commands.enableOpencodeProject",
        "lsp.enabled", "lsp.formatOnWrite", "lsp.diagnosticsOnWrite", "lsp.diagnosticsOnEdit",
        "edit.mode", "edit.blockAutoGenerated", "edit.enforceSeenLines",
        "eval.js", "eval.py", "eval.tools.enabled", "python.interpreter",
        "ask.enabled", "astEdit.enabled", "astGrep.enabled", "async.enabled", "autolearn.enabled",
        "checkpoint.enabled", "debug.enabled", "find.enabled", "glob.enabled", "grep.enabled",
        "github.enabled", "gitlab.enabled", "launch.enabled", "security.enabled", "todo.enabled",
        "web_search.enabled", "generate_image.enabled", "speechgen.enabled", "task.maxRecursionDepth",
        "archive.enabled", "commit.enabled", "computer.enabled", "computer.takeover", "vault.enabled",
    ];
    source.is_object() && target.is_object() && KEYS.iter().all(|key| {
        source.get(*key).and_then(|entry| entry.get("value"))
            == target.get(*key).and_then(|entry| entry.get("value"))
    })
}

fn config_value<'a>(config: &'a Json, key: &str) -> Result<&'a Json> {
    config.get(key).and_then(|entry| entry.get("value"))
        .ok_or_else(|| Error::new(Errc::Unsupported, format!("OMP couldn't report {key}; update OMP to delegate writable access")))
}

fn delegated_mode(access: AccessLevel, native: &str, app: Option<&str>) -> Result<&'static str> {
    // Ask-and-remember can auto-approve writes from the persistent approval
    // cache, yet ordinary always-ask would stop asking about file reads.
    // OMP has no mode that intersects these two behaviors.
    if [Some(native), app].contains(&Some("always-ask-cached")) {
        return fail(Errc::Unsupported, "OMP can't cap cached approvals for this delegation; choose Always Ask or Write instead");
    }
    if [Some(native), app].contains(&Some("always-ask")) || access == AccessLevel::Ask {
        Ok("always-ask")
    } else {
        Ok("write")
    }
}

fn writable_policy(config: &Json, access: AccessLevel, session: &SessionConfig) -> Result<(&'static str, Json)> {
    let mode = config_value(config, "tools.approvalMode")?.as_str()
        .filter(|mode| crate::registry::OMP_APPROVAL_MODES.contains(mode))
        .ok_or_else(|| Error::new(Errc::Unsupported, "OMP returned an unknown approval mode"))?;
    let mode = delegated_mode(access, mode, session.approval_mode.as_deref())?;
    let inherited = config_value(config, "tools.approval")?.as_object()
        .ok_or_else(|| Error::new(Errc::Unsupported, "OMP couldn't report per-tool approvals"))?;
    let patterns = config_value(config, "bash.patterns")?.as_array()
        .ok_or_else(|| Error::new(Errc::Unsupported, "OMP couldn't report Bash approval patterns"))?;
    if patterns.iter().any(|rule| is_allow(&rule["approval"])) {
        // A matching Bash allow outranks the approval mode and user `prompt`
        // policies. OMP selects the first eligible rule using its shell AST;
        // inserting a catch-all prompt could mask a later deny, and nonempty
        // overlays prepend rather than replacing the native rules.
        return fail(Errc::Unsupported, "OMP can't cap Bash allow patterns without changing ordered restrictions; remove the allow rules to delegate Ask or Edits access");
    }
    let mut approvals = host_approvals(&session.host_tools, Some(inherited));
    // Mask only inherited grants. Don't replace deny or prompt (including
    // rules for tools not known to this GUI) or enable otherwise-disabled tools.
    approvals.extend(inherited.iter().filter(|(_, value)| is_allow(value)).map(|(name, _)| (name.clone(), Json::Null)));
    // Stock --tools can force-include session-managed tools. Keep explicit
    // exclusions blocked even if OMP adds one of them to the roster.
    approvals.extend(session.disabled_tools.iter().map(|name| (name.clone(), json!("deny"))));
    if tool_disabled(&session.disabled_tools, "task") {
        approvals.insert("task".into(), json!("deny"));
    }
    // --no-extensions still allows explicitly configured extension roots.
    // Suppress those roots and project MCP startup, not native tools or
    // operator-installed MCP; these sources can execute before an approval.
    Ok((mode, json!({"extensions": [], "mcp": {"enableProjectConfig": false}, "tools": {"approval": approvals}})))
}

fn is_allow(value: &Json) -> bool {
    value.as_str().is_some_and(|value| value.trim().eq_ignore_ascii_case("allow"))
}

#[derive(Clone, Debug)]
struct ProbeFailure {
    stage: &'static str,
    status: Option<i32>,
    // Retain the diagnostic without putting subprocess output in user-facing errors.
    #[allow(dead_code)]
    stderr: String,
}

impl ProbeFailure {
    fn detail(&self) -> String {
        let stage = self.stage;
        match self.status {
            Some(status) => format!("probe_failed: {stage} exit {status}"),
            None => format!("probe_failed: {stage} exit unknown"),
        }
    }
}

impl From<ProbeFailure> for Error {
    fn from(failure: ProbeFailure) -> Self {
        Error::new(Errc::Io, failure.detail())
    }
}

async fn access_probe(mut command: tokio::process::Command, stage: &'static str, args: &[&str]) -> Result<Vec<u8>, ProbeFailure> {
    for key in super::lsp_broker::ROUTE_ENV { command.env_remove(key); }
    command.arg(stage).args(args);
    let failed_to_run = || ProbeFailure { stage, status: None, stderr: String::new() };
    let mut command = track_tokio(command, Owner::Job("OMP delegation capability".into())).map_err(|_| failed_to_run())?;
    let result = tokio::time::timeout(ACCESS_PROBE_TIMEOUT, omgui_util::exec::output(&mut command))
        .await.map_err(|_| failed_to_run())?.map_err(|_| failed_to_run())?;
    if result.status.success() {
        return Ok(result.stdout);
    }
    const LIMIT: usize = 2048;
    let stderr = String::from_utf8_lossy(&result.stderr[result.stderr.len().saturating_sub(LIMIT)..]);
    let mut start = stderr.len().saturating_sub(LIMIT);
    while !stderr.is_char_boundary(start) { start += 1; }
    Err(ProbeFailure { stage, status: result.status.code(), stderr: stderr[start..].to_owned() })
}

fn add_config(options: &mut SpawnOptions, dir: &Path, policy: &Json) -> Result<tempfile::NamedTempFile> {
    std::fs::create_dir_all(dir)?;
    // OMP watches --config files, so a reopened session must not replace
    // the policy file of an earlier one that is still shutting down.
    let mut file = tempfile::Builder::new().prefix("delegated-").suffix(".yml").tempfile_in(dir)?;
    file.write_all(policy.to_string().as_bytes())?;
    options.args.extend(["--config".into(), file.path().into()]);
    Ok(file)
}

async fn effective_config(command: tokio::process::Command) -> Result<Json, ProbeFailure> {
    let output = access_probe(command, "config", &["list", "--json"]).await?;
    serde_json::from_slice(&output).map_err(|_| ProbeFailure { stage: "config JSON", status: Some(0), stderr: String::new() })
}

fn write_state_file(dir: &Path, name: &str, content: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(name);
    if !std::fs::read_to_string(&path).is_ok_and(|existing| existing == content) {
        omgui_util::fs::write_atomic(&path, content.as_bytes(), None)?;
    }
    Ok(path)
}

/// A per-server omp MCP timeout above `task_wait`'s 25-minute cap plus omp's 30 s argument margin. The
/// `OMP_MCP_TIMEOUT_MS` environment variable overrides every per-server timeout when it is set.
const MCP_TIMEOUT_MS: u64 = 1_560_000;

/// A per-launch omp plugin directory (`--plugin-dir`) holding the session's MCP servers and LSP route.
/// `set_host_tools` registers tools in the root RPC session only, so native `task` subagents reach these MCP tools through
/// omp's proxies. Dropping it removes the bearer token from disk with the session or a failed launch.
///
/// omp names a plugin's MCP tools `mcp__<plugin>_<server>_<tool>` and hashes names over 64 characters, so the
/// directory name stays short: `omgui-<8 hex>`.
struct PluginDir { root: PathBuf }

impl PluginDir {
    fn create(state_dir: &Path, servers: &[McpServerSpec]) -> Result<Self> {
        let parent = std::path::absolute(state_dir)?.join("mcp");
        let mut builder = std::fs::DirBuilder::new();
        // Windows: the app's per-user state directory inherits a user-only ACL, so the token stays private.
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(&parent)?;
        builder.recursive(false);
        // The leaf is created exclusively, so a name another launch already holds is never shared or removed.
        let root = loop {
            let root = parent.join(format!("omgui-{}", omgui_util::text::random_hex(4)));
            match builder.create(&root) {
                Ok(()) => break root,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        // Own the directory before writing the token, so a failed write still removes it.
        let dir = Self { root };
        if servers.is_empty() { return Ok(dir); }
        let mut entries = serde_json::Map::new();
        for server in servers {
            let transport = match &server.transport {
                McpTransport::Http { url, headers } => json!({"type": "http", "url": url, "headers": headers}),
                McpTransport::Stdio { command, args, env } => json!({"type": "stdio", "command": command, "args": args, "env": env}),
            };
            let mut transport = transport.as_object().cloned().unwrap_or_default();
            transport.insert("timeout".into(), MCP_TIMEOUT_MS.into());
            entries.insert(server.name.clone(), Json::Object(transport));
        }
        let content = serde_json::to_vec_pretty(&json!({"mcpServers": entries}))?;
        omgui_util::fs::write_atomic(&dir.root.join(".mcp.json"), &content, Some(0o600))?;
        Ok(dir)
    }

    fn path(&self) -> &Path { &self.root }
}

impl Drop for PluginDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.root); }
}

/// Instance-local capability detection. `state` starts unknown and becomes ready only after a
/// probe that reported the installed help page, so a failed probe leaves the next launch free
/// to retry.
#[derive(Debug, Default)]
struct CapabilityProbe {
    lock: tokio::sync::Mutex<()>,
    state: AtomicU8,
    attempts: AtomicU64,
}

const PROBE_READY: u8 = 1;
const PROBE_FAILED: u8 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
struct HelpFacts {
    plugin_dirs: bool,
    delegation: u8,
}

fn help_facts(help: &str) -> HelpFacts {
    HelpFacts {
        plugin_dirs: help.contains("--plugin-dir"),
        delegation: delegation_support(help, no_tools_help(help).as_deref()),
    }
}

/// OMP's availability help protocol is separate from launch and delegation capability probes.
/// Concurrent probes share one process; completed or cancelled probes release the key so later
/// probes refresh and failed probes retry.
static OMP_HELP_PROBES: LazyLock<ProbeFlights<PathBuf, Result<HelpFacts, ProbeFailure>>> = LazyLock::new(ProbeFlights::default);

#[derive(Clone, Debug)]
pub struct OmpAdapter {
    pub config: OmpAdapterConfig,
    delegation_support: Arc<AtomicU8>,
    plugin_dirs: Arc<AtomicBool>,
    probe: Arc<CapabilityProbe>,
}

enum LaunchSource<'a> {
    New,
    Reopen { file: &'a str, dom: &'a Dom },
    PrepareRewind { file: &'a str, native_id: &'a str },
}

impl OmpAdapter {
    pub fn new(config: OmpAdapterConfig) -> Self {
        Self { config, delegation_support: Arc::default(), plugin_dirs: Arc::default(), probe: Arc::default() }
    }

    /// Probe the installed executable and record the capability facts that depend on its help
    /// page. Explicit `availability()` and the lazy launch hook share this result.
    async fn detect(&self) -> Availability {
        let availability = Availability::probe(&self.config.executable, &["--version"]).await;
        if let Some(executable) = availability.executable.as_deref().filter(|_| availability.is_ready()) {
            let facts = match OMP_HELP_PROBES.run(executable.to_owned(), async {
                access_probe(tokio::process::Command::new(executable), "--help", &[])
                    .await
                    .map(|help| {
                        let help = String::from_utf8_lossy(&help);
                        help_facts(&help)
                    })
            }).await {
                Ok(facts) => facts,
                Err(failure) => {
                    // Preserve verified support; the next launch retries detection.
                    self.probe.state.store(PROBE_FAILED, Ordering::Release);
                    return Availability {
                        status: AvailabilityStatus::Unknown,
                        detail: Some(failure.detail()),
                        ..availability
                    };
                }
            };
            self.plugin_dirs.store(facts.plugin_dirs, Ordering::Relaxed);
            self.delegation_support.store(facts.delegation, Ordering::Relaxed);
            self.probe.state.store(PROBE_READY, Ordering::Release);
        } else {
            self.delegation_support.store(0, Ordering::Relaxed);
            self.probe.state.store(PROBE_FAILED, Ordering::Release);
        }
        availability
    }

    async fn launch(&self, mut config: SessionConfig, source: LaunchSource<'_>, sink: Arc<dyn PatchSink>, root: NodeId, titled: bool) -> Result<OmpSession> {
        let (resume, expected_id) = match source {
            LaunchSource::New => (None, None),
            LaunchSource::Reopen { file, .. } => (Some(file), None),
            LaunchSource::PrepareRewind { file, native_id } => (Some(file), Some(native_id)),
        };
        if config.app_plan {
            // Callers may contribute host tools or MCP servers before the app learns this journal
            // is restricted; a plan process loads neither, so its only surface is the verified
            // read roster.
            config.host_tools.clear();
            config.mcp_servers.clear();
        }
        if config.sandbox_only {
            if config.delegated_access.is_some() {
                return fail(Errc::PermissionDenied, "a sandbox worker can't also be a delegated session");
            }
            if !config.mcp_servers.is_empty() {
                return fail(Errc::PermissionDenied, "a sandbox worker can't load MCP servers");
            }
            let probe = crate::kit::proc::session_command(&config, &self.config.executable);
            let help = access_probe(probe, "--help", &[]).await?;
            if !sandbox_support(&String::from_utf8_lossy(&help)) {
                return fail(Errc::Unsupported, "OMP lacks the flags to run a sandbox-only session without native tools, extensions or MCP; update OMP");
            }
        }
        let plan_tools = if config.app_plan {
            if config.sandbox_only || config.delegated_access.is_some() {
                return fail(Errc::PermissionDenied, "a plan launch can't also be a sandbox worker or a delegated session");
            }
            let probe = crate::kit::proc::session_command(&config, &self.config.executable);
            let help = access_probe(probe, "--help", &[]).await?;
            let help = String::from_utf8_lossy(&help);
            if !sandbox_support(&help) {
                return fail(Errc::Unsupported, "OMP can't launch a verified read-only plan session; update OMP");
            }
            let exact = no_tools_help(&help).is_some_and(|description| description.contains("only the built-in tools named in --tools"));
            // Without exact built-in selection the verified fallback is zero native tools.
            Some(if exact { plan_read_tools(&config.disabled_tools) } else { Vec::new() })
        } else { None };
        let (mut options, mcp_plugin) = self.config.spawn_options_with_mcp(&config, resume)?;
        if let Some(tools) = &plan_tools && !tools.is_empty() {
            // --no-tools is already present; --tools narrows it to the verified read roster.
            options.args.push(tools_arg(tools));
        }
        let policy_file = if config.app_plan {
            Some(add_config(&mut options, &self.config.state_dir, &sandbox_policy(&[]))?)
        } else if config.sandbox_only {
            // Explicit host-tool registration is the worker's whole tool surface. Everything else
            // asks, and the sandbox runner answers that request with a denial.
            Some(add_config(&mut options, &self.config.state_dir, &sandbox_policy(&config.host_tools))?)
        } else if let Some(access) = config.delegated_access {
            if !config.mcp_servers.is_empty() {
                return fail(Errc::Unsupported, "target_access_unsupported");
            }
            let probe = || crate::kit::proc::session_command(&config, &self.config.executable);
            let source = config.delegation_source_cwd.as_deref();
            if source.is_none() && access != AccessLevel::ReadOnly {
                return fail(Errc::Unsupported, "OMP can't delegate writable access without the lead's original project folder");
            }
            let relocated = source.filter(|source| *source != config.cwd.as_path());
            let read_only = access == AccessLevel::ReadOnly;
            let strict = matches!(access, AccessLevel::Ask | AccessLevel::Edits);
            let help = access_probe(probe(), "--help", &[]).await?;
            let help = String::from_utf8_lossy(&help);
            let no_tools = no_tools_help(&help);
            let supported = delegation_support(&help, no_tools.as_deref());
            if read_only && supported & READ_ONLY == 0 {
                return fail(Errc::Unsupported, "OMP can't disable native MCP, extensions and custom tools; update OMP to delegate Read Only access");
            }
            if access == AccessLevel::Full && supported & FULL == 0 {
                return fail(Errc::Unsupported, "OMP lacks the yolo session approval override; update OMP to delegate Full access");
            }
            if strict && supported & CAPPED_WRITES == 0 {
                return fail(Errc::Unsupported, "OMP lacks session approval overrides; update OMP to delegate Ask or Edits access");
            }
            let exact_reads = read_only && no_tools.is_some_and(|description| description.contains("only the built-in tools named in --tools"));
            let settings = if strict || relocated.is_some() || exact_reads || read_only && !config.host_tools.is_empty() {
                Some(effective_config(probe()).await?)
            } else { None };
            let same_policy = if let Some(source) = relocated {
                let mut command = probe();
                command.current_dir(source);
                // Scoped config may resolve differently in a worktree.
                same_effective_policy(&effective_config(command).await?, settings.as_ref().expect("relocated settings were probed"))
            } else {
                source.is_some()
            };
            if !same_policy && !read_only {
                return fail(Errc::Unsupported, "OMP can't preserve the lead's settings for tool access in this checkout; delegate in the shared project folder");
            }
            match access {
                AccessLevel::ReadOnly => {
                    // Without exact built-in selection or matching read policy,
                    // keep the verified no-native-tools fallback.
                    if same_policy && exact_reads && settings.as_ref().is_some_and(Json::is_object) {
                        let reads: Vec<_> = READ_TOOLS.iter().copied().filter(|name| !config.disabled_tools.iter().any(|off| off.as_str() == *name)).collect();
                        if !reads.is_empty() { options.args.push(tools_arg(&reads)); }
                    }
                    let inherited = settings.as_ref().and_then(|settings| settings["tools.approval"]["value"].as_object());
                    let mut approvals = inherited.map(|policies| host_approvals(&config.host_tools, Some(policies))).unwrap_or_default();
                    for tool in config.host_tools.iter().filter(|tool| !tool.read_only || tool.destructive) {
                        if inherited.and_then(|policies| policies.get(&tool.name)).is_some_and(is_allow) {
                            approvals.insert(tool.name.clone(), json!("prompt"));
                        }
                    }
                    let cached = settings.as_ref().is_some_and(|settings| settings["tools.approvalMode"]["value"] == "always-ask-cached");
                    let mode = if cached { "always-ask-cached" } else { "always-ask" };
                    options.args.extend(["--approval-mode".into(), mode.into()]);
                    Some(add_config(&mut options, &self.config.state_dir, &json!({"extensions": [], "mcp": {"enableProjectConfig": false}, "tools": {"approval": approvals}}))?)
                }
                AccessLevel::Ask | AccessLevel::Edits => {
                    let home = config.env.get(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                        .map(PathBuf::from).or_else(omgui_util::fs::home);
                    if home.and_then(|home| home.canonicalize().ok()).is_some_and(|home| config.cwd.canonicalize().is_ok_and(|cwd| cwd == home)) {
                        return fail(Errc::Unsupported, "OMP changes its working directory at home startup; choose a project folder to delegate writable access");
                    }
                    let settings = settings.expect("writable settings were probed");
                    let (mode, policy) = writable_policy(&settings, access, &config)?;
                    // OMP can run project-supplied language-server launchers
                    // before a tool call or from automatic write diagnostics.
                    options.args.extend(["--no-extensions".into(), "--no-lsp".into(), "--approval-mode".into(), mode.into()]);
                    Some(add_config(&mut options, &self.config.state_dir, &policy)?)
                }
                AccessLevel::Full => None,
            }
        } else { None };
        self.config.add_goal_default(&config, &mut options).await?;
        // Never load extensions in restricted, delegated or sandbox launches.
        if !config.app_plan && !config.sandbox_only && config.delegated_access.is_none() {
            let extension = write_state_file(&self.config.state_dir, "model-refresh.ts", include_str!("model-refresh.ts"))?;
            options.args.extend(["--extension".into(), std::path::absolute(extension)?.into_os_string()]);
        }
        #[cfg(unix)]
        if cfg!(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))) &&
            config.delegated_access.is_none() && !config.sandbox_only && !config.app_plan && config.disabled_tools.is_empty() {
            let probe = crate::kit::proc::session_command(&config, &self.config.executable);
            // The launcher uses the native worker executor of this stock release.
            // An unknown release must not be trusted to enforce its tool policy.
            if access_probe(probe, "--version", &[]).await.as_deref().is_ok_and(super::jam::compatible) {
                let launcher = concat!(include_str!("launch-admission.ts"), "\n", include_str!("jam-launcher.ts"));
                options.jam_extension = write_state_file(&self.config.state_dir, "jam-launcher.ts", launcher)
                    .ok().and_then(|path| std::path::absolute(path).ok());
            }
        }
        let session_events = config.session_events.clone();
        let (client, mut events) = loop {
            match RpcClient::start(options.clone()).await {
                Ok(spawned) => break spawned,
                Err(StartFailure { error: RpcError::Exited { stderr, cause: ExitCause::Other, .. }, .. }) if drop_unavailable_tools(&mut options, &stderr) => {}
                #[cfg(unix)]
                Err(StartFailure { stage: "ready", error: RpcError::Exited { cause: ExitCause::Other, .. } }
                    | StartFailure { stage: "spawn", error: RpcError::Io(_) }) if options.jam_extension.is_some() => {
                    options.jam_extension = None;
                }
                Err(StartFailure { stage, error }) => return Err(crate::kit::rpc::startup_error(HARNESS, stage, error)),
            }
        };
        let setup = async {
            let mut commands = vec![
                ("set_event_filter", Command::SetEventFilter { events: None, message_updates: "delta" }),
                ("set_subagent_subscription", Command::SetSubagentSubscription { level: "events" }),
                ("set_ask_dialog", Command::SetAskDialog { enabled: true }),
            ];
            if !config.host_tools.is_empty() {
                let tools = config.host_tools.iter().map(|t| json!({"name": t.name, "description": t.description, "parameters": t.input_schema, "loadMode": "essential"}));
                commands.push(("set_host_tools", Command::SetHostTools { tools: tools.collect() }));
            }
            for (stage, command) in commands {
                client.request::<Json>(command).await.map_err(|error| (stage, error))?;
            }
            client.request::<rpc::SessionState>(Command::GetState).await.map_err(|error| ("get_state", error))
        };
        let startup = match tokio::time::timeout(crate::kit::rpc::STARTUP_TIMEOUT, setup).await {
            Ok(Ok(state)) if expected_id.is_some_and(|id| state.session_id != id) => {
                Err(Error::new(Errc::Conflict, "omp opened a different native session; the rewind was not sent"))
            }
            Ok(Ok(state)) => Ok(state),
            Ok(Err((stage, error))) => Err(crate::kit::rpc::startup_error(HARNESS, stage, error)),
            Err(_) => Err(crate::kit::rpc::startup_error(HARNESS, "startup", RpcError::StartTimeout(crate::kit::rpc::STARTUP_TIMEOUT))),
        };
        let state = match startup {
            Ok(state) => state,
            Err(error) => {
                // No session reader will take over the queue; let stdout drain during graceful shutdown.
                drop(events);
                client.shutdown(self.config.shutdown_grace).await;
                return Err(error);
            }
        };
        if config.sandbox_only || config.app_plan {
            // The launch flags are the policy; the reported roster proves the installed OMP applied
            // it. An unverifiable or wider roster fails the run before a prompt is sent.
            let Some(dumped) = state.extra.get("dumpTools").and_then(Json::as_array) else {
                drop(events);
                client.kill();
                client.shutdown(self.config.shutdown_grace).await;
                return fail(Errc::Unsupported, if config.app_plan {
                    "OMP didn't report its active tools, so Plan mode's read-only roster can't be verified"
                } else {
                    "OMP didn't report its active tools, so a sandbox worker's tool isolation can't be verified"
                });
            };
            if let Some(name) = if config.app_plan {
                plan_tools.as_deref().and_then(|tools| unexpected_roster_tool(dumped, tools))
            } else {
                unexpected_tool(dumped, &config.host_tools).map(str::to_owned)
            } {
                drop(events);
                client.kill();
                client.shutdown(self.config.shutdown_grace).await;
                return fail(Errc::PermissionDenied, if config.app_plan {
                    format!("OMP offered `{name}` in Plan mode, which allows only read tools")
                } else {
                    format!("OMP offered `{name}` to a sandbox-only worker")
                });
            }
        }
        let live_voice = audio::probe(&client).await;
        let reopened = match source {
            LaunchSource::Reopen { file, dom } => {
                let rows = if let Some(entry) = dom.root().and_then(|r| r.str_attr(X_REWIND_ENTRY)).filter(|s| !s.is_empty()) {
                    match OmpSession::verify_navigation(&client, entry, None).await {
                        Ok(tree) => branch_todos(&tree).map(Some),
                        Err(NavigationError::Unchanged(error) | NavigationError::Unknown(error)) => Err(error),
                    }
                } else if let Some(rows) = state.extra.get("todoPhases").and_then(todo::phases) {
                    Ok(Some(rows))
                } else {
                    let path = config.cwd.join(state.session_file.as_deref().unwrap_or(file));
                    Ok(tokio::fs::read_to_string(path).await.ok().and_then(|text| native::todo_snapshot(&text)))
                };
                match rows {
                    Ok(rows) => Some((dom, rows)),
                    Err(error) => {
                        drop(events);
                        client.kill();
                        client.shutdown(self.config.shutdown_grace).await;
                        return Err(error);
                    }
                }
            }
            _ => None,
        };
        let w = DomWriter::new(&*sink);
        if !state.session_id.is_empty() {
            w.set(root, attr::NATIVE_ID, state.session_id.as_str())?;
        }
        if let Some(path) = state.session_file.as_deref() {
            w.set(root, X_SESSION_FILE, path)?;
        }
        if let Some(model) = &state.model {
            w.set(root, attr::MODEL, model.selector())?;
        }
        if let Some(effort) = state.configured_effort() {
            w.set(root, attr::EFFORT, effort)?;
        }
        let initial = if state.is_streaming { SessionState::Running } else { SessionState::Idle };
        let queue = state.queued_messages;
        let mut mapper = Mapper::new(root).titled(titled || config.named);
        mapper.native_output_scope = state.session_id;
        if let Some((dom, rows)) = reopened {
            // The new reader has not advertised anything yet; older RPC capabilities are history.
            w.set(root, COMMANDS_SINCE, dom.next_id())?;
            mapper.todos = CurrentTodos::adopt(dom);
            if let Some(rows) = rows {
                mapper.todos.replace(&w, root, rows)?;
            }
        }
        let mapper = Mutex::new(mapper);
        let shared = Arc::new(Shared {
            sink, mapper, state: watch::Sender::new(initial), failure: Mutex::new(None), client: client.downgrade(),
            events: Mutex::new(session_events),
            prompt_delivery: Mutex::default(),
            shell: Arc::default(),
            active_shell: Mutex::default(),
        });
        if let Some(queue) = queue {
            shared.emit(SessionEvent::QueueUpdate { steering: queue.steering, follow_up: queue.follow_up });
        }
        let reader = shared.clone();
        let reader = tokio::spawn(async move {
            let reason = loop {
                let Some(incoming) = events.recv().await else { break "omp stopped sending events".to_owned() };
                if let Incoming::Exited { .. } = &incoming {
                    break reader.client.upgrade().and_then(|client| client.disconnect_reason())
                        .unwrap_or_else(|| "omp stopped sending events".to_owned());
                }
                if let Err(error) = reader.feed(Input::Frame(incoming)) {
                    if let Some(client) = reader.client.upgrade() { client.kill(); }
                    break format!("OMGUI requested shutdown because omp event handling failed: {error}");
                }
            };
            drop(events);
            reader.finish(reason).await
        });
        let approval_mode = self.config.ordinary_approval(&config).map(str::to_owned);
        Ok(OmpSession { client, shared, reader: tokio::sync::Mutex::new(Some(reader)), session_id: config.session_id, changes: tokio::sync::Mutex::new(()), shutdown_grace: self.config.shutdown_grace, transcripts: Mutex::default(), live_voice, approval_mode, plan_only: config.app_plan, _policy_file: policy_file, _mcp_plugin: mcp_plugin })
    }
}

#[async_trait]
impl Adapter for OmpAdapter {
    fn harness(&self) -> &'static str {
        HARNESS
    }

    async fn availability(&self) -> Availability {
        // An explicit probe always refreshes after completion; concurrent probes coalesce in the
        // shared version and help single-flights instead of spawning duplicate processes.
        self.detect().await
    }

    async fn picker_availability(&self) -> Availability {
        // The composer needs only whether OMP runs; plugin and delegation facts come from help on launch.
        Availability::probe(&self.config.executable, &["--version"]).await
    }

    async fn ensure_capabilities(&self) {
        if self.probe.state.load(Ordering::Acquire) == PROBE_READY { return; }
        let seen = self.probe.attempts.load(Ordering::Acquire);
        let _guard = self.probe.lock.lock().await;
        if self.probe.state.load(Ordering::Acquire) == PROBE_READY { return; }
        // A waiter wakes behind a probe that already ran; only the first caller of a launch burst
        // probes, and the next launch retries a failed detection.
        if self.probe.attempts.load(Ordering::Acquire) != seen { return; }
        let availability = self.detect().await;
        self.probe.attempts.fetch_add(1, Ordering::Release);
        if !availability.is_ready() {
            tracing::warn!(detail = availability.detail.as_deref().unwrap_or_default(), "could not detect OMP capabilities; launching with root-only tools");
        }
    }

    fn capabilities(&self) -> Capabilities {
        let mut features = vec![Feature::Rewind, Feature::Compaction, Feature::ClearContext, Feature::CancelSubagent, Feature::SessionOptions, Feature::Shell, Feature::Subagents, Feature::SubagentMessages, Feature::OmpTools, Feature::AdvisorRules, Feature::RewindInPlace, Feature::SessionExtras, Feature::LiveVoice];
        if self.plugin_dirs.load(Ordering::Acquire) { features.push(Feature::McpPluginDirs); }
        let decisions = [DecisionKind::Approval, DecisionKind::Question, DecisionKind::Plan, DecisionKind::Form];
        let builder = Capabilities::builder().schema(SCHEMA_VERSION).features(&features).model_switch(ModelSwitch::PerCall).decisions(&decisions);
        builder.context(&[ContextDelivery::SystemPrompt]).host_tools().sandbox_only().queue_mid_turn().effort().import().export().build()
    }

    fn delegation_access(&self) -> &'static [AccessLevel] {
        let supported = self.delegation_support.load(Ordering::Relaxed);
        match (supported & READ_ONLY != 0, supported & CAPPED_WRITES != 0, supported & FULL != 0) {
            (true, true, _) => &AccessLevel::ALL,
            (false, true, _) => &[AccessLevel::Ask, AccessLevel::Edits, AccessLevel::Full],
            (true, false, true) => &[AccessLevel::ReadOnly, AccessLevel::Full],
            (true, false, false) => &[AccessLevel::ReadOnly],
            (false, false, true) => &[AccessLevel::Full],
            (false, false, false) => &[],
        }
    }

    fn can_be_delegation_target(&self) -> bool { true }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let root = insert_root(&DomWriter::new(&*sink), HARNESS, &config)?;
        Ok(Box::new(self.launch(config, LaunchSource::New, sink, root, false).await?))
    }

    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let (root, file, titled) = session_file(dom)?;
        crate::kit::ledger::cancel_stale(dom, &DomWriter::new(&*sink))?;
        Ok(Box::new(self.launch(config, LaunchSource::Reopen { file: &file, dom }, sink, root, titled).await?))
    }

    async fn resume_for_rewind(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let (root, file, titled) = session_file(dom)?;
        let native_id = dom.get(root).and_then(|node| node.str_attr(attr::NATIVE_ID)).filter(|id| !id.is_empty())
            .ok_or_else(|| Error::new(Errc::NotFound, "The session has no recorded native omp ID"))?;
        let source = LaunchSource::PrepareRewind { file: &file, native_id };
        Ok(Box::new(self.launch(config, source, sink, root, titled).await?))
    }

    async fn fork(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let (root, file, titled) = session_file(dom)?;
        let session = self.launch(config, LaunchSource::Reopen { file: &file, dom }, sink, root, titled).await?;
        if session.request::<CancellationResult>(Command::Fork { entry_id: None }).await?.cancelled {
            return fail(Errc::Protocol, "omp cancelled fork");
        }
        let state = session.request::<rpc::SessionState>(Command::GetState).await?;
        let w = DomWriter::new(&*session.shared.sink);
        if let Some(path) = state.session_file {
            w.set(root, X_SESSION_FILE, path)?;
        }
        if !state.session_id.is_empty() {
            w.set(root, attr::NATIVE_ID, state.session_id.as_str())?;
            session.shared.mapper.locked().native_output_scope = state.session_id;
        }
        Ok(Box::new(session))
    }

    fn import(&self, native_path: &Path, sink: &dyn PatchSink) -> Result<()> {
        native::import(native_path, sink, &self.config.node)?;
        DomWriter::new(sink).set(NodeId(1), X_SESSION_FILE, native_path.to_string_lossy().into_owned())
    }

    fn export(&self, dom: &Dom, out: &Path) -> Result<()> {
        Ok(std::fs::write(out, native::export_string(dom)?)?)
    }
}

fn session_file(dom: &Dom) -> Result<(NodeId, String, bool)> {
    let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "missing session root"))?;
    let file = root.str_attr(X_SESSION_FILE).ok_or_else(|| Error::new(Errc::Parse, format!("resuming omp needs the native session file in {X_SESSION_FILE}")))?;
    Ok((root.id, file.to_owned(), root.str_attr(attr::TITLE).is_some_and(|title| !title.trim().is_empty())))
}

fn harness_model(model: &ModelInfo) -> HarnessModel {
    let efforts = model.extra.get("thinking").and_then(|t| t.get("efforts")).and_then(Json::as_array).filter(|_| model.reasoning);
    let efforts = efforts.into_iter().flatten().filter_map(|l| l.as_str().map(str::to_owned)).collect();
    let name = if model.name.is_empty() { model.id.clone() } else { model.name.clone() };
    HarnessModel { id: model.selector(), name, provider: model.provider.clone(), efforts }
}

fn picker_model(row: &RpcModelPickerRow) -> HarnessModel {
    let id = if row.provider.is_empty() { row.id.clone() } else { format!("{}/{}", row.provider, row.id) };
    let name = if row.name.is_empty() { row.id.clone() } else { row.name.clone() };
    HarnessModel { id, name, provider: row.provider.clone(), efforts: row.thinking.clone() }
}

use omgui_core::schema::native_attr::OMP_REWIND_ENTRY as X_REWIND_ENTRY;

enum NavigationError {
    Unchanged(Error),
    Unknown(Error),
}

fn tree_entry<'a>(nodes: &'a [Json], id: &str) -> Option<&'a Json> {
    nodes.iter().find_map(|node| {
        let entry = node.get("entry")?;
        if entry["id"] == id {
            Some(entry)
        } else {
            tree_entry(node["children"].as_array()?, id)
        }
    })
}

fn nullable_id(value: Option<&Json>) -> Option<Option<&str>> {
    match value? {
        Json::Null => Some(None),
        Json::String(id) => Some(Some(id)),
        _ => None,
    }
}

fn branch_entries<'a>(tree: &'a [Json], leaf_id: &str) -> Option<Vec<&'a Json>> {
    fn path_to<'a>(nodes: &'a [Json], target: &str, out: &mut Vec<&'a Json>) -> bool {
        for node in nodes {
            let entry = &node["entry"];
            out.push(entry);
            if entry["id"].as_str() == Some(target) || node["children"].as_array().is_some_and(|c| path_to(c, target, out)) {
                return true;
            }
            out.pop();
        }
        false
    }
    let mut path = Vec::new();
    path_to(tree, leaf_id, &mut path).then_some(path)
}

fn branch_todos(data: &Json) -> Result<Vec<OmpRewindTodo>> {
    let invalid = || Error::new(Errc::Protocol, "omp did not provide its active todo branch");
    let Some(leaf) = nullable_id(data.get("leafId")).ok_or_else(invalid)? else { return Ok(Vec::new()) };
    let entries = data["tree"].as_array().and_then(|tree| branch_entries(tree, leaf)).ok_or_else(invalid)?;
    Ok(entries.into_iter().rev().filter_map(Json::as_object).find_map(todo::entry_snapshot).unwrap_or_default())
}

fn branch_user_messages(tree: &[Json], leaf_id: &str) -> Vec<(String, String)> {
    branch_entries(tree, leaf_id).into_iter().flatten().filter_map(|e| {
        if e["type"].as_str() != Some("message") || e["message"]["role"].as_str() != Some("user") { return None }
        let id = e["id"].as_str()?.to_owned();
        let content = &e["message"]["content"];
        let text = match content {
            Json::String(s) => s.clone(),
            Json::Array(parts) => parts.iter().filter(|p| p["type"].as_str() == Some("text")).filter_map(|p| p["text"].as_str()).collect(),
            _ => String::new(),
        };
        (!text.is_empty()).then_some((id, text))
    }).collect()
}

const RENAME_ACK: Duration = Duration::from_secs(30);
const DICTATION_DEADLINE: Duration = Duration::from_secs(600);
const SETTLE_GRACE: Duration = Duration::from_millis(500);
pub(super) const CONTEXT_CLEARED: &str = "Context cleared";

struct PromptDelivery {
    id: String,
    reply: tokio::sync::oneshot::Sender<Result<(), DeliveryError>>,
}

struct Shared {
    sink: Arc<dyn PatchSink>,
    mapper: Mutex<Mapper>,
    state: watch::Sender<SessionState>,
    failure: Mutex<Option<String>>,
    client: WeakRpcClient,
    events: Mutex<Option<tokio::sync::mpsc::UnboundedSender<SessionEvent>>>,
    prompt_delivery: Mutex<Option<PromptDelivery>>,
    shell: Arc<tokio::sync::RwLock<()>>,
    active_shell: Mutex<ShellState>,
}

impl Shared {
    fn feed(self: &Arc<Self>, input: Input) -> Result<()> {
        match input {
            Input::Frame(Incoming::Event(Event::QueueUpdate { steering, follow_up })) => {
                self.emit(SessionEvent::QueueUpdate { steering, follow_up });
                return Ok(());
            }
            Input::Frame(Incoming::Event(Event::DictationState { capture_id, state })) => {
                self.emit(SessionEvent::DictationState { capture_id, state });
                return Ok(());
            }
            Input::Frame(Incoming::Event(Event::DictationTranscript { capture_id, text })) => {
                self.emit(SessionEvent::DictationTranscript { capture_id, text });
                return Ok(());
            }
            Input::Frame(Incoming::Event(Event::DictationEnd { capture_id, text, error })) => {
                self.emit(SessionEvent::DictationEnd { capture_id, text, error });
                return Ok(());
            }
            Input::Frame(Incoming::Event(Event::BtwRecord { record })) => {
                self.emit(SessionEvent::BtwRecord(record));
                return Ok(());
            }
            Input::Frame(Incoming::Event(Event::BtwDelta { record_id, delta })) => {
                self.emit(SessionEvent::BtwDelta { record_id, delta });
                return Ok(());
            }
            Input::Frame(Incoming::Event(Event::Notice { message, source, .. })) if source.as_deref() == Some("btw-history") => {
                self.emit(SessionEvent::Notice(message));
                return Ok(());
            }
            Input::Frame(Incoming::Event(Event::Unknown(raw))) if raw["type"] == "response" => {
                if let Some((id, response)) = rpc::prompt_response(&raw) {
                    self.acknowledge_prompt(id, response);
                }
                return Ok(());
            }
            input => self.feed_input(input)?,
        }
        Ok(())
    }

    fn feed_input(self: &Arc<Self>, input: Input) -> Result<()> {
        let replies = match &input {
            Input::Frame(Incoming::Event(Event::PromptResult { id: Some(id), .. })) => {
                // A terminal result for this exact request proves delivery even
                // if the ACK has not arrived. Anonymous events do not free the slot.
                let mut pending = self.prompt_delivery.locked();
                let delivery = pending.take_if(|delivery| delivery.id == *id);
                let result = self.update(|mapper, w| {
                    if delivery.is_some() {
                        let _ = w.set(mapper.session(), X_REWIND_ENTRY, "");
                    }
                    mapper.apply(input, w)
                });
                if let Some(delivery) = delivery {
                    let _ = delivery.reply.send(result.as_ref().map(|_| ()).map_err(|error| DeliveryError::Uncertain(error.clone())));
                }
                result?
            }
            _ => self.update(|mapper, w| mapper.apply(input, w))?,
        };
        if let Some(client) = self.client.upgrade() {
            for Reply { response, .. } in replies {
                if let Err(error) = client.respond_ui(&response) && error.errc() != Errc::Closed {
                    return Err(error.into());
                }
            }
        }
        self.rename_if_due();
        Ok(())
    }

    fn acknowledge_prompt(self: &Arc<Self>, id: &str, response: Result<PromptAck, RpcError>) {
        let mut pending = self.prompt_delivery.locked();
        let Some(delivery) = pending.take_if(|delivery| delivery.id == id) else { return };
        let rejected = matches!(&response, Err(RpcError::Command { .. }));
        let result = self.update(|mapper, w| match response {
            Ok(ack) => {
                let _ = w.set(mapper.session(), X_REWIND_ENTRY, "");
                mapper.acknowledge_prompt(w, id, ack.agent_invoked)
            }
            Err(error) => {
                mapper.withdraw(w, id)?;
                Err(error.into())
            }
        });
        let _ = delivery.reply.send(result.map_err(|error| {
            if rejected { DeliveryError::Rejected(error) } else { DeliveryError::Uncertain(error) }
        }));
        drop(pending);
        self.rename_if_due();
    }

    fn available_prompt_slot(&self) -> Result<std::sync::MutexGuard<'_, Option<PromptDelivery>>, DeliveryError> {
        let pending = self.prompt_delivery.locked();
        if *self.state.borrow() == SessionState::Closed {
            return Err(DeliveryError::Rejected(self.closed()));
        }
        if pending.is_some() {
            return Err(DeliveryError::Rejected(Error::new(Errc::Busy, "omp has not acknowledged the previous prompt; retry once it responds")));
        }
        Ok(pending)
    }

    fn update<T>(&self, f: impl FnOnce(&mut Mapper, &DomWriter) -> Result<T>) -> Result<T> {
        let mut mapper = self.mapper.locked();
        let result = f(&mut mapper, &DomWriter::new(&*self.sink));
        if *self.state.borrow() != SessionState::Closed {
            self.state.send_replace(mapper.state());
        }
        result
    }

    fn rename_if_due(self: &Arc<Self>) {
        if self.prompt_delivery.locked().is_some() || !self.mapper.locked().take_rename() {
            return;
        }
        let Some(client) = self.client.upgrade() else { return };
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            let command = Command::Prompt { message: RENAME.into(), images: Vec::new(), streaming_behavior: None };
            let error = match tokio::time::timeout(RENAME_ACK, client.request::<PromptAck>(command)).await {
                Ok(Ok(_)) => return,
                Ok(Err(error)) => error.to_string(),
                Err(_) => format!("no answer in {RENAME_ACK:?}"),
            };
            tracing::debug!(%error, "omp did not title the session");
            shared.mapper.locked().rename_failed();
        });
    }

    fn emit(&self, event: SessionEvent) {
        if let Some(events) = self.events.locked().as_ref() {
            let _ = events.send(event);
        }
    }

    async fn finish(&self, message: String) -> Result<()> {
        // Pending Bash replies have already been resolved by the RPC reader; let them
        // publish their result before announcing that the session is closed.
        let _shell = self.shell.write().await;
        let mut pending = self.prompt_delivery.locked();
        let mut mapper = self.mapper.locked();
        let settled = mapper.settle(&DomWriter::new(&*self.sink));
        if let Err(error) = &settled {
            tracing::warn!(%error, "could not settle the omp journal");
        }
        let delivery = pending.take().map(|delivery| (delivery, Error::new(Errc::Closed, message.clone())));
        *self.failure.locked() = Some(message);
        self.state.send_replace(SessionState::Closed);
        self.events.locked().take();
        if let Some((delivery, error)) = delivery {
            let _ = delivery.reply.send(Err(DeliveryError::Uncertain(error)));
        }
        settled
    }

    fn closed(&self) -> Error {
        self.failure.locked().clone().map_or_else(|| Error::new(Errc::Closed, "the omp session is closed"), |msg| Error::new(Errc::Protocol, msg))
    }

    fn write(&self, set: impl FnOnce(&DomWriter, NodeId) -> Result<()>) -> Result<()> {
        let session = self.mapper.locked().session();
        set(&DomWriter::new(&*self.sink), session)
    }
}

pub struct OmpSession {
    client: RpcClient,
    session_id: String,
    changes: tokio::sync::Mutex<()>,
    shared: Arc<Shared>,
    reader: tokio::sync::Mutex<Option<tokio::task::JoinHandle<Result<()>>>>,
    shutdown_grace: Duration,
    transcripts: Mutex<HashMap<String, Arc<tokio::sync::Mutex<ChildTranscript>>>>,
    live_voice: bool,
    approval_mode: Option<String>,
    /// The app-enforced plan launch has no writer, delegate or native worker surface.
    plan_only: bool,
    _policy_file: Option<tempfile::NamedTempFile>,
    _mcp_plugin: Option<PluginDir>,
}

#[derive(Default, PartialEq, Eq)]
enum ShellState {
    #[default]
    Idle,
    Running(NodeId),
    AbortRequested(NodeId),
}

struct ShellJob<'a> {
    writer: DomWriter<'a>,
    node: NodeId,
}

impl ShellJob<'_> {
    fn finish(self, outcome: Result<BashResult>) -> Result<()> {
        let (status, result) = match outcome {
            Ok(result) => {
                let status = if result.cancelled { JobStatus::Cancelled } else if result.exit_code.is_some_and(|code| code != 0) { JobStatus::Error } else { JobStatus::Done };
                let details = (|| {
                    if !result.output.is_empty() {
                        self.writer.append(self.node, result.output)?;
                    }
                    if let Some(code) = result.exit_code {
                        self.writer.set(self.node, "exit_code", i64::from(code))?;
                    }
                    Ok(())
                })();
                (status, details)
            }
            Err(error) => {
                let status = if matches!(error.code, Errc::Closed | Errc::Cancelled) { JobStatus::Cancelled } else { JobStatus::Error };
                (status, Err(error))
            }
        };
        self.writer.close(self.node, status)?;
        result
    }
}

#[derive(Default)]
struct ChildTranscript {
    next_byte: u64,
    records: String,
    dom: Option<Dom>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubagentMessages {
    next_byte: u64,
    reset: bool,
    entries: Vec<Json>,
}

fn prompt_message<'a>(text: impl Into<Cow<'a, str>>, files: &[String]) -> Cow<'a, str> {
    let mut text = text.into();
    for (index, path) in files.iter().enumerate() {
        let text = text.to_mut();
        text.push_str(if index == 0 { "\n\n" } else { " " });
        text.push_str(&mention(path));
    }
    text
}

impl OmpSession {
    async fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        Ok(self.client.request(command).await?)
    }

    async fn dictation<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        match tokio::time::timeout(DICTATION_DEADLINE, self.request(command)).await {
            Ok(result) => result,
            Err(_) => fail(Errc::Timeout, format!("omp didn't answer dictation within {DICTATION_DEADLINE:?}")),
        }
    }

    async fn read_rewind_tree(client: &RpcClient) -> Result<Json> {
        Ok(tokio::time::timeout(Duration::from_secs(10), client.request(Command::GetTree)).await
            .map_err(|_| Error::new(Errc::Timeout, "omp did not provide its active tree"))??)
    }

    async fn rewind_entry(&self, entry: Option<&str>, user_index: usize, text: &str) -> Result<(String, Json)> {
        let data = Self::read_rewind_tree(&self.client).await?;
        let leaf = data["leafId"].as_str().ok_or_else(|| Error::new(Errc::NotFound, "no active leaf"))?;
        let messages = branch_user_messages(data["tree"].as_array().map_or(&[], Vec::as_slice), leaf);
        let (id, _) = messages.get(user_index).filter(|(id, native_text)| {
            native_text == text && entry.is_none_or(|entry| entry == id)
        }).ok_or_else(|| Error::new(Errc::NotFound, "The selected prompt did not match the active omp branch"))?;
        Ok((id.clone(), data))
    }

    // OMP v19 rewinds a native user message to its parent. The NavigateTree response
    // has no entry identity, so verify the active leaf with GetTree before confirming.
    async fn verify_navigation(client: &RpcClient, entry: &str, before: Option<Json>) -> Result<Json, NavigationError> {
        use NavigationError::{Unchanged, Unknown};
        let restoring = before.is_none();
        let before = match before {
            Some(before) => before,
            None => Self::read_rewind_tree(client).await.map_err(Unchanged)?,
        };
        let old_leaf = nullable_id(before.get("leafId")).ok_or_else(|| Unchanged(Error::new(Errc::Protocol, "omp did not report its active leaf")))?;
        let target = before["tree"].as_array().and_then(|tree| tree_entry(tree, entry))
            .filter(|entry| entry["type"] == "message" && entry["message"]["role"] == "user")
            .ok_or_else(|| Unchanged(Error::new(Errc::NotFound, "omp did not report the selected user entry")))?;
        let parent = nullable_id(target.get("parentId"))
            .ok_or_else(|| Unchanged(Error::new(Errc::Protocol, "omp did not report the selected entry's parent")))?;
        if restoring && old_leaf == parent {
            return Ok(before);
        }
        let request = client.request::<Json>(Command::NavigateTree { entry_id: entry.to_owned() });
        let response = match tokio::time::timeout(Duration::from_secs(10), request).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) if matches!(error.code(), Some("entry_not_found" | "session_busy")) => return Err(Unchanged(error.into())),
            Ok(Err(error)) => return Err(Unknown(error.into())),
            Err(_) => return Err(Unknown(Error::new(Errc::Timeout, "omp did not acknowledge the requested rewind"))),
        };
        let Some(cancelled) = response["cancelled"].as_bool() else {
            return Err(Unknown(Error::new(Errc::Protocol, "omp did not confirm the requested rewind")));
        };
        let after = Self::read_rewind_tree(client).await.map_err(Unknown)?;
        let leaf = nullable_id(after.get("leafId"));
        if cancelled && leaf == Some(old_leaf) {
            return Err(Unchanged(Error::new(Errc::Cancelled, "omp cancelled the requested rewind")));
        }
        if !cancelled && response["aborted"] != true && leaf == Some(parent) {
            return Ok(after);
        }
        Err(Unknown(Error::new(Errc::Protocol, "omp did not verify the selected rewind point as its active leaf")))
    }

    fn unknown_rewind(&self, error: Error) -> RewindOutcome {
        self.client.kill();
        self.shared.state.send_replace(SessionState::Closed);
        RewindOutcome::Unknown(error)
    }

    async fn send_prompt(&self, prompt: Prompt, expected_turn: Option<NodeId>) -> Result<(), DeliveryError> {
        drop(self.shared.available_prompt_slot()?);
        let mut images = Vec::new();
        // Bound the inline RPC payload locally. Upstream may set tighter provider limits.
        let mut remaining_image_bytes = 20 * 1024 * 1024;
        for attachment in &prompt.attachments {
            if let Some((mime, data)) = crate::kit::attachment::image_base64(attachment, &mut remaining_image_bytes).await.map_err(DeliveryError::Rejected)? {
                images.push(ImageContent { data, mime_type: mime.into() });
            }
        }
        let response = {
            let _change = self.changes.lock().await;
            // The slot is locked through enqueueing; the reader cannot resolve
            // the delivery until both its mapper entry and waiter are registered.
            let mut pending = self.shared.available_prompt_slot()?;
            let id = self.client.reserve_prompt_id();
            let message = prompt_message(prompt.model_text(), &prompt.editor_files.files).into_owned();
            let (reply, response) = tokio::sync::oneshot::channel();
            let sent = self.shared.update(|mapper, w| {
                // Check again after reading attachments, under the same mapper lock
                // as the write. OMP has no expected-turn field on the wire.
                let state = mapper.state();
                if expected_turn.is_some_and(|turn| mapper.turn() != Some(turn) || state != SessionState::Running) {
                    return Ok(false);
                }
                let streaming_behavior = (state != SessionState::Idle).then_some("steer");
                mapper.apply(Input::Sent { id: id.clone(), prompt }, w)?;
                if let Err(error) = self.client.send_prompt_as(&id, message, images, streaming_behavior) {
                    mapper.withdraw(w, &id)?;
                    return Err(error.into());
                }
                Ok(true)
            }).map_err(DeliveryError::Uncertain)?;
            if !sent {
                return Err(DeliveryError::Rejected(Error::new(Errc::Busy, "The selected OMP turn is no longer running")));
            }
            *pending = Some(PromptDelivery { id, reply });
            response
        };
        response.await.map_err(|_| DeliveryError::Uncertain(self.shared.closed()))?
    }

    fn open(&self) -> Result<()> {
        match self.state() {
            SessionState::Closed => Err(self.shared.closed()),
            _ => Ok(()),
        }
    }
}

#[async_trait]
impl HarnessSession for OmpSession {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        self.send_with_delivery(prompt).await.map_err(DeliveryError::into_error)
    }

    async fn send_with_delivery(&self, prompt: Prompt) -> Result<(), DeliveryError> {
        self.send_prompt(prompt, None).await
    }

    async fn steer_with_delivery(&self, turn: NodeId, prompt: Prompt) -> Result<(), DeliveryError> {
        self.send_prompt(prompt, Some(turn)).await
    }

    async fn deliver_recovered(&self, input: RecoveredInput) -> Result<(), DeliveryError> {
        match input {
            RecoveredInput::Prompt(prompt) => self.send_prompt(prompt, None).await,
            RecoveredInput::Shell { command, exclude } => self.shell(command, exclude).await.map_err(|error| match error.code {
                Errc::Rejected | Errc::Busy | Errc::Unsupported => DeliveryError::Rejected(error),
                _ => DeliveryError::Uncertain(error),
            }),
        }
    }

    async fn interrupt(&self) -> Result<()> {
        self.open()?;
        let abort = {
            let mut active = self.shared.active_shell.locked();
            if let ShellState::Running(node) = *active {
                // Enqueue while this job is still active: abort_bash has no target ID.
                let reply = self.client.begin_request_as(self.client.reserve_id(), Command::AbortBash)?;
                *active = ShellState::AbortRequested(node);
                Some((node, reply))
            } else {
                None
            }
        };
        if let Some((node, reply)) = abort {
            // Dropping the interrupt waiter must not drop the ACK or leave this
            // shell permanently marked as aborting after a rejection.
            let shared = self.shared.clone();
            tokio::spawn(async move {
                let result = reply.await;
                if matches!(&result, Err(RpcError::Command { .. })) {
                    let mut active = shared.active_shell.locked();
                    if *active == ShellState::AbortRequested(node) {
                        *active = ShellState::Running(node);
                    }
                }
                result
            }).await.map_err(|error| Error::new(Errc::Internal, format!("omp shell abort task failed: {error}")))??;
        }
        if self.state() == SessionState::Idle {
            return Ok(());
        }
        let mark = self.shared.mapper.locked().mark();
        let restored = self.request::<RestoredQueue>(Command::AbortAndRestoreQueue).await?;
        let text = restored.steering.into_iter().chain(restored.follow_up).map(|m| m.text).filter(|text| !text.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
        if !text.is_empty() {
            self.shared.write(|w, session| w.insert(session, ElementKind::Ext, [(attr::HARNESS, HARNESS), (attr::TYPE, "restore_editor_text")], text).map(drop))?;
        }
        // omp emits no closing event when it was already settled; give in-flight events a moment first
        let settled = self.request::<rpc::SessionState>(Command::GetState).await.is_ok_and(|s| s.is_settled.unwrap_or(!s.is_streaming));
        let stuck = settled && tokio::time::timeout(SETTLE_GRACE, self.wait_idle()).await.is_err();
        if stuck {
            self.shared.update(|mapper, w| mapper.cancel_turn(w, &mark))?;
        }
        tracing::info!(settled, stuck, "omp interrupt");
        Ok(())
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        self.open()?;
        let Some(Reply { response, steer }) = self.shared.update(|mapper, w| mapper.answer(decision, &answer, w))? else { return Ok(()) };
        self.client.respond_ui(&response)?;
        if let Some(steer) = steer {
            self.request::<Json>(Command::Steer { message: steer }).await?;
        }
        Ok(())
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        self.open()?;
        let split = omgui_settings::models::selector::ModelRef::split(&selection.model);
        let (provider, model) = split.ok_or_else(|| Error::new(Errc::InvalidArgument, format!("model `{}` isn't a provider/model selector", selection.model)))?;
        let model: ModelInfo = self.request(Command::SetModel { provider: provider.into(), model_id: model.into(), role: selection.role.clone() }).await?;
        self.shared.write(|w, session| w.set(session, attr::MODEL, model.selector()))
    }

    fn effective_approval_mode(&self) -> Option<String> { self.approval_mode.clone() }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        self.open()?;
        match self.client.request::<RpcModelPickerResult>(Command::GetModelPicker { query: None, limit: Some(10_000) }).await {
            Ok(picker) if picker.total <= picker.rows.len() => Ok(picker.rows.iter().map(picker_model).collect()),
            Ok(_) => Ok(self.request::<rpc::Models>(Command::GetAvailableModels).await?.models.iter().map(harness_model).collect()),
            Err(RpcError::Command { message, .. }) if message.contains("Unknown command") => {
                Ok(self.request::<rpc::Models>(Command::GetAvailableModels).await?.models.iter().map(harness_model).collect())
            }
            Err(err) => Err(err.into()),
        }
    }

    async fn set_effort(&self, effort: String) -> Result<()> {
        self.open()?;
        self.request::<Json>(Command::SetThinkingLevel { level: effort.clone() }).await?;
        self.shared.write(|w, session| w.set(session, attr::EFFORT, effort))
    }

    async fn compact(&self, instructions: Option<String>) -> Result<()> {
        self.open()?;
        self.request::<CompactionResult>(Command::Compact { custom_instructions: instructions }).await.map(drop)
    }

    async fn rename(&self, name: String) -> Result<()> {
        self.open()?;
        self.request::<Json>(Command::SetSessionName { name }).await.map(drop)
    }

    async fn clear_context(&self) -> Result<()> {
        self.open()?;
        self.request::<Json>(Command::ClearContext).await?;
        self.shared.write(|w, session| w.insert(session, ElementKind::Compaction, std::iter::empty::<(&str, Value)>(), CONTEXT_CLEARED).map(drop))
    }

    async fn cancel_subagent(&self, id: &str) -> Result<bool> {
        self.open()?;
        Ok(self.request::<CancellationResult>(Command::CancelSubagent { subagent_id: id.into() }).await?.cancelled)
    }

    fn plan_only(&self) -> bool { self.plan_only }

    fn native_worker_access(&self) -> &'static [AccessLevel] {
        if self.plan_only || self.open().is_err() { &[] } else { self.client.native_worker_access() }
    }

    async fn start_native_worker(&self, config: NativeWorkerConfig, tools: Vec<ToolSpec>) -> Result<NativeWorkerStatus> {
        if self.plan_only { return fail(Errc::PermissionDenied, "Plan mode can't start native workers"); }
        self.open()?;
        self.client.start_native_worker(config, tools).await
    }

    async fn native_worker_status(&self, attempt_id: &str) -> Result<NativeWorkerStatus> {
        self.open()?;
        self.client.native_worker_status(attempt_id).await
    }

    async fn cancel_native_worker(&self, attempt_id: &str) -> Result<NativeWorkerStatus> {
        self.open()?;
        self.client.cancel_native_worker(attempt_id).await
    }

    async fn promote_queued(&self, message: String) -> Result<bool> {
        self.open()?;
        Ok(self.request::<PromoteQueuedResult>(Command::PromoteQueuedMessage { message }).await?.promoted)
    }

    async fn remove_queued(&self, message: String, queue: QueueKind) -> Result<bool> {
        self.open()?;
        let queue = match queue {
            QueueKind::Steering => QueuedQueue::Steering,
            QueueKind::FollowUp => QueuedQueue::FollowUp,
        };
        Ok(self.request::<RemoveQueuedResult>(Command::RemoveQueuedMessage { message, queue }).await?.removed)
    }

    async fn btw(&self, question: String, record_id: Option<String>) -> Result<BtwRecord> {
        self.open()?;
        Ok(self.request::<rpc::BtwResult>(Command::Btw { question, record_id }).await?.record)
    }

    async fn btw_cancel(&self, record_id: Option<String>) -> Result<bool> {
        self.open()?;
        Ok(self.request::<rpc::BtwCancelResult>(Command::BtwCancel { record_id }).await?.cancelled)
    }

    async fn btw_history(&self) -> Result<Vec<BtwRecord>> {
        self.open()?;
        Ok(self.request::<rpc::BtwHistory>(Command::GetBtwHistory).await?.records)
    }

    async fn set_option(&self, option: SessionOption) -> Result<()> {
        self.open()?;
        self.request::<Json>(option_command(option)).await.map(drop)
    }

    async fn predict_word(&self, text: String, cursor: u32) -> Result<Option<String>> {
        self.open()?;
        Ok(self.request::<WordPrediction>(Command::PredictWord { text, cursor }).await?.suffix)
    }

    async fn predict_word_feedback(&self, text: String, cursor: u32, suggestion: String, accepted: bool) -> Result<()> {
        self.open()?;
        Ok(self.client.send(Command::PredictWordFeedback { text, cursor, suggestion, accepted })?)
    }

    async fn shell(&self, command: String, exclude_from_context: bool) -> Result<()> {
        if self.plan_only {
            return fail(Errc::PermissionDenied, "Plan mode blocks shell commands until a plan is approved");
        }
        let lease = self.shared.shell.clone().read_owned().await;
        self.open()?;
        if exclude_from_context && self.client.ready().supports_bash_exclude_from_context != Some(true) {
            return Err(unsupported(HARNESS, "excluding bash output from context"));
        }
        let (node, reply) = {
            let mut active = self.shared.active_shell.locked();
            if *active != ShellState::Idle {
                return fail(Errc::Busy, "an omp shell command is already running");
            }
            let writer = DomWriter::new(&*self.shared.sink);
            let session = self.shared.mapper.locked().session();
            let node = writer.insert(session, ElementKind::Job, [(attr::KIND, Value::from(JobKind::Shell)), (attr::STATUS, JobStatus::Running.into()), (attr::COMMAND, command.as_str().into())], "")?;
            let command = Command::Bash { command, exclude_from_context: exclude_from_context.then_some(true) };
            let reply = match self.client.begin_request_as(self.client.reserve_id(), command) {
                Ok(reply) => reply,
                Err(error) => return ShellJob { writer, node }.finish(Err(error.into())),
            };
            *active = ShellState::Running(node);
            (node, reply)
        };
        // Dropping the caller only detaches this task. The pending reply and the
        // lease that makes session finish wait for the journal stay with it.
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let _lease = lease;
            let outcome = reply.await.and_then(crate::kit::rpc::decode).map_err(Error::from);
            let mut active = shared.active_shell.locked();
            let result = ShellJob { writer: DomWriter::new(&*shared.sink), node }.finish(outcome);
            *active = ShellState::Idle;
            result
        }).await.map_err(|error| Error::new(Errc::Internal, format!("omp shell task failed: {error}")))?
    }

    async fn subagent_transcript(&self, id: &str) -> Result<SubagentTranscript> {
        self.open()?;
        let list: Json = self.request(Command::GetSubagents).await?;
        let running = |agent: &Json| agent["status"].as_str().is_some_and(|s| !matches!(s, "completed" | "failed" | "aborted" | "cancelled"));
        let addressable = list["subagents"].as_array().into_iter().flatten().any(|agent| agent["id"] == id && running(agent));
        let child = Arc::clone(self.transcripts.locked().entry(id.to_owned()).or_default());
        let mut child = child.lock().await;
        let response: SubagentMessages = self.request(Command::GetSubagentMessages { subagent_id: id.into(), from_byte: child.next_byte }).await?;
        if response.reset || !response.entries.is_empty() {
            child.dom = None;
        }
        if response.reset {
            child.records.clear();
        }
        for record in response.entries {
            child.records.push_str(&record.to_string());
            child.records.push('\n');
        }
        child.next_byte = response.next_byte;
        if child.dom.is_none() {
            let sink = MemorySink::new();
            if !child.records.is_empty() {
                native::import_str(&child.records, &sink, "")?;
            }
            child.dom = Some(sink.dom());
        }
        Ok(SubagentTranscript { dom: child.dom.clone().unwrap_or_default(), addressable })
    }

    async fn message_subagent(&self, id: &str, text: String) -> Result<()> {
        self.open()?;
        if text.trim().is_empty() {
            return fail(Errc::InvalidArgument, "empty message");
        }
        let error = match self.client.request::<Json>(Command::SteerSubagent { subagent_id: id.into(), message: text }).await {
            Ok(data) if data["success"] == false => data["error"].as_str().unwrap_or("steer_subagent failed").to_owned(),
            Ok(_) => return Ok(()),
            Err(RpcError::Command { message, .. }) => message,
            Err(error) => return Err(error.into()),
        };
        if error.contains(&format!("Subagent not running: {id}")) {
            return fail(Errc::Closed, format!("{id} has finished, so omp no longer accepts messages for it"));
        }
        match error.split_once("Subagent refused the message: ") {
            Some((_, reason)) => fail(Errc::Rejected, format!("{id} refused the message: {reason}")),
            None => fail(Errc::Protocol, error),
        }
    }

    async fn rewind_in_place(&self, binding: &RewindBinding, source: &Dom, user_index: usize, text: &str, record: &RewindRecorder) -> RewindOutcome {
        let _change = self.changes.lock().await;
        if !binding.matches_session(source, &self.session_id) {
            return RewindOutcome::Unchanged(Error::new(Errc::InvalidArgument, "The rewind belongs to a different session or operation"));
        }
        match self.state() {
            SessionState::Idle => {}
            SessionState::Closed => return RewindOutcome::Unchanged(self.shared.closed()),
            _ => return RewindOutcome::Unchanged(Error::new(Errc::Busy, "Wait for the omp turn to finish before rewinding")),
        }
        if self.shared.prompt_delivery.locked().is_some() {
            return RewindOutcome::Unchanged(Error::new(Errc::Busy, "Wait for omp to acknowledge the previous prompt before rewinding"));
        }
        let Some(selected) = source.get(binding.target).filter(|node| node.is_user_message()) else {
            return RewindOutcome::Unchanged(Error::new(Errc::NotFound, "The selected prompt is absent from the source session"));
        };
        if selected.text != text {
            return RewindOutcome::Unchanged(Error::new(Errc::InvalidArgument, "The selected prompt no longer matches the rewind draft"));
        }
        let entry = match native::message_entry_id(selected) {
            Ok(entry) => entry,
            Err(error) => return RewindOutcome::Unchanged(error),
        };
        let files = match DraftAttachments::from_message(selected) {
            Ok(files) => files.files,
            Err(error) => return RewindOutcome::Unchanged(error),
        };
        let message = prompt_message(Prompt::model_text_from_message(selected), &files);
        let (entry_id, before) = match self.rewind_entry(entry.as_deref(), user_index, &message).await {
            Ok(entry) => entry,
            Err(error) => return RewindOutcome::Unchanged(error),
        };
        let after = match Self::verify_navigation(&self.client, &entry_id, Some(before)).await {
            Ok(tree) => tree,
            Err(NavigationError::Unchanged(error)) => return RewindOutcome::Unchanged(error),
            Err(NavigationError::Unknown(error)) => return self.unknown_rewind(error),
        };
        let mut root_attrs = vec![(X_REWIND_ENTRY.to_owned(), Some(entry_id))];
        let rows = match branch_todos(&after) {
            Ok(rows) => rows,
            Err(error) => return self.unknown_rewind(error),
        };
        if !todo::matches_projection(source, &rows) {
            let encoded = match serde_json::to_string(&rows) {
                Ok(encoded) => encoded,
                Err(error) => return self.unknown_rewind(error.into()),
            };
            root_attrs.push((OMP_REWIND_TODOS_ATTR.to_owned(), Some(encoded)));
        }
        let receipt = RewindReceipt {
            binding: binding.clone(),
            editor_text: text.to_owned(),
            root_attrs,
        };
        if let Err(error) = record(&receipt) {
            return self.unknown_rewind(error);
        }
        self.shared.mapper.locked().reset_after_rewind();
        RewindOutcome::Confirmed(receipt)
    }

    fn rewind_applied(&self, dom: &Dom) {
        self.shared.mapper.locked().todos = CurrentTodos::adopt(dom);
    }

    async fn stats(&self) -> Result<SessionStats> {
        self.open()?;
        self.request(Command::GetSessionStats).await
    }

    async fn goal(&self, op: GoalOp) -> Result<Option<GoalInfo>> {
        self.open()?;
        let res: Json = self.request(Command::Goal { op }).await?;
        res.get("goal").filter(|v| !v.is_null()).map(|v| serde_json::from_value(v.clone())).transpose().map_err(|e| Error::new(Errc::Protocol, e.to_string()))
    }

    async fn handoff(&self, instructions: Option<String>) -> Result<()> {
        self.open()?;
        let _: Option<Json> = self.request(Command::Handoff { custom_instructions: instructions }).await?;
        Ok(())
    }

    async fn export_html(&self, output_path: Option<String>) -> Result<String> {
        self.open()?;
        let res: Json = self.request(Command::ExportHtml { output_path }).await?;
        res.get("path").and_then(Json::as_str).map(str::to_owned).ok_or_else(|| Error::new(Errc::Protocol, "export_html missing path"))
    }

    fn supports_live_voice(&self) -> bool {
        self.live_voice
    }

    fn audio_events(&self) -> Option<broadcast::Receiver<AudioEvent>> {
        Some(self.client.audio_events())
    }

    fn audio_request(&self, command: AudioCommand) -> Result<AudioRequest> {
        self.open()?;
        audio::request(&self.client, self.live_voice, command)
    }

    async fn dictation_start(&self, capture_id: String) -> Result<()> {
        self.open()?;
        self.dictation::<Json>(Command::DictationStart { capture_id }).await.map(drop)
    }

    async fn dictation_stop(&self) -> Result<String> {
        self.open()?;
        #[derive(Deserialize, Default)]
        struct Stop {
            #[serde(default)]
            text: String,
        }
        Ok(self.dictation::<Stop>(Command::DictationStop).await?.text)
    }

    fn harness(&self) -> &'static str {
        HARNESS
    }

    fn state(&self) -> SessionState {
        *self.shared.state.borrow()
    }

    fn disconnect_reason(&self) -> Option<String> {
        self.shared.failure.locked().clone().or_else(|| self.client.disconnect_reason())
    }

    async fn wait_closed(&self) {
        let _ = self.shared.state.subscribe().wait_for(|state| *state == SessionState::Closed).await;
    }

    async fn wait_idle(&self) -> Result<()> {
        let mut state = self.shared.state.subscribe();
        match state.wait_for(|s| matches!(s, SessionState::Idle | SessionState::Closed)).await.map(|s| *s) {
            Ok(SessionState::Idle) => Ok(()),
            _ => Err(self.shared.closed()),
        }
    }

    async fn shutdown(&self) -> Result<()> {
        self.client.shutdown(self.shutdown_grace).await;
        // RPC exit is signalled before the mapper consumes the tail of the event stream.
        let mut reader = self.reader.lock().await;
        let Some(running) = reader.as_mut() else { return Ok(()) };
        let result = running.await;
        *reader = None;
        result.map_err(|error| Error::new(Errc::Internal, format!("omp event reader failed: {error}")))?
    }
}

fn option_command(option: SessionOption) -> Command {
    match option {
        SessionOption::Fast(enabled) => Command::SetFastMode { enabled },
        SessionOption::Slow(enabled) => Command::SetSlowMode { enabled },
        SessionOption::AutoCompaction(enabled) => Command::SetAutoCompaction { enabled },
        SessionOption::AutoRetry(enabled) => Command::SetAutoRetry { enabled },
        SessionOption::CacheWarming(mode) => Command::SetCacheWarming { mode },
        SessionOption::Steering(mode) => Command::SetSteeringMode { mode },
        SessionOption::FollowUp(mode) => Command::SetFollowUpMode { mode },
        SessionOption::Interrupt(mode) => Command::SetInterruptMode { mode },
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
