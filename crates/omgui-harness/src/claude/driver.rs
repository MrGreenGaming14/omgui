use crate::claude::mapper::{Mapper, OpeningEvidence, Output, StartupRetry, RESUME_AT_ATTR, UUID_ATTR, confirmed_message, control_response, cursor_order};
use crate::claude::mapper::tasks::fork_todos;
use crate::claude::{HARNESS, activity::{Activity, Deadline}, apps, attachments, native::ClaudeNative, resume, target, task_output, workflow};
use crate::kit::rpc::{STARTUP_TIMEOUT, Writer};
use crate::kit::{Framing, Inbound, Incoming, NativeCodec, RpcError, StdioRpc};
use async_trait::async_trait;
use omgui_contracts_harness::{Adapter, Answer, Availability, Capabilities, ContextDelivery, DeliveryError, Feature, HarnessModel, HarnessSession, McpApp, McpAppPermission, McpAuthChallenge, McpAuthStatus, ModelSelection, ModelSwitch, PreparedRewindFork, Prompt, RecoveredInput, RewindBinding, RewindOutcome, RewindReceipt, RewindRecorder, SessionConfig, SessionEvent, SessionOption, SessionState, SubagentTranscript, VerifiedRewindCheckpoint, refuse_sandbox_launch};
use omgui_contracts_account::McpTransport;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_base::tools::{self, CallCtx, ToolSpec};
use omgui_core::{DecisionKind, Dom, DomWriter, Draft, ElementKind, JobStatus, MemorySink, MessageStatus, NodeId, PatchSink, SCHEMA_VERSION, SessionMode, Value as V, attr};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{Owner, track_tokio};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;
use uuid::Uuid;

const INTERRUPT_GRACE: Duration = Duration::from_secs(5);
const EXIT_GRACE: Duration = Duration::from_secs(10);
pub const HOST_SERVER: &str = "omgui-host";
const MCP_VERSION: &str = "2025-06-18";
pub(super) const PRIVATE_REQUEST: &str = "omgui_mcp_";
const MCP_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);
use omgui_core::schema::native_attr::CLAUDE_RESET as REWIND_RESET_ATTR;
use omgui_core::schema::native_attr::CLAUDE_FORK as RECOVERY_FORK_ATTR;

use super::FORK_OWNER_ATTR;
const ORDINARY_FORK_ATTR: &str = "x-omgui-host-claude-fork-source";

struct RecoveryFork {
    source: Uuid,
    checkpoint: Uuid,
    destination: Uuid,
}

impl RecoveryFork {
    fn read(dom: &Dom) -> Result<Option<Self>> {
        let Some(value) = dom.root().and_then(|root| root.attr(RECOVERY_FORK_ATTR)) else { return Ok(None) };
        let parse = |value: &V| value.as_str().and_then(|id| Uuid::parse_str(id).ok());
        if let Some([source, checkpoint, destination]) = value.as_list()
            && let (Some(source), Some(checkpoint), Some(destination)) = (parse(source), parse(checkpoint), parse(destination))
            && source != destination
        {
            return Ok(Some(Self { source, checkpoint, destination }));
        }
        fail(Errc::Parse, "The Claude recovery fork has an invalid native checkpoint")
    }

    fn record(&self, root: NodeId) -> Draft {
        let ids = [self.source, self.checkpoint, self.destination].map(|id| V::from(id.to_string()));
        Draft::set(root, RECOVERY_FORK_ATTR, V::List(ids.into()))
    }

    fn launch_args(&self) -> Vec<String> {
        vec![format!("--resume={}", self.source), "--fork-session".to_owned(),
            format!("--resume-session-at={}", self.checkpoint), format!("--session-id={}", self.destination)]
    }

    fn confirmed(&self, dom: &Dom) -> Result<bool> {
        let Some(root) = dom.root() else { return fail(Errc::Parse, "The Claude recovery fork has no session root") };
        let Some(id) = root.str_attr(attr::NATIVE_ID) else { return Ok(false) };
        let reset = root.str_attr(REWIND_RESET_ATTR) == Some("true");
        if Uuid::parse_str(id).is_ok_and(|id| id == self.destination || (reset && id != self.source)) {
            return Ok(true);
        }
        fail(Errc::Parse, "The Claude recovery fork has an invalid destination session")
    }
}

const MCP_BOOT_LIMIT: Duration = Duration::from_secs(90);
#[derive(Clone, Debug)]
pub struct ClaudeAdapter {
    executable: PathBuf,
    boot_limit: Duration,
    mcp_limit: Duration,
    target: crate::target::Probe,
}

enum LaunchRecovery {
    AllowFreshSession,
    PreserveLineage,
}

impl StartupRetry {
    fn prepare(self, mapper: &Mapper) -> (Self, Mapper) {
        (self, mapper.for_retry(self))
    }
}

impl ClaudeAdapter {
    pub fn with_executable(executable: impl Into<PathBuf>) -> Self {
        Self { executable: executable.into(), boot_limit: STARTUP_TIMEOUT, mcp_limit: MCP_BOOT_LIMIT, target: Default::default() }
    }

    async fn launch(&self, config: SessionConfig, mapper: Mapper, resume: &[String]) -> Result<Box<dyn HarnessSession>> {
        self.launch_with_retry(config, mapper, resume, LaunchRecovery::AllowFreshSession).await
    }

    async fn launch_with_retry(&self, mut config: SessionConfig, mapper: Mapper, resume: &[String], recovery: LaunchRecovery) -> Result<Box<dyn HarnessSession>> {
        // Claude Code has no verified launch that runs a sandbox worker without host tools,
        // extensions or project settings, so it must not start one with the caller's policy.
        refuse_sandbox_launch(HARNESS, &config)?;
        crate::target::prepare(&mut config, &self.executable, HARNESS, target::LEVELS).await?;
        if let Some(grant) = config.delegated_access { target::prepare(&mut config, grant)?; }
        mapper.restore_effort(&mut config);
        let retry_config = (config.delegated_access.is_none() && !config.mcp_servers.is_empty()).then(|| config.clone());
        let (error, retry) = match self.launch_once(config, mapper, resume, false).await {
            Ok(session) => return Ok(session),
            Err(error) => error,
        };
        let Some(config) = retry_config else { return Err(error) };
        let (mapper, resume, legacy) = match retry {
            Some((StartupRetry::FreshSession, mapper)) if matches!(recovery, LaunchRecovery::AllowFreshSession) => (mapper, &[][..], false),
            Some((StartupRetry::FreshSession, _)) => return Err(error),
            Some((StartupRetry::LegacyMcp, mapper)) => (mapper, resume, true),
            None => return Err(error),
        };
        let confirmed_fork = resume.iter().any(|arg| arg == "--fork-session")
            .then(|| mapper.native_id().map(|id| [format!("--resume={id}")])).flatten();
        let resume = confirmed_fork.as_ref().map_or(resume, |args| args.as_slice());
        self.launch_once(config, mapper, resume, legacy).await.map_err(|(error, _)| error)
    }

    async fn launch_once(&self, config: SessionConfig, mapper: Mapper, resume: &[String], legacy: bool)
        -> std::result::Result<Box<dyn HarnessSession>, (Error, Option<(StartupRetry, Mapper)>)>
    {
        let servers = mcp_servers(&config);
        let mut launch_servers = if legacy { servers.clone() } else { Map::new() };
        if !config.host_tools.is_empty() {
            launch_servers.insert(HOST_SERVER.to_owned(), json!({"type": "sdk", "name": HOST_SERVER}));
        }
        let grant = config.delegated_access;
        let requested = mapper.requested_permission(&config).map(str::to_owned);
        let mut command = crate::kit::proc::session_command(&config, &self.executable);
        crate::target::isolate(&mut command, &config);
        if grant.is_some() {
            command.env("DISABLE_AUTOUPDATER", "1").env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
        }
        command.args(command_args(&config, resume, &launch_servers, requested.as_deref()));
        command.env_remove("CLAUDECODE");
        if !resume.is_empty() {
            command.env("CLAUDE_CODE_RESUME_REASON", "user_resume");
            // A resumed process must wait for the app to send a new prompt.
            command.env_remove("CLAUDE_CODE_RESUME_INTERRUPTED_TURN");
        }
        let mut mapper = if let Some(grant) = grant { mapper.lock_delegated_mode(target::mode(grant)) } else { mapper.with_endpoint(&config).await };
        mapper.caller.launch(&config, requested.as_deref());
        mapper.configure_context(&config);
        track_tokio(&mut command, Owner::Session(config.session_id.clone()))
            .map_err(|error| (startup_error(RpcError::Io(error), !resume.is_empty(), None), None))?;
        let shared = Shared::new(config, mapper);
        let rpc = Arc::new(StdioRpc::spawn(command, ClaudeControl::default(), shared.clone())
            .map_err(|error| (startup_error(error, !resume.is_empty(), None), None))?);
        let _ = shared.writer.set(rpc.writer());
        let _ = shared.rpc.set(Arc::downgrade(&rpc));
        let mut session = ClaudeSession::new(shared, rpc);
        let (init, revision) = match tokio::time::timeout(self.boot_limit, session.request_permission("initialize", json!({"hooks": null}))).await {
            Ok((Ok(init), revision)) => (init, revision),
            Ok((Err(error), _)) => {
                let error = session.startup_error(error, !resume.is_empty());
                session.abort_startup().await;
                return Err((error, None));
            }
            Err(_) => {
                session.abort_startup().await;
                let error = Error::new(Errc::Timeout, "Claude did not start within five minutes. Check the executable and run claude doctor.");
                return Err((error, None));
            }
        };
        let delegated_settings = if let Some(grant) = grant {
            let settings = session.settings().await;
            if init["current_permission_mode"] != target::mode(grant)
                || settings["effective"] != target::settings(grant)
                || session.state() == SessionState::Closed
            {
                session.abort_startup().await;
                return Err((Error::new(Errc::Unsupported, "Claude did not confirm the delegated permission policy"), None));
            }
            Some(settings)
        } else { None };
        if !legacy && !servers.is_empty() {
            match tokio::time::timeout(self.mcp_limit, session.request_control("mcp_set_servers", json!({"servers": servers}))).await {
                Ok(Ok(reply)) => {
                    if let Some(errors) = reply["errors"].as_object().filter(|errors| !errors.is_empty()) {
                        tracing::warn!(failed = errors.len(), "Claude could not start some configured MCP servers");
                    }
                }
                Ok(Err(RpcError::Command { message, .. })) if message.trim().eq_ignore_ascii_case("unsupported control request subtype: mcp_set_servers") => {
                    let retry = StartupRetry::LegacyMcp.prepare(&session.shared.mapper.locked());
                    session.abort_startup().await;
                    let error = Error::new(Errc::Unsupported, "Claude Code requires MCP configuration at launch.");
                    return Err((error, Some(retry)));
                }
                Ok(Err(error)) => {
                    let error = session.startup_error(error, !resume.is_empty());
                    session.abort_startup().await;
                    return Err((Error::new(error.code, format!("Could not register Claude MCP servers. {error}")), None));
                }
                Err(_) => {
                    let retry = StartupRetry::FreshSession.prepare(&session.shared.mapper.locked());
                    session.abort_startup().await;
                    let error = Error::new(Errc::Timeout, "Claude did not finish MCP registration within 90 seconds. Check the configured MCP server commands and endpoints.");
                    return Err((error, Some(retry)));
                }
            }
        }
        if session.state() == SessionState::Closed && resume.iter().any(|arg| arg.starts_with("--session-id=")) {
            session.abort_startup().await;
            return Err((Error::new(Errc::Protocol, "Claude did not confirm the recovery fork's destination session"), None));
        }
        session.shared.mapper.locked().caller.observe(init["current_permission_mode"].as_str());
        let settings = match delegated_settings {
            Some(settings) => settings,
            None => session.settings().await,
        };
        let finished = (|| {
            if let Some(effective) = native_mode(&init["current_permission_mode"])
                && session.shared.mapped(|mapper| mapper.acknowledge_permission(revision.at_reply(), effective))?
                && let Some(requested) = requested.as_deref().filter(|requested| *requested != effective)
            {
                session.notify_permission_fallback(requested, effective, None, &settings)?;
            }
            session.shared.mapped(|mapper| {
                mapper.finish_permission_startup(&session.shared.config, requested.as_deref())?;
                mapper.record_launch_model(settings["applied"]["model"].as_str(), session.shared.config.model.as_deref())
            })?;
            session.record_effort(session.shared.config.effort.as_deref(), &settings)
        })();
        if let Err(error) = finished {
            session.abort_startup().await;
            return Err((error, None));
        }
        session.shared.mapped(|m| m.seed_app_capabilities(&init["capabilities"]));
        session.models = init["models"].as_array().map(|models| models.iter().filter_map(model).collect());
        tokio::spawn(watch_activity(session.shared.deadline.subscribe(), Arc::downgrade(&session.shared), Arc::downgrade(&session.rpc)));
        tokio::spawn(tail_shell_tasks(Arc::downgrade(&session.shared)));
        Ok(Box::new(session))
    }
}

