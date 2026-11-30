//! The `sandbox_task` host tool: a worker session on the host whose only tools are requests to a stub in a sandbox.

use crate::client::StubClient;
use crate::isolation::{IsolatedCheckout, PatchFile, patch_files};
use crate::proto::ExecRequest;
use crate::provider::{self, Machine, PeerLink, ProviderStatus, SandboxKind, SandboxOptions, SandboxSpec, WorkspaceMode};
use crate::sync;
use loa_contracts::harness::{Adapter, Answer, Prompt, SessionConfig};
use loa_contracts::tools::{CallCtx, ToolOutput, ToolSpec};
use loa_core::{DecisionKind, DecisionStatus, Dom, Draft, ElementKind, MessageKind, NodeId, Op, Patch, PatchSink, Role, answer, attr};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, mpsc};

/// Name of the host tool; it does not replace omp's own `task`.
pub const TOOL: &str = "sandbox_task";

/// Run numbers, unique in this process, so names of concurrent runs never collide.
static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

/// Harness tools that act on the host, switched off for a worker so everything it does goes through the sandbox.
const HOST_TOOLS_TO_DISABLE: &[&str] = &[
    "bash", "read", "write", "edit", "grep", "find", "glob", "ast_grep", "ast_edit", "eval", "lsp", "debug", "browser",
    "computer", "task", "fetch", "notebook", "ssh", "ask",
];

/// Most bytes of output returned to the model per stream.
const OUTPUT_LIMIT: usize = 64 * 1024;

/// Instructions every worker gets ahead of its task.
const PREAMBLE: &str = "You are working inside a sandbox. Use sandbox_bash, sandbox_read, sandbox_write and \
sandbox_list for every command and file operation; paths are relative to the workspace root. End with a short \
report of what you did.";

/// Sandbox settings, kept by the app as JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxConfig {
    /// Image used when a docker call names none; it needs a C library compatible with the host's.
    pub docker_image: String,
    pub docker_network: bool,
    /// Guest kernel and rootfs for Firecracker; the rootfs init runs `loa-sandbox-stub /workspace` on raw ttyS0.
    pub firecracker_kernel: Option<PathBuf>,
    pub firecracker_rootfs: Option<PathBuf>,
    /// Raw disk image for qemu, whose init runs the stub on the first serial port.
    pub vm_disk: Option<PathBuf>,
    pub vm_kernel: Option<PathBuf>,
    /// SSH hosts the agent may use. Empty: the hosts of `~/.ssh/config`.
    pub ssh_hosts: Vec<String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        let docker_image = "debian:stable-slim".into();
        Self { docker_image, docker_network: false, firecracker_kernel: None, firecracker_rootfs: None, vm_disk: None, vm_kernel: None, ssh_hosts: Vec::new() }
    }
}

impl SandboxConfig {
    /// Reads the settings; a missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Self> {
        Ok(loa_util::fs::read_optional(path)?.map(|bytes| serde_json::from_slice(&bytes)).transpose()?.unwrap_or_default())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        Ok(loa_util::fs::write_json_atomic(path, self)?)
    }
}

/// Opens the journal sink of a new, empty worker session; the app backs it with its session library.
pub type OpenJournal = Arc<dyn Fn(&str) -> Result<Arc<dyn PatchSink>> + Send + Sync>;

/// The worker's answer and, for an isolated run, a unified diff of its checkout to apply deliberately.
#[derive(Debug, Serialize, Deserialize)]
pub struct SandboxTaskResult {
    pub session_id: String,
    pub final_message: Option<String>,
    pub patch: Option<String>,
}

/// A `sandbox_task` call as it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxRun {
    pub run: u64,
    /// Session that called the tool.
    pub parent: String,
    /// The worker's session id.
    pub worker: String,
    pub kind: SandboxKind,
    pub task: String,
    pub isolated: bool,
    /// The workspace the task works on (the original, not the checkout).
    pub workspace: PathBuf,
}

/// What happens to `sandbox_task` calls, for the app to show.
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
        /// The isolated run's patch; `None` for runs on the workspace itself.
        patch: Option<String>,
        files: Vec<PatchFile>,
        /// Set once the patch was applied to the workspace.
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
    /// A patch that can still be applied.
    pub fn pending_patch(&self) -> Option<&str> {
        match &self.state {
            RunState::Finished { patch: Some(patch), applied: false, .. } if !patch.is_empty() => Some(patch),
            _ => None,
        }
    }
}

