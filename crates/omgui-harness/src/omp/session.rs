use super::audio;
use super::mapper::{Input, Mapper, RENAME, Reply};
use super::native::{self, X_SESSION_FILE};
use omgui_settings::models::rpc::ModelInfo;
use super::rpc::{self, BashResult, CancellationResult, Command, CompactionResult, Event, ImageContent, Incoming, PromoteQueuedResult, PromptAck, PromptStatus, QueuedQueue, RemoveQueuedResult, RestoredQueue, RpcClient, RpcModelPickerResult, RpcModelPickerRow, SpawnOptions, StartFailure, WeakRpcClient, WordPrediction};
use super::{GOAL_CONTINUATION, HARNESS, MEMORY_OFF};
use super::todo::{self, CurrentTodos};
use crate::kit::rpc::RpcError;
use crate::kit::insert_root;
use async_trait::async_trait;
use omgui_contracts_account::{McpServerSpec, McpTransport};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Adapter, Answer, AudioCommand, AudioEvent, AudioRequest, BtwRecord, Availability, Capabilities, ContextDelivery, DeliveryError, DraftAttachments, Feature, GoalInfo, GoalOp, HarnessModel, HarnessSession, ModelSelection, ModelSwitch, OMP_REWIND_TODOS_ATTR, OmpRewindTodo, Prompt, QueueKind, RecoveredInput, RewindBinding, RewindOutcome, RewindReceipt, RewindRecorder, SessionConfig, SessionEvent, SessionOption, SessionState, SessionStats, SubagentTranscript, mention, unsupported};
use omgui_contracts_base::tools::{CallCtx, ToolSpec};
use omgui_core::{DecisionKind, Dom, DomWriter, ElementKind, JobKind, JobStatus, MemorySink, NodeId, PatchSink, SCHEMA_VERSION, Value, attr};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{Owner, track_tokio};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as Json, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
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
        let prompt: Vec<&str> = context.into_iter().chain(instructions).collect();
        if !prompt.is_empty() {
            arg("--append-system-prompt", write_state_file(&self.state_dir, &format!("context-{id}.md"), &prompt.join("\n\n"))?.into());
        }
        if let Some(dir) = &self.session_dir {
            arg("--session-dir", dir.into());
        }
        if session.delegated_access == Some(AccessLevel::Full) {
            // The board and lead granted Full. OMP still honors per-tool policies in yolo.
            arg("--approval-mode", "yolo".into());
        } else if session.delegated_access.is_none()
            && let Some(mode) = [session.approval_mode.as_deref(), self.approval_mode.as_deref()].into_iter().flatten()
                .find(|mode| crate::registry::OMP_APPROVAL_MODES.contains(mode)) {
            arg("--approval-mode", mode.into());
        }
        if let Some(model) = &session.model {
            arg("--model", model.into());
        }
        if let Some(file) = resume {
            arg("--resume", file.into());
        }
        if session.delegated_access == Some(AccessLevel::ReadOnly) {
            opts.args.extend(["--no-tools", "--no-extensions", "--no-lsp", "--no-skills", "--no-prewalk", "--no-rules", "--no-context-files", "--no-title"].map(OsString::from));
        } else if !session.disabled_tools.is_empty() {
            opts.args.push(tools_arg(&enabled_builtins(&session.disabled_tools)));
        }
        if session.delegated_access.is_some() && let Some(effort) = &session.effort {
            opts.args.push(format!("--thinking={effort}").into());
        }
        Ok(opts)
    }

    fn spawn_options_with_mcp(&self, session: &SessionConfig, resume: Option<&str>) -> Result<(SpawnOptions, Option<PluginDir>)> {
        let mut options = self.spawn_options(session, resume)?;
        if session.mcp_servers.is_empty() { return Ok((options, None)); }
        let plugin = PluginDir::create(&self.state_dir, &session.mcp_servers)?;
        options.args.extend(["--plugin-dir".into(), plugin.path().as_os_str().to_os_string()]);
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
            let Some(output) = access_probe(command, &["config", "list", "--scope", scope, "--json"]).await else {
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
const ACCESS_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

fn enabled_builtins(disabled: &[String]) -> Vec<&'static str> {
    DEFAULT_TOOLS.iter().copied().filter(|tool| !disabled.iter().any(|off| off == tool)).collect()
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
    // --no-extensions still allows explicitly configured extension roots.
    // Suppress those roots and project MCP startup, not native tools or
    // operator-installed MCP; these sources can execute before an approval.
    Ok((mode, json!({"extensions": [], "mcp": {"enableProjectConfig": false}, "tools": {"approval": approvals}})))
}

fn is_allow(value: &Json) -> bool {
    value.as_str().is_some_and(|value| value.trim().eq_ignore_ascii_case("allow"))
}

async fn access_probe(mut command: tokio::process::Command, args: &[&str]) -> Option<Vec<u8>> {
    command.args(args);
    track_tokio(&mut command, Owner::Job("OMP delegation capability".into())).ok()?;
    let result = tokio::time::timeout(ACCESS_PROBE_TIMEOUT, omgui_util::exec::output(&mut command)).await.ok()?.ok()?;
    result.status.success().then_some(result.stdout)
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

async fn effective_config(command: tokio::process::Command) -> Option<Json> {
    serde_json::from_slice(&access_probe(command, &["config", "list", "--json"]).await?).ok()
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

/// A per-launch omp plugin directory (`--plugin-dir`) holding the session's MCP servers. `set_host_tools`
/// registers tools in the root RPC session only, so native `task` subagents reach these MCP tools through
/// omp's proxies. Dropping it removes the bearer token from disk with the session or a failed launch.
///
/// omp names a plugin's MCP tools `mcp__<plugin>_<server>_<tool>` and hashes names over 64 characters, so the
/// directory name stays short: `omgui-<8 hex>` (see `omgui_ui_tools::tools::interop::interop_tool`).
struct PluginDir { root: PathBuf }

impl PluginDir {
    fn create(state_dir: &Path, servers: &[McpServerSpec]) -> Result<Self> {
        let parent = state_dir.join("mcp");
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

#[derive(Clone, Debug)]
pub struct OmpAdapter {
    pub config: OmpAdapterConfig,
    delegation_support: Arc<AtomicU8>,
    plugin_dirs: Arc<AtomicBool>,
}

enum LaunchSource<'a> {
    New,
    Reopen { file: &'a str, dom: &'a Dom },
    PrepareRewind { file: &'a str, native_id: &'a str },
}

impl OmpAdapter {
    pub fn new(config: OmpAdapterConfig) -> Self {
        Self { config, delegation_support: Arc::default(), plugin_dirs: Arc::default() }
    }

    async fn launch(&self, config: SessionConfig, source: LaunchSource<'_>, sink: Arc<dyn PatchSink>, root: NodeId, titled: bool) -> Result<OmpSession> {
        let (resume, expected_id) = match source {
            LaunchSource::New => (None, None),
            LaunchSource::Reopen { file, .. } => (Some(file), None),
            LaunchSource::PrepareRewind { file, native_id } => (Some(file), Some(native_id)),
        };
        let (mut options, mcp_plugin) = self.config.spawn_options_with_mcp(&config, resume)?;
        let policy_file = if let Some(access) = config.delegated_access {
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
            let help = access_probe(probe(), &["--help"]).await;
            let help = help.as_deref().map(String::from_utf8_lossy);
            let help = help.as_deref().unwrap_or_default();
            let no_tools = no_tools_help(help);
            let supported = delegation_support(help, no_tools.as_deref());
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
                effective_config(probe()).await
            } else { None };
            let same_policy = if let Some(source) = relocated {
                let mut command = probe();
                command.current_dir(source);
                // Scoped config may resolve differently in a worktree.
                if let Some(settings) = &settings {
                    effective_config(command).await.is_some_and(|source| same_effective_policy(&source, settings))
                } else { false }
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
                    let settings = settings.ok_or_else(|| Error::new(Errc::Unsupported, "OMP couldn't read the project's effective approval settings"))?;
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
        let session_events = config.session_events.clone();
        let (client, mut events) = loop {
            match RpcClient::start(options.clone()).await {
                Ok(spawned) => break spawned,
                Err(StartFailure { error: RpcError::Exited { stderr, .. }, .. }) if drop_unavailable_tools(&mut options, &stderr) => {}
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
        let initial = if state.is_streaming { SessionState::Running } else { SessionState::Idle };
        let queue = state.queued_messages;
        let mut mapper = Mapper::new(root).titled(titled || config.named);
        if let Some((dom, rows)) = reopened {
            mapper.todos = CurrentTodos::adopt(dom);
            if let Some(rows) = rows {
                mapper.todos.replace(&w, root, rows)?;
            }
        }
        let mapper = Mutex::new(mapper);
        let shared = Arc::new(Shared { sink, mapper, state: watch::Sender::new(initial), failure: Mutex::new(None), client: client.downgrade(), events: Mutex::new(session_events), shell: tokio::sync::RwLock::new(()) });
        if let Some(queue) = queue {
            shared.emit(SessionEvent::QueueUpdate { steering: queue.steering, follow_up: queue.follow_up });
        }
        let reader = shared.clone();
        let reader = tokio::spawn(async move {
            let reason = loop {
                let Some(incoming) = events.recv().await else { break "omp stopped sending events".to_owned() };
                if let Incoming::Exited { status, stderr } = &incoming {
                    break format!("omp exited ({status:?}): {stderr}");
                }
                if let Err(error) = reader.feed(Input::Frame(incoming)) {
                    if let Some(client) = reader.client.upgrade() { client.kill(); }
                    break error.to_string();
                }
            };
            drop(events);
            reader.finish(reason).await
        });
        Ok(OmpSession { client, shared, reader: tokio::sync::Mutex::new(Some(reader)), session_id: config.session_id, changes: tokio::sync::Mutex::new(()), shutdown_grace: self.config.shutdown_grace, transcripts: Mutex::default(), live_voice, _policy_file: policy_file, _mcp_plugin: mcp_plugin })
    }
}

#[async_trait]
impl Adapter for OmpAdapter {
    fn harness(&self) -> &'static str {
        HARNESS
    }

    async fn availability(&self) -> Availability {
        let availability = Availability::probe(&self.config.executable, &["--version"]).await;
        let supported = if let Some(executable) = availability.executable.as_deref().filter(|_| availability.is_ready()) {
            access_probe(tokio::process::Command::new(executable), &["--help"]).await.map_or(0, |help| {
                let help = String::from_utf8_lossy(&help);
                self.plugin_dirs.store(help.contains("--plugin-dir"), Ordering::Relaxed);
                delegation_support(&help, no_tools_help(&help).as_deref())
            })
        } else { 0 };
        self.delegation_support.store(supported, Ordering::Relaxed);
        availability
    }

    fn capabilities(&self) -> Capabilities {
        let mut features = vec![Feature::Rewind, Feature::Compaction, Feature::ClearContext, Feature::CancelSubagent, Feature::SessionOptions, Feature::Shell, Feature::Subagents, Feature::SubagentMessages, Feature::OmpTools, Feature::AdvisorRules, Feature::RewindInPlace, Feature::SessionExtras, Feature::LiveVoice];
        if self.plugin_dirs.load(Ordering::Relaxed) { features.push(Feature::McpPluginDirs); }
        let decisions = [DecisionKind::Approval, DecisionKind::Question, DecisionKind::Plan, DecisionKind::Form];
        let builder = Capabilities::builder().schema(SCHEMA_VERSION).features(&features).model_switch(ModelSwitch::PerCall).decisions(&decisions);
        builder.context(&[ContextDelivery::SystemPrompt]).host_tools().queue_mid_turn().effort().import().export().build()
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
        if let Some(path) = session.request::<rpc::SessionState>(Command::GetState).await?.session_file {
            DomWriter::new(&*session.shared.sink).set(root, X_SESSION_FILE, path)?;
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

struct Shared {
    sink: Arc<dyn PatchSink>,
    mapper: Mutex<Mapper>,
    state: watch::Sender<SessionState>,
    failure: Mutex<Option<String>>,
    client: WeakRpcClient,
    events: Mutex<Option<tokio::sync::mpsc::UnboundedSender<SessionEvent>>>,
    shell: tokio::sync::RwLock<()>,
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
            input => self.feed_input(input)?,
        }
        Ok(())
    }

    fn feed_input(self: &Arc<Self>, input: Input) -> Result<()> {
        let replies = self.update(|mapper, w| mapper.apply(input, w))?;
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

    fn update<T>(&self, f: impl FnOnce(&mut Mapper, &DomWriter) -> Result<T>) -> Result<T> {
        let mut mapper = self.mapper.locked();
        let result = f(&mut mapper, &DomWriter::new(&*self.sink));
        if *self.state.borrow() != SessionState::Closed {
            self.state.send_replace(mapper.state());
        }
        result
    }

    fn rename_if_due(self: &Arc<Self>) {
        if !self.mapper.locked().take_rename() {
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
        let mut mapper = self.mapper.locked();
        let settled = mapper.settle(&DomWriter::new(&*self.sink));
        if let Err(error) = &settled {
            tracing::warn!(%error, "could not settle the omp journal");
        }
        *self.failure.locked() = Some(message);
        self.state.send_replace(SessionState::Closed);
        self.events.locked().take();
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
    _policy_file: Option<tempfile::NamedTempFile>,
    _mcp_plugin: Option<PluginDir>,
}

struct ShellJob<'a> {
    writer: DomWriter<'a>,
    node: NodeId,
    pending: bool,
}

impl Drop for ShellJob<'_> {
    fn drop(&mut self) {
        if self.pending && let Err(error) = self.writer.close(self.node, JobStatus::Cancelled) {
            tracing::warn!(%error, "could not cancel the omp shell job");
        }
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

    async fn send_prompt(&self, prompt: Prompt) -> Result<(), DeliveryError> {
        let _change = self.changes.lock().await;
        self.open().map_err(DeliveryError::Rejected)?;
        let mut images = Vec::new();
        // Bound the inline RPC payload locally. Upstream may set tighter provider limits.
        let mut remaining_image_bytes = 20 * 1024 * 1024;
        for attachment in &prompt.attachments {
            if let Some((mime, data)) = crate::kit::attachment::image_base64(attachment, &mut remaining_image_bytes).await.map_err(DeliveryError::Rejected)? {
                images.push(ImageContent { data, mime_type: mime.into() });
            }
        }
        let id = self.client.reserve_id();
        self.shared.feed(Input::Sent { id: id.clone(), prompt: prompt.clone() }).map_err(DeliveryError::Rejected)?;
        let message = prompt_message(prompt.text, &prompt.editor_files.files).into_owned();
        let command = Command::Prompt { message, images, streaming_behavior: Some("steer") };
        let ack = match self.client.request_as::<PromptAck>(id.clone(), command).await {
            Ok(ack) => ack,
            Err(error) => {
                self.shared.update(|mapper, _| {
                    mapper.withdraw(&id);
                    Ok(())
                }).map_err(DeliveryError::Uncertain)?;
                self.shared.rename_if_due();
                return Err(match error {
                    RpcError::Command { .. } => DeliveryError::Rejected(error.into()),
                    _ => DeliveryError::Uncertain(error.into()),
                });
            }
        };
        let _ = self.shared.write(|w, session| w.set(session, X_REWIND_ENTRY, ""));
        if ack.agent_invoked == Some(false) {
            let settled = Event::PromptResult { id: Some(id), agent_invoked: false, status: PromptStatus::Completed, error: None };
            self.shared.feed(Input::Frame(Incoming::Event(settled))).map_err(DeliveryError::Uncertain)?;
        }
        Ok(())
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
        self.send_prompt(prompt).await.map_err(DeliveryError::into_error)
    }

    async fn deliver_recovered(&self, input: RecoveredInput) -> Result<(), DeliveryError> {
        match input {
            RecoveredInput::Prompt(prompt) => self.send_prompt(prompt).await,
            RecoveredInput::Shell { command, exclude } => self.shell(command, exclude).await.map_err(|error| match error.code {
                Errc::Rejected | Errc::Busy | Errc::Unsupported => DeliveryError::Rejected(error),
                _ => DeliveryError::Uncertain(error),
            }),
        }
    }

    async fn interrupt(&self) -> Result<()> {
        self.open()?;
        if self.shared.shell.try_write().is_err() {
            self.request::<Json>(Command::AbortBash).await?;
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
        let _shell = self.shared.shell.read().await;
        self.open()?;
        if exclude_from_context && self.client.ready().supports_bash_exclude_from_context != Some(true) {
            return Err(unsupported(HARNESS, "excluding bash output from context"));
        }
        let w = DomWriter::new(&*self.shared.sink);
        let session = self.shared.mapper.locked().session();
        let job = w.insert(session, ElementKind::Job, [(attr::KIND, Value::from(JobKind::Shell)), (attr::STATUS, JobStatus::Running.into()), (attr::COMMAND, command.as_str().into())], "")?;
        let mut guard = ShellJob { writer: w, node: job, pending: true };
        let outcome = self.request::<BashResult>(Command::Bash { command, exclude_from_context: exclude_from_context.then_some(true) }).await;
        guard.pending = false;
        match outcome {
            Ok(result) => {
                let status = if result.cancelled { JobStatus::Cancelled } else if result.exit_code.is_some_and(|c| c != 0) { JobStatus::Error } else { JobStatus::Done };
                if !result.output.is_empty() {
                    w.append(job, result.output)?;
                }
                if let Some(code) = result.exit_code {
                    w.set(job, "exit_code", i64::from(code))?;
                }
                w.close(job, status)
            }
            Err(error) => {
                let status = if matches!(error.code, Errc::Closed | Errc::Cancelled) { JobStatus::Cancelled } else { JobStatus::Error };
                w.close(job, status)?;
                Err(error)
            }
        }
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
        let message = prompt_message(text, &files);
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
mod tests {
    use omgui_contracts_harness::{CacheWarming, InterruptMode, QueueMode};
    use super::*;

    fn overlays(args: &[OsString]) -> Vec<String> {
        args.windows(2).filter(|w| w[0] == "--config").map(|w| std::fs::read_to_string(&w[1]).unwrap()).collect()
    }

    #[test]
    fn omp_memory_skips_context_and_refused_built_ins_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionConfig { context: Some("Ctx".into()), disabled_tools: vec!["bash".into()], ..Default::default() };
        let config = OmpAdapterConfig { memory: MemoryMode::OmpMemory, ..OmpAdapterConfig::new("owner", dir.path()) };
        let mut opts = config.spawn_options(&session, Some("f.jsonl")).unwrap();
        assert!(!opts.args.iter().any(|a| a == "--append-system-prompt"));
        assert!(overlays(&opts.args).is_empty());
        assert!(opts.args.windows(2).any(|w| w[0] == "--resume" && w[1] == "f.jsonl"));
        assert!(drop_unavailable_tools(&mut opts, "Error: Built-in tools unavailable in this session: find, lsp."));
        let tools = opts.args.last().unwrap().to_string_lossy().into_owned();
        assert!(tools.starts_with("--tools=read,") && !tools.contains("find") && !tools.contains("lsp") && !tools.contains("bash"), "{tools}");
        assert!(!drop_unavailable_tools(&mut opts, "Error: Built-in tool unavailable in this session: find."));
    }

    #[test]
    fn delegated_tool_refusals_do_not_restore_default_tools() {
        let dir = tempfile::tempdir().unwrap();
        let config = OmpAdapterConfig::new("owner", dir.path());
        let mut session = SessionConfig {
            cwd: dir.path().join("worktree"), delegated_access: Some(AccessLevel::ReadOnly),
            disabled_tools: DEFAULT_TOOLS.iter().filter(|&&tool| tool != "find").map(|&tool| tool.to_owned()).collect(),
            ..Default::default()
        };
        let mut opts = config.spawn_options(&session, None).unwrap();
        opts.args.push(tools_arg(&["find"]));
        assert_eq!(opts.cwd.as_deref(), Some(session.cwd.as_path()));
        assert!(drop_unavailable_tools(&mut opts, "Error: Built-in tools unavailable in this session: find."));
        let assert_empty_native_set = |opts: SpawnOptions| {
            assert_eq!(opts.args.iter().filter(|arg| *arg == "--no-tools").count(), 1);
            assert!(opts.args.iter().all(|arg| !arg.to_string_lossy().starts_with("--tools=")));
        };
        assert_empty_native_set(opts);
        session.disabled_tools.push("find".into());
        assert_empty_native_set(config.spawn_options(&session, None).unwrap());
    }

    #[test]
    fn omp_launch_discards_approval_modes_from_other_adapters() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionConfig { approval_mode: Some("acceptEdits".into()), ..Default::default() };
        let mut config = OmpAdapterConfig::new("owner", dir.path());
        config.approval_mode = Some("always-ask".into());
        let args = config.spawn_options(&session, None).unwrap().args;
        assert!(args.windows(2).any(|w| w[0] == "--approval-mode" && w[1] == "always-ask"));
        config.approval_mode = Some("bypassPermissions".into());
        assert!(!config.spawn_options(&session, None).unwrap().args.iter().any(|arg| arg == "--approval-mode"));
    }

    #[test]
    fn omp_allows_read_only_host_tools_and_still_asks_for_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let tool = |name: &str, read_only, destructive| ToolSpec {
            name: name.into(), description: String::new(), input_schema: json!({}), read_only, destructive,
            run: std::sync::Arc::new(|_, _| Box::pin(async { Ok(omgui_contracts_base::tools::ToolOutput::text("")) })),
        };
        let session = SessionConfig {
            session_id: "s1".into(),
            host_tools: vec![tool("board_post", true, false), tool("delegate", false, false), tool("bash", true, false), tool("delete", true, true)],
            ..Default::default()
        };
        let config = OmpAdapterConfig { memory: MemoryMode::OmpMemory, ..OmpAdapterConfig::new("owner", dir.path()) };
        let overlay = |session: &SessionConfig| {
            overlays(&config.spawn_options(session, None).unwrap().args).pop().unwrap()
        };
        let policy: Json = serde_json::from_str(&overlay(&session)).unwrap();
        assert_eq!(policy["tools"]["approval"], json!({"board_post": "allow"}));
        let session = SessionConfig { host_tools: vec![tool("delegate", false, false)], ..session };
        assert!(overlays(&config.spawn_options(&session, None).unwrap().args).is_empty());
    }

    #[test]
    fn omp_serves_session_mcp_servers_from_a_plugin_dir() {
        let dir = tempfile::tempdir().unwrap();
        let config = OmpAdapterConfig::new("owner", dir.path());
        let session = SessionConfig {
            session_id: "child".into(), cwd: dir.path().to_owned(),
            mcp_servers: vec![McpServerSpec { name: "loa".into(), transport: McpTransport::Http {
                url: "http://127.0.0.1:9/loa".into(),
                headers: std::collections::BTreeMap::from([("Authorization".to_owned(), "Bearer token".to_owned())]),
            }}],
            ..Default::default()
        };
        let (options, plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
        let plugin = plugin.expect("a per-launch MCP plugin directory");
        let pair = options.args.windows(2).find(|pair| pair[0] == "--plugin-dir").expect("--plugin-dir");
        assert_eq!(PathBuf::from(&pair[1]), plugin.path());
        let mcp: Json = serde_json::from_slice(&std::fs::read(plugin.path().join(".mcp.json")).unwrap()).unwrap();
        assert_eq!(mcp["mcpServers"]["loa"]["type"], "http");
        assert_eq!(mcp["mcpServers"]["loa"]["url"], "http://127.0.0.1:9/loa");
        assert_eq!(mcp["mcpServers"]["loa"]["headers"]["Authorization"], "Bearer token");
        assert_eq!(mcp["mcpServers"]["loa"]["timeout"], 1_560_000);
        let presentation: Json = serde_json::from_str(overlays(&options.args).last().unwrap()).unwrap();
        assert_eq!(presentation, json!({"tools":{"commands":false},"mcp":{"evalNamespaces":false}}));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(plugin.path()).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(std::fs::metadata(plugin.path().join(".mcp.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let root = plugin.path().to_owned();
        drop(plugin);
        assert!(!root.exists(), "dropping the session removes the bearer token from disk");

        let mut session = session;
        session.mcp_servers[0].name = "user-mcp".into();
        let (options, _plugin) = config.spawn_options_with_mcp(&session, None).unwrap();
        assert_eq!(overlays(&options.args), overlays(&config.spawn_options(&session, None).unwrap().args),
            "a session with only user MCP servers keeps its own tool presentation");
    }

    #[test]
    fn rpc_commands_and_picker_mapping() {
        let nav = serde_json::to_value(Command::NavigateTree { entry_id: "e1".into() }).unwrap();
        assert_eq!(nav, json!({"type": "navigate_tree", "entryId": "e1"}));
        let goal = serde_json::to_value(Command::Goal { op: GoalOp::Create { objective: "ship it".into(), token_budget: Some(5000) } }).unwrap();
        assert_eq!(goal, json!({"type": "goal", "op": "create", "objective": "ship it", "token_budget": 5000}));
        let picker = serde_json::to_value(Command::GetModelPicker { query: None, limit: Some(10_000) }).unwrap();
        assert_eq!(picker, json!({"type": "get_model_picker", "limit": 10000}));
        let ev: Event = serde_json::from_value(json!({"type": "advisor_cost_changed"})).unwrap();
        assert_eq!(ev, Event::AdvisorCostChanged);
        let gev: Event = serde_json::from_value(json!({"type": "goal_updated", "goal": {"id": "g1", "objective": "test", "status": "active", "tokensUsed": 42, "tokenBudget": 100}})).unwrap();
        assert!(matches!(gev, Event::GoalUpdated { goal: Some(g) } if g.objective == "test" && g.tokens_used == 42 && g.token_budget == Some(100)));
        let row = RpcModelPickerRow { provider: "anthropic".into(), id: "claude".into(), name: "Claude".into(), thinking: vec!["low".into(), "high".into()] };
        let m = picker_model(&row);
        assert_eq!(m.id, "anthropic/claude");
        assert_eq!(m.efforts, vec!["low", "high"]);
        let tree = vec![json!({
            "entry": {"id": "u1", "type": "message", "message": {"role": "user", "content": "first"}},
            "children": [
                {"entry": {"id": "u2-old", "type": "message", "message": {"role": "user", "content": "abandoned"}}, "children": []},
                {"entry": {"id": "u2-live", "type": "message", "message": {"role": "user", "content": "active"}}, "children": []}
            ]
        })];
        assert_eq!(branch_user_messages(&tree, "u2-live"), vec![("u1".into(), "first".into()), ("u2-live".into(), "active".into())]);
    }

    #[test]
    fn omp_commands_serialize_and_results_deserialize() {
        let cases: &[(Command, Json)] = &[
            (Command::SetModel { provider: "openai".into(), model_id: "gpt-5".into(), role: None }, json!({"type":"set_model","provider":"openai","modelId":"gpt-5"})),
            (Command::SetModel { provider: "openai".into(), model_id: "gpt-5".into(), role: Some("plan".into()) }, json!({"type":"set_model","provider":"openai","modelId":"gpt-5","role":"plan"})),
            (Command::SetSessionName { name: "Demo".into() }, json!({"type":"set_session_name","name":"Demo"})),
            (Command::ClearContext, json!({"type":"clear_context"})),
            (Command::CancelSubagent { subagent_id: "sa-1".into() }, json!({"type":"cancel_subagent","subagentId":"sa-1"})),
            (Command::SetFastMode { enabled: true }, json!({"type":"set_fast_mode","enabled":true})),
            (Command::SetSlowMode { enabled: false }, json!({"type":"set_slow_mode","enabled":false})),
            (Command::SetAutoCompaction { enabled: true }, json!({"type":"set_auto_compaction","enabled":true})),
            (Command::SetAutoRetry { enabled: false }, json!({"type":"set_auto_retry","enabled":false})),
            (Command::SetCacheWarming { mode: CacheWarming::Streaming }, json!({"type":"set_cache_warming","mode":"streaming"})),
            (Command::SetSteeringMode { mode: QueueMode::OneAtATime }, json!({"type":"set_steering_mode","mode":"one-at-a-time"})),
            (Command::SetFollowUpMode { mode: QueueMode::All }, json!({"type":"set_follow_up_mode","mode":"all"})),
            (Command::SetInterruptMode { mode: InterruptMode::Immediate }, json!({"type":"set_interrupt_mode","mode":"immediate"})),
            (Command::Bash { command: "ls".into(), exclude_from_context: None }, json!({"type":"bash","command":"ls"})),
            (Command::Bash { command: "pwd".into(), exclude_from_context: Some(true) }, json!({"type":"bash","command":"pwd","excludeFromContext":true})),
            (Command::AbortBash, json!({"type":"abort_bash"})),
            (Command::PredictWord { text: "Hello wor".into(), cursor: 9 }, json!({"type":"predict_word","text":"Hello wor","cursor":9})),
            (Command::PredictWordFeedback { text: "Hello".into(), cursor: 5, suggestion: " world".into(), accepted: false }, json!({"type":"predict_word_feedback","text":"Hello","cursor":5,"suggestion":" world","accepted":false})),
            (Command::RemoveQueuedMessage { message: "Use the parser".into(), queue: QueuedQueue::Steering }, json!({"type":"remove_queued_message","message":"Use the parser","queue":"steering"})),
            (Command::RemoveQueuedMessage { message: "Then test".into(), queue: QueuedQueue::FollowUp }, json!({"type":"remove_queued_message","message":"Then test","queue":"followUp"})),
            (Command::PromoteQueuedMessage { message: "Then test".into() }, json!({"type":"promote_queued_message","message":"Then test"})),
            (Command::DictationStart { capture_id: "cap-1".into() }, json!({"type":"dictation_start","captureId":"cap-1"})),
            (Command::DictationStop, json!({"type":"dictation_stop"})),
            (Command::Btw { question: "why".into(), record_id: None }, json!({"type":"btw","question":"why"})),
            (Command::Btw { question: "why".into(), record_id: Some("r1".into()) }, json!({"type":"btw","question":"why","recordId":"r1"})),
            (Command::BtwCancel { record_id: None }, json!({"type":"btw_cancel"})),
            (Command::BtwCancel { record_id: Some("r1".into()) }, json!({"type":"btw_cancel","recordId":"r1"})),
            (Command::GetBtwHistory, json!({"type":"get_btw_history"})),
        ];
        for (cmd, expected) in cases {
            assert_eq!(serde_json::to_value(cmd).unwrap(), *expected);
        }
        let queue: Event = serde_json::from_value(json!({"type": "queue_update", "steering": ["a"], "followUp": ["b", "c"]})).unwrap();
        assert_eq!(queue, Event::QueueUpdate { steering: vec!["a".into()], follow_up: vec!["b".into(), "c".into()] });
        let state: Event = serde_json::from_value(json!({"type": "dictation_state", "captureId": "cap-1", "state": "recording"})).unwrap();
        assert_eq!(state, Event::DictationState { capture_id: "cap-1".into(), state: "recording".into() });
        let transcript: Event = serde_json::from_value(json!({"type": "dictation_transcript", "captureId": "cap-1", "text": "hello there"})).unwrap();
        assert_eq!(transcript, Event::DictationTranscript { capture_id: "cap-1".into(), text: "hello there".into() });
        let end: Event = serde_json::from_value(json!({"type": "dictation_end", "captureId": "cap-1", "text": "hello there"})).unwrap();
        assert_eq!(end, Event::DictationEnd { capture_id: "cap-1".into(), text: "hello there".into(), error: None });
        let failed: Event = serde_json::from_value(json!({"type": "dictation_end", "captureId": "cap-1", "text": "", "error": "stt.enabled is false"})).unwrap();
        assert_eq!(failed, Event::DictationEnd { capture_id: "cap-1".into(), text: String::new(), error: Some("stt.enabled is false".into()) });
        let btw: Event = serde_json::from_value(json!({"type": "btw_record", "record": {"id": "r1", "question": "why", "answer": "", "status": "running", "leafId": null}})).unwrap();
        assert_eq!(btw, Event::BtwRecord { record: BtwRecord { id: "r1".into(), question: "why".into(), answer: String::new(), status: "running".into(), ..BtwRecord::default() } });
        let delta: Event = serde_json::from_value(json!({"type": "btw_delta", "recordId": "r1", "delta": "Two "})).unwrap();
        assert_eq!(delta, Event::BtwDelta { record_id: "r1".into(), delta: "Two ".into() });
        let bash: BashResult = serde_json::from_value(json!({"output": "ok\n", "exitCode": 0, "cancelled": false})).unwrap();
        assert_eq!((bash.output.as_str(), bash.exit_code, bash.cancelled), ("ok\n", Some(0), false));
        let restored: RestoredQueue = serde_json::from_value(json!({"steering": [{"text": "a", "images": []}], "followUp": [{"text": "b"}]})).unwrap();
        assert_eq!((restored.steering[0].text.as_str(), restored.follow_up[0].text.as_str()), ("a", "b"));
    }

    #[test]
    fn option_commands_serialize() {
        let options = [
            SessionOption::Fast(true), SessionOption::Fast(false),
            SessionOption::Slow(true), SessionOption::Slow(false),
            SessionOption::AutoCompaction(true), SessionOption::AutoCompaction(false),
            SessionOption::AutoRetry(true), SessionOption::AutoRetry(false),
            SessionOption::CacheWarming(CacheWarming::Off), SessionOption::CacheWarming(CacheWarming::Streaming), SessionOption::CacheWarming(CacheWarming::Idle),
            SessionOption::Steering(QueueMode::All), SessionOption::Steering(QueueMode::OneAtATime),
            SessionOption::FollowUp(QueueMode::All), SessionOption::FollowUp(QueueMode::OneAtATime),
            SessionOption::Interrupt(InterruptMode::Immediate), SessionOption::Interrupt(InterruptMode::Wait),
        ];
        for opt in options {
            assert!(serde_json::to_value(option_command(opt)).unwrap()["type"].is_string());
        }
    }
}