fn startup_error(error: RpcError, resumed: bool, endpoint: Option<&str>) -> Error {
    let diagnostic = match &error {
        RpcError::Exited { stderr, .. } => stderr.as_str(),
        RpcError::Command { message, .. } | RpcError::Protocol(message) => message.as_str(),
        _ => "",
    };
    if let Some(guidance) = super::version::guidance(endpoint, diagnostic) {
        return Error::new(Errc::Protocol, guidance);
    }
    let diagnostic = diagnostic.to_ascii_lowercase();
    if diagnostic.contains("root") && (diagnostic.contains("bypass") || diagnostic.contains("dangerously-skip-permissions")) {
        return Error::new(Errc::PermissionDenied, "Claude Code refuses bypass permissions as root. Run the app as a regular user or select default Claude permissions.");
    }
    if resumed && (diagnostic.contains("no conversation found") || diagnostic.contains("session not found")) {
        return Error::new(Errc::NotFound, "The Claude conversation was not found. Check the project and Claude configuration directories, or start a new session.");
    }
    if resumed && diagnostic.contains("session id") && diagnostic.contains("already in use") {
        return Error::new(Errc::AlreadyExists, "Claude already has a transcript for this fork's destination session.");
    }
    if diagnostic.contains("not logged in") || diagnostic.contains("run /login") {
        return Error::new(Errc::Auth, "Claude Code requires sign-in. Sign in under Settings → Harnesses or run claude auth login.");
    }
    let hint = "Run claude doctor in the project directory and verify the account and executable settings.";
    match error {
        RpcError::NotFound(_) => Error::new(Errc::NotFound, "Claude Code's executable was not found. Install Claude Code or check its executable override in config.toml."),
        RpcError::Exited { status, .. } => {
            let exit = status.map_or_else(|| "unknown exit status".to_owned(), |status| status.to_string());
            Error::new(Errc::Closed, format!("Claude Code exited during startup ({exit}). {hint}"))
        }
        RpcError::Io(error) if error.kind() == std::io::ErrorKind::PermissionDenied =>
            Error::new(Errc::PermissionDenied, "Claude Code could not start because access was denied. Verify the executable and project directory permissions."),
        other => Error::new(Error::from(other).code, format!("Claude Code did not complete startup. {hint}")),
    }
}

fn native_mode(value: &Value) -> Option<&str> {
    value.as_str().filter(|mode| super::PERMISSION_MODES.contains(mode))
}

fn mode_name(mode: &str) -> &str {
    match mode {
        "default" => "Default",
        "plan" => "Plan",
        "dontAsk" => "Approved tools only",
        "acceptEdits" => "Accept edits",
        "bypassPermissions" => "Bypass permissions",
        "auto" => "Automatic",
        _ => mode,
    }
}

fn disables(settings: &Value, mode: &str) -> bool {
    match mode {
        "bypassPermissions" => settings["permissions"]["disableBypassPermissionsMode"] == "disable",
        "auto" => settings["disableAutoMode"] == "disable" || settings["permissions"]["disableAutoMode"] == "disable",
        _ => false,
    }
}

fn policy_source(reply: &Value, mode: &str) -> Option<&'static str> {
    if !disables(&reply["effective"], mode) {
        return None;
    }
    let sources = reply["sources"].as_array()?;
    [
        ("policySettings", "Managed Claude settings"),
        ("userSettings", "Your Claude settings"),
        ("localSettings", "Your local project settings"),
        ("projectSettings", "This project's Claude settings"),
    ].into_iter().find_map(|(key, label)| {
        sources.iter().any(|source| source["source"] == key && disables(&source["settings"], mode)).then_some(label)
    })
}

fn permission_unavailable(code: Option<&str>) -> Option<&'static str> {
    match code? {
        "auto_mode_settings" | "bypass_disabled" => Some("Claude settings disable this mode."),
        "bypass_restricted" => Some("This Claude session restricts permission bypass."),
        "bypass_not_launched" => Some("This Claude session did not start with permission bypass available."),
        "auto_mode_fast_mode" => Some("Automatic mode is unavailable in Fast mode."),
        "auto_mode_model" => Some("The current model does not support Automatic mode."),
        "auto_mode_circuit_breaker" | "auto_mode_unavailable" => Some("Claude reports that Automatic mode is unavailable."),
        _ => None,
    }
}

fn command_args(config: &SessionConfig, resume: &[String], launch_servers: &Map<String, Value>, permission: Option<&str>) -> Vec<String> {
    let fixed = ["--print", "--output-format", "stream-json", "--verbose", "--input-format", "stream-json", "--forward-subagent-text"];
    let mut args: Vec<String> = fixed.into_iter().chain(["--include-partial-messages", "--replay-user-messages", "--permission-prompt-tool", "stdio"]).map(str::to_owned).collect();
    let mut flag = |name: &str, value: &str| args.extend([name.to_owned(), value.to_owned()]);

    let context = config.context.as_deref().filter(|c| !c.is_empty());
    let disabled = (config.delegated_access.is_none() && !config.disabled_tools.is_empty()).then(|| config.disabled_tools.join(","));
    let allowed = (config.delegated_access.is_none() && !config.allowed_tools.is_empty()).then(|| config.allowed_tools.join(","));
    // The CLI takes `manual` for default permissions but reports `default` over stdio.
    let permission = if config.delegated_access == Some(AccessLevel::Ask) { Some("manual") } else { permission };
    let optional = [("--model", config.model.as_deref()), ("--effort", config.effort.as_deref()), ("--permission-mode", permission), ("--append-system-prompt", context)];
    for (name, value) in optional.into_iter().chain([("--disallowedTools", disabled.as_deref()), ("--allowedTools", allowed.as_deref())]) {
        if let Some(value) = value {
            flag(name, value);
        }
    }
    if !launch_servers.is_empty() {
        flag("--mcp-config", &json!({ "mcpServers": launch_servers }).to_string());
    }
    if let Some(grant) = config.delegated_access {
        target::add_args(&mut args, grant, &config.disabled_tools);
    } else if permission == Some("plan") && config.approval_mode.as_deref() == Some("bypassPermissions") {
        args.push("--allow-dangerously-skip-permissions".to_owned());
    }
    args.extend(resume.iter().cloned());
    args
}

fn mcp_servers(config: &SessionConfig) -> Map<String, Value> {
    config.mcp_servers.iter().filter(|server| config.host_tools.is_empty() || server.name != HOST_SERVER).map(|server| {
        let entry = match &server.transport {
            McpTransport::Stdio { command, args, env } => json!({"type": "stdio", "command": command, "args": args, "env": env}),
            McpTransport::Http { url, headers } => json!({"type": "http", "url": url, "headers": headers}),
        };
        (server.name.clone(), entry)
    }).collect()
}

struct OrdinaryFork<'a> {
    source: &'a str,
    cursor: Option<&'a str>,
}

impl<'a> OrdinaryFork<'a> {
    fn read(dom: &'a Dom) -> Result<Option<Self>> {
        let Some(value) = dom.root().and_then(|root| root.attr(ORDINARY_FORK_ATTR)) else { return Ok(None) };
        if let Some([source, cursor]) = value.as_list()
            && let (Some(source), Some(cursor)) = (source.as_str(), cursor.as_str())
            && !source.is_empty()
        {
            return Ok(Some(Self { source, cursor: (!cursor.is_empty()).then_some(cursor) }));
        }
        fail(Errc::Parse, "Invalid Claude fork lineage")
    }

    fn pending(&self, dom: &Dom) -> Result<bool> {
        match dom.root().and_then(|root| root.str_attr(attr::NATIVE_ID)) {
            None => Ok(true),
            Some(id) if id != self.source => Ok(false),
            _ => fail(Errc::Parse, "The Claude fork destination aliases its source"),
        }
    }

    fn record(&self, root: NodeId) -> Draft {
        Draft::set(root, ORDINARY_FORK_ATTR, V::List(vec![V::from(self.source), V::from(self.cursor.unwrap_or_default())]))
    }

    fn launch_args(&self) -> Vec<String> {
        let mut args = vec![format!("--resume={}", self.source), "--fork-session".to_owned()];
        args.extend(self.cursor.map(|cursor| format!("--resume-session-at={cursor}")));
        args
    }

    fn from_prefix(dom: &'a Dom) -> Result<Self> {
        if let Some(fork) = Self::read(dom)? && fork.pending(dom)? { return Ok(fork) }
        let source = dom.root().and_then(|root| root.str_attr(attr::NATIVE_ID))
            .ok_or_else(|| Error::new(Errc::Parse, "the session has no Claude Code session id"))?;
        let cursor = dom.iter().filter(|node| confirmed_message(node)).filter_map(|node| {
            let id = match node.kind {
                ElementKind::Message => node.str_attr(attr::ID),
                ElementKind::Call | ElementKind::Result => node.str_attr(UUID_ATTR),
                _ => None,
            }?;
            Some((cursor_order(node), id))
        }).max_by_key(|(order, _)| *order).map(|(_, id)| id);
        Ok(Self { source, cursor })
    }
}

fn require_fork_owner(dom: &Dom) -> Result<()> {
    if let Some(root) = dom.root() && root.attr(attr::PARENT_SESSION).is_some()
        && !root.str_attr(attr::ID).is_some_and(|id| root.str_attr(FORK_OWNER_ATTR) == Some(id))
    {
        return fail(Errc::Conflict, "Open the local Claude journal to verify this fork's destination before resuming");
    }
    Ok(())
}

fn resume_args(dom: &Dom, fork: bool, trim: Option<&str>) -> Result<Vec<String>> {
    if fork { return Ok(OrdinaryFork::from_prefix(dom)?.launch_args()) }
    require_fork_owner(dom)?;
    let Some(id) = dom.root().and_then(|root| root.str_attr(attr::NATIVE_ID)) else {
        return fail(Errc::Parse, "the session has no Claude Code session id");
    };
    let mut args = vec![format!("--resume={id}")];
    args.extend(trim.or(resume_cursor(dom)).map(|cursor| format!("--resume-session-at={cursor}")));
    Ok(args)
}

fn resume_cursor(dom: &Dom) -> Option<&str> {
    dom.root()?.str_attr(RESUME_AT_ATTR).filter(|cursor| uuid::Uuid::parse_str(cursor).is_ok())
}

fn rewind_checkpoint(prefix: &Dom) -> Option<(Uuid, Uuid)> {
    let root = prefix.root()?;
    let source = Uuid::parse_str(root.str_attr(attr::NATIVE_ID)?).ok()?;
    let turn = prefix.children_of_kind(root.id, ElementKind::Turn).last()?;
    if turn.is_open_turn() || prefix.children_of_kind(root.id, ElementKind::Compaction).any(|node| node.id > turn.id) {
        return None;
    }
    let node = prefix.descendants(turn.id).filter(|node| confirmed_message(node)).filter(|node| match node.kind {
        ElementKind::Message => matches!(node.str_attr(attr::ROLE), Some("user" | "assistant")),
        ElementKind::Call | ElementKind::Result => true,
        _ => false,
    }).max_by_key(|node| cursor_order(node))?;
    let cursor = match node.kind {
        ElementKind::Message => node.str_attr(attr::ID)?,
        _ => node.str_attr(UUID_ATTR)?,
    };
    Some((source, Uuid::parse_str(cursor).ok()?))
}