/// Runs in the order they started.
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

    /// Records that the run's patch was applied to its workspace.
    pub fn mark_applied(&mut self, run: u64) {
        if let Some(RunEntry { state: RunState::Finished { applied, .. }, .. }) = self.get_mut(run) {
            *applied = true;
        }
    }
}

/// What the app holds: the settings, the providers' machine and the run feed.
pub struct SandboxService {
    machine: Machine,
    journal: OpenJournal,
    events: broadcast::Sender<SandboxEvent>,
}

impl SandboxService {
    /// Finds the stub next to the app or on `PATH`; `journal` keeps the worker sessions on the host.
    pub fn new(config: SandboxConfig, journal: OpenJournal) -> Self {
        let machine = Machine { config, stub: provider::find_stub(), peers: None };
        Self { machine, journal, events: broadcast::channel(256).0 }
    }

    /// Uses this stub binary (`None`: there is none).
    pub fn with_stub(mut self, stub: Option<PathBuf>) -> Self {
        self.machine.stub = stub;
        self
    }

    /// Enables the peer provider.
    pub fn with_peers(mut self, peers: Arc<PeerLink>) -> Self {
        self.machine.peers = Some(peers);
        self
    }

    pub fn config(&self) -> &SandboxConfig { &self.machine.config }

    /// New settings apply to sessions started afterwards.
    pub fn set_config(&mut self, config: SandboxConfig) { self.machine.config = config; }

    /// The stub binary, for the peer side ([`crate::serve_stub`]).
    pub fn stub(&self) -> Option<&Path> { self.machine.stub.as_deref() }

    /// Every `sandbox_task` run of every session.
    pub fn subscribe(&self) -> broadcast::Receiver<SandboxEvent> { self.events.subscribe() }

    /// Checks every provider kind on this machine; owns what it needs, so it can run as a background task.
    pub fn probe(&self) -> impl Future<Output = Vec<ProviderStatus>> + Send + 'static {
        provider::probe(self.machine.clone())
    }

    /// The `sandbox_task` tool for a new session, whose worker runs on `adapter` with `template`'s settings in
    /// `template.cwd`; `None` when no provider can run here.
    pub fn host_tool(&self, adapter: Arc<dyn Adapter>, template: &SessionConfig) -> Option<ToolSpec> {
        let offered = provider::offered(&self.machine);
        if offered.is_empty() {
            return None;
        }
        let available: Vec<String> = offered.iter().map(|(kind, describe)| format!("- {kind}: {describe}")).collect();
        let description = format!(
            "Run a task as a worker agent whose commands and file operations happen inside a sandbox; its model \
             calls stay on this host. Returns the worker's final message. With isolation (the workspace must be a \
             git repository) the worker works on an isolated checkout and the result carries `patch`, a unified \
             diff of its changes, while the workspace stays untouched. Without isolation the worker changes the \
             workspace itself.\nSandboxes available here:\n{}",
            available.join("\n")
        );
        let kinds: Vec<SandboxKind> = offered.into_iter().map(|(kind, _)| kind).collect();
        // The worker gets the sandbox tools instead; nothing of the parent's host tools may reach it.
        let template = SessionConfig { host_tools: Vec::new(), ..template.clone() };
        let (journal, machine, events) = (Arc::clone(&self.journal), self.machine.clone(), self.events.clone());
        let task = Arc::new(Task { adapter, template, journal, machine, kinds: kinds.clone(), events });
        let mut spec = ToolSpec::typed(TOOL, description, move |_: CallCtx, args: SandboxTaskArgs| {
            let task = Arc::clone(&task);
            async move {
                let result = task.execute(args).await?;
                Ok::<_, Error>(ToolOutput::text(serde_json::to_string(&result)?))
            }
        });
        // Only the kinds this machine runs are offered.
        spec.input_schema["properties"]["kind"]["enum"] = serde_json::json!(kinds);
        Some(spec)
    }
}

