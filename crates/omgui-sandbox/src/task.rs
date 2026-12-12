use crate::client::StubClient;
use crate::isolation::{CheckoutIdentity, IsolatedCheckout, PatchFile, patch_files};
use crate::proto::ExecRequest;
use crate::provider::{self, Machine, PeerLink, ProviderStatus, SandboxKind, SandboxOptions, SandboxSpec, WorkspaceMode};
use crate::sync;
use omgui_bus::SessionWriter;
use omgui_contracts_harness::{Adapter, Answer, Prompt, SessionConfig};
use omgui_contracts_base::tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_settings::app::SandboxSettings;
use omgui_core::{Dom, Draft, ElementKind, NodeId, Op, Patch, PatchSink, Role, TextUpdate, answer, attr};
use omgui_util::error::{Errc, Error, Result, fail};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc};

pub const TOOL: &str = "sandbox_task";

static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

const OUTPUT_LIMIT: usize = 64 * 1024;

const PREAMBLE: &str = "You are working inside a sandbox. Use sandbox_bash, sandbox_read, sandbox_write and \
sandbox_list for every command and file operation; paths are relative to the workspace root. End with a short \
report of what you did.";

pub type OpenJournal = Arc<dyn Fn(&str) -> Result<Arc<SessionWriter>> + Send + Sync>;

/// A native sink for run lifecycle. It sees every event, whether or not a frontend subscribed.
pub type Observer = Arc<dyn Fn(SandboxEvent) + Send + Sync>;

/// A run's cancellation signal, shared with the frontend that admitted it.
///
/// A frontend trips it when the session that admitted the run closes or rebinds. Dropping the
/// trigger also counts as cancellation, so a lost frontend never leaves a worker running.
#[derive(Clone)]
pub struct Cancel {
    state: tokio::sync::watch::Receiver<bool>,
}

impl Cancel {
    /// The receiving side a run uses and the trigger the admitting frontend keeps.
    pub fn pair() -> (Self, CancelTrigger) {
        let (trigger, state) = tokio::sync::watch::channel(false);
        (Self { state }, CancelTrigger(trigger))
    }

    pub fn is_cancelled(&self) -> bool { *self.state.borrow() || self.state.has_changed().is_err() }

    /// Resolve once cancellation is signalled or the frontend is gone.
    pub async fn cancelled(&mut self) {
        loop {
            if *self.state.borrow() { return }
            if self.state.changed().await.is_err() { return }
        }
    }
}

/// Cancels every run admitted with the paired [`Cancel`], including future ones.
#[derive(Clone)]
pub struct CancelTrigger(tokio::sync::watch::Sender<bool>);

impl CancelTrigger {
    /// Signal cancellation; later triggers are no-ops.
    pub fn cancel(&self) { let _ = self.0.send(true); }
}

/// How a worker's own approval requests are answered.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Approvals {
    /// Answer every approval with allow once, deciding for the worker's options.
    AllowOnce,
    /// Refuse every approval, so a run that needs one fails instead of widening access.
    Deny,
}