#[async_trait]
impl Adapter for ClaudeAdapter {
    fn harness(&self) -> &'static str {
        HARNESS
    }

    fn launch_review(&self, cwd: &Path) -> Result<Vec<omgui_contracts_harness::LaunchReviewFile>> {
        target::review(cwd)
    }

    fn can_be_delegation_target(&self) -> bool { !target::LEVELS.is_empty() }

    fn delegation_access(&self) -> &'static [AccessLevel] { self.target.levels(target::LEVELS) }

    fn launch_session_mode(&self, _projected: Option<SessionMode>) -> Option<SessionMode> { None }

    fn saved_approval_mode<'a>(&self, journal: &'a Dom, configured: Option<&str>, selection: Option<&str>) -> Option<&'a str> {
        super::permission::saved_approval_mode(journal, configured, selection)
    }

    async fn availability(&self) -> Availability {
        self.target.availability(&self.executable, HARNESS).await
    }

    fn capabilities(&self) -> Capabilities {
        let caps = Capabilities::builder().schema(SCHEMA_VERSION).model_switch(ModelSwitch::PerTurn);
        let caps = caps.features(&[Feature::Fork, Feature::RewindInPlace, Feature::Compaction, Feature::Subagents, Feature::SubagentTranscripts, Feature::CancelSubagent, Feature::PlanMode, Feature::McpAuth, Feature::FastMode, Feature::NativeTitles]);
        let caps = caps.decisions(&[DecisionKind::Approval, DecisionKind::Question, DecisionKind::Plan]).context(&[ContextDelivery::SystemPrompt]);
        caps.host_tools().mcp_servers().queue_mid_turn().effort().import().export().build()
    }

    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        let mapper = Mapper::create(sink, &config)?;
        self.launch(config, mapper, &[]).await
    }

    async fn resume(&self, mut config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        target::inherit(&mut config, dom)?;
        require_fork_owner(dom)?;
        if let Some(fork) = OrdinaryFork::read(dom)? && fork.pending(dom)? {
            let mapper = Mapper::attach(sink, dom)?.expect_fork_init(fork.source);
            return self.launch_with_retry(config, mapper, &fork.launch_args(), LaunchRecovery::PreserveLineage).await;
        }
        let fork = RecoveryFork::read(dom)?;
        if let Some(fork) = &fork && !fork.confirmed(dom)? {
            let mapper = Mapper::attach(sink, dom)?.expect_fork(fork.destination);
            return self.launch_with_retry(config, mapper, &fork.launch_args(), LaunchRecovery::PreserveLineage).await;
        }
        // A fresh recovery destination can close before its first prompt assigns a native ID.
        let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "the session DOM has no root"))?;
        if fork.is_none() && root.str_attr(attr::NATIVE_ID).is_none()
            && root.attr(RESUME_AT_ATTR).is_none() && root.attr(REWIND_RESET_ATTR).is_none()
            && dom.children_of_kind(root.id, ElementKind::Turn).next().is_none()
        {
            return self.launch(config, Mapper::attach(sink, dom)?, &[]).await;
        }
        let cursor = resume_cursor(dom);
        let reset = dom.root().and_then(|root| root.str_attr(REWIND_RESET_ATTR)) == Some("true");
        let recovery = if root.attr(ORDINARY_FORK_ATTR).is_some() || fork.is_some() || cursor.is_some() || reset { LaunchRecovery::PreserveLineage } else { LaunchRecovery::AllowFreshSession };
        let audit = resume::audit(&config, dom, cursor).await;
        let resume = resume_args(dom, false, audit.trim.as_deref())?;
        let mapper = Mapper::attach(sink, dom)?;
        let mapper = if matches!(recovery, LaunchRecovery::PreserveLineage) { mapper.preserve_native_id() } else { mapper };
        if audit.unseen {
            mapper.resume_notice("Claude’s transcript contains messages this app did not receive before reconnecting.")?;
        }
        if audit.failed_reply {
            mapper.resume_notice("Claude recorded a failed reply in the previous request.")?;
        } else if audit.interrupted {
            mapper.resume_notice("Claude resumed from a recorded interruption.")?;
        }
        self.launch_with_retry(config, mapper, &resume, recovery).await
    }

    async fn resume_for_rewind(&self, mut config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        target::inherit(&mut config, dom)?;
        if let Some(fork) = OrdinaryFork::read(dom)? && fork.pending(dom)? {
            return fail(Errc::Busy, "The Claude fork has no destination session yet");
        }
        if let Some(fork) = RecoveryFork::read(dom)? && !fork.confirmed(dom)? {
            return fail(Errc::Busy, "The Claude recovery fork has no distinct destination session yet");
        }
        let arguments = resume_args(dom, false, None)?;
        let mapper = Mapper::attach(sink, dom)?.preserve_native_id();
        self.launch_with_retry(config, mapper, &arguments, LaunchRecovery::PreserveLineage).await
    }

    fn restore_fork_lineage(&self, dom: &Dom, prefix: &dyn Fn() -> Result<Option<Dom>>) -> Result<Vec<Draft>> {
        let Some(root) = dom.root().filter(|root| root.attr(attr::PARENT_SESSION).is_some()) else { return Ok(Vec::new()) };
        let owner = root.str_attr(attr::ID).ok_or_else(|| Error::new(Errc::Parse, "Missing Claude journal identity"))?;
        if root.str_attr(FORK_OWNER_ATTR) == Some(owner) { return Ok(Vec::new()) }
        let mut drafts = vec![Draft::set(root.id, FORK_OWNER_ATTR, owner)];
        // Linked sessions created by compaction start in their own journal without a copied prefix.
        let Some(prefix) = prefix()? else {
            if [FORK_OWNER_ATTR, RECOVERY_FORK_ATTR, ORDINARY_FORK_ATTR].iter().any(|key| root.attr(key).is_some()) {
                return fail(Errc::Conflict, "The local Claude fork prefix is unavailable");
            }
            return Ok(drafts);
        };
        let parent = prefix.root().ok_or_else(|| Error::new(Errc::Parse, "Missing Claude fork prefix"))?;
        let recovery = root.attr(RECOVERY_FORK_ATTR);
        if recovery.is_some() && recovery != parent.attr(RECOVERY_FORK_ATTR) {
            if let Some(fork) = RecoveryFork::read(dom)? { fork.confirmed(dom)?; }
            return Ok(drafts);
        }
        let ordinary = root.attr(ORDINARY_FORK_ATTR);
        if ordinary.is_some() && (ordinary != parent.attr(ORDINARY_FORK_ATTR) || root.str_attr(attr::NATIVE_ID).is_none()) {
            OrdinaryFork::read(dom)?;
            return Ok(drafts);
        }
        // An old ordinary fork could crash just after journal publication, before its
        // adapter cleared the copied recovery marker or received a distinct native init.
        let fork = OrdinaryFork::from_prefix(&prefix)?;
        drafts.push(fork.record(root.id));
        if recovery.is_some() { drafts.push(Draft::clear(root.id, RECOVERY_FORK_ATTR)); }
        if root.str_attr(attr::NATIVE_ID) == Some(fork.source) {
            drafts.extend([attr::NATIVE_ID, REWIND_RESET_ATTR, RESUME_AT_ATTR].into_iter()
                .filter(|key| root.attr(key).is_some()).map(|key| Draft::clear(root.id, key)));
        }
        Ok(drafts)
    }

    fn prepare_fork(&self, dom: &Dom) -> Result<Vec<Draft>> {
        let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "Missing Claude fork root"))?;
        let fork = OrdinaryFork::from_prefix(dom)?;
        let owner = root.str_attr(attr::ID).ok_or_else(|| Error::new(Errc::Parse, "Missing Claude fork identity"))?;
        let mut drafts = vec![fork.record(root.id), Draft::set(root.id, FORK_OWNER_ATTR, owner)];
        drafts.extend([attr::NATIVE_ID, RECOVERY_FORK_ATTR, REWIND_RESET_ATTR, RESUME_AT_ATTR].into_iter()
            .filter(|key| root.attr(key).is_some()).map(|key| Draft::clear(root.id, key)));
        drafts.extend(fork_todos(dom, root.id));
        Ok(drafts)
    }

    async fn fork(&self, mut config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        target::inherit(&mut config, dom)?;
        // Session journals stage these drafts atomically. Direct adapter callers supply an unprepared copy.
        let fork = OrdinaryFork::from_prefix(dom)?;
        let mut staged_todos = None;
        if dom.root().is_some_and(|root| root.attr(attr::NATIVE_ID).is_some()) {
            let writer = DomWriter::new(&*sink);
            let mut todos = Vec::new();
            for draft in self.prepare_fork(dom)? {
                let inserts_todo = matches!(&draft, Draft::Insert { kind: ElementKind::Todo, .. });
                let node = writer.commit(draft)?;
                if inserts_todo { todos.push(node); }
            }
            staged_todos = Some(todos);
        }
        let mut mapper = Mapper::attach(sink, dom)?.expect_fork_init(fork.source);
        if let Some(todos) = staged_todos { mapper.use_fork_todos(todos); }
        self.launch_with_retry(config, mapper, &fork.launch_args(), LaunchRecovery::PreserveLineage).await
    }

    fn can_rewind_message(&self, dom: &Dom, target: NodeId) -> bool {
        let Some(user) = dom.get(target).filter(|node| node.is_user_message() && confirmed_message(node)) else { return false };
        if !user.str_attr(attr::ID).is_some_and(|id| Uuid::parse_str(id).is_ok())
            || dom.children(user.parent).find(|node| node.is_user_message()).is_none_or(|first| first.id != target)
        { return false }
        // Resetting the native conversation is valid only for the first desktop prompt.
        // A later target needs a confirmed user cursor in the retained prefix.
        let Some(root) = dom.root() else { return false };
        let mut earlier = dom.descendants(root.id).take_while(|node| node.id != target).filter(|node| node.is_user_message()).peekable();
        earlier.peek().is_none() || earlier.any(|node| confirmed_message(node)
            && node.str_attr(attr::ID).is_some_and(|id| Uuid::parse_str(id).is_ok()))
    }

    fn verify_rewind_checkpoint(&self, prefix: &Dom) -> Option<VerifiedRewindCheckpoint> {
        let (source, checkpoint) = rewind_checkpoint(prefix)?;
        let adapter = self.clone();
        Some(VerifiedRewindCheckpoint::new(move |_config, dom| {
            let root = dom.root().ok_or_else(|| Error::new(Errc::Parse, "The Claude recovery fork has no session root"))?;
            if rewind_checkpoint(dom) != Some((source, checkpoint)) {
                return fail(Errc::Parse, "The Claude recovery checkpoint does not match the retained session history");
            }
            let fork = RecoveryFork { source, checkpoint, destination: Uuid::new_v4() };
            let owner = root.str_attr(attr::ID).ok_or_else(|| Error::new(Errc::Parse, "Missing Claude fork identity"))?;
            let mut initial = vec![fork.record(root.id), Draft::set(root.id, FORK_OWNER_ATTR, owner), Draft::clear(root.id, attr::NATIVE_ID),
                Draft::clear(root.id, RESUME_AT_ATTR), Draft::clear(root.id, REWIND_RESET_ATTR)];
            if root.attr(ORDINARY_FORK_ATTR).is_some() { initial.push(Draft::clear(root.id, ORDINARY_FORK_ATTR)); }
            initial.extend(fork_todos(dom, root.id));
            let adapter = adapter.clone();
            Ok(PreparedRewindFork::new(initial, move |mut config, dom, sink| Box::pin(async move {
                target::inherit(&mut config, &dom)?;
                let mapper = Mapper::attach(sink, &dom)?.expect_fork(fork.destination);
                adapter.launch_with_retry(config, mapper, &fork.launch_args(), LaunchRecovery::PreserveLineage).await
            })))
        }))
    }

    fn import(&self, path: &Path, sink: &dyn PatchSink) -> Result<()> {
        ClaudeNative::import(path, sink)
    }

    fn export(&self, dom: &Dom, out: &Path) -> Result<()> {
        ClaudeNative::export(dom, out)
    }
}