/// One sandbox task's arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SandboxTaskArgs {
    /// Complete instructions for the worker
    task: String,
    kind: SandboxKind,
    #[serde(default)]
    options: SandboxOptions,
    /// Work on an isolated checkout and return a patch
    #[serde(default)]
    isolation: bool,
    /// Instructions of the agent the worker plays
    agent: Option<String>,
    model_role: Option<String>,
}

/// One session's `sandbox_task`. The adapter, credentials and journal never enter a [`SandboxSpec`].
struct Task {
    adapter: Arc<dyn Adapter>,
    template: SessionConfig,
    journal: OpenJournal,
    machine: Machine,
    kinds: Vec<SandboxKind>,
    events: broadcast::Sender<SandboxEvent>,
}

impl Task {
    fn emit(&self, event: SandboxEvent) {
        // No receiver only means nobody is watching.
        let _ = self.events.send(event);
    }

    async fn execute(&self, args: SandboxTaskArgs) -> Result<SandboxTaskResult> {
        if args.task.trim().is_empty() {
            return fail(Errc::InvalidArgument, "invalid arguments: task must not be empty");
        }
        if !self.kinds.contains(&args.kind) {
            return fail(Errc::NotFound, format!("no provider for sandbox kind `{}`", args.kind));
        }
        let run = NEXT_RUN.fetch_add(1, Ordering::Relaxed);
        // With the start time, ids stay unique across app restarts, where run numbers start over.
        let started = loa_util::time::now_ms();
        let worker = format!("{}-sandbox-{started:x}-{run}", self.template.session_id);
        let (parent, workspace) = (self.template.session_id.clone(), self.template.cwd.clone());
        let (kind, task, isolated) = (args.kind, args.task.clone(), args.isolation);
        self.emit(SandboxEvent::Started(SandboxRun { run, parent, worker: worker.clone(), kind, task, isolated, workspace }));
        // Names containers and remote directories: unique across processes and machines sharing a daemon or host.
        let name = format!("loa-sbx-{}-{started:x}-{run}", std::process::id());
        let result = self.work(name, worker, args).await;
        self.emit(match &result {
            Ok(result) => SandboxEvent::Finished { run, final_message: result.final_message.clone(), patch: result.patch.clone() },
            Err(error) => SandboxEvent::Failed { run, error: error.to_string() },
        });
        result
    }

    /// Runs the worker and always stops its sandbox, including on worker errors.
    async fn work(&self, name: String, worker: String, args: SandboxTaskArgs) -> Result<SandboxTaskResult> {
        let checkout = if args.isolation { Some(IsolatedCheckout::create(&self.template.cwd)?) } else { None };
        let workspace = checkout.as_ref().map_or(self.template.cwd.as_path(), IsolatedCheckout::path);
        // Never inherit the host adapter's env, which can hold API keys.
        let spec = SandboxSpec { name, workspace: workspace.to_path_buf(), env: Vec::new(), options: args.options.clone() };
        let mut sandbox = provider::start(&self.machine, args.kind, spec).await?;
        let (copied, channel) = (sandbox.mode == WorkspaceMode::Copied, sandbox.channel.take());
        let result = async {
            let channel = channel.ok_or_else(|| Error::new(Errc::Closed, "the sandbox stub disconnected"))?;
            let client = Arc::new(StubClient::connect(channel).await?);
            if copied {
                sync::copy_in(&client, workspace).await?;
            }
            // The harness needs a host cwd that shows nothing of the host or the checkout.
            let harness_dir = tempfile::tempdir()?;
            let final_message = self.run_worker(sandbox_tools(&client), &worker, harness_dir.path(), args).await?;
            if copied {
                sync::copy_out(&client, workspace).await?;
            }
            client.shutdown().await?;
            let patch = checkout.as_ref().map(IsolatedCheckout::patch).transpose()?.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
            Ok::<_, Error>(SandboxTaskResult { session_id: worker, final_message, patch })
        }
        .await;
        let stopped = sandbox.stop().await;
        let result = result?;
        stopped.map(|()| result)
    }