/// Limits a frontend places on a sandbox tool it admitted.
///
/// The gate runs on the tool call, before any checkout or provider starts, so a frontend can
/// recheck that the caller is still the live session it admitted.
pub struct Admission {
    /// Providers this caller may use; `None` allows every offered provider.
    pub kinds: Option<Vec<SandboxKind>>,
    /// Refuse request options, so saved settings alone decide the sandbox's reach.
    pub lock_options: bool,
    /// How the worker's approval requests are answered.
    pub approvals: Approvals,
    /// Rechecked before a provider starts; it must fail closed.
    pub check: Option<Arc<dyn Fn(&CallCtx) -> Result<()> + Send + Sync>>,
    /// Tripped when the session that admitted the run closes or rebinds.
    pub cancel: Option<Cancel>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SandboxTaskResult {
    pub session_id: String,
    pub final_message: Option<String>,
    pub patch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxRun {
    pub run: u64,
    pub parent: String,
    pub worker: String,
    pub kind: SandboxKind,
    pub task: String,
    pub isolated: bool,
    pub workspace: PathBuf,
    /// The checkout an isolated run's patch may later be applied to.
    pub identity: Option<CheckoutIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SandboxEvent {
    Started(SandboxRun),
    Finished { run: u64, final_message: Option<String>, patch: Option<String> },
    Failed { run: u64, error: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunState {
    Running,
    Finished {
        final_message: Option<String>,
        patch: Option<String>,
        files: Vec<PatchFile>,
        applied: bool,
    },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunEntry {
    pub run: SandboxRun,
    pub state: RunState,
}

impl RunEntry {
    pub fn pending_patch(&self) -> Option<&str> {
        match &self.state {
            RunState::Finished { patch: Some(patch), applied: false, .. } if !patch.is_empty() => Some(patch),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct RunLog {
    entries: Vec<RunEntry>,
}

impl RunLog {
    pub fn record(&mut self, event: SandboxEvent) {
        match event {
            SandboxEvent::Started(run) => self.entries.push(RunEntry { run, state: RunState::Running }),
            SandboxEvent::Finished { run, final_message, patch } => {
                if let Some(entry) = self.get_mut(run) {
                    let files = patch.as_deref().map(patch_files).unwrap_or_default();
                    entry.state = RunState::Finished { final_message, patch, files, applied: false };
                }
            }
            SandboxEvent::Failed { run, error } => {
                if let Some(entry) = self.get_mut(run) {
                    entry.state = RunState::Failed(error);
                }
            }
        }
    }

    pub fn entries(&self) -> &[RunEntry] { &self.entries }

    pub fn get(&self, run: u64) -> Option<&RunEntry> { self.entries.iter().find(|entry| entry.run.run == run) }

    fn get_mut(&mut self, run: u64) -> Option<&mut RunEntry> { self.entries.iter_mut().find(|entry| entry.run.run == run) }

    pub fn running(&self) -> usize { self.entries.iter().filter(|entry| entry.state == RunState::Running).count() }

    pub fn mark_applied(&mut self, run: u64) {
        if let Some(RunEntry { state: RunState::Finished { applied, .. }, .. }) = self.get_mut(run) {
            *applied = true;
        }
    }

    /// Drop the oldest finished runs beyond `keep`; a running run is never dropped.
    pub fn prune(&mut self, keep: usize) {
        let mut removable = self.entries.len().saturating_sub(keep);
        if removable == 0 { return }
        self.entries.retain(|entry| {
            if removable == 0 || entry.state == RunState::Running { return true }
            removable -= 1;
            false
        });
    }
}

pub struct SandboxService {
    machine: Machine,
    journal: OpenJournal,
    events: broadcast::Sender<SandboxEvent>,
    observer: Option<Observer>,
}

impl SandboxService {
    pub fn new(config: SandboxSettings, journal: OpenJournal) -> Self {
        let machine = Machine { config, stub: provider::find_stub(), peers: None };
        Self { machine, journal, events: broadcast::channel(256).0, observer: None }
    }

    /// Observe every run event in process, so a native frontend owns the result without a subscriber.
    pub fn with_observer(mut self, observer: Observer) -> Self {
        self.observer = Some(observer);
        self
    }

    pub fn with_stub(mut self, stub: Option<PathBuf>) -> Self {
        self.machine.stub = stub;
        self
    }

    pub fn with_peers(mut self, peers: Arc<PeerLink>) -> Self {
        self.machine.peers = Some(peers);
        self
    }

    pub fn config(&self) -> &SandboxSettings { &self.machine.config }

    pub fn set_config(&mut self, config: SandboxSettings) { self.machine.config = config; }

    pub fn stub(&self) -> Option<&Path> { self.machine.stub.as_deref() }

    pub fn subscribe(&self) -> broadcast::Receiver<SandboxEvent> { self.events.subscribe() }

    pub fn probe(&self) -> impl Future<Output = Vec<ProviderStatus>> + Send + 'static {
        provider::probe(self.machine.clone())
    }

    pub fn host_tool(&self, adapter: Arc<dyn Adapter>, template: &SessionConfig) -> Option<ToolSpec> {
        self.host_tool_with(adapter, template, None)
    }

    /// A sandbox tool for a caller a frontend admitted, with only the providers it may use.
    pub fn host_tool_admitted(&self, adapter: Arc<dyn Adapter>, template: &SessionConfig, admission: Admission) -> Option<ToolSpec> {
        self.host_tool_with(adapter, template, Some(admission))
    }

    fn host_tool_with(&self, adapter: Arc<dyn Adapter>, template: &SessionConfig, admission: Option<Admission>) -> Option<ToolSpec> {
        // A worker's outer harness runs on this host, so only an adapter that can launch it with
        // no native tools, extensions, MCP servers or tool configuration may offer this tool.
        let capabilities = adapter.capabilities();
        if !capabilities.host_tools || !capabilities.sandbox_only {
            return None;
        }
        let offered: Vec<(SandboxKind, String)> = provider::offered(&self.machine).into_iter()
            .filter(|(kind, _)| admission.as_ref().is_none_or(|admission| admission.kinds.as_ref().is_none_or(|kinds| kinds.contains(kind))))
            .collect();
        if offered.is_empty() {
            return None;
        }
        let available: Vec<String> = offered.iter().map(|(kind, describe)| format!("- {kind}: {describe}")).collect();
        let description = format!(
            "Run a task as a worker agent whose commands and file operations happen inside a sandbox; its model \
             calls stay on this host. Returns the worker's final message. With isolation (the workspace must be a \
             git repository) the worker works on an isolated checkout and the result carries `patch`, a unified \
             diff of its changes, while the workspace stays untouched. Without isolation the worker changes the \
             workspace itself.\nSandbox providers for this session:\n{}",
            available.join("\n")
        );
        let kinds: Vec<SandboxKind> = offered.into_iter().map(|(kind, _)| kind).collect();
        let admitted = admission.is_some();
        let (lock_options, approvals, check, cancel) = admission.as_ref().map_or((false, Approvals::AllowOnce, None, None), |admission| {
            (admission.lock_options, admission.approvals, admission.check.as_ref().map(Arc::clone), admission.cancel.clone())
        });
        let template = SessionConfig { host_tools: Vec::new(), ..template.clone() };
        let (journal, machine, events) = (Arc::clone(&self.journal), self.machine.clone(), self.events.clone());
        let task = Arc::new(Task { adapter, template, journal, machine, kinds: kinds.clone(), events, observer: self.observer.clone(), approvals, check, cancel, lock_options, admitted });
        let mut spec = ToolSpec::typed(TOOL, description, move |ctx: CallCtx, args: SandboxTaskArgs| {
            let task = Arc::clone(&task);
            async move {
                let result = task.execute(ctx, args).await?;
                Ok::<_, Error>(ToolOutput::text(serde_json::to_string(&result)?))
            }
        });
        spec.input_schema["properties"]["kind"]["enum"] = serde_json::json!(kinds);
        if lock_options && let Some(properties) = spec.input_schema.get_mut("properties").and_then(serde_json::Value::as_object_mut) {
            properties.remove("options");
        }
        Some(spec)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SandboxTaskArgs {
    task: String,
    kind: SandboxKind,
    #[serde(default)]
    options: SandboxOptions,
    #[serde(default)]
    isolation: bool,
    agent: Option<String>,
    model_role: Option<String>,
}

struct Task {
    adapter: Arc<dyn Adapter>,
    template: SessionConfig,
    journal: OpenJournal,
    machine: Machine,
    kinds: Vec<SandboxKind>,
    events: broadcast::Sender<SandboxEvent>,
    observer: Option<Observer>,
    approvals: Approvals,
    check: Option<Arc<dyn Fn(&CallCtx) -> Result<()> + Send + Sync>>,
    cancel: Option<Cancel>,
    lock_options: bool,
    /// An admitted run keeps nothing from the caller it does not own.
    admitted: bool,
}

impl Task {
    fn emit(&self, event: SandboxEvent) {
        if let Some(observer) = &self.observer { observer(event.clone()) }
        let _ = self.events.send(event);
    }

    async fn execute(&self, ctx: CallCtx, args: SandboxTaskArgs) -> Result<SandboxTaskResult> {
        if args.task.trim().is_empty() {
            return fail(Errc::InvalidArgument, "invalid arguments: task must not be empty");
        }
        // Authority is rechecked before anything starts, so a stale, delegated or changed
        // caller can never reach a provider.
        if let Some(check) = &self.check {
            check(&ctx)?;
        }
        self.check_cancel()?;
        // Rechecked here so no caller can reach a provider through a tool built for another launch.
        if !self.adapter.capabilities().sandbox_only {
            return fail(Errc::Unsupported, "this harness can't launch a sandbox-only worker");
        }
        if !self.kinds.contains(&args.kind) {
            return fail(Errc::NotFound, format!("no provider for sandbox kind `{}`", args.kind));
        }
        if self.lock_options && args.options != SandboxOptions::default() {
            return fail(Errc::PermissionDenied, "sandbox_task options aren't available in this session; the saved sandbox settings decide its access");
        }
        let run = NEXT_RUN.fetch_add(1, Ordering::Relaxed);
        let started = omgui_util::time::now_ms();
        let worker = format!("{}-sandbox-{started:x}-{run}", self.template.session_id);
        let (parent, workspace) = (self.template.session_id.clone(), self.template.cwd.clone());
        let (kind, task, isolated) = (args.kind, args.task.clone(), args.isolation);
        // A patch is applied to the parent workspace later, so record its original identity now.
        // A workspace that can't be isolated is still reported as a failed run.
        let identity = isolated.then(|| CheckoutIdentity::capture(&workspace)).transpose();
        let (identity, refused) = match identity {
            Ok(identity) => (identity, None),
            Err(error) => (None, Some(error)),
        };
        self.emit(SandboxEvent::Started(SandboxRun { run, parent, worker: worker.clone(), kind, task, isolated, workspace, identity }));
        if let Some(error) = refused {
            self.emit(SandboxEvent::Failed { run, error: error.to_string() });
            return Err(error);
        }
        let mut outcome = Outcome { task: self, run, done: false };
        let name = format!("omgui-sbx-{}-{started:x}-{run}", std::process::id());
        let result = self.work(name, worker, args, &ctx).await;
        outcome.done = true;
        self.emit(match &result {
            Ok(result) => SandboxEvent::Finished { run, final_message: result.final_message.clone(), patch: result.patch.clone() },
            Err(error) => SandboxEvent::Failed { run, error: error.to_string() },
        });
        result
    }

    /// The cancellation signal a caller closed before this run reached a provider.
    fn check_cancel(&self) -> Result<()> {
        if self.cancel.as_ref().is_some_and(Cancel::is_cancelled) {
            return fail(Errc::Cancelled, "the session that admitted this sandbox closed or rebound");
        }
        Ok(())
    }

    async fn interruptible<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        if let Some(mut cancel) = self.cancel.clone() {
            tokio::select! {
                biased;
                () = cancel.cancelled() => fail(Errc::Cancelled, "the session that admitted this sandbox closed or rebound"),
                result = work => result,
            }
        } else {
            work.await
        }
    }

    async fn work(&self, name: String, worker: String, args: SandboxTaskArgs, ctx: &CallCtx) -> Result<SandboxTaskResult> {
        self.check_cancel()?;
        if self.admitted {
            self.interruptible(provider::ensure_ready(&self.machine, args.kind)).await?;
        }
        let checkout = if args.isolation {
            let cwd = self.template.cwd.clone();
            Some(tokio::task::spawn_blocking(move || IsolatedCheckout::create(&cwd)).await
                .map_err(|e| Error::new(Errc::Io, format!("creating isolated checkout: {e}")))??)
        } else {
            None
        };
        let workspace = checkout.as_ref().map_or(self.template.cwd.as_path(), IsolatedCheckout::path);
        let spec = SandboxSpec { name, workspace: workspace.to_path_buf(), env: Vec::new(), options: args.options.clone() };
        self.check_cancel()?;
        if let Some(check) = &self.check { check(ctx)?; }
        // Docker completes its bounded create request before handling a normal cancellation,
        // so it removes the container only after daemon-side creation has finished.
        let start = provider::start(&self.machine, args.kind, spec);
        let mut sandbox = if matches!(args.kind, SandboxKind::Firecracker | SandboxKind::Vm) {
            self.interruptible(start).await?
        } else {
            start.await?
        };
        let (copied, channel) = (sandbox.mode == WorkspaceMode::Copied, sandbox.channel.take());
        let result = async {
            self.check_cancel()?;
            let channel = channel.ok_or_else(|| Error::new(Errc::Closed, "the sandbox stub disconnected"))?;
            let client = Arc::new(self.interruptible(async {
                tokio::time::timeout(std::time::Duration::from_secs(90), StubClient::connect(channel)).await
                    .map_err(|_| Error::new(Errc::Io, format!("{}: no sandbox stub handshake within 90 s", args.kind)))?
            }).await?);
            let base = if copied { Some(self.interruptible(sync::copy_in(&client, workspace)).await?) } else { None };
            let harness_dir = tempfile::tempdir()?;
            let final_message = self.run_worker(sandbox_tools(&client), &worker, harness_dir.path(), args).await?;
            self.check_cancel()?;
            if let Some(base) = &base {
                self.interruptible(sync::copy_out(&client, workspace, base)).await?;
            }
            self.interruptible(client.shutdown()).await?;
            let patch = checkout.as_ref().map(IsolatedCheckout::patch).transpose()?.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
            Ok::<_, Error>(SandboxTaskResult { session_id: worker, final_message, patch })
        }
        .await;
        let stopped = sandbox.stop().await;
        let closed = if let Some(checkout) = checkout {
            tokio::task::spawn_blocking(move || checkout.close()).await
                .map_err(|e| Error::new(Errc::Io, format!("removing isolated checkout: {e}")))?
        } else {
            Ok(())
        };
        stopped?;
        closed?;
        result
    }

    async fn run_worker(&self, tools: Vec<ToolSpec>, session_id: &str, harness_cwd: &Path, args: SandboxTaskArgs) -> Result<Option<String>> {
        let template = &self.template;
        self.check_cancel()?;
        let mut config = SessionConfig { session_id: session_id.to_owned(), cwd: harness_cwd.to_owned(), host_tools: tools, ..template.clone() };
        config.model_role = args.model_role.or(config.model_role);
        config.context = Some(match args.agent.or(template.context.clone()) {
            Some(extra) => format!("{PREAMBLE}\n\n{extra}"),
            None => PREAMBLE.to_owned(),
        });
        config.mcp_servers.clear();
        // The worker's harness must not run ordinary host tools or load host extensions/MCP/tool
        // configuration, whatever the caller's own launch allowed. Adapters that can't enforce
        // this refuse the launch instead of falling back to the caller's policy.
        config.sandbox_only = true;
        if self.admitted {
            // A worker admitted by a frontend gets no approval exemptions, event sinks or
            // private state from the caller's launch.
            config.allowed_tools.clear();
            config.delegated_commands = None;
            config.delegation_source_cwd = None;
            config.private_dir = None;
            config.usage_parent = None;
            config.session_events = None;
        }
        let (approvals, mut waiting) = mpsc::unbounded_channel();
        let writer = (self.journal)(session_id)?;
        let sink = Arc::new(ApprovalsSink { writer: Arc::clone(&writer), approvals });
        let session = self.adapter.start(config, sink).await?;
        let by = template.node.clone();
        let run = async {
            session.send(Prompt { text: args.task, by: by.clone(), ..Default::default() }).await?;
            session.wait_idle().await
        };
        let decided = match self.approvals {
            Approvals::AllowOnce => answer::ALLOW_ONCE,
            Approvals::Deny => answer::DENY,
        };
        let allow = async {
            while let Some(decision) = waiting.recv().await {
                session.answer(decision, Answer { values: vec![decided.to_owned()], reason: None, by: by.clone() }).await?;
            }
            Ok::<_, Error>(())
        };
        let result = match self.cancel.clone() {
            Some(mut cancel) => tokio::select! {
                result = run => result,
                result = allow => result,
                () = cancel.cancelled() => fail(Errc::Cancelled, "the session that admitted this sandbox closed or rebound"),
            },
            None => tokio::select! {
                result = run => result,
                result = allow => result,
            },
        };
        // A cancelled run still shuts its worker session down before the run reports its end.
        let shutdown = session.shutdown().await;
        result?;
        shutdown?;
        Ok(writer.with_dom(final_message))
    }
}

/// Ends a run that is dropped before its terminal event, so a cancelled call cannot leave a
/// permanently running row or an unreleased worker journal.
struct Outcome<'a> {
    task: &'a Task,
    run: u64,
    done: bool,
}

impl Drop for Outcome<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.task.emit(SandboxEvent::Failed { run: self.run, error: "the sandbox run was cancelled".into() });
        }
    }
}

struct ApprovalsSink {
    writer: Arc<SessionWriter>,
    approvals: mpsc::UnboundedSender<NodeId>,
}

impl PatchSink for ApprovalsSink {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        let patch = self.writer.commit_at(draft, ts)?;
        let touches_status = matches!(&patch.op, Op::Insert { kind: ElementKind::Decision, .. })
            || matches!(&patch.op, Op::Set { name, .. } if name == attr::STATUS);
        let waiting_approval = touches_status
            && self.writer.with_dom(|dom| dom.get(patch.node).is_some_and(|n| n.is_waiting_approval()));
        if waiting_approval {
            let _ = self.approvals.send(patch.node);
        }
        Ok(patch)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        self.writer.reconcile_text_at(node, update, ts)
    }
}

fn final_message(dom: &Dom) -> Option<String> {
    let assistant = |n: &&omgui_core::Node| {
        n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some(Role::Assistant.as_str()) && !n.is_thinking()
    };
    dom.iter().filter(assistant).last().map(|n| n.text.clone())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BashArgs {
    command: String,
    cwd: Option<String>,
    timeout_ms: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    limit: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    content: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    path: Option<String>,
}

fn tool<A, F, Fut>(client: &Arc<StubClient>, name: &str, description: &str, run: F) -> ToolSpec
where
    A: DeserializeOwned + JsonSchema + Send + 'static,
    F: Fn(Arc<StubClient>, A) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ToolOutput>> + Send + 'static,
{
    let client = Arc::clone(client);
    ToolSpec::typed(name, description, move |_: CallCtx, args: A| run(Arc::clone(&client), args))
}

fn sandbox_tools(client: &Arc<StubClient>) -> Vec<ToolSpec> {
    vec![
        tool(client, "sandbox_bash", "Runs a shell command inside the sandbox, in the workspace. Returns stdout, stderr and the exit code.", bash),
        tool(client, "sandbox_read", "Reads a file in the sandbox workspace.", |client, args: ReadArgs| async move {
            let script = args.limit.map_or_else(|| "cat -- \"$1\"".to_owned(), |limit| format!("head -c {limit} -- \"$1\""));
            let data = client.run(ExecRequest::shell(&script, &[&args.path])).await?;
            Ok::<_, Error>(ToolOutput::text(String::from_utf8_lossy(&data)))
        }),
        tool(client, "sandbox_write", "Writes a file in the sandbox workspace, creating parent directories.", |client, args: WriteArgs| async move {
            let len = args.content.len();
            let script = ExecRequest::shell(r#"mkdir -p -- "$(dirname -- "$1")" && cat > "$1""#, &[&args.path]);
            client.run(ExecRequest { stdin: Some(args.content.into_bytes()), ..script }).await?;
            Ok::<_, Error>(ToolOutput::text(format!("wrote {len} bytes to {}", args.path)))
        }),
        tool(client, "sandbox_list", "Lists a directory in the sandbox workspace.", |client, args: ListArgs| async move {
            let listing = client.run(ExecRequest::shell(r#"ls -Al -- "$1""#, &[args.path.as_deref().unwrap_or(".")])).await?;
            Ok::<_, Error>(ToolOutput::text(String::from_utf8_lossy(&listing)))
        }),
    ]
}

async fn bash(client: Arc<StubClient>, args: BashArgs) -> Result<ToolOutput> {
    let out = client.exec(ExecRequest { cwd: args.cwd, timeout_ms: args.timeout_ms, ..ExecRequest::shell(&args.command, &[]) }).await?;
    let mut text = String::new();
    for (name, bytes) in [("stdout", &out.stdout), ("stderr", &out.stderr)].into_iter().filter(|(_, b)| !b.is_empty()) {
        let cut = bytes.len().min(OUTPUT_LIMIT);
        let _ = writeln!(text, "<{name}>\n{}\n</{name}>", String::from_utf8_lossy(&bytes[..cut]));
        if cut < bytes.len() {
            let _ = writeln!(text, "[{name} cut at {OUTPUT_LIMIT} of {} bytes]", bytes.len());
        }
    }
    let _ = match (out.status.code, out.status.signal) {
        _ if out.status.timed_out => write!(text, "killed: timed out"),
        (Some(code), _) => write!(text, "exit code: {code}"),
        (None, Some(signal)) => write!(text, "killed by signal {signal}"),
        (None, None) => write!(text, "exit status unknown"),
    };
    Ok(ToolOutput::text(text))
}