#[derive(Default)]
pub(super) struct ClaudeControl {
    auth_started: AtomicBool,
}

impl Framing for ClaudeControl {
    fn request(&self, id: &Value, method: &str, mut params: Value) -> Value {
        if matches!(method, "mcp_authenticate" | "mcp_oauth_callback_url" | "mcp_read_resource" | "mcp_call") {
            self.auth_started.store(true, Ordering::Relaxed);
        }
        params["subtype"] = method.into();
        json!({"type": "control_request", "request_id": id, "request": params})
    }

    fn notification(&self, method: &str, mut params: Value) -> Value {
        params["type"] = method.into();
        params
    }

    fn response(&self, id: Value, _method: &str, result: std::result::Result<Value, RpcError>) -> Value {
        let result = result.map_err(|err| match err {
            RpcError::Command { message, .. } => message,
            err => err.to_string(),
        });
        control_response(id.as_str().unwrap_or_default(), result)
    }

    fn classify(&self, mut msg: Value) -> Option<Incoming> {
        if msg["type"] != "control_response" {
            let method = msg["type"].as_str().unwrap_or_default().to_owned();
            return Some(Incoming::Notification { method, params: msg });
        }
        let mut response = msg["response"].take();
        let id = response["request_id"].as_str().unwrap_or_default().to_owned();
        let result = match response["subtype"].as_str() {
            Some("error") => {
                let message = response["error"].as_str().unwrap_or("control request failed").to_owned();
                let code = response["error_code"].as_str().map(str::to_owned);
                Err(RpcError::Command { command: "control".to_owned(), message, code, data: None })
            }
            Some("success") => Ok(response["response"].take()),
            _ if id.starts_with(apps::CALL_ID_PREFIX) => return None,
            _ => Ok(response["response"].take()),
        };
        Some(Incoming::Response { id, result })
    }

    fn trace_frame(&self, frame: &Value) -> bool {
        !apps::is_direct_tool_use(frame) && !apps::is_direct_tool_use(&frame["request"])
            && ![&frame["request_id"], &frame["response"]["request_id"]].into_iter()
                .any(|id| id.as_str().is_some_and(|id| id.starts_with(PRIVATE_REQUEST)))
    }

    fn exit_stderr(&self, stderr: String) -> String {
        if stderr.is_empty() || !self.auth_started.load(Ordering::Relaxed) {
            return stderr;
        }
        // Claude can write auth data asynchronously. Once auth starts, only emit
        // fixed diagnostic text selected from known error codes, never raw lines.
        stderr.lines().rev()
            .filter_map(|line| line.trim_start().strip_prefix("Error: ")?.split_once(':').map(|(code, _)| code))
            .find_map(|code| match code {
                "EACCES" | "EPERM" => Some("Claude encountered a filesystem permission error"),
                "ENOENT" => Some("Claude could not find a required path"),
                "ENOSPC" => Some("Claude ran out of filesystem space"),
                "EMFILE" => Some("Claude exhausted its open file limit"),
                _ => None,
            })
            .unwrap_or("Claude stderr was withheld because this process handled MCP authentication")
            .into()
    }
}

async fn serve_mcp(tools: &[ToolSpec], session_id: &str, message: &Value) -> Value {
    let method = message["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => {
            let version = message["params"]["protocolVersion"].as_str().unwrap_or(MCP_VERSION);
            let server = json!({"name": HOST_SERVER, "version": env!("CARGO_PKG_VERSION")});
            json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": false}}, "serverInfo": server})
        }
        "tools/list" => {
            let schema = |t: &ToolSpec| if t.input_schema.is_object() { t.input_schema.clone() } else { json!({"type": "object"}) };
            let list: Vec<Value> = tools.iter().map(|t| json!({"name": t.name, "description": t.description, "inputSchema": schema(t)})).collect();
            json!({ "tools": list })
        }
        "tools/call" => {
            let (name, ctx) = (message["params"]["name"].as_str().unwrap_or_default(), CallCtx { session_id: session_id.to_owned(), ..Default::default() });
            let args = message["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (text, is_error) = match tools::call(tools, ctx, name, args).await {
                Ok(out) => (out.joined_text(), out.is_error),
                Err(err) => (err.msg, true),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": is_error})
        }
        _ if method == "ping" || method.starts_with("notifications/") => json!({}),
        _ => return mcp_error(message, format!("method `{method}` not found")),
    };
    json!({"jsonrpc": "2.0", "id": message.get("id").unwrap_or(&Value::Null), "result": result})
}

fn mcp_error(message: &Value, text: String) -> Value {
    json!({"jsonrpc": "2.0", "id": message.get("id").unwrap_or(&Value::Null), "error": {"code": crate::kit::jsonrpc::METHOD_NOT_FOUND, "message": text}})
}

struct PermissionRequest {
    id: String,
    sent: u64,
    received: Option<u64>,
}

impl PermissionRequest {
    fn at_reply(&self) -> u64 { self.received.unwrap_or(self.sent) }
}

struct Shared {
    me: Weak<Shared>,
    mapper: Mutex<Mapper>,
    state: watch::Sender<SessionState>,
    apps: watch::Sender<Vec<Arc<McpApp>>>,
    app_gate: Arc<tokio::sync::Mutex<()>>,
    capture_epoch: Mutex<u64>,
    app_permissions: apps::Permissions,
    writer: OnceLock<Writer<ClaudeControl>>,
    rpc: OnceLock<Weak<StdioRpc<ClaudeControl>>>,
    reset: Mutex<Option<Reset>>,
    delivery: Mutex<Option<PromptReceipt>>,
    mode_switch: tokio::sync::Mutex<()>,
    permission_request: Mutex<Option<PermissionRequest>>,
    config: SessionConfig,
    pdf_bytes: Mutex<usize>,
    activity: Mutex<Activity>,
    deadline: watch::Sender<Option<Deadline>>,
}

struct PromptReceipt {
    uuid: String,
    destination: Option<String>,
    completion: oneshot::Sender<()>,
}

struct Reset {
    command: String,
    previous: String,
    completion: Option<oneshot::Sender<Result<String>>>,
}

impl Shared {
    fn new(config: SessionConfig, mapper: Mapper) -> Arc<Self> {
        let state = watch::Sender::new(mapper.state());
        Arc::new_cyclic(|me| Self {
            me: me.clone(), mapper: Mutex::new(mapper), state, apps: watch::Sender::new(Vec::new()), app_gate: Default::default(), capture_epoch: Default::default(), app_permissions: Default::default(), writer: OnceLock::new(), rpc: OnceLock::new(), config,
            reset: Mutex::default(), delivery: Mutex::default(), mode_switch: Default::default(), permission_request: Mutex::default(), pdf_bytes: Mutex::default(), activity: Mutex::default(), deadline: watch::Sender::new(None),
        })
    }

    fn publish_app(&self, epoch: u64, app: McpApp) {
        let current = self.capture_epoch.locked();
        if *current != epoch { return }
        self.apps.send_modify(|apps| {
            if apps.len() >= 12 { apps.remove(0); }
            apps.push(Arc::new(app));
        });
    }

    fn rewind_apps(&self, turn: Option<NodeId>) {
        let mut epoch = self.capture_epoch.locked();
        *epoch += 1;
        self.apps.send_modify(|apps| apps.retain(|app| turn.is_some_and(|turn| app.result < turn)));
    }

    fn mapped<T>(&self, f: impl FnOnce(&mut Mapper) -> T) -> T {
        self.map_progress(|mapper| (f(mapper), false))
    }

    fn map_progress<T>(&self, f: impl FnOnce(&mut Mapper) -> (T, bool)) -> T {
        let mut mapper = self.mapper.locked();
        let (out, progress) = f(&mut mapper);
        let state = mapper.state();
        let deadline = self.activity.locked().observe(mapper.activity_node(), mapper.retry(), state, mapper.stopping(), progress && mapper.turn_open());
        self.deadline.send_if_modified(|current| {
            if *current == deadline { return false }
            *current = deadline;
            true
        });
        self.state.send_replace(state);
        out
    }

    fn expire(&self, deadline: Deadline) -> bool {
        self.mapped(|mapper| {
            if mapper.activity_node() != Some(deadline.turn) || mapper.stopping() || mapper.state() != SessionState::Running
                || *self.deadline.borrow() != Some(deadline) || Instant::now() < deadline.at
            {
                return false;
            }
            if let Err(error) = mapper.timeout(deadline.failure.notice()) {
                tracing::warn!(%error, "recording the Claude timeout failed");
            }
            true
        })
    }