    /// Runs the worker session `session_id` to the end of its first turn and returns its final message. It keeps
    /// the template's host settings, gets `tools` instead of host tools and MCP servers, and runs in `harness_cwd`.
    async fn run_worker(&self, tools: Vec<ToolSpec>, session_id: &str, harness_cwd: &Path, args: SandboxTaskArgs) -> Result<Option<String>> {
        let template = &self.template;
        let mut config = SessionConfig { session_id: session_id.to_owned(), cwd: harness_cwd.to_owned(), host_tools: tools, ..template.clone() };
        config.model_role = args.model_role.or(config.model_role);
        config.context = Some(match args.agent.or(template.context.clone()) {
            Some(extra) => format!("{PREAMBLE}\n\n{extra}"),
            None => PREAMBLE.to_owned(),
        });
        config.mcp_servers.clear();
        for tool in HOST_TOOLS_TO_DISABLE {
            if !config.disabled_tools.iter().any(|t| t == tool) {
                config.disabled_tools.push((*tool).to_owned());
            }
        }
        let (approvals, mut waiting) = mpsc::unbounded_channel();
        let mirror = Arc::new(Mirror { inner: (self.journal)(session_id)?, dom: Mutex::new(Dom::new()), approvals });
        let session = self.adapter.start(config, Arc::clone(&mirror) as Arc<dyn PatchSink>).await?;
        let by = template.node.clone();
        let run = async {
            session.send(Prompt { text: args.task, attachments: Vec::new(), by: by.clone() }).await?;
            session.wait_idle().await
        };
        // The mirror keeps the sender, so this only ends on a failed answer.
        let allow = async {
            while let Some(decision) = waiting.recv().await {
                session.answer(decision, Answer { values: vec![answer::ALLOW_ONCE.to_owned()], reason: None, by: by.clone() }).await?;
            }
            Ok::<_, Error>(())
        };
        let result = tokio::select! {
            result = run => result,
            result = allow => result,
        };
        let shutdown = session.shutdown().await;
        result?;
        shutdown?;
        Ok(final_message(&mirror.dom.locked()))
    }
}

/// Forwards commits to the journal and keeps a copy of the DOM for the final message. Approvals the worker's
/// harness raises go to `approvals`: nobody watches a worker, and its tools only reach the approved sandbox.
struct Mirror {
    inner: Arc<dyn PatchSink>,
    dom: Mutex<Dom>,
    approvals: mpsc::UnboundedSender<NodeId>,
}

impl PatchSink for Mirror {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        // Held across the commit so patches reach the mirror in sequence.
        let mut dom = self.dom.locked();
        let patch = self.inner.commit_at(draft, ts)?;
        dom.apply(&patch)?;
        let touches_status = matches!(&patch.op, Op::Insert { kind: ElementKind::Decision, .. })
            || matches!(&patch.op, Op::Set { name, .. } if name == attr::STATUS);
        let waiting_approval = touches_status
            && dom.get(patch.node).is_some_and(|n| {
                n.kind == ElementKind::Decision
                    && n.str_attr(attr::KIND) == Some(DecisionKind::Approval.as_str())
                    && n.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str())
            });
        if waiting_approval {
            let _ = self.approvals.send(patch.node);
        }
        Ok(patch)
    }
}

/// The text of the last assistant message that isn't thinking.
fn final_message(dom: &Dom) -> Option<String> {
    let assistant = |n: &&loa_core::Node| {
        n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some(Role::Assistant.as_str()) && n.str_attr(attr::KIND) != Some(MessageKind::Thinking.as_str())
    };
    dom.iter().filter(assistant).last().map(|n| n.text.clone())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BashArgs {
    /// Script for /bin/sh -c (cmd /C on Windows)
    command: String,
    /// Directory relative to the workspace
    cwd: Option<String>,
    timeout_ms: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    /// Most bytes to read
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
    /// Defaults to the workspace root
    path: Option<String>,
}

/// A tool answered by the stub behind `client`.
fn tool<A, F, Fut>(client: &Arc<StubClient>, name: &str, description: &str, run: F) -> ToolSpec
where
    A: DeserializeOwned + JsonSchema + Send + 'static,
    F: Fn(Arc<StubClient>, A) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ToolOutput>> + Send + 'static,
{
    let client = Arc::clone(client);
    ToolSpec::typed(name, description, move |_: CallCtx, args: A| run(Arc::clone(&client), args))
}

/// The `sandbox_*` tools, each one request to the stub behind `client`.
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