    async fn wait_for_stop(&self, turn: NodeId) {
        let mut changes = self.state.subscribe();
        while self.mapper.locked().stop_pending(turn) {
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    fn write(&self, line: &Value) -> Result<()> {
        Ok(self.writer.get().ok_or_else(|| Error::new(Errc::Closed, "the session is closed"))?.send(line)?)
    }
}

#[async_trait]
impl Inbound for Shared {
    async fn on_request(&self, method: &str, _params: Value) -> std::result::Result<Value, RpcError> {
        Err(RpcError::Protocol(format!("unsupported control request `{method}`")))
    }

    async fn on_notification(&self, kind: &str, msg: Value) {
        if matches!(kind, "control_request" | "control_cancel_request") && !self.mapper.locked().accepts_frame(kind, &msg) {
            return;
        }
        let request = &msg["request"];
        let id = msg["request_id"].as_str();
        if msg["type"] == "control_request" && request["subtype"] == "can_use_tool"
            && let Some(grant) = self.config.delegated_access
            && (!target::permits_request(grant, request["tool_name"].as_str().unwrap_or_default())
                || (grant != AccessLevel::Full && apps::is_direct_tool_use(request)))
        {
            if let Some(id) = id {
                let deny = json!({"behavior": "deny", "message": "This tool is not allowed by the delegated permission policy."});
                let _ = self.write(&control_response(id, Ok(deny)));
            }
            return;
        }
        if msg["type"] == "control_request" && request["subtype"] == "can_use_tool" && apps::is_direct_tool_use(request) {
            if let (Some(id), Some(writer)) = (id, self.writer.get())
                && let Err(error) = self.app_permissions.ask(writer, id, request)
            {
                tracing::debug!(code = ?error.code, "Claude MCP app permission request could not be answered");
            }
            return;
        }
        if msg["type"] == "system" && apps::is_direct_tool_use(&msg) { return }
        if msg["type"] == "control_cancel_request" && let Some(id) = id { self.app_permissions.cancel(id); }
        if msg["parent_tool_use_id"].is_null() && msg["type"] == "result"
            && let Some(reset) = self.reset.locked().as_mut().filter(|reset| msg["user_message_uuid"] == reset.command.as_str())
        {
            if let Some(completion) = reset.completion.take() {
                let result = msg["session_id"].as_str()
                    .filter(|id| *id != reset.previous.as_str() && uuid::Uuid::parse_str(id).is_ok()
                        && msg["local_command"] == "clear" && msg["subtype"] == "success" && msg["is_error"] == false)
                    .ok_or_else(|| Error::new(Errc::Protocol, "Claude did not confirm the conversation reset"))
                    .map(str::to_owned);
                let _ = completion.send(result);
            }
            return;
        }
        if kind == "system" && msg["subtype"] == "init" && self.reset.locked().is_some() {
            // The reset init can describe model and mode changes as well as the new
            // native ID. Leave the journal untouched until the correlated receipt.
            return;
        }
        let epoch = *self.capture_epoch.locked();
        let auth_changed = kind == "system" && msg["subtype"] == "init" && msg["mcp_servers"].is_array();
        match self.map_progress(|mapper| {
            if !mapper.accepts_frame(kind, &msg) { return (Ok(None), false); }
            let mut delivery = self.delivery.locked();
            let foreground_init = kind == "system" && msg["subtype"] == "init" && msg["parent_tool_use_id"].is_null();
            if foreground_init
                && let Some(expected) = delivery.as_ref().and_then(|receipt| receipt.destination.as_deref())
                && msg["session_id"] != expected
            {
                delivery.take();
                return (mapper.timeout("Claude started a different session during recovered prompt delivery").map(|()| None), false);
            }
            let progress = mapper.is_turn_progress(kind, &msg);
            let attaching = foreground_init && mapper.native_id().is_some() && mapper.confirmed_destination().is_none();
            let result = mapper.handle(msg);
            if attaching && result.is_ok() && mapper.confirmed_destination().is_some()
                && let Some(events) = &self.config.session_events
            {
                let _ = events.send(SessionEvent::NativeTitleReady);
            }
            if foreground_init && let (Some(receipt), Some(id)) = (delivery.as_mut(), mapper.confirmed_destination()) {
                receipt.destination.get_or_insert_with(|| id.to_owned());
            }
            if delivery.as_ref().is_some_and(|receipt| mapper.prompt_confirmed(&receipt.uuid))
                && let Some(receipt) = delivery.take()
            {
                let _ = receipt.completion.send(());
            }
            if mapper.state() == SessionState::Closed || (kind == "result" && !mapper.turn_open()) {
                delivery.take();
            }
            let progress = progress && result.is_ok();
            (result, progress)
        }) {
            Ok(Some(Output::Write(line))) => {
                if let Err(err) = self.write(&line) {
                    tracing::warn!(%err, "writing to claude failed");
                }
            }
            Ok(Some(Output::Stop)) => {
                if let Some(rpc) = self.rpc.get().and_then(Weak::upgrade) { rpc.kill(); }
            }
            Ok(Some(Output::Apps(candidates))) => {
                let Some(shared) = self.me.upgrade() else { return };
                tokio::spawn(async move {
                    let Some(writer) = shared.writer.get() else { return };
                    for candidate in candidates {
                        let Some(app) = apps::capture(writer, candidate).await else { continue };
                        shared.publish_app(epoch, app);
                    }
                });
            }
            Ok(Some(Output::Mcp { request_id, server, message })) => {
                let Some(shared) = self.me.upgrade() else { return };
                tokio::spawn(async move {
                    let reply = match server == HOST_SERVER {
                        true => serve_mcp(&shared.config.host_tools, &shared.config.session_id, &message).await,
                        false => mcp_error(&message, format!("server `{server}` not found")),
                    };
                    if let Err(err) = shared.write(&control_response(&request_id, Ok(json!({ "mcp_response": reply })))) {
                        tracing::warn!(%err, "answering an MCP message failed");
                    }
                });
            }
            Ok(None) => {
                if auth_changed && let Some(events) = &self.config.session_events {
                    let _ = events.send(SessionEvent::McpAuthChanged);
                }
            }
            Err(err) => tracing::warn!(%err, "mapping a claude event failed"),
        }
    }

    async fn on_response(&self, id: &str, _result: &std::result::Result<Value, RpcError>) {
        if let Some(pending) = self.permission_request.locked().as_mut()
            .filter(|pending| pending.id == id && pending.received.is_none())
        {
            pending.received = Some(self.mapper.locked().permission_revision());
        }
    }

    async fn on_closed(&self, status: Option<ExitStatus>, _stderr: &str) {
        self.delivery.locked().take();
        let _ = tokio::time::timeout(Duration::from_secs(2), read_shell_tasks(self, true)).await;
        tracing::debug!(target: "claude", ?status, "Claude Code exited");
        if let Err(err) = self.mapped(Mapper::exited) {
            tracing::warn!(%err, "recording the claude exit failed");
        }
    }
}

async fn read_shell_tasks(shared: &Shared, final_read: bool) {
    let (session, tasks) = {
        let mapper = shared.mapper.locked();
        (mapper.native_id().map(str::to_owned), mapper.shell_tasks(final_read))
    };
    if tasks.is_empty() { return }
    let root = task_output::Root::discover(&shared.config);
    let reads = tokio::task::spawn_blocking(move || {
        tasks.into_iter().map(|poll| {
            let text = root.as_ref().zip(session.as_deref()).and_then(|(root, session)| {
                let read = || root.read(session, &poll.task, poll.final_read, poll.cursor.as_ref());
                match read() {
                    Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof && poll.final_read => read().ok(),
                    result => result.ok(),
                }
            });
            (poll, text)
        }).collect::<Vec<_>>()
    }).await;
    if let Ok(reads) = reads {
        let mut mapper = shared.mapper.locked();
        for (poll, chunk) in reads {
            let result = if poll.final_read {
                mapper.shell_output(poll, chunk.map(|chunk| chunk.text))
            } else if let Some(chunk) = chunk {
                mapper.shell_live_output(poll, chunk)
            } else {
                continue;
            };
            if let Err(err) = result {
                tracing::warn!(%err, "could not record Claude background output");
            }
        }
    }
}

async fn tail_shell_tasks(shared: Weak<Shared>) {
    let mut ticks = tokio::time::interval(Duration::from_millis(250));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticks.tick().await;
        let Some(shared) = shared.upgrade() else { return };
        if *shared.state.borrow() == SessionState::Closed { return }
        read_shell_tasks(&shared, false).await;
    }
}

#[derive(Clone, Copy)]
enum Rename<'a> {
    Live,
    Recovered,
    Offline(&'a str),
}

enum PromptIntent {
    Auto,
    Steer(NodeId),
    Recovered(oneshot::Sender<()>),
}

struct ClaudeSession {
    shared: Arc<Shared>,
    rpc: Arc<StdioRpc<ClaudeControl>>,
    models: Option<Vec<HarnessModel>>,
    changes: tokio::sync::Mutex<()>,
    rename: tokio::sync::Mutex<()>,
    flags: tokio::sync::Mutex<()>,
}

async fn watch_activity(
    mut deadline: watch::Receiver<Option<Deadline>>,
    shared: Weak<Shared>,
    rpc: Weak<StdioRpc<ClaudeControl>>,
) {
    loop {
        let current = *deadline.borrow_and_update();
        let Some(current) = current else {
            if deadline.changed().await.is_err() { return }
            continue;
        };
        tokio::select! {
            _ = tokio::time::sleep_until(current.at) => {
                let (Some(shared), Some(rpc)) = (shared.upgrade(), rpc.upgrade()) else { return };
                if shared.expire(current) {
                    let id = Value::from(format!("omgui_{}", rpc.next_id()));
                    let _ = tokio::time::timeout(INTERRUPT_GRACE, rpc.request_as(id, "interrupt", json!({}))).await;
                    rpc.kill();
                    return;
                }
            }
            changed = deadline.changed() => if changed.is_err() { return },
        }
    }
}

impl ClaudeSession {
    fn new(shared: Arc<Shared>, rpc: Arc<StdioRpc<ClaudeControl>>) -> Self {
        Self { shared, rpc, models: None, changes: Default::default(), rename: Default::default(), flags: Default::default() }
    }

    async fn apply_flags(&self, settings: Value) -> Result<()> {
        if self.shared.config.delegated_access.is_some() {
            return fail(Errc::Unsupported, "Delegated Claude launch settings cannot be changed in place");
        }
        let result = tokio::time::timeout(Duration::from_secs(10), self.control("apply_flag_settings", json!({"settings": settings})))
            .await.map_err(|_| Error::new(Errc::Timeout, "Claude Code did not apply the session settings within 10 seconds"))?;
        match result {
            Err(error) if error.msg == "Unsupported control request subtype: apply_flag_settings" => {
                fail(Errc::Unsupported, "This Claude Code version cannot change session settings live")
            }
            other => other.map(drop),
        }
    }

    async fn settings(&self) -> Value {
        let reply = tokio::time::timeout(Duration::from_secs(1), self.request_control("get_settings", json!({})))
            .await.ok().and_then(|reply| reply.ok()).unwrap_or(Value::Null);
        if let Some(mode) = self.shared.config.approval_mode.as_deref()
            && disables(&reply["effective"], mode)
        {
            self.shared.mapper.locked().caller.disable(mode);
        }
        reply
    }

    fn record_effort(&self, preference: Option<&str>, settings: &Value) -> Result<()> {
        // The flag acknowledgement confirms storage. Only applied.effort accounts for
        // the active model and policy. Older CLIs may omit it or reject get_settings.
        self.shared.mapped(|mapper| mapper.record_effort(preference, settings["applied"]["effort"].as_str()))
    }

    async fn request_control(&self, subtype: &str, request: Value) -> std::result::Result<Value, RpcError> {
        // These controls may carry credentials in requests or replies.
        let prefix = if subtype.starts_with("mcp_") || subtype == "get_settings" { PRIVATE_REQUEST } else { "omgui_" };
        let id = Value::from(format!("{prefix}{}", self.rpc.next_id()));
        self.rpc.request_as(id, subtype, request).await
    }

    async fn background_agents(&self) {
        let agents = self.shared.mapper.locked().foreground_agents();
        if agents.is_empty() { return }
        let moves = agents.into_iter().map(|tool| async move {
            if let Ok(response) = self.control("background_tasks", json!({"tool_use_id": tool})).await
                && response["backgrounded"] == true
            {
                self.shared.mapper.locked().agent_backgrounded(&tool);
            }
        });
        let _ = tokio::time::timeout(Duration::from_secs(5), futures::future::join_all(moves)).await;
    }

    async fn control(&self, subtype: &str, request: Value) -> Result<Value> {
        self.request_control(subtype, request).await.map_err(|error| {
            let mut error = control_error(error);
            if let Some(detail) = self.shared.mapper.locked().version_guidance(&error.msg) {
                error.msg = detail;
            }
            error
        })
    }

    fn notify_permission_fallback(&self, requested: &str, effective: &str, code: Option<&str>, settings: &Value) -> Result<()> {
        let source = policy_source(settings, requested);
        let reason = source.map(|source| format!("{source} disable {} mode.", mode_name(requested)))
            .or_else(|| permission_unavailable(code).map(str::to_owned))
            .unwrap_or_else(|| format!("Claude reports that {} mode is unavailable.", mode_name(requested)));
        let notice = format!("Using {} mode. {reason}", mode_name(effective));
        self.shared.mapped(|mapper| mapper.permission_notice(effective, &notice))
    }

    async fn request_permission(&self, subtype: &str, request: Value) -> (std::result::Result<Value, RpcError>, PermissionRequest) {
        // Startup and live mode switches issue one permission request at a time.
        let id = format!("omgui_{}", self.rpc.next_id());
        let sent = self.shared.mapper.locked().permission_revision();
        *self.shared.permission_request.locked() = Some(PermissionRequest { id: id.clone(), sent, received: None });
        let result = self.rpc.request_as(id.into(), subtype, request).await;
        let request = self.shared.permission_request.locked().take().expect("permission request in flight");
        (result, request)
    }

    async fn switch_permission_mode(&self, requested: &str) -> Result<()> {
        if let Some(grant) = self.shared.config.delegated_access {
            // A lower native mode alone doesn't change the launch tool roster.
            // Reopen at the lower grant so it gets the right roster and rules.
            return if requested == target::mode(grant) { Ok(()) } else {
                fail(Errc::PermissionDenied, "Delegated Claude permissions are locked; reopen the session to lower access")
            };
        }
        let _gate = self.shared.app_gate.try_lock().map_err(|_| Error::new(Errc::Busy, "An MCP app tool is running"))?;
        let _switch = self.shared.mode_switch.lock().await;
        self.shared.mapper.locked().caller.begin_switch(requested);
        let (response, revision) = self.request_permission("set_permission_mode", json!({ "mode": requested })).await;
        let (response, revision, fallback, rejected) = match response {
            Ok(response) => (response, revision, requested, None),
            Err(RpcError::Command { code, .. }) if permission_unavailable(code.as_deref()).is_some() => {
                let (response, revision) = self.request_permission("set_permission_mode", json!({ "mode": "default" })).await;
                (response.map_err(control_error)?, revision, "default", code)
            }
            Err(error) => return Err(control_error(error)),
        };
        // Explicit replies are ordered at dispatch. For older replies without an
        // effective mode, only infer the requested mode if no native update arrived.
        let (applied, revision) = native_mode(&response["mode"])
            .map_or((fallback, revision.sent), |mode| (mode, revision.at_reply()));
        let current = self.shared.mapped(|mapper| {
            let reported = response.get("mode").map_or(Some(fallback), Value::as_str);
            mapper.caller.acknowledge_switch(fallback, reported);
            mapper.acknowledge_permission(revision, applied)
        })?;
        if current && applied != requested {
            let settings = if matches!(requested, "auto" | "bypassPermissions")
                && matches!(rejected.as_deref(), None | Some("auto_mode_settings" | "bypass_disabled"))
            { self.settings().await } else { Value::Null };
            self.notify_permission_fallback(requested, applied, rejected.as_deref(), &settings)?;
        }
        Ok(())
    }

    fn startup_error(&self, error: RpcError, resumed: bool) -> Error {
        startup_error(error, resumed, self.shared.mapper.locked().endpoint())
    }

    async fn abort_startup(&self) {
        self.rpc.kill();
        self.rpc.shutdown(EXIT_GRACE).await;
    }

    fn prompt_title(prompt: &Prompt) -> Option<&str> {
        if !prompt.attachments.is_empty() { return None; }
        let title = prompt.text.trim().strip_prefix("/rename")?;
        (title.is_empty() || title.starts_with(char::is_whitespace)).then(|| title.trim())
    }

    async fn rename_title(&self, title: &str, source: Rename<'_>) -> Result<(), DeliveryError> {
        use DeliveryError::{Rejected, Uncertain};
        if title.is_empty() {
            return Err(Rejected(Error::new(Errc::Parse, "Enter a Claude session title")));
        }
        let until = Instant::now() + EXIT_GRACE;
        let _rename = tokio::time::timeout_at(until, self.rename.lock()).await
            .map_err(|_| Rejected(Error::new(Errc::Busy, "A previous Claude rename is still pending")))?;
        let (revision, destination, request) = {
            let mut mapper = self.shared.mapper.locked();
            if mapper.state() == SessionState::Closed {
                return Err(Rejected(Error::new(Errc::Closed, "the session is closed")));
            }
            let destination = match source {
                Rename::Live => None,
                Rename::Recovered => Some(mapper.bind_recovered_control().map_err(Rejected)?),
                Rename::Offline(expected) => {
                    if mapper.confirmed_destination() != Some(expected) {
                        return Err(Rejected(Error::new(Errc::Conflict, "Claude has not confirmed the destination for the offline rename")));
                    }
                    // A live rename or native title event after launch supersedes the stopped edit.
                    if mapper.title_revision() != 0 { return Ok(()) }
                    Some(expected.to_owned())
                }
            };
            let id = format!("omgui_{}", self.rpc.next_id());
            let request = self.rpc.begin_request_as(id.into(), "rename_session", json!({"title": title, "source": "host"}))
                .map_err(|error| Rejected(control_error(error)))?;
            (mapper.title_revision(), destination, request)
        };
        match tokio::time::timeout_at(until, request).await {
            Ok(Ok(_)) => {}
            Ok(Err(RpcError::Command { message, .. })) if message.trim().eq_ignore_ascii_case("unsupported control request subtype: rename_session") => {
                if matches!(source, Rename::Recovered) {
                    return Err(Rejected(Error::new(Errc::Unsupported, "This Claude Code version cannot rename sessions")));
                }
            }
            Ok(Err(error @ RpcError::Command { .. })) => return Err(Rejected(control_error(error))),
            Ok(Err(error)) => return Err(Uncertain(control_error(error))),
            Err(_) => return Err(Uncertain(Error::new(Errc::Timeout, "Claude did not acknowledge the session rename"))),
        }
        self.shared.mapped(|mapper| {
            if destination.as_deref().is_some_and(|id| mapper.confirmed_destination() != Some(id)) {
                return Err(Uncertain(Error::new(Errc::Protocol, "Claude did not confirm the rename in this session")));
            }
            mapper.acknowledge_title(revision, title).map_err(Uncertain)
        })
    }

    async fn enqueue_prompt(&self, prompt: Prompt, uuid: &str, intent: PromptIntent) -> Result<(), DeliveryError> {
        let _change = self.changes.lock().await;
        if self.state() == SessionState::Closed {
            return Err(DeliveryError::Rejected(Error::new(Errc::Closed, "the session is closed")));
        }
        let mut pdf_bytes = *self.shared.pdf_bytes.locked();
        let previous_bytes = pdf_bytes;
        let text = prompt.model_text();
        let content = if prompt.attachments.is_empty() {
            Value::String(text.into_owned())
        } else {
            let mut blocks = vec![json!({"type": "text", "text": text})];
            blocks.extend(attachments::blocks(&prompt.attachments, &mut pdf_bytes).await.map_err(DeliveryError::Rejected)?);
            Value::Array(blocks)
        };
        let message = json!({"role": "user", "content": content});
        if matches!(&intent, PromptIntent::Recovered(_)) && self.shared.mapper.locked().turn_open() {
            return Err(DeliveryError::Rejected(Error::new(Errc::Busy, "Wait for the current turn to finish before sending the recovered draft")));
        }
        if self.shared.mapper.locked().stopping() {
            return Err(DeliveryError::Rejected(Error::new(Errc::Busy, "the current turn is stopping")));
        }
        if !matches!(&intent, PromptIntent::Steer(_)) { self.background_agents().await; }
        let mut sent = self.shared.pdf_bytes.locked();
        let added = pdf_bytes - previous_bytes;
        if *sent + added > attachments::PDF_SESSION_LIMIT {
            return Err(DeliveryError::Rejected(Error::new(Errc::Parse, "Claude PDF attachments are limited to 28 MB per session")));
        }
        let mut submitted = false;
        let mut write = |line: &Value| -> Result<()> {
            self.shared.write(line)?;
            *sent += added;
            submitted = true;
            Ok(())
        };
        self.shared.mapped(|mapper| -> Result<()> {
            if mapper.state() == SessionState::Closed {
                return fail(Errc::Closed, "the session is closed");
            }
            if mapper.stopping() {
                return fail(Errc::Busy, "the current turn is stopping");
            }
            if let PromptIntent::Steer(turn) = &intent {
                mapper.check_steer_turn(*turn)?;
            }
            let session_id = mapper.input_session_id();
            let mut line = json!({"type": "user", "message": message, "parent_tool_use_id": null, "session_id": session_id, "uuid": uuid});
            if mapper.turn_open() || mapper.has_pending_steers() {
                if matches!(&intent, PromptIntent::Recovered(_)) {
                    return fail(Errc::Busy, "Wait for the current turn to finish before sending the recovered draft");
                }
                // Native `next` reads after outstanding tools, without cancelling
                // them. Claude may drain it as another turn if the runner ends
                // after this local check but before its native steering boundary.
                line["priority"] = "next".into();
                mapper.steer(prompt, uuid)?;
                if let Err(error) = write(&line) {
                    mapper.finish_steer(uuid, MessageStatus::Error)?;
                    return Err(error);
                }
                return Ok(());
            }
            let evidence = if matches!(&intent, PromptIntent::Recovered(_)) { OpeningEvidence::Recovered } else { OpeningEvidence::Ordinary };
            mapper.submit_opening_prompt(&prompt, uuid, evidence, || write(&line))?;
            if let PromptIntent::Recovered(completion) = intent {
                *self.shared.delivery.locked() = Some(PromptReceipt {
                    uuid: uuid.to_owned(), destination: (session_id != "default").then_some(session_id), completion,
                });
            }
            Ok(())
        }).map_err(|error| if submitted { DeliveryError::Uncertain(error) } else { DeliveryError::Rejected(error) })
    }

    async fn reset_conversation(&self) -> Result<String> {
        let command = uuid::Uuid::new_v4().to_string();
        let native_id = self.shared.mapper.locked().native_id().unwrap_or("default").to_owned();
        let (completion, response) = oneshot::channel();
        let line = json!({"type": "user", "session_id": native_id, "uuid": command, "parent_tool_use_id": null,
            "message": {"role": "user", "content": "/clear"}});
        *self.shared.reset.locked() = Some(Reset { command, previous: native_id, completion: Some(completion) });
        self.shared.write(&line)?;
        tokio::select! {
            ack = response => ack.map_err(|_| Error::new(Errc::Closed, "The Claude session closed during reset"))?,
            error = self.rpc.closed() => Err(error.into()),
            _ = tokio::time::sleep(EXIT_GRACE) => fail(Errc::Timeout, "Claude did not acknowledge the conversation reset"),
        }
    }

    async fn unknown_rewind(&self, error: Error) -> RewindOutcome {
        self.rpc.kill();
        let _ = self.rpc.closed().await;
        self.shared.reset.locked().take();
        RewindOutcome::Unknown(error)
    }

    fn dispatch_app_call(
        &self, params: Value, gate: Arc<tokio::sync::OwnedMutexGuard<()>>,
    ) -> Result<impl Future<Output = Result<Value>> + use<>> {
        let id = Value::from(format!("{}{}", apps::CALL_ID_PREFIX, Uuid::new_v4()));
        let error = |err| Error::new(Error::from(err).code, "Claude could not run the MCP app tool");
        let response = self.rpc.begin_request_as(id, "mcp_call", params).map_err(error)?;
        let (attached, detached) = oneshot::channel::<()>();
        let mut state = self.shared.state.subscribe();
        let rpc = Arc::downgrade(&self.rpc);
        // The reader can now receive the reply even if the calling view disappears.
        let pending = tokio::spawn(async move {
            let _gate = gate;
            tokio::pin!(response);
            let deadline = async {
                tokio::select! {
                    _ = detached => {}
                    _ = tokio::time::sleep(apps::CALL_TIMEOUT) => {}
                }
                tokio::time::sleep(EXIT_GRACE).await;
            };
            tokio::select! {
                biased;
                result = &mut response => result.map_err(error),
                _ = deadline => {
                    // The outcome is unknown. Reap this process group before the session
                    // accepts any more work. Its native history remains available to resume.
                    if let Some(rpc) = rpc.upgrade() {
                        rpc.kill();
                        let _ = rpc.closed().await;
                    }
                    // on_closed publishes Closed after finalizing the mapper. If the
                    // session was dropped, its normal subprocess-drop path does the same.
                    let _ = state.wait_for(|state| *state == SessionState::Closed).await;
                    fail(Errc::Timeout, "Claude closed after an unconfirmed MCP app call. Resume the session to continue.")
                }
            }
        });
        Ok(async move {
            let _attached = attached;
            pending.await.map_err(|_| Error::new(Errc::Closed, "The MCP app call ended"))?
        })
    }

    async fn mcp_control(&self, subtype: &str, request: Value, error: &str) -> Result<Value> {
        tokio::time::timeout(MCP_CONTROL_TIMEOUT, self.request_control(subtype, request)).await
            .map_err(|_| Error::new(Errc::Timeout, format!("{error}: the request timed out")))?
            .map_err(|err| Error::new(Error::from(err).code, error))
    }

    async fn mcp_status(&self) -> Result<Value> {
        const ERROR: &str = "Claude could not report MCP server status";
        let mut response = self.mcp_control("mcp_status", json!({"liveReply": true}), ERROR).await?;
        if !response["mcpServers"].is_array() {
            return fail(Errc::Protocol, ERROR);
        }
        let servers = response["mcpServers"].take();
        self.shared.mapped(|m| m.record_mcp_status(&servers))?;
        Ok(servers)
    }
}

fn control_error(err: RpcError) -> Error {
    match err {
        RpcError::Command { message, .. } => Error::new(Errc::Protocol, message),
        other => other.into(),
    }
}

fn web_url(text: &str) -> Option<url::Url> {
    if !omgui_util::text::is_http_url(text) {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    (url.host().is_some() && url.username().is_empty() && url.password().is_none()).then_some(url)
}

fn subagent_path(dir: &Path, id: &str, tool: Option<&str>) -> Result<PathBuf> {
    use super::resume::Artifact::Transcript;

    if let Some(path) = Transcript.resolve(dir.join(format!("agent-{id}.jsonl"))) {
        return Ok(path);
    }
    if let Some(tool) = tool {
        let mut matched = None;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(stem) = name.to_str().filter(|name| name.starts_with("agent-")).and_then(|name| name.strip_suffix(".meta.json")) else { continue };
            let Some(path) = Transcript.resolve(entry.path()) else { continue };
            let bytes = std::fs::read(path)?;
            let Ok(meta) = serde_json::from_slice::<Value>(&bytes) else { continue };
            if meta["toolUseId"] == tool {
                if matched.is_some() { return fail(Errc::NotFound, "Multiple Claude subagents match this tool use") }
                matched = Some(dir.join(format!("{stem}.jsonl")));
            }
        }
        if let Some(path) = matched.and_then(|path| Transcript.resolve(path)) { return Ok(path) }
    }
    fail(Errc::NotFound, "Claude has not written a transcript for this subagent")
}

fn model(model: &Value) -> Option<HarnessModel> {
    let id = model["value"].as_str()?.to_owned();
    let efforts = model["supportedEffortLevels"].as_array().into_iter().flatten().filter_map(|level| level.as_str().map(str::to_owned)).collect();
    let name = model["displayName"].as_str().map_or_else(|| id.clone(), str::to_owned);
    Some(HarnessModel { name, id, provider: "anthropic".to_owned(), efforts })
}

#[async_trait]
impl HarnessSession for ClaudeSession {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        self.send_with_delivery(prompt).await.map_err(DeliveryError::into_error)
    }

    async fn send_with_delivery(&self, prompt: Prompt) -> Result<(), DeliveryError> {
        if let Some(title) = Self::prompt_title(&prompt) {
            let _change = self.changes.lock().await;
            return self.rename(title.to_owned()).await.map_err(DeliveryError::Uncertain);
        }
        let _gate = self.shared.app_gate.try_lock().map_err(|_| DeliveryError::Rejected(Error::new(Errc::Busy, "An MCP app tool is running")))?;
        self.enqueue_prompt(prompt, &Uuid::new_v4().to_string(), PromptIntent::Auto).await
    }

    async fn steer_with_delivery(&self, turn: NodeId, prompt: Prompt) -> Result<(), DeliveryError> {
        if Self::prompt_title(&prompt).is_some() {
            return Err(DeliveryError::Rejected(Error::new(Errc::Unsupported, "Use Send or Queue for the /rename command.")));
        }
        let _gate = self.shared.app_gate.try_lock().map_err(|_| DeliveryError::Rejected(Error::new(Errc::Busy, "An MCP app tool is running")))?;
        self.enqueue_prompt(prompt, &Uuid::new_v4().to_string(), PromptIntent::Steer(turn)).await
    }

    fn reserve_notice(self: Arc<Self>) -> omgui_contracts_harness::NoticeAdmission {
        use omgui_contracts_harness::NoticeAdmission;
        let gate = self.shared.app_gate.clone();
        match gate.clone().try_lock_owned() {
            Ok(permit) => NoticeAdmission::Ready(Box::new(move |prompt| Box::pin(async move {
                let _permit = permit;
                self.enqueue_prompt(prompt, &Uuid::new_v4().to_string(), PromptIntent::Auto).await.map_err(DeliveryError::into_error)
            }))),
            Err(_) => {
                let mut state = self.shared.state.subscribe();
                NoticeAdmission::Wait(Box::pin(async move {
                    tokio::select! {
                        _ = state.wait_for(|state| *state == SessionState::Closed) => {}
                        _ = gate.lock() => {}
                    }
                }))
            }
        }
    }

    async fn deliver_recovered(&self, input: RecoveredInput) -> Result<(), DeliveryError> {
        let RecoveredInput::Prompt(prompt) = input else {
            return Err(DeliveryError::Rejected(omgui_contracts_harness::unsupported(HARNESS, "shell commands")));
        };
        if let Some(title) = Self::prompt_title(&prompt) {
            let _change = self.changes.lock().await;
            return self.rename_title(title, Rename::Recovered).await;
        }
        let uuid = Uuid::new_v4().to_string();
        let (completion, response) = oneshot::channel();
        {
            let _gate = self.shared.app_gate.try_lock().map_err(|_| DeliveryError::Rejected(Error::new(Errc::Busy, "An MCP app tool is running")))?;
            self.enqueue_prompt(prompt, &uuid, PromptIntent::Recovered(completion)).await?;
        }
        let result = tokio::time::timeout(EXIT_GRACE, response).await;
        self.shared.mapped(|mapper| {
            let mut pending = self.shared.delivery.locked();
            if pending.as_ref().is_some_and(|receipt| receipt.uuid == uuid) { pending.take(); }
            if matches!(result, Ok(Ok(()))) || mapper.prompt_confirmed(&uuid) {
                Ok(())
            } else {
                mapper.abandon_receipt(&uuid);
                Err(DeliveryError::Uncertain(Error::new(Errc::Protocol, "Claude did not confirm receiving the recovered prompt in this session")))
            }
        })
    }

    async fn interrupt(&self) -> Result<()> {
        let (turn, closed) = self.shared.mapped(|mapper| {
            if !mapper.stopping() && !mapper.turn_open() && mapper.has_pending_steers() {
                mapper.timeout("Stopped Claude while queued prompt delivery was unconfirmed")?;
                return Ok::<_, Error>((None, true));
            }
            Ok((mapper.begin_stop(), false))
        })?;
        if closed { self.rpc.kill(); }
        let Some(turn) = turn else { return Ok(()) };
        let shared = self.shared.clone();
        let rpc = self.rpc.clone();
        // Continue processing an issued Stop even if the UI drops its reply task.
        tokio::spawn(async move {
            let id = Value::from(format!("omgui_{}", rpc.next_id()));
            let until = Instant::now() + INTERRUPT_GRACE;
            let reason = match tokio::time::timeout_at(until, rpc.request_as(id, "interrupt", json!({}))).await {
                Ok(Ok(_)) => {
                    // Wait for both frames before exposing Idle, regardless of their order.
                    shared.mapped(|mapper| mapper.acknowledge_stop(turn))?;
                    if tokio::time::timeout_at(until, shared.wait_for_stop(turn)).await.is_ok() {
                        return Ok(());
                    }
                    "Claude acknowledged the interrupt but did not finish the turn"
                }
                Ok(Err(error)) => {
                    if !shared.mapped(|mapper| mapper.reject_stop(turn))? {
                        return Ok(());
                    }
                    return match error {
                        RpcError::Command { message, .. } => fail(Errc::Protocol, message),
                        other => Err(other.into()),
                    };
                }
                Err(_) => "Claude did not acknowledge the interrupt",
            };
            match shared.mapped(|mapper| mapper.expire_stop(turn, reason)) {
                Ok(false) => return Ok(()),
                Ok(true) => {}
                Err(error) => tracing::warn!(%error, "recording the Claude Stop timeout failed"),
            }
            rpc.kill();
            fail(Errc::Timeout, reason)
        }).await.map_err(|error| Error::new(Errc::Internal, error.to_string()))?
    }

    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        let (line, restore) = self.shared.mapped(|mapper| {
            let line = mapper.answer(decision, answer)?;
            Ok::<_, Error>((line, mapper.take_plan_restore()))
        })?;
        if let Some(line) = line {
            self.shared.write(&line)?;
        }
        if restore {
            self.set_mode(SessionMode::Plan).await?;
        }
        Ok(())
    }

    async fn mcp_auth_status(&self) -> Result<McpAuthStatus> {
        let servers = self.mcp_status().await?;
        Ok(McpAuthStatus {
            required: super::servers_with_status(&servers, "needs-auth").into_iter().collect(),
            connected: super::servers_with_status(&servers, "connected").into_iter().collect(),
        })
    }

    async fn start_mcp_auth(&self, server: &str) -> Result<Option<McpAuthChallenge>> {
        let status = self.mcp_auth_status().await?;
        if !status.required.iter().any(|name| name == server) {
            return fail(Errc::Rejected, "This MCP server is no longer reporting that it needs sign-in");
        }
        let result = self.mcp_control("mcp_authenticate", json!({"serverName": server, "liveReply": true}), "Claude could not start MCP sign-in").await?;
        match result["authUrl"].as_str() {
            Some(url) if web_url(url).is_some() => Ok(Some(McpAuthChallenge {
                url: url.to_owned(),
                callback_expected: result["callbackExpected"].as_bool().unwrap_or(true),
            })),
            None if result["requiresUserAction"] == false => Ok(None),
            _ => fail(Errc::Protocol, "Claude did not provide a valid MCP sign-in URL"),
        }
    }

    async fn finish_mcp_auth(&self, server: &str, callback: &str) -> Result<()> {
        let has_result = web_url(callback).is_some_and(|url| url.query_pairs().any(|(name, value)| matches!(name.as_ref(), "code" | "error") && !value.is_empty()));
        if !has_result {
            return fail(Errc::Parse, "Paste the full redirect URL from the browser");
        }
        self.mcp_control("mcp_oauth_callback_url", json!({"serverName": server, "callbackUrl": callback}),
            "Claude could not complete MCP sign-in. Paste the redirect URL from this attempt or start again").await?;
        Ok(())
    }

    async fn reconnect_mcp(&self, server: &str) -> Result<()> {
        const ERROR: &str = "Claude could not reconnect the MCP server";
        self.mcp_control("mcp_reconnect", json!({"serverName": server}), ERROR).await?;
        let status = self.mcp_auth_status().await?;
        if status.connected.iter().any(|name| name == server) {
            Ok(())
        } else {
            fail(Errc::Rejected, ERROR)
        }
    }

    fn mcp_apps(&self) -> Option<watch::Receiver<Vec<Arc<McpApp>>>> { Some(self.shared.apps.subscribe()) }

    async fn call_mcp_app_tool(&self, view: u64, result: NodeId, tool: &str, arguments: Value) -> Result<Value> {
        let gate = self.shared.app_gate.clone().try_lock_owned().map_err(|_| Error::new(Errc::Busy, "An MCP app tool is running"))?;
        let app = self.shared.apps.borrow().iter().find(|app| app.result == result).cloned()
            .ok_or_else(|| Error::new(Errc::NotFound, "This MCP app is no longer available"))?;
        if self.state() != SessionState::Idle {
            return fail(Errc::Busy, "Wait for Claude to finish before calling an MCP app tool");
        }
        let (capabilities, in_plan) = {
            let mapper = self.shared.mapper.locked();
            (mapper.app_capabilities(), mapper.in_plan())
        };
        if !capabilities.direct_call || in_plan {
            return fail(Errc::Rejected, "Claude cannot run MCP app tools in this session mode");
        }
        let writer = self.shared.writer.get().ok_or_else(|| Error::new(Errc::Closed, "The session is closed"))?;
        let permissions = capabilities.check_permissions.then_some((&self.shared.app_permissions, view));
        let gate = Arc::new(gate);
        apps::call(writer, &app, tool, arguments, &self.shared.config.disabled_tools, permissions,
            |params| self.dispatch_app_call(params, gate.clone())).await
    }

    fn mcp_app_permission(&self) -> Option<watch::Receiver<Option<Arc<McpAppPermission>>>> {
        Some(self.shared.app_permissions.watch())
    }

    fn answer_mcp_app_permission(&self, view: u64, result: NodeId, id: &str, allow: bool) -> Result<()> {
        let writer = self.shared.writer.get().ok_or_else(|| Error::new(Errc::Closed, "The session is closed"))?;
        self.shared.app_permissions.answer(writer, view, result, id, allow)
    }

    async fn set_model(&self, selection: ModelSelection) -> Result<()> {
        if selection.role.is_some() {
            return fail(Errc::Unsupported, "claude-code doesn't support model roles");
        }
        let _flags = self.flags.lock().await;
        self.control("set_model", json!({"model": selection.model})).await?;
        let preference = self.shared.mapped(|mapper| {
            mapper.record_model(&selection.model)?;
            Ok::<_, Error>(mapper.effort_preference().map(str::to_owned))
        })?;
        self.record_effort(preference.as_deref(), &self.settings().await)
    }

    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        let requested = if mode == SessionMode::Plan { "plan" } else {
            self.shared.config.approval_mode.as_deref().filter(|mode| *mode != "plan" && super::PERMISSION_MODES.contains(mode)).unwrap_or("default")
        };
        self.switch_permission_mode(requested).await
    }

    async fn models(&self) -> Result<Vec<HarnessModel>> {
        self.models.clone().ok_or_else(|| Error::new(Errc::Unsupported, "claude-code doesn't support listing models with this claude version"))
    }

    async fn rewind_in_place(&self, binding: &RewindBinding, source: &Dom, user_index: usize, text: &str, record: &RewindRecorder) -> RewindOutcome {
        let Ok(_gate) = self.shared.app_gate.try_lock() else {
            return RewindOutcome::Unchanged(Error::new(Errc::Busy, "An MCP app tool is running"));
        };
        let _change = self.changes.lock().await;
        if !binding.matches_session(source, &self.shared.config.session_id) {
            return RewindOutcome::Unchanged(Error::new(Errc::InvalidArgument, "The rewind belongs to a different session or operation"));
        }
        {
            let mapper = self.shared.mapper.locked();
            match mapper.state() {
                SessionState::Idle if !mapper.has_pending_steers() => {}
                SessionState::Closed => return RewindOutcome::Unchanged(Error::new(Errc::Closed, "The Claude session is closed")),
                _ => return RewindOutcome::Unchanged(Error::new(Errc::Busy, "Wait for the Claude turn to finish before rewinding")),
            }
        }
        if self.shared.mapper.locked().fork_pending() {
            return RewindOutcome::Unchanged(Error::new(Errc::Busy, "The Claude recovery fork has no distinct destination session yet"));
        }
        let Some(selected) = source.get(binding.target).filter(|node| node.is_user_message()) else {
            return RewindOutcome::Unchanged(Error::new(Errc::NotFound, "The selected prompt is absent from the source session"));
        };
        if selected.text != text {
            return RewindOutcome::Unchanged(Error::new(Errc::InvalidArgument, "The selected prompt no longer matches the rewind draft"));
        }
        let Some(entry) = selected.str_attr(attr::ID).filter(|id| uuid::Uuid::parse_str(id).is_ok()) else {
            return RewindOutcome::Unchanged(Error::new(Errc::NotFound, "The rewind point lacks a native Claude message id"));
        };
        let Some(turn) = self.shared.mapper.locked().rewind_target(entry, binding.target, user_index) else {
            return RewindOutcome::Unchanged(Error::new(Errc::NotFound, "The native Claude rewind point is unavailable"));
        };
        if user_index == 0 {
            let fork = match RecoveryFork::read(source) {
                Ok(fork) => fork,
                Err(error) => return RewindOutcome::Unchanged(error),
            };
            let id = match self.reset_conversation().await {
                Ok(id) => id,
                Err(error) => return self.unknown_rewind(error).await,
            };
            if fork.is_some_and(|fork| Uuid::parse_str(&id).ok() == Some(fork.source))
                || source.root().and_then(|r| r.attr(ORDINARY_FORK_ATTR)).and_then(V::as_list)
                    .and_then(|record| record.first()).and_then(V::as_str) == Some(id.as_str()) {
                let error = Error::new(Errc::Protocol, "Claude returned the source session ID when resetting the recovery fork");
                return self.unknown_rewind(error).await;
            }
            let receipt = RewindReceipt {
                binding: binding.clone(), editor_text: text.to_owned(),
                root_attrs: vec![
                    (attr::NATIVE_ID.to_owned(), Some(id.clone())),
                    (RESUME_AT_ATTR.to_owned(), None),
                    (REWIND_RESET_ATTR.to_owned(), Some("true".to_owned())),
                ],
            };
            if let Err(error) = record(&receipt) {
                return self.unknown_rewind(error).await;
            }
            self.shared.rewind_apps(None);
            self.shared.mapped(|mapper| mapper.after_reset(id));
            self.shared.reset.locked().take();
            *self.shared.pdf_bytes.locked() = 0;
            return RewindOutcome::Confirmed(receipt);
        }
        let Some(earlier_user) = self.shared.mapper.locked().before_rewind(entry) else {
            return RewindOutcome::Unchanged(Error::new(Errc::NotFound, "No native Claude cursor was recorded before this turn"));
        };
        let request = self.control("rewind_conversation", json!({"target_message_uuid": entry}));
        let response = match tokio::time::timeout(EXIT_GRACE, request).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => return self.unknown_rewind(error).await,
            Err(_) => return self.unknown_rewind(Error::new(Errc::Timeout, "Claude did not acknowledge the requested rewind")).await,
        };
        if response["targetMessageUuid"] != entry || !response["rewound"].is_boolean() {
            return self.unknown_rewind(Error::new(Errc::Protocol, "Claude did not confirm the requested rewind")).await;
        }
        if response["rewound"] == false {
            return RewindOutcome::Unchanged(Error::new(Errc::Rejected, "Claude declined the requested rewind"));
        }
        let cursor = self.shared.mapper.locked().rewind_cursor(turn, &earlier_user, response["precedingAssistantUuid"].as_str());
        let receipt = RewindReceipt {
            binding: binding.clone(), editor_text: text.to_owned(),
            root_attrs: vec![(RESUME_AT_ATTR.to_owned(), Some(cursor.clone()))],
        };
        if let Err(error) = record(&receipt) {
            return self.unknown_rewind(error).await;
        }
        self.shared.rewind_apps(Some(turn));
        self.shared.mapped(|mapper| mapper.after_rewind(turn, cursor));
        RewindOutcome::Confirmed(receipt)
    }

    async fn subagent_transcript(&self, id: &str) -> Result<SubagentTranscript> {
        let (session, tool, member) = {
            let mapper = self.shared.mapper.locked();
            (mapper.native_id().and_then(|id| uuid::Uuid::parse_str(id).ok()), mapper.transcript_tool(id).map(str::to_owned), mapper.workflow_member(id))
        };
        if member.is_none() && !workflow::safe_id(id) {
            return fail(Errc::InvalidArgument, "Invalid Claude subagent id");
        }
        let dir = match session {
            Some(session) => super::resume::native_path(&self.shared.config, session, super::resume::Artifact::Subagents).await,
            None => None,
        };
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let path = match member {
                Some(member) => match dir.as_deref().and_then(|dir| member.transcript_path(dir)) {
                    Some(path) => path,
                    None => return member.preview(id),
                },
                None => {
                    let dir = dir.ok_or_else(|| Error::new(Errc::NotFound, "Claude did not identify the native transcript folder"))?;
                    subagent_path(&dir, &id, tool.as_deref())?
                }
            };
            let sink = MemorySink::new();
            ClaudeNative::import(&path, &sink)?;
            Ok(SubagentTranscript { dom: sink.dom(), addressable: false })
        }).await.map_err(|err| Error::new(Errc::Io, err.to_string()))?
    }

    async fn cancel_subagent(&self, id: &str) -> Result<bool> {
        let mut changes = self.shared.state.subscribe();
        let execution = {
            let mapper = self.shared.mapper.locked();
            if mapper.subagent_status(id) != Some(JobStatus::Running) { return Ok(false) }
            mapper.subagent_tool(id).map(str::to_owned)
        };
        let stop = async {
            self.control("stop_task", json!({"task_id": id})).await?;
            loop {
                let (state, status) = {
                    let mapper = self.shared.mapper.locked();
                    if mapper.subagent_tool(id) != execution.as_deref() { return Ok(false) }
                    (mapper.state(), mapper.subagent_status(id))
                };
                if state == SessionState::Closed {
                    return fail(Errc::Closed, "Claude closed before confirming the task stop");
                }
                match status {
                    Some(JobStatus::Cancelled) => return Ok(true),
                    Some(JobStatus::Running) => {},
                    _ => return Ok(false),
                }
                if changes.changed().await.is_err() {
                    return fail(Errc::Closed, "Claude closed before confirming the task stop");
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(2), stop).await
            .map_err(|_| Error::new(Errc::Timeout, "Claude did not confirm the task stop within two seconds"))?
    }

    async fn set_effort(&self, effort: String) -> Result<()> {
        let known = super::account::EFFORTS.contains(&effort.as_str())
            || self.models.iter().flatten().any(|model| model.efforts.contains(&effort));
        if !known {
            return fail(Errc::InvalidArgument, "Claude Code does not recognize this effort level");
        }
        let _flags = self.flags.lock().await;
        self.apply_flags(json!({"effortLevel": effort})).await?;
        self.record_effort(Some(&effort), &self.settings().await)
    }

    async fn set_option(&self, option: SessionOption) -> Result<()> {
        match option {
            SessionOption::Fast(enabled) => {
                let _flags = self.flags.lock().await;
                self.apply_flags(json!({"fastMode": enabled})).await
            }
            _ => fail(Errc::Unsupported, "Claude Code only supports the fast session option"),
        }
    }

    fn publishes_rename(&self) -> bool { true }

    fn is_recovered_rename(&self, prompt: &Prompt) -> bool { Self::prompt_title(prompt).is_some() }

    async fn restore_offline_title(&self, destination: &str, title: &str) -> Result<()> {
        self.rename_title(title, Rename::Offline(destination)).await.map_err(DeliveryError::into_error)
    }

    fn effective_approval_mode(&self) -> Option<String> { self.shared.mapper.locked().effective_approval_mode() }

    fn delegation_approval_mode(&self) -> Option<String> {
        self.shared.mapper.locked().caller.mode().map(str::to_owned)
    }

    async fn rename(&self, name: String) -> Result<()> {
        self.rename_title(name.trim(), Rename::Live).await.map_err(DeliveryError::into_error)
    }

    async fn compact(&self, instructions: Option<String>) -> Result<()> {
        let text = instructions.map_or_else(|| "/compact".to_owned(), |i| format!("/compact {i}"));
        self.send(Prompt { text, ..Default::default() }).await
    }

    fn harness(&self) -> &'static str {
        HARNESS
    }

    fn state(&self) -> SessionState {
        // A DOM subscriber can receive the final patch before map_progress updates the watch.
        // Read under the mapper lock so the subscriber observes the completed transition.
        self.shared.mapper.locked().state()
    }

    fn disconnect_reason(&self) -> Option<String> { self.rpc.disconnect_reason() }

    async fn wait_closed(&self) {
        let _ = self.shared.state.subscribe().wait_for(|state| *state == SessionState::Closed).await;
    }

    fn has_pending_input(&self) -> bool {
        // A consumed steer may already have opened its next turn ahead of desktop feed delivery.
        matches!(self.state(), SessionState::Running | SessionState::Waiting)
    }

    async fn wait_idle(&self) -> Result<()> {
        let _ = self.shared.state.subscribe().wait_for(|s| matches!(s, SessionState::Idle | SessionState::Closed)).await;
        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        let settled = self.shared.mapped(Mapper::close_cancelled);
        self.rpc.shutdown(EXIT_GRACE).await;
        settled
    }
}

#[cfg(test)]
#[path = "driver_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "driver_startup_tests.rs"]
mod startup_tests;
