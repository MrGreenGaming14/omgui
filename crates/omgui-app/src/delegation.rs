pub(crate) mod admission;
#[doc(hidden)]
pub mod child_decisions;
mod checkout;
mod launch_review;
mod resources;
pub(crate) use resources::Route;
#[doc(hidden)]
pub mod session_tools;

use checkout::Checkout;
use crate::jam;
mod runtime;
pub(crate) mod sessions;
pub(crate) use runtime::Orchestration;
pub use runtime::OrchestrationEvent;
pub(crate) use runtime::{Runtime, Effects};
use sessions::{Change, Spawn, SpawnStart};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts_base::delegation::{AccessLevel, check_delegation_limits, mode_access};
use omgui_contracts_harness::{Feature, LaunchReviewFile, Prompt, SessionConfig, UsageParent, same_launch_review};
use omgui_contracts_base::tools::{CallCtx, ToolOutput, ToolSpec, supports_session_subagent};
pub use omgui_contracts_base::tools::interop_tool;
use omgui_core::schema::native_attr;
use omgui_core::{CallStatus, Dom, Draft, ElementKind, JobKind, JobStatus, MessageKind, Node, NodeId, PatchSink, Role, TurnStatus, Value, attr};
use omgui_mcp::HttpHost;
use omgui_settings::app::InteropSettings;
use omgui_settings::models::selector::{Selector, THINKING_LEVELS};
use omgui_util::{LockExt, time::now_ms};
use omgui_util::workload::{Owner, track};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use tokio::sync::{mpsc, oneshot, watch};

/// Whether the orchestration layer raised this card and answers it itself, independent of the
/// session's harness binding. A closing binding must leave such a decision alone.
pub(crate) fn owns_decision(node: &Node) -> bool {
    node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID).is_some_and(|request| {
        matches!(request, launch_review::REQUEST | child_decisions::QUESTION_REQUEST)
            || request.starts_with(jam::incidents::REQUEST_PREFIX)
    })
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Isolation { #[default] Shared, Worktree }

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode { #[default] Wait, Async }

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[doc(hidden)]
pub struct Delegate {
    pub task: String,
    pub harness: String,
    pub title: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub role: Option<String>,
    /// Access to grant the child: `read-only`, `ask` (every action asks), `edits` (file reads and writes
    /// inside the child's workspace are pre-approved; anything else asks) or `full` (edits plus the
    /// configured build/test commands, which run the repository's own code with your OS privileges; an
    /// allow-listed npx runner may download its package from npm when it isn't installed locally).
    pub access: Option<String>,
    /// Absolute working folder in the caller's Git checkout or a registered worktree. Shared isolation only.
    pub cwd: Option<String>,
    #[serde(default)]
    pub isolation: Isolation,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub answer_by: child_decisions::AnswerBy,
    pub timeout_ms: Option<u64>,
    pub request_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[doc(hidden)]
pub struct Subagent {
    task: String,
    title: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    role: Option<String>,
    /// Maximum child access: `read-only`, `ask`, `edits`, or `full`, limited by the caller and adapter.
    access: Option<String>,
    /// Absolute working folder in the caller's Git checkout or a registered worktree. Shared isolation only.
    cwd: Option<String>,
    #[serde(default)]
    isolation: Isolation,
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    answer_by: child_decisions::AnswerBy,
    timeout_ms: Option<u64>,
    request_id: Option<String>,
}

impl Subagent {
    fn for_harness(self, harness: String) -> Delegate {
        let Self { task, title, model, effort, role, access, cwd, isolation, mode, answer_by, timeout_ms, request_id } = self;
        Delegate { harness, task, title, model, effort, role, access, cwd, isolation, mode, answer_by, timeout_ms, request_id }
    }
}

enum Launch<'a> {
    Call(&'static str),
    Resume(&'a str, NodeId),
    Graph,
}

#[derive(Clone, Debug)]
pub enum Operation { Info, Capabilities, Workload, Delegate(Delegate), Subagent(Subagent), Status(String), Observe(String), Acknowledge { id: String, snapshot: Json, status: watch::Receiver<Json>, delivery: Arc<Mutex<Delivery>> }, Cancel(String), Answer(child_decisions::Args), Question(child_decisions::QuestionArgs), Session(session_tools::Operation), Jam(jam::Op), Wake(String, Arc<Mutex<Delivery>>), LaunchReview(String) }

pub type Outcome = Result<(String, watch::Receiver<Json>, Arc<Mutex<Delivery>>), &'static str>;

/// A delegated child's status updates and result delivery, for a tool that waits on it outside the app loop.
pub type Observation = (watch::Receiver<Json>, Arc<Mutex<Delivery>>);

#[derive(Clone, Debug)]
pub enum Reply { Info(Result<Json, &'static str>), Capabilities(Json), Workload(Result<Json, &'static str>), Delegate(Outcome), Status(Result<Json, &'static str>), Observe(Result<Observation, &'static str>), Acknowledged(Json), Cancel(Result<Json, &'static str>), Answer(Result<Json, &'static str>), Question(Result<Json, &'static str>), Session(Result<session_tools::Answer, &'static str>), Jam(Result<String, String>) }


#[derive(Clone, Debug)]
pub struct Request {
    pub session: String,
    pub operation: Operation,
    pub reply: Arc<Mutex<Option<oneshot::Sender<Reply>>>>,
    pub retries: u8,
}

impl Request {
    fn reply(&self, value: Reply) -> bool {
        self.reply.locked().take().is_some_and(|reply| reply.send(value).is_ok())
    }

    fn has_listener(&self) -> bool {
        self.reply.locked().as_ref().is_some_and(|reply| !reply.is_closed())
    }
}

pub struct Child {
    parent: String,
    job: NodeId,
    writer: ParentJournal,
    pub status: watch::Sender<Json>,
    delivery: Arc<Mutex<Delivery>>,
    queued_delegate: bool,
    answer_by: child_decisions::AnswerBy,
    opening_send: bool,
    pub follow_up: bool,
    previous_turn: Option<NodeId>,
    announced: HashSet<NodeId>,
    pub question: Option<(NodeId, Request)>,
    board_join: Option<(String, String)>,
}

pub struct PendingResult { id: String, delivery: Arc<Mutex<Delivery>> }

pub(crate) struct Interop {
    pub host: Option<Arc<HttpHost>>,
    resources: Option<resources::Resources>,
    callers: HashMap<String, CallCtx>,
    send: mpsc::Sender<Request>,
    pub(crate) starting: Option<String>,
    cancelled_start: HashSet<String>,
    pub live: HashMap<String, Child>,
    pub idle: HashMap<String, Child>,
    pub pending: HashMap<String, VecDeque<PendingResult>>,
    launches: HashMap<String, launch_review::Pending>,
    session_tools: session_tools::State,
}

impl Interop {
    fn new(send: mpsc::Sender<Request>, data: &Path) -> Self {
        Self { host: None, resources: resources::Resources::configured(data), callers: Default::default(), send, starting: None, cancelled_start: HashSet::new(), live: HashMap::new(), idle: HashMap::new(), pending: HashMap::new(), launches: HashMap::new(), session_tools: Default::default() }
    }

    fn child(&self, id: &str) -> Option<&Child> {
        self.live.get(id).or_else(|| self.idle.get(id))
    }

    fn owns_opening(&self, parent: &str, id: &str, delivery: &Arc<Mutex<Delivery>>) -> bool {
        // Follow-ups replace Child.delivery but never own a second opening notice.
        self.child(id).is_none_or(|child| child.parent == parent && (child.follow_up || Arc::ptr_eq(&child.delivery, delivery)))
    }

    fn with_job<T>(&self, writer: &SessionWriter, parent: &str, id: &str, read: impl FnOnce(&Dom, &Node) -> Option<T>) -> Option<T> {
        // Node IDs are local to one journal. Reopened sessions may only have the durable record.
        let child = self.child(id).filter(|child| child.parent == parent
            && matches!(&child.writer, ParentJournal::Open(open) if std::ptr::eq(open.as_ref(), writer)));
        writer.with_dom(|dom| {
            let job = child.and_then(|child| dom.get(child.job))
                .filter(|job| is_delegation(job) && job.str_attr(attr::SESSION) == Some(id))
                .or_else(|| task_job(dom, id))?;
            read(dom, job)
        })
    }

    fn acknowledge_pending(&mut self, parent: &str, id: &str) {
        let Some(pending) = self.pending.get_mut(parent) else { return };
        // Only the opening completion or the timeout handoff can enqueue, never both.
        if let Some(index) = pending.iter().position(|result| result.id == id)
            && let Some(result) = pending.remove(index)
        {
            *result.delivery.locked() = Delivery::Acknowledged;
        }
        if pending.is_empty() { self.pending.remove(parent); }
    }
}

pub fn response(value: Json) -> ToolOutput { ToolOutput::text(value.to_string()) } // lint:allow MCP tool response payload
pub fn problem(code: &str) -> ToolOutput {
    let detail = match code {
        "too_many_children" => Some("An app delegation limit is full. Wait for a delegated task to finish, stop one of your children, or review the limits in Settings → Interop. These limits do not count native omp task workers."),
        "too_many_children_disabled" => Some("New delegated children are disabled by a zero limit in Settings → Interop."),
        "target_interop_restricted" => Some("This harness cannot safely be used as an interop target. Choose a target listed by interop_capabilities."),
        "target_access_unsupported" => Some("This harness cannot enforce a delegation level at or below the requested access. Check interop_capabilities for available targets and levels."),
        _ => None,
    };
    let value = match detail {
        Some(message) => json!({"code":code, "message":message}),
        None => json!({"code":code}),
    };
    ToolOutput::error(value.to_string())
}

pub async fn submit(send: mpsc::Sender<Request>, session: String, operation: Operation) -> Option<Reply> {
    let (reply, recv) = oneshot::channel();
    let request = Request { session, operation, reply: Arc::new(Mutex::new(Some(reply))), retries: 0 };
    send.try_send(request).ok()?;
    recv.await.ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery { Waiting, Wake, Acknowledged }

#[derive(Clone, Debug)]
pub struct DelegatedSend(pub Option<Arc<Mutex<Delivery>>>);

pub fn working(id: &str) -> Json { json!({"id": id, "status": "working"}) }

const HOST_CAPACITY: &str = "host_capacity";

fn queued(id: &str, reason: &str) -> Json { json!({"id": id, "status": "queued", "reason": reason}) }

fn launch_wait_reason(app: &mut Runtime) -> Option<&'static str> {
    let memory_pressure = app.state.admission.should_defer();
    if !app.state.admission.has_task_room(admission::SESSION_TASKS) { Some(HOST_CAPACITY) }
    else { memory_pressure.then_some("memory_pressure") }
}

fn show_queued(app: &Runtime, id: &str, reason: &str) {
    if let Some(child) = app.state.interop.live.get(id) {
        child.status.send_if_modified(|status| {
            if status["reason"].as_str() == Some(reason) { return false; }
            *status = queued(id, reason);
            true
        });
    }
}

fn unsettled(id: &str, status: &Json) -> Json {
    if status["status"] == "queued" { status.clone() } else { working(id) }
}

pub fn terminal(result: &Json) -> bool { matches!(result["status"].as_str(), Some("done" | "failed" | "cancelled" | "detached")) }

#[doc(hidden)]
pub async fn delegate_result(send: mpsc::Sender<Request>, parent: String, id: String, mut status: watch::Receiver<Json>, delivery: Arc<Mutex<Delivery>>, mode: Mode, timeout: Duration) -> Json {
    if matches!(mode, Mode::Async) {
        let current = status.borrow();
        if terminal(&current) {
            *delivery.locked() = Delivery::Acknowledged;
            return current.clone();
        }
        return unsettled(&id, &current);
    }
    let result = tokio::time::timeout(timeout, status.wait_for(|value| {
        terminal(value) || value["status"] == "waiting_for_input"
    })).await.ok().and_then(Result::ok).map(|value| value.clone());
    let result = result.unwrap_or_else(|| unsettled(&id, &status.borrow()));
    if terminal(&result) {
        *delivery.locked() = Delivery::Acknowledged;
        return result;
    }
    // The app serializes the timeout handoff with finish. Flipping the bit
    // here instead would let both paths enqueue the same opening result.
    let request = Request { session: parent, operation: Operation::Wake(id.clone(), delivery), reply: Default::default(), retries: 0 };
    // Hand off even if the ordinary tool queue is full, without extending the caller's wait.
    if let Err(mpsc::error::TrySendError::Full(request)) = send.try_send(request) {
        tokio::spawn(async move { let _ = send.send(request).await; });
    }
    result
}

/// How long [`task_wait`] waits when the call supplies no timeout: ten minutes, never more than 25.
pub fn wait_timeout(timeout_ms: Option<u64>) -> Duration {
    Duration::from_millis(timeout_ms.unwrap_or(600_000).min(1_500_000))
}

/// Waits outside the app loop for a delegated child to finish or need input, then acknowledges its result.
#[doc(hidden)]
pub async fn task_wait(send: mpsc::Sender<Request>, parent: String, id: String, mut status: watch::Receiver<Json>, delivery: Arc<Mutex<Delivery>>, timeout: Duration) -> Result<Json, &'static str> {
    let settled = |value: &Json| terminal(value) || value["status"] == "waiting_for_input";
    let current = status.borrow_and_update().clone();
    let result = if settled(&current) {
        current
    } else {
        let result = tokio::time::timeout(timeout, status.wait_for(settled)).await
            .ok().and_then(Result::ok).map(|value| value.clone());
        let Some(result) = result else { return Ok(unsettled(&id, &status.borrow())) };
        result
    };
    // A wait that did not finish leaves an owed Wake owed, and its notice arrives once the parent is idle.
    // A terminal result is acknowledged only when the app handles the acknowledgement while this call still
    // listens, and only if the child's status has not moved since it was observed; otherwise the notice stays owed.
    if !terminal(&result) { return Ok(result); }
    match submit(send, parent, Operation::Acknowledge { id, snapshot: result.clone(), status, delivery }).await {
        Some(Reply::Acknowledged(value)) => Ok(value),
        _ => Ok(result),
    }
}

async fn launch_tool(send: mpsc::Sender<Request>, ctx: CallCtx, operation: Operation, mode: Mode, timeout_ms: Option<u64>) -> ToolOutput {
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(45_000).min(45_000));
    match submit(send.clone(), ctx.session_id.clone(), operation).await {
        Some(Reply::Delegate(Ok((id, status, delivery)))) => {
            response(delegate_result(send, ctx.session_id, id, status, delivery, mode, timeout).await)
        }
        Some(Reply::Delegate(Err(code))) => problem(code),
        _ => problem("interop_busy"),
    }
}

/// Binds the interop tools to the request queue that will enforce caller policy.
pub fn tool_specs(requests: &mpsc::Sender<Request>) -> Vec<ToolSpec> {
        let send = requests.clone();
        let info = ToolSpec::typed("session_info", "Read the calling session's identity, harness, approval mode, effective caller access and parent.", move |ctx, _: NoArgs| {
            let send = send.clone();
            async move { Ok(match submit(send, ctx.session_id, Operation::Info).await {
                Some(Reply::Info(Ok(value))) => response(value),
                Some(Reply::Info(Err(code))) => problem(code),
                _ => problem("interop_busy"),
            }) }
        }).read_only();
        let send = requests.clone();
        let caps = ToolSpec::typed("interop_capabilities", "List available delegation targets, known models and grantable access.", move |ctx, _: NoArgs| {
            let send = send.clone();
            async move {
                let result = submit(send, ctx.session_id, Operation::Capabilities).await;
                Ok(match result {
                    Some(Reply::Capabilities(value)) if value.get("code").is_some() => ToolOutput::error(value.to_string()),
                    Some(Reply::Capabilities(value)) => response(value),
                    _ => problem("interop_busy"),
                })
            }
        }).read_only();
        let send = requests.clone();
        let workload = ToolSpec::typed("workload_status", "Read current memory pressure, the largest workload's memory charge and the background launch queue.", move |ctx, _: NoArgs| {
            let send = send.clone();
            async move { Ok(match submit(send, ctx.session_id, Operation::Workload).await {
                Some(Reply::Workload(Ok(value))) => response(value),
                Some(Reply::Workload(Err(code))) => problem(code),
                _ => problem("interop_busy"),
            }) }
        }).read_only();
        let send = requests.clone();
        let delegate = ToolSpec::typed("delegate", "Start an independent child session with an explicitly selected harness. Optional `cwd` selects an absolute folder in the caller's Git checkout or a registered worktree of the same repository; it cannot be combined with `isolation: worktree`. Use interop_capabilities to see target access. Set answer_by to parent to receive the child's questions. For Antigravity, `read-only` pre-approves safe workspace reads and refuses edits, commands and MCP calls. Access `edits` pre-approves workspace reads and writes; `full` also runs allowed build and test commands with your OS privileges. An allow-listed npx runner may download its package.", move |ctx, args: Delegate| {
            let (mode, timeout) = (args.mode.clone(), args.timeout_ms);
            let send = send.clone();
            async move { Ok(launch_tool(send, ctx, Operation::Delegate(args), mode, timeout).await) }
        });
        let send = requests.clone();
        let subagent = ToolSpec::typed("subagent", "Start a worker on your current harness, if that harness supports restricted child sessions. Use this for ordinary subagent work; use delegate to explicitly start an independent session. Set mode to async to return the child ID immediately, or answer_by to parent to receive the child's questions.", move |ctx, args: Subagent| {
            let (mode, timeout) = (args.mode.clone(), args.timeout_ms);
            let send = send.clone();
            async move { Ok(launch_tool(send, ctx, Operation::Subagent(args), mode, timeout).await) }
        });
        let send = requests.clone();
        let status = ToolSpec::typed("task_status", "Read a delegated task’s status and acknowledge its result when it finishes.", move |ctx, args: TaskId| {
            let send = send.clone();
            async move { Ok(match submit(send, ctx.session_id, Operation::Status(args.id)).await {
                Some(Reply::Status(Ok(value))) => response(value),
                Some(Reply::Status(Err(code))) => problem(code),
                _ => problem("interop_busy"),
            }) }
        }).read_only();
        let send = requests.clone();
        let wait = ToolSpec::typed("task_wait", "Wait for a task you delegated to finish or need input, up to the timeout, and return its result. Returns working if it is still running when the wait ends. The default timeout is 10 minutes and the cap is 25 minutes.", move |ctx, args: TaskWait| {
            let send = send.clone();
            async move {
                let timeout = wait_timeout(args.timeout_ms);
                let parent = ctx.session_id;
                Ok(match submit(send.clone(), parent.clone(), Operation::Observe(args.id.clone())).await {
                    Some(Reply::Observe(Ok((status, delivery)))) => match task_wait(send, parent, args.id, status, delivery, timeout).await {
                        Ok(value) => response(value),
                        Err(code) => problem(code),
                    },
                    Some(Reply::Observe(Err(code))) => problem(code),
                    _ => problem("interop_busy"),
                })
            }
        }).read_only();
        let send = requests.clone();
        let cancel = ToolSpec::typed("task_cancel", "Interrupt and close a task you delegated, including its descendants.", move |ctx, args: TaskId| {
            let send = send.clone();
            async move { Ok(match submit(send, ctx.session_id, Operation::Cancel(args.id)).await {
                Some(Reply::Cancel(Ok(value))) => response(value),
                Some(Reply::Cancel(Err(code))) => problem(code),
                _ => problem("interop_busy"),
            }) }
        }).destructive();
        let mut tools = vec![info, caps, workload, subagent, delegate, status, wait, cancel, child_decisions::spec(requests)];
        tools.extend(session_tools::specs(requests));
        tools.extend(jam::specs(requests));
        tools
    }

impl Interop {
    pub fn tools(&self) -> Vec<ToolSpec> { tool_specs(&self.send) }

    pub fn session_tools(&self, harness: &str) -> Vec<ToolSpec> {
        let mut tools = self.tools();
        if !supports_session_subagent(harness) { tools.retain(|tool| tool.name != "subagent"); }
        tools
    }

    pub fn delegated_tools(&self, harness: &str) -> Vec<ToolSpec> {
        let mut tools = self.session_tools(harness);
        tools.push(child_decisions::question_spec(&self.send));
        tools
    }

    fn register(&mut self, config: &mut SessionConfig, harness: &str, capabilities: &omgui_contracts_harness::Capabilities, parent: Option<String>) {
        let approval_mode = config.delegated_access.map(|access| access.as_str().to_owned()).or_else(|| config.approval_mode.clone());
        // omp's root RPC session keeps `set_host_tools` tools to itself, so a main omp session reaches interop
        // through the `loa` MCP server instead; delegated omp children keep the host tools they already had.
        let mcp = capabilities.mcp_servers
            || harness == "omp" && config.delegated_access.is_none() && capabilities.has(Feature::McpPluginDirs);
        let ctx = CallCtx {
            session_id: config.session_id.clone(),
            harness: Some(harness.to_owned()),
            approval_mode,
            parent,
            mcp,
        };
        self.callers.insert(ctx.session_id.clone(), ctx.clone());
        if mcp && let Some(host) = &self.host {
            host.forget(&ctx.session_id);
            config.mcp_servers.push(host.spec("loa", "loa", &host.token(ctx)));
            config.allowed_tools.extend(self.tools().into_iter()
                .filter(|tool| tool.read_only)
                .map(|tool| format!("mcp__loa__{}", tool.name)));
        }
    }

    fn forget(&mut self, session: &str) {
        self.callers.remove(session);
        if let Some(resources) = &mut self.resources { resources.forget(session); }
        if let Some(host) = &self.host { host.forget(session); }
    }

}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskId { id: String }

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskWait { id: String, timeout_ms: Option<u64> }

pub fn source_access(mode: Option<&str>, harness: &str, dom: &Dom) -> AccessLevel {
    use AccessLevel::ReadOnly;
    let Some(root) = dom.root() else { return ReadOnly; };
    if root.attr(attr::MODE).is_some() && root.str_attr(attr::MODE) != Some("normal") { return ReadOnly; }
    if root.attr(attr::DELEGATED_ACCESS).is_some() {
        if !root.int_attr(attr::PARENT_CALL).is_some_and(|call| call > 0)
            || !root.str_attr(attr::PARENT_SESSION).is_some_and(|parent| !parent.is_empty())
        { return ReadOnly; }
        return root.str_attr(attr::DELEGATED_ACCESS).and_then(|access| AccessLevel::parse(access).ok()).unwrap_or(ReadOnly);
    }
    // A fork has a parent session but is not a delegation. Incomplete delegation
    // lineage, on the other hand, must not fall back to the user's broader mode.
    if root.attr(attr::PARENT_CALL).is_some() || (root.attr(attr::PARENT_SESSION).is_some() && root.attr(attr::FORKED_AT).is_none()) { return ReadOnly; }
    mode_access(harness, mode)
}

#[doc(hidden)]
pub(crate) fn caller_access(app: &Runtime, id: &str, config: Option<&omgui_settings::app::Config>) -> Result<AccessLevel, &'static str> {
    let caller = app.state.interop.callers.get(id).cloned().ok_or("parent_not_active")?;
    let harness = caller.harness.as_deref().ok_or("parent_not_active")?;
    let session = app.sessions().get(id).ok_or("parent_not_active")?;
    let live = session.live_harness().filter(|live| live.harness() == harness).ok_or("parent_not_active")?;
    let policy = &config.filter(|config| config.interop.inject(harness)).ok_or("interop_disabled")?.interop;
    if app.handle.adapter(harness).is_none_or(|adapter| adapter.interop_restriction().is_some()) {
        return Err("interop_disabled");
    }
    let mode = live_caller_mode(live.as_ref(), &caller, policy);
    Ok(session.with_journal(|dom| source_access(mode.as_deref(), harness, dom)))
}

fn live_caller_mode(live: &dyn omgui_contracts_harness::HarnessSession, caller: &CallCtx, policy: &InteropSettings) -> Option<String> {
    let harness = caller.harness.as_deref()?;
    match harness {
        "omp" => caller.approval_mode.clone(),
        "antigravity" | "claude-code" | "codex" if live.harness() == harness && policy.inject(harness) && policy.follows_caller_mode(harness) => {
            live.delegation_approval_mode()
        }
        _ => None,
    }
}

fn subagent_harness(app: &Runtime, session: &str) -> Result<String, &'static str> {
    let harness = app.state.interop.callers.get(session).and_then(|caller| caller.harness.as_deref()).ok_or("parent_not_active")?;
    if !supports_session_subagent(harness) { return Err("subagent_unavailable"); }
    Ok(harness.to_owned())
}

pub(crate) fn handle(app: &mut Runtime, request: Request, probe_targets: bool) -> Effects {
    if let Operation::Wake(id, delivery) = &request.operation {
        return wake_result(app, &request.session, id, delivery);
    }
    if let Operation::LaunchReview(id) = &request.operation {
        return launch_review::settle(app, id);
    }
    let config = app.services.config.load().ok();
    if let Operation::Answer(args) = &request.operation {
        let result = caller_access(app, &request.session, config.as_ref())
            .and_then(|access| child_decisions::answer(app, &request, args, access));
        return match result {
            Ok(task) => task,
            Err(code) => { request.reply(Reply::Answer(Err(code))); Effects::none() }
        };
    }
    if let Operation::Question(args) = &request.operation {
        if let Err(code) = caller_access(app, &request.session, config.as_ref())
            .and_then(|_| child_decisions::raise(app, &request, args))
        {
            request.reply(Reply::Question(Err(code)));
        }
        return Effects::none();
    }
    if let Operation::Acknowledge { id, snapshot, status, delivery } = &request.operation {
        // A waiter dropped before this point never receives the result, so its notice must stay owed.
        if request.has_listener() {
            let value = acknowledge_result(app, &request.session, id, snapshot, status, delivery);
            request.reply(Reply::Acknowledged(value));
        }
        return Effects::none();
    }
    if matches!(request.operation, Operation::Workload) {
        if let Err(code) = caller_access(app, &request.session, config.as_ref()) {
            request.reply(Reply::Workload(Err(code)));
            return Effects::none();
        }
        if !request.has_listener() { return Effects::none(); }
        let pressure = app.state.admission.read();
        let mut status = json!({"pressure": pressure, "admission": app.state.admission.status(pressure)});
        if let Some(resources) = &app.state.interop.resources {
            status["resources"] = resources.status();
        }
        return Effects::job(move |_| async move {
            let snapshot = tokio::task::spawn_blocking(omgui_util::workload::snapshot).await;
            // No session titles, commands or paths from other groups are disclosed here.
            status["largest_workload"] = snapshot.ok().and_then(|snapshot| {
                let group = snapshot.largest_workload()?;
                Some(json!({
                    "group_id": group.id.to_string(),
                    "charged_bytes": group.usage.memory,
                    "total_charged_bytes": snapshot.total.memory,
                }))
            }).unwrap_or(Json::Null);
            request.reply(Reply::Workload(Ok(status)));
        });
    }
    if matches!(&request.operation, Operation::Delegate(_) | Operation::Subagent(_)) && !request.has_listener() { return Effects::none(); }
    let probe = config.as_ref().filter(|_| probe_targets).and_then(|config| match &request.operation {
        Operation::Delegate(args) if config.interop.target(&args.harness) && app.needs_target_probe(&args.harness) => Some(Some(args.harness.clone())),
        Operation::Subagent(_) => subagent_harness(app, &request.session).ok()
            .filter(|harness| config.interop.target(harness) && app.needs_target_probe(harness)).map(Some),
        Operation::Capabilities if app.has_unprobed_targets(&config.interop) => Some(None),
        _ => None,
    });
    if let Some(target) = probe && caller_access(app, &request.session, config.as_ref()).is_ok() {
        return Effects::job(move |app| async move {
            app.probe_delegation_targets(target.as_deref()).await;
            // This request already probed. Unknown targets remain uncached for the next request.
            app.with_orchestration(|runtime| {
                let effects = handle(runtime, request, false);
                runtime.launch(effects);
            });
        });
    }
    let mut request = match request {
        Request { session, operation: Operation::Jam(op), reply, .. } => {
            let (result, task) = match caller_access(app, &session, config.as_ref()) {
                Ok(_) => jam::handle(app, &session, op),
                Err(code) => (Err(code.to_owned()), Effects::none()),
            };
            if let Some(reply) = reply.locked().take() { let _ = reply.send(Reply::Jam(result)); }
            return task;
        }
        request => request,
    };
    let result = (|| {
        let access = caller_access(app, &request.session, config.as_ref())?;
        let policy = &config.as_ref().ok_or("interop_disabled")?.interop;
        match &request.operation {
            Operation::Info => {
                let caller = app.state.interop.callers.get(&request.session).cloned().ok_or("parent_not_active")?;
                let live_mode = app.sessions().get(&request.session)
                    .and_then(|session| session.live_harness()).and_then(|live| live.effective_approval_mode());
                let approval_mode = match caller.harness.as_deref() {
                    Some("antigravity" | "claude-code" | "codex") => live_mode,
                    _ => live_mode.or(caller.approval_mode),
                };
                Ok((Reply::Info(Ok(json!({
                    "session": caller.session_id, "harness": caller.harness, "approval_mode": approval_mode,
                    "parent": caller.parent, "caller_access": access.as_str(),
                }))), Effects::none()))
            }
            Operation::Capabilities => {
                let targets: Vec<_> = app.available_targets().filter(|(id, _, _)| policy.target(id)).filter_map(|(id, models, adapter)| {
                    let levels: Vec<_> = adapter.delegation_access().iter().copied().filter(|level| *level <= access).map(AccessLevel::as_str).collect();
                    (!levels.is_empty()).then(|| json!({
                        "harness": id, "access": levels,
                        "models": models,
                    }))
                }).collect();
                Ok((Reply::Capabilities(json!({"caller_access":access.as_str(),"targets":targets})), Effects::none()))
            }
            Operation::Delegate(args) => start(app, &request.session, args, "delegate", policy, access),
            Operation::Subagent(args) => {
                let harness = subagent_harness(app, &request.session)?;
                start(app, &request.session, &args.clone().for_harness(harness), "subagent", policy, access)
            }
            Operation::Status(id) => task_status(app, &request.session, id, access).map(|status| (Reply::Status(Ok(status)), Effects::none())),
            Operation::Observe(id) => observe(app, &request.session, id).map(|value| (Reply::Observe(Ok(value)), Effects::none())),
            Operation::Cancel(id) => task_cancel(app, &request.session, id, access).map(|(status, task)| (Reply::Cancel(Ok(status)), task)),
            Operation::Session(operation) => session_tools::handle(app, &request.session, operation, access).map(|(answer, task)| (Reply::Session(Ok(answer)), task)),
            Operation::Wake(..) | Operation::Answer(..) | Operation::Question(..) | Operation::Acknowledge { .. } | Operation::Jam(..) | Operation::LaunchReview(..) | Operation::Workload => unreachable!(),
        }
    })();
    match result {
        Ok((reply, task)) => { request.reply(reply); task }
        Err("parent_call_pending") if request.retries < 80 => {
            request.retries += 1;
            Effects::job(move |app| async move {
                tokio::time::sleep(Duration::from_millis(25)).await;
                app.handle_interop(request);
            })
        }
        Err(code) => {
            request.reply(match &request.operation {
                Operation::Info => Reply::Info(Err(code)),
                Operation::Delegate(_) | Operation::Subagent(_) => Reply::Delegate(Err(code)),
                Operation::Capabilities => Reply::Capabilities(json!({"code":code})),
                Operation::Status(_) => Reply::Status(Err(code)),
                Operation::Observe(_) => Reply::Observe(Err(code)),
                Operation::Cancel(_) => Reply::Cancel(Err(code)),
                Operation::Session(_) => Reply::Session(Err(code)),
                Operation::Wake(..) | Operation::Answer(..) | Operation::Question(..) | Operation::Acknowledge { .. } | Operation::Jam(..) | Operation::LaunchReview(..) | Operation::Workload => unreachable!(),
            });
            Effects::none()
        }
    }
}

fn start(app: &mut Runtime, parent_id: &str, args: &Delegate, tool: &'static str, policy: &InteropSettings, caller_access: AccessLevel) -> Result<(Reply, Effects), &'static str> {
    let parent = app.sessions().get(parent_id).ok_or("parent_not_active")?;
    let writer = parent.writer.clone().ok_or("parent_not_active")?;
    if let Some(session) = args.request_id.as_deref().and_then(|id| writer.with_dom(|dom| prior_request(dom, id, tool))) {
        let (updates, delivery) = match app.state.interop.live.get(&session).filter(|child| !child.follow_up && child.parent == parent_id) {
            Some(child) => (child.status.subscribe(), child.delivery.clone()),
            None => {
                let status = acknowledge_opening_result(app, &writer, parent_id, &session)?;
                (watch::channel(status).1, Arc::new(Mutex::new(Delivery::Acknowledged)))
            }
        };
        return Ok((Reply::Delegate(Ok((session, updates, delivery))), Effects::none()));
    }
    let (reply, task) = start_job(app, parent_id, ParentJournal::Open(writer), Launch::Call(tool), args, policy, caller_access,
        |app, _, role| Ok(delegate_prompt(app, parent_id, args, role)))?;
    if !app.state.interop.live[&reply.0].queued_delegate { mark_board_join(app, parent_id, args, &reply.0); }
    Ok((Reply::Delegate(Ok(reply)), task))
}

fn delegate_prompt(app: &Runtime, parent: &str, args: &Delegate, role: &str) -> String {
    let mut text = format!("Act as the {role} sub-agent.\n\n{}", args.task.trim());
    append_jam_prompt(&mut text, jam::first_prompt(app, parent));
    text
}

fn mark_board_join(app: &mut Runtime, parent: &str, args: &Delegate, id: &str) {
    if let Some(root) = jam::root_of(app, parent) {
        let label = jam::label_slug(args.role.as_deref().or(args.title.as_deref()).unwrap_or("agent"));
        app.state.interop.live.get_mut(id).unwrap().board_join = Some((root, label));
    }
}

pub(super) fn start_run_node(
    app: &mut Runtime, root: &str, args: &Delegate, policy: &omgui_settings::app::InteropSettings,
    prompt: impl FnOnce(&mut Runtime, &str) -> Result<String, &'static str>,
) -> Result<(String, Effects), &'static str> {
    if args.harness != "omp" { return Err("target_access_unsupported"); }
    if !policy.inject("omp") { return Err("target_disabled"); }
    if app.sessions().get(root).is_some_and(|session| !session.is_local() || session.writer.is_none()) {
        return Err("parent_not_active");
    }
    let board_cap = run_board_cap(app, root)?;
    let writer = ParentJournal::Stored(Arc::clone(app.handle.library()), root.to_owned());
    let ((id, _, _), task) = start_job(app, root, writer, Launch::Graph, args, policy, board_cap, |app, id, _| prompt(app, id))?;
    Ok((id, task))
}

pub(super) fn native_run_owner(
    app: &Runtime, root: &str, args: &Delegate, config: &omgui_settings::app::Config,
) -> Result<Option<(Arc<dyn omgui_contracts_harness::HarnessSession>, AccessLevel)>, &'static str> {
    let policy = &config.interop;
    if !policy.inject("omp") || !policy.target("omp") { return Err("target_disabled"); }
    validate(args)?;
    let access_text = args.access.as_deref().unwrap_or("read-only");
    let access = AccessLevel::parse(access_text).map_err(|_| "unknown_access_level")?;
    if access.as_str() != access_text { return Err("unknown_access_level"); }
    let board_cap = run_board_cap(app, root)?;
    if access > board_cap { return Err("access_escalation_denied"); }
    let Some(session) = app.sessions().get(root) else { return Ok(None) };
    let Some(owner) = session.live_harness().filter(|live| live.harness() == "omp") else { return Ok(None) };
    if let Some(reason) = session.binding_send_block() { return Err(reason); }
    session.with_journal(|dom| {
        let node = dom.root().ok_or("parent_not_active")?;
        if access > run_source_access(app, root, dom, node, None) { return Err("access_escalation_denied"); }
        let project = config.project_tools(node.str_attr(attr::PROJECT).unwrap_or_default());
        if !project.disabled_tools.is_empty() || project.disabled_mcp_tools.get("loa").is_some_and(|tools| !tools.is_empty()) {
            return Ok(None);
        }
        Ok(Some((owner, access)))
    })
}

pub(super) fn native_run_capacity(app: &Runtime, root: &str, policy: &InteropSettings) -> Result<(), &'static str> {
    check_capacity(app, root, "", policy, true)
}

fn run_board_cap(app: &Runtime, root: &str) -> Result<AccessLevel, &'static str> {
    let board = app.services.boards.load(root).map_err(|_| "board_unavailable")?;
    match board.permissions.as_deref() {
        None | Some("ask") => Ok(AccessLevel::Ask),
        Some("tools") => Ok(AccessLevel::Edits),
        Some("full") => Ok(AccessLevel::Full),
        Some(_) => Err("unknown_board_permissions"),
    }
}

fn run_native_mode(app: &Runtime, parent: &str, policy: &InteropSettings) -> Option<String> {
    let caller = app.state.interop.callers.get(parent)?;
    if caller.harness.as_deref() == Some("omp") { return None; }
    let live = app.sessions().get(parent)?.live_harness()?;
    live_caller_mode(live.as_ref(), caller, policy)
}

fn run_source_access(app: &Runtime, id: &str, dom: &Dom, root: &Node, native_mode: Option<&str>) -> AccessLevel {
    let harness = root.str_attr(attr::HARNESS).unwrap_or_default();
    // Non-omp authority comes only from an active, opted-in adapter, never from a saved projection.
    if harness != "omp" { return source_access(native_mode, harness, dom); }
    let configured = app.configured_access(harness);
    let configured = source_access(configured.as_deref(), harness, dom);
    // Disk-only leads use the current explicit app preference and their saved session restrictions.
    // A live lead must also have launched with that much authority; a pending upgrade isn't enough.
    let Some(live) = app.sessions().get(id).and_then(|session| session.live_harness()) else {
        return configured;
    };
    if live.harness() != harness { return AccessLevel::ReadOnly; }
    let callers = &app.state.interop.callers;
    let Some(caller) = callers.get(id).filter(|caller| caller.harness.as_deref() == Some(harness)) else {
        return AccessLevel::ReadOnly;
    };
    configured.min(source_access(caller.approval_mode.as_deref(), harness, dom))
}

pub(super) fn append_jam_prompt(prompt: &mut String, board: Option<String>) {
    if let Some(board) = board {
        prompt.push_str("\n\n");
        prompt.push_str(&board);
    }
}

// Graphs can run before their root is opened. Leave normal session recovery to the lifecycle.
enum ParentJournal {
    Open(Arc<SessionWriter>),
    Stored(Arc<omgui_session::library::Library>, String),
}

impl ParentJournal {
    fn read<T>(&self, read: impl FnOnce(&Dom) -> T) -> omgui_util::error::Result<T> {
        match self {
            Self::Open(writer) => Ok(writer.with_dom(read)),
            Self::Stored(library, id) => match library.live(id) {
                Some(live) => Ok(live.writer.with_dom(read)),
                None => Ok(read(library.load(id)?.as_ref())),
            },
        }
    }

    fn with_dom<T: Default>(&self, read: impl FnOnce(&Dom) -> T) -> T {
        self.read(read).unwrap_or_default()
    }

    fn commit(&self, draft: Draft) -> omgui_util::error::Result<omgui_core::Patch> {
        match self {
            Self::Open(writer) => writer.commit(draft),
            Self::Stored(library, id) => library.commit(id, draft),
        }
    }
}

fn start_job(
    app: &mut Runtime, parent_id: &str, writer: ParentJournal, launch: Launch<'_>, args: &Delegate,
    policy: &omgui_settings::app::InteropSettings, access_cap: AccessLevel,
    make_prompt: impl FnOnce(&mut Runtime, &str, &str) -> Result<String, &'static str>,
) -> Result<((String, watch::Receiver<Json>, Arc<Mutex<Delivery>>), Effects), &'static str> {
    let graph = matches!(launch, Launch::Graph);
    let resume = match launch { Launch::Resume(id, call) => Some((id, call)), _ => None };
    if app.state.admission.stopped { return Err("parent_not_active"); }
    if !policy.target(&args.harness) { return Err("target_disabled"); }
    let adapter = app.target_adapter(&args.harness)?;
    let requested = match args.access.as_deref() {
        Some(value) => {
            let level = AccessLevel::parse(value).map_err(|_| "unknown_access_level")?;
            if graph && level.as_str() != value { return Err("unknown_access_level"); }
            Some(level)
        }
        None => graph.then_some(AccessLevel::ReadOnly),
    };
    let requested = if let Some((id, _)) = resume {
        let granted = writer.with_dom(|dom| AccessLevel::parse(task_job(dom, id)?.str_attr(attr::DELEGATED_ACCESS)?).ok())
            .ok_or("task_not_found")?;
        Some(granted)
    } else {
        requested
    };
    // Read the adapter before locking the journal; ACP dispatch takes those locks in this order.
    let native_mode = graph.then(|| run_native_mode(app, parent_id, policy)).flatten();
    let (access, call, container, cwd, project, usage_parent) = writer.read(|dom| -> Result<_, &'static str> {
        let root = dom.root().ok_or("parent_not_active")?;
        let limit = if graph { access_cap.min(run_source_access(app, parent_id, dom, root, native_mode.as_deref())) } else { access_cap };
        let access = limit.for_child(requested, adapter.delegation_access()).map_err(|error|
            if error.msg == "access_escalation_denied" { "access_escalation_denied" } else { "target_access_unsupported" })?;
        validate(args)?;
        let call = match launch {
            Launch::Resume(id, call) => {
                let valid_call = dom.get(call).is_some_and(|node| node.kind == ElementKind::Call
                    && matches!(node.str_attr(attr::STATUS).and_then(CallStatus::parse), Some(CallStatus::Running | CallStatus::Done)));
                if !valid_call || !task_job(dom, id).is_some_and(|job| job.parent == call) { return Err("parent_call_inactive"); }
                Some(call)
            }
            Launch::Call(tool) => Some(call_node(dom, args, tool).ok_or("parent_call_pending")?),
            Launch::Graph => None,
        };
        let cwd = root.str_attr(attr::CWD).filter(|cwd| !cwd.is_empty()).ok_or("parent_cwd_unavailable")?;
        let usage_parent = root.str_attr(attr::NATIVE_ID).map(|session_id| UsageParent {
            session_id: session_id.to_owned(),
            session_file: root.str_attr(native_attr::OMP_SESSION_FILE).filter(|file| !file.is_empty()).map(PathBuf::from),
        });
        Ok((access, call, call.unwrap_or(root.id), PathBuf::from(cwd), root.str_attr(attr::PROJECT).map(str::to_owned), usage_parent))
    }).map_err(|_| "parent_not_active")??;
    if !cwd.is_absolute() || !cwd.is_dir() { return Err("parent_cwd_unavailable"); }
    if policy.max_live == 0 || !graph && policy.max_children == 0 { return Err("too_many_children_disabled"); }
    let wait = if !graph && resume.is_none() { launch_wait_reason(app) } else { None };
    if wait.is_none() && app.state.interop.starting.is_some() { return Err("session_starting"); }
    let id = resume.map_or_else(sessions::new_session_id, |(id, _)| id.to_owned());
    if let Err(code) = check_capacity(app, parent_id, &id, policy, graph)
        && !(wait.is_some() && code == "too_many_children")
    {
        return Err(code);
    }
    let role = args.role.as_deref().unwrap_or("general");
    let title = args.title.as_deref().map(str::trim).filter(|title| !title.is_empty()).unwrap_or(role);
    if let Some(reason) = wait {
        if app.state.admission.delegate_queue_full() { return Err("launch_queue_full"); }
        if args.cwd.as_deref().is_some_and(|dir| dir.trim().is_empty() || !Path::new(dir).is_absolute()) { return Err("invalid_cwd"); }
        let call = call.expect("a delegation is anchored to its parent call");
        let (updates, delivery) = record_job(app, &id, parent_id, writer, graph, args, access, title, role, Some(call), container, Some(reason))?;
        app.state.admission.push(admission::Entry::Delegate { id: id.clone(), parent: parent_id.to_owned(), call, args: Box::new(args.clone()) });
        return Ok(((id, updates, delivery), admission::wake(app)));
    }
    let checkout = args.cwd.as_deref().map(|dir| {
        if dir.trim().is_empty() || (!graph && !Path::new(dir).is_absolute()) { return Err("invalid_cwd"); }
        // Jam accepts a lead-relative checkout root. The delegate tool also accepts subfolders.
        Checkout::resolve(&cwd, &cwd.join(dir), graph)
    }).transpose()?;
    let mut config = SessionConfig {
        session_id: id.clone(), node: app.handle.node().to_owned(), cwd: checkout.as_ref().map_or(cwd, |checkout| checkout.cwd.clone()), project,
        private_dir: Some(app.handle.data_dir().join("delegated-harness").join(&id)),
        executable: app.target_executable(&args.harness),
        model: args.model.clone(), effort: args.effort.clone(), delegated_access: Some(access), named: true,
        delegated_commands: policy.commands(&args.harness), usage_parent,
        ..Default::default()
    };
    // Each standalone OMP allocates both a Tokio pool and an equally sized filesystem
    // pool. Keep graph fan-out from multiplying two host-sized pools per worker.
    if graph && args.harness == "omp" && std::env::var_os("TOKIO_WORKER_THREADS").is_none()
        && std::thread::available_parallelism().is_ok_and(|cpus| cpus.get() > 4)
    {
        config.env.insert("TOKIO_WORKER_THREADS".into(), "4".into());
    }
    let text = make_prompt(app, &id, role)?;
    let prompt = Prompt { text, by: if graph { "jam" } else { "delegate" }.into(), ..Default::default() };
    let review = child_launch_review(adapter.as_ref(), &config.cwd, access)?;
    let decision = (!review.is_empty()).then(|| launch_review::raise(app, &writer, parent_id, &args.harness, &review)).transpose()?;
    let (job, updates, delivery) = if resume.is_some() {
        let child = app.state.interop.live.get_mut(&id).expect("a queued delegation owns its job");
        child.queued_delegate = false;
        child.status.send_replace(working(&id));
        (child.job, child.status.subscribe(), child.delivery.clone())
    } else {
        let (updates, delivery) = record_job(app, &id, parent_id, writer, graph, args, access, title, role, call, container, None)?;
        (app.state.interop.live[&id].job, updates, delivery)
    };
    let Some(decision) = decision else {
        let capabilities = adapter.capabilities();
        let start = start_child(app, &args.isolation, checkout, parent_id, call.unwrap_or(job), title, adapter, Vec::new());
        let task = sessions::spawn(app, Spawn { id: SessionId::from(id.as_str()), harness: args.harness.clone(), capabilities, start, prompt, config, parent: parent_id.to_owned() });
        if !graph && resume.is_none() { app.state.admission.launched_direct(); }
        return Ok(((id, updates, delivery), task));
    };
    let pending = launch_review::Pending {
        parent: parent_id.to_owned(), id: id.clone(), decision, harness: args.harness.clone(), adapter,
        isolation: args.isolation.clone(), checkout, call: call.unwrap_or(job), title: title.to_owned(),
        config, prompt, files: review, answer: None,
        graph,
    };
    app.state.interop.launches.insert(id.clone(), pending);
    Ok(((id, updates, delivery), Effects::none()))
}

fn record_job(
    app: &mut Runtime, id: &str, parent: &str, writer: ParentJournal, graph: bool, args: &Delegate,
    access: AccessLevel, title: &str, role: &str, call: Option<NodeId>, container: NodeId, wait: Option<&str>,
) -> Result<Observation, &'static str> {
    let mut attrs = vec![(attr::KIND, JobKind::Subagent.into()), (attr::STATUS, JobStatus::Running.into()),
        (attr::ID, Value::from(id)), (attr::SESSION, id.into()), (attr::DELEGATED_ACCESS, access.as_str().into()),
        (attr::TITLE, title.into()), (attr::AGENT, role.into()), (attr::STARTED, now_ms().into()), (attr::HARNESS, args.harness.as_str().into())];
    attrs.extend(args.model.as_deref().map(|model| (attr::MODEL, model.into())));
    attrs.extend(call.map(|call| (attr::CALL, call.into())));
    attrs.extend(args.request_id.as_deref().map(|value| (attr::REQUEST_ID, value.into())));
    let job = writer.commit(Draft::insert(container, ElementKind::Job, attrs, "")).map_err(|_| "parent_journal_unavailable")?.node;
    let (status, updates) = watch::channel(wait.map_or_else(|| working(id), |reason| queued(id, reason)));
    let delivery = Arc::new(Mutex::new(if graph { Delivery::Acknowledged } else if matches!(args.mode, Mode::Async) { Delivery::Wake } else { Delivery::Waiting }));
    app.state.interop.live.insert(id.to_owned(), Child { parent: parent.to_owned(), job, writer, status, delivery: delivery.clone(), queued_delegate: wait.is_some(),
        answer_by: args.answer_by, opening_send: true, follow_up: false, previous_turn: None, announced: HashSet::new(), question: None, board_join: None });
    Ok((updates, delivery))
}

fn resume_delegate(app: &mut Runtime, id: &str, parent: &str, call: NodeId, args: &Delegate) -> admission::Attempt {
    use admission::Attempt;
    let Some(child) = app.state.interop.live.get(id).filter(|child| child.queued_delegate && child.parent == parent) else {
        return Attempt::Done(Effects::none());
    };
    let active = app.sessions().get(parent).and_then(|session| session.writer)
        .filter(|writer| matches!(&child.writer, ParentJournal::Open(original) if Arc::ptr_eq(writer, original)));
    let result = (|| {
        let writer = active.ok_or("parent_not_active")?;
        let config = app.services.config.load().map_err(|_| "interop_disabled")?;
        let access = caller_access(app, parent, Some(&config))?;
        if config.interop.max_live == 0 || config.interop.max_children == 0 { return Err("too_many_children_disabled"); }
        if !app.state.admission.has_task_room(admission::SESSION_TASKS) { return Err(HOST_CAPACITY); }
        start_job(app, parent, ParentJournal::Open(writer), Launch::Resume(id, call), args, &config.interop, access,
            |app, _, role| Ok(delegate_prompt(app, parent, args, role)))
    })();
    match result {
        Ok((_, task)) => {
            mark_board_join(app, parent, args, id);
            if app.state.interop.starting.as_deref() == Some(id) { Attempt::Launched(task) } else { Attempt::Done(task) }
        }
        Err(code @ ("session_starting" | "too_many_children" | HOST_CAPACITY)) => {
            if code == HOST_CAPACITY { show_queued(app, id, code); }
            Attempt::Retry(Effects::none())
        }
        Err(code) => Attempt::Done(finish(app, id, JobStatus::Error, code.into())),
    }
}

fn runner_job(dom: &Dom, job: &Node) -> bool {
    dom.root().is_some_and(|root| job.parent == root.id) && job.attr(attr::CALL).is_none()
}

pub(super) fn runner_child(app: &Runtime, parent: &str, child: &str) -> bool {
    session_tools::with_local_dom(app, parent, |dom| task_job(dom, child).is_some_and(|job| runner_job(dom, job))).unwrap_or(false)
}

fn runner_child_live(child: &Child) -> bool {
    child.writer.with_dom(|dom| dom.get(child.job).is_some_and(|job| runner_job(dom, job)))
}

pub(super) fn recover_graph_jobs(app: &Runtime, parent: &str) {
    for child in app.state.interop.live.values().filter(|child| child.parent == parent && !child.follow_up) {
        if child.writer.with_dom(|dom| dom.get(child.job).is_some_and(|job|
            runner_job(dom, job) && job.str_attr(attr::STATUS) == Some(JobStatus::Cancelled.as_str())
        )) {
            let _ = child.writer.commit(Draft::set(child.job, attr::STATUS, JobStatus::Running));
            let _ = child.writer.commit(Draft::clear(child.job, attr::ENDED));
        }
    }
}

pub(crate) fn running_counts(app: &Runtime, parent_id: &str, id: &str) -> (usize, usize) {
    let live = &app.state.interop.live;
    let mut total = jam::runner::native_live_count(app);
    let mut siblings = 0;
    for (live_id, child) in live {
        if child.queued_delegate || live_id == id || app.state.interop.launches.get(live_id).is_some_and(launch_review::Pending::allowed) { continue; }
        total += 1;
        if child.parent == parent_id && !runner_child_live(child) { siblings += 1; }
    }
    // A reminder uses the node's existing slot; new turns may not take it while queued.
    let count_queued = !jam::runner::has_queued_ask(app, id);
    // Reopened and user-detached sessions can run without an owner in this process.
    for (session_id, session) in app.sessions().open() {
        if session_id.as_str() == id || live.contains_key(session_id.as_str()) || !session.is_local() { continue; }
        if count_queued && jam::runner::has_queued_ask(app, session_id.as_str()) {
            total += 1;
            continue;
        }
        let bound = session.live_harness().is_some();
        if app.state.interop.idle.contains_key(session_id.as_str()) && bound { continue; }
        if session.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some())
            && (session.sent || bound && sessions::dom_busy(dom))) {
            total += 1;
            if is_active_child(app, parent_id, session_id.as_str()) && !runner_child(app, parent_id, session_id.as_str()) { siblings += 1; }
        }
    }
    (siblings, total)
}

fn check_capacity(app: &Runtime, parent_id: &str, id: &str, policy: &omgui_settings::app::InteropSettings, graph: bool) -> Result<(), &'static str> {
    let ancestors = ancestors(app, parent_id)?;
    let ancestor_refs: Vec<_> = ancestors.iter().map(String::as_str).collect();
    let (siblings, total) = running_counts(app, if graph { "" } else { parent_id }, id);
    check_delegation_limits(&ancestor_refs, id, siblings, total, policy.max_depth,
        if graph { usize::MAX } else { policy.max_children }, policy.max_live)
        .map_err(|error| match error.msg.as_str() {
            "depth_exceeded" => "depth_exceeded",
            "too_many_children" => "too_many_children",
            "ancestor_loop" => "ancestor_loop",
            _ => "parent_not_active",
        })
}

// The app update loop serializes the capacity check and the move into the running set.
// The opening delegation owns its result and wake. Explicit later sends own separate turns.
#[doc(hidden)]
pub(crate) fn reserve_turn(app: &mut Runtime, id: &str) -> Result<(), &'static str> {
    let Some(session) = app.sessions().get(id) else { return Ok(()) };
    if let Some(reason) = session.binding_send_block() { return Err(reason); }
    if app.state.interop.live.contains_key(id) { return Ok(()) }
    if !session.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some())) { return Ok(()) }
    if !app.state.interop.idle.contains_key(id) && (session.sent || session.with_journal(sessions::dom_busy)) { return Ok(()) }
    let config = app.services.config.load().map_err(|_| "interop_disabled")?;
    let Some(child) = app.state.interop.idle.get(id) else {
        // A reopened child still belongs to the parent recorded in its journal, unless detached.
        let parent = session.with_journal(|dom| dom.root()?.str_attr(attr::PARENT_SESSION).map(str::to_owned));
        if let Some(parent) = parent.filter(|parent| is_active_child(app, parent, id)) {
            return check_capacity(app, &parent, id, &config.interop, runner_child(app, &parent, id));
        }
        return if running_counts(app, "", id).1 < config.interop.max_live { Ok(()) } else { Err("too_many_children") };
    };
    check_capacity(app, &child.parent, id, &config.interop, runner_child_live(child))?;
    if session.live_harness().is_none() { return Ok(()) }
    let previous = session.with_journal(|dom| sessions::turns(dom).filter(|turn| !turn.is_open_turn()).last().map(|turn| turn.id));
    let Some(mut child) = app.state.interop.idle.remove(id) else { return Ok(()) };
    child.opening_send = true;
    child.follow_up = true;
    child.previous_turn = previous;
    child.status = watch::channel(working(id)).0;
    child.delivery = Arc::new(Mutex::new(Delivery::Acknowledged));
    app.state.interop.live.insert(id.to_owned(), child);
    Ok(())
}

/// The send to a live delegated child `id`, holding the delivery of the turn it opens: [`DelegatedSend::begin`].
pub(crate) fn begin_send(app: &mut Runtime, id: &str) -> Option<DelegatedSend> {
    let child = app.state.interop.live.get_mut(id)?;
    Some(DelegatedSend(std::mem::take(&mut child.opening_send).then(|| child.delivery.clone())))
}

/// Whether `send` opened the child's current turn: [`DelegatedSend::opens_current_turn`].
pub(crate) fn opens_current_turn(send: &DelegatedSend, app: &Runtime, id: &str) -> bool {
    app.state.interop.live.get(id).is_some_and(|child|
        send.0.as_ref().is_some_and(|delivery| Arc::ptr_eq(delivery, &child.delivery)))
}

pub fn validate(args: &Delegate) -> Result<(), &'static str> {
    if args.task.trim().is_empty() || args.task.len() > 128 * 1024 { return Err("invalid_task"); }
    if args.model.as_deref().is_some_and(|model| Selector::parse_launch(model).is_err()) { return Err("invalid_model"); }
    if args.effort.as_deref().is_some_and(|effort| effort == "inherit" || !THINKING_LEVELS.contains(&effort)) {
        return Err("invalid_effort");
    }
    if args.role.as_deref().is_some_and(|role| role.trim().is_empty() || role.len() > 128 || role.chars().any(char::is_control)) {
        return Err("invalid_role");
    }
    if args.request_id.as_ref().is_some_and(|id| id.trim().is_empty() || id.len() > 256) { return Err("invalid_request_id"); }
    if args.title.as_ref().is_some_and(|title| title.len() > 256) { return Err("invalid_title"); }
    if args.cwd.is_some() && matches!(args.isolation, Isolation::Worktree) { return Err("cwd_conflicts_with_isolation"); }
    Ok(())
}

fn launch_tool_name(name: &str) -> Option<&str> {
    name.strip_prefix("loa/").or_else(|| name.strip_prefix("loa_")).or_else(|| interop_tool(name))
}

fn call_node(dom: &Dom, args: &Delegate, tool: &str) -> Option<NodeId> {
    let expected = serde_json::to_value(args).ok()?;
    let mut calls = dom.iter().filter(|node| {
        node.kind == ElementKind::Call
            && node.str_attr(attr::TOOL).and_then(launch_tool_name) == Some(tool)
            && node.str_attr(attr::STATUS) == Some(CallStatus::Running.as_str())
            && dom.children_of_kind(node.id, ElementKind::Job).next().is_none()
            && dom.children_of_kind(node.id, ElementKind::Input).any(|input| {
                let actual = if tool == "subagent" {
                    serde_json::from_str::<Subagent>(&input.text).ok().map(|actual| actual.for_harness(args.harness.clone()))
                } else {
                    serde_json::from_str::<Delegate>(&input.text).ok()
                };
                actual.and_then(|actual| serde_json::to_value(actual).ok()).as_ref() == Some(&expected)
            })
    }).map(|node| node.id);
    // Equivalent retries share a child. Anchor it to the oldest matching call.
    if args.request_id.is_some() { return calls.min(); }
    let call = calls.next()?;
    calls.next().is_none().then_some(call)
}

fn prior_request(dom: &Dom, request_id: &str, tool: &str) -> Option<String> {
    let job = delegations(dom).find(|node| node.str_attr(attr::REQUEST_ID) == Some(request_id)
        && dom.get(node.parent).and_then(|parent| parent.str_attr(attr::TOOL)).and_then(launch_tool_name) == Some(tool))?;
    job.str_attr(attr::SESSION).map(str::to_owned)
}

fn is_delegation(node: &Node) -> bool {
    node.kind == ElementKind::Job && node.str_attr(attr::KIND) == Some(JobKind::Subagent.as_str())
        && node.str_attr(attr::DELEGATED_ACCESS).is_some()
}

#[doc(hidden)]
pub fn delegations(dom: &Dom) -> impl Iterator<Item = &Node> {
    dom.iter().filter(|node| is_delegation(node))
}

pub fn task_job<'a>(dom: &'a Dom, id: &str) -> Option<&'a Node> {
    delegations(dom).find(|job| job.str_attr(attr::SESSION) == Some(id))
}

pub fn stored_result(id: &str, job: &Node) -> Json {
    if job.bool_attr(attr::DELEGATION_DETACHED) == Some(true) { return json!({"id":id, "status":"detached"}); }
    let status = job.str_attr(attr::STATUS).and_then(JobStatus::parse).unwrap_or(JobStatus::Cancelled);
    // A running record without a live entry belongs to a previous app run.
    let status = if status == JobStatus::Running { JobStatus::Cancelled } else { status };
    result(id, status, &job.text, job.bool_attr(attr::TRUNCATED).unwrap_or_default())
}

pub fn result(id: &str, status: JobStatus, text: &str, truncated: bool) -> Json {
    let status = match status {
        JobStatus::Done => "done",
        JobStatus::Error => "failed",
        JobStatus::Cancelled => "cancelled",
        JobStatus::Running => "working",
    };
    json!({"id": id, "status": status, "text": text, "truncated": truncated, "read": {"id": id}})
}

pub(crate) fn ancestors(app: &Runtime, parent: &str) -> Result<Vec<String>, &'static str> {
    let mut ancestors = Vec::new();
    let mut current = Some(parent.to_owned());
    while let Some(id) = current {
        if ancestors.contains(&id) { return Err("ancestor_loop"); }
        let read = |dom: &Dom| dom.root().filter(|root| root.bool_attr(attr::DELEGATION_DETACHED) != Some(true)).and_then(|r| r.int_attr(attr::PARENT_CALL).and_then(|_| r.str_attr(attr::PARENT_SESSION))).map(str::to_owned);
        current = match app.sessions().get(&id) {
            Some(session) => session.with_journal(read),
            None => match app.handle.library().live(&id) {
                Some(live) => live.writer.with_dom(read),
                None => read(app.handle.library().load(&id).map_err(|_| "parent_not_active")?.as_ref()),
            },
        };
        ancestors.push(id);
    }
    Ok(ancestors)
}

fn child_launch_review(adapter: &dyn omgui_contracts_harness::Adapter, cwd: &Path, access: AccessLevel) -> Result<Vec<LaunchReviewFile>, &'static str> {
    if access == AccessLevel::ReadOnly && adapter.harness() == "antigravity" {
        omgui_harness::antigravity::check_read_only_startup(cwd).map_err(|_| "read_only_startup_files")?;
        return Ok(Vec::new());
    }
    adapter.launch_review(cwd).map_err(|_| "launch_review_failed")
}

/// `approved` are the launch-review files the user approved (empty when there were none). The child's
/// own checkout is reviewed again right before the harness starts, so a worktree or a late edit can't
/// slip in startup files the user didn't see.
fn start_child(app: &Runtime, isolation: &Isolation, existing: Option<Checkout>, parent: &str, call: NodeId, title: &str, adapter: Arc<dyn omgui_contracts_harness::Adapter>, approved: Vec<LaunchReviewFile>) -> SpawnStart {
    let library = Arc::clone(app.handle.library());
    let handle = app.handle.clone();
    let worktree = matches!(isolation, Isolation::Worktree).then(|| app.handle.data_dir().join("delegations"));
    let (parent, title) = (parent.to_owned(), title.to_owned());
    Arc::new(move |mut config| {
        let handle = handle.clone();
        let (library, worktree, existing, parent, title, adapter, approved) = (library.clone(), worktree.clone(), existing.clone(), parent.clone(), title.clone(), Arc::clone(&adapter), approved.clone());
        Box::pin(async move {
            let checkout = if let Some(worktree) = worktree {
                let (cwd, child) = (config.cwd.clone(), config.session_id.clone());
                let checkout = tokio::task::spawn_blocking(move || Worktree::create(&cwd, &worktree.join(child))).await
                    .map_err(|error| error.to_string())??;
                config.cwd = checkout.cwd.clone();
                Some(checkout)
            } else {
                if let Some(existing) = existing {
                    tokio::task::spawn_blocking(move || existing.verify()).await.map_err(|error| error.to_string())??;
                }
                None
            };
            let access = config.delegated_access.ok_or("target_access_unsupported")?;
            let found = child_launch_review(adapter.as_ref(), &config.cwd, access)?;
            if !same_launch_review(&found, &approved) {
                return Err("launch_review_changed".into());
            }
            // Adapters can write an untitled root long before their handshake finishes.
            // Keep it out of live and on-disk history until the child has its lineage.
            let creation = library.stage(&config.session_id).map_err(|error| error.to_string())?;
            // Only now has isolation selected the actual checkout. The launch
            // lane owns the route, just as for a regular start or resume.
            handle.stage_turn_hooks(adapter.harness(), &mut config);
            let harness = adapter.start(config, creation.writer.clone()).await.map_err(|error| error.to_string())?;
            let publish = record_lineage(&creation.writer, &parent, call, &title, access)
                .and_then(|()| library.publish(creation).map_err(|error| error.to_string()));
            if let Err(error) = publish {
                let _ = harness.shutdown().await;
                return Err(error);
            }
            if let Some(checkout) = checkout { checkout.keep(); }
            Ok(Arc::from(harness))
        })
    })
}

pub fn record_lineage(writer: &SessionWriter, parent: &str, call: NodeId, title: &str, access: AccessLevel) -> Result<(), String> {
    let root = writer.with_dom(|dom| dom.root().map(|root| root.id)).ok_or("child_journal_unavailable")?;
    for (name, value) in [(attr::PARENT_SESSION, Value::from(parent)), (attr::PARENT_CALL, call.into()),
        (attr::TITLE, title.into()), (attr::DELEGATED_ACCESS, access.as_str().into())] {
        writer.commit(Draft::set(root, name, value)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[doc(hidden)]
pub struct Worktree { source: PathBuf, root: PathBuf, pub cwd: PathBuf, keep: bool }

fn git_command(cwd: &Path, args: &[&str], path: Option<&Path>) -> std::process::Command {
    use omgui_util::exec::NoWindow;
    let mut command = std::process::Command::new("git");
    command.no_window().current_dir(cwd).args(args).args(path);
    // Resolve Git from the supplied working directory, not from the app's launch environment.
    for key in ["GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_IMPLICIT_WORK_TREE", "GIT_PREFIX",
        "GIT_CEILING_DIRECTORIES", "GIT_CONFIG", "GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS",
        "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_INDEX_FILE"] {
        command.env_remove(key);
    }
    command
}

pub fn git(cwd: &Path, args: &[&str], path: Option<&Path>) -> Result<String, String> {
    let mut command = git_command(cwd, args, path);
    track(&mut command, Owner::Job("Delegated session worktree".into())).map_err(|error| format!("worktree_unavailable: {error}"))?;
    let output = command.output().map_err(|error| format!("worktree_unavailable: {error}"))?;
    if !output.status.success() { return Err(format!("worktree_unavailable: {}", String::from_utf8_lossy(&output.stderr).trim())); }
    String::from_utf8(output.stdout).map_err(|error| format!("worktree_unavailable: {error}"))
}

impl Worktree {
    pub fn create(cwd: &Path, path: &Path) -> Result<Self, String> {
        let cwd = cwd.canonicalize().map_err(|error| error.to_string())?;
        let source = PathBuf::from(git(&cwd, &["rev-parse", "--show-toplevel"], None)?.trim_end_matches(['\r', '\n']));
        let source = source.canonicalize().map_err(|error| error.to_string())?;
        let relative = cwd.strip_prefix(&source).map_err(|error| error.to_string())?;
        let parent = path.parent().ok_or("worktree_unavailable")?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let parent = omgui_util::fs::canonicalize(parent).map_err(|error| error.to_string())?;
        let root = parent.join(path.file_name().ok_or("worktree_unavailable")?);
        let disabled_hooks = tempfile::tempdir_in(&parent).map_err(|error| error.to_string())?;
        let no_hooks = format!("core.hooksPath={}", disabled_hooks.path().display());
        // With a single positional path, a detached worktree uses HEAD.
        git(&source, &["-c", &no_hooks, "worktree", "add", "--detach", "--"], Some(&root))?;
        let worktree = Self { source, cwd: root.join(relative), root, keep: false };
        let resolved = worktree.cwd.canonicalize().map_err(|error| error.to_string())?;
        if !resolved.starts_with(worktree.root.canonicalize().map_err(|error| error.to_string())?) || !resolved.is_dir() {
            return Err("worktree_cwd_unavailable".into());
        }
        let mut worktree = worktree;
        worktree.cwd = resolved;
        Ok(worktree)
    }

    fn keep(mut self) { self.keep = true; }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        if !self.keep { let _ = git_command(&self.source, &["worktree", "remove", "--"], Some(&self.root)).output(); }
    }
}

pub const MAX_RESULT_CHARS: usize = 16_384;

pub(crate) fn finish(app: &mut Runtime, id: &str, status: JobStatus, mut text: String) -> Effects {
    let Some(mut child) = app.state.interop.live.remove(id) else { return Effects::none() };
    app.state.admission.remove_child(id);
    launch_review::cancel(app, &child.parent, id);
    let cut = text.char_indices().nth(MAX_RESULT_CHARS).map(|(index, _)| index);
    if let Some(cut) = cut {
        text.truncate(cut);
        if !child.follow_up { let _ = child.writer.commit(Draft::set(child.job, attr::TRUNCATED, true)); }
    }
    let text = text.trim();
    if !child.follow_up && !text.is_empty() { let _ = child.writer.commit(Draft::append(child.job, text)); }
    child_decisions::cancel_question(app, id, child.question.take().as_ref());
    child_decisions::set_notice(&child, false);
    if !child.follow_up {
        let _ = child.writer.commit(Draft::set(child.job, attr::ENDED, now_ms()));
        let _ = child.writer.commit(Draft::set(child.job, attr::STATUS, status));
    }
    child.status.send_replace(result(id, status, text, cut.is_some()));
    app.state.interop.session_tools.notify();
    let wake = queue_result(app, &child.parent, id, &child.delivery);
    if app.sessions().get(id).is_some() { app.state.interop.idle.insert(id.to_owned(), child); }
    wake.map_or_else(Effects::none, |parent| release_results(app, &parent))
}

fn wake_result(app: &mut Runtime, parent: &str, id: &str, delivery: &Arc<Mutex<Delivery>>) -> Effects {
    {
        let mut state = delivery.locked();
        if *state != Delivery::Waiting { return Effects::none(); }
        *state = Delivery::Wake;
    }
    // A still-running child will enqueue on finish. If finish won the race,
    // it observed Waiting and left this handoff responsible for the notice.
    queue_result(app, parent, id, delivery).map_or_else(Effects::none, |parent| release_results(app, &parent))
}

fn queue_result(app: &mut Runtime, parent: &str, id: &str, delivery: &Arc<Mutex<Delivery>>) -> Option<SessionId> {
    if *delivery.locked() != Delivery::Wake || app.state.interop.live.get(id).is_some_and(|child| !child.follow_up)
        || !app.state.interop.owns_opening(parent, id, delivery)
        || app.sessions().get(parent).is_none()
    {
        return None;
    }
    let pending = match app.state.interop.pending.get_mut(parent) {
        Some(pending) => pending,
        None => app.state.interop.pending.entry(parent.to_owned()).or_default(),
    };
    pending.push_back(PendingResult { id: id.to_owned(), delivery: delivery.clone() });
    Some(SessionId::from(parent))
}

#[doc(hidden)]
pub(crate) fn release_results(app: &mut Runtime, parent: &SessionId) -> Effects {
    if let Some(task) = child_decisions::release(app, parent) { return task; }
    if !app.state.interop.pending.contains_key(parent.as_str()) { return Effects::none(); }
    let Some(session) = app.sessions().get(parent.as_str()) else { return Effects::none() };
    let Some(writer) = session.writer.clone().filter(|_| session.live_harness().is_some()) else { return Effects::none() };
    if session.busy() || session.with_journal(sessions::dom_busy) { return Effects::none(); }
    let Some((key, mut pending)) = app.state.interop.pending.remove_entry(parent.as_str()) else { return Effects::none() };
    for _ in 0..pending.len() {
        let Some(PendingResult { id, delivery }) = pending.pop_front() else { break };
        let mut state = delivery.locked();
        if *state != Delivery::Wake { continue; }
        let interop = &app.state.interop;
        if !interop.owns_opening(parent.as_str(), &id, &delivery) { continue; }
        let Some((job, value)) = interop.with_job(&writer, parent.as_str(), &id, |dom, job| {
            if job.bool_attr(attr::DELEGATION_DETACHED) == Some(true) || job.bool_attr(attr::RESULT_ACKNOWLEDGED) == Some(true) { return None; }
            let worker_running = job.int_attr(attr::CALL).and_then(|call| dom.get(NodeId(call as u64)))
                .and_then(|call| call.int_attr(native_attr::OMP_WORKER)).and_then(|worker| dom.get(NodeId(worker as u64)))
                .is_some_and(|worker| worker.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()));
            Some((job.id, (!worker_running).then(|| stored_result(&id, job))))
        }) else { continue };
        let Some(value) = value else {
            drop(state);
            pending.push_back(PendingResult { id, delivery });
            continue;
        };
        let sender = sessions::reserve_notice(app, parent).and_then(|send|
            reserve_turn(app, parent.as_str()).map(|()| send).map_err(|_| Effects::none()))
            .and_then(|send| writer.commit(Draft::set(job, attr::RESULT_ACKNOWLEDGED, true)).map(|_| send).map_err(|_| Effects::none()));
        let sender = match sender {
            Ok(send) => send,
            Err(wait) => {
                drop(state);
                pending.push_front(PendingResult { id, delivery });
                app.state.interop.pending.insert(key, pending);
                return wait;
            }
        };
        *state = Delivery::Acknowledged;
        if !pending.is_empty() { app.state.interop.pending.insert(key, pending); }
        let text = format!("Delegated task result from the app. The `text` field contains the child's output.\n\n{value}");
        let mut prompt = Prompt { text, by: "delegate".into(), ..Default::default() };
        jam::pings::attach_context(app, parent.as_str(), &mut prompt);
        return sessions::send_notice(app, parent.clone(), prompt, sender);
    }
    if !pending.is_empty() { app.state.interop.pending.insert(key, pending); }
    Effects::none()
}

pub(crate) fn release_ready(app: &mut Runtime, id: &SessionId) -> Effects {
    if app.state.interop.pending.is_empty() && app.state.interop.live.is_empty()
        && app.state.interop.session_tools.queued_sessions().next().is_none()
    {
        return Effects::none();
    }
    let mut parents = HashSet::from([id.as_str().to_owned()]);
    parents.extend(app.state.interop.pending.keys().cloned());
    parents.extend(app.state.interop.live.values().filter(|child| child.answer_by == child_decisions::AnswerBy::Parent).map(|child| child.parent.clone()));
    let mut tasks: Vec<_> = parents.into_iter().map(|parent| release_results(app, &SessionId::from(parent.as_str()))).collect();
    let queued: Vec<_> = app.state.interop.session_tools.queued_sessions().cloned().collect();
    tasks.extend(queued.into_iter().map(|id| session_tools::release(app, &SessionId::from(id.as_str()))));
    Effects::batch(tasks)
}

pub(crate) fn task_status(app: &mut Runtime, parent: &str, id: &str, access: AccessLevel) -> Result<Json, &'static str> {
    let writer = app.sessions().get(parent).and_then(|session| session.writer.clone()).ok_or("parent_not_active")?;
    if let Some(child) = app.state.interop.live.get(id).filter(|child| child.parent == parent) {
        app.state.interop.with_job(&writer, parent, id, |_, job| {
            (job.bool_attr(attr::DELEGATION_DETACHED) != Some(true)).then_some(())
        }).ok_or("task_not_found")?;
        let status = child.status.borrow();
        return Ok(if status["status"] == "queued" { status.clone() } else { child_decisions::status(app, id, Some(access)) });
    }
    let status = acknowledge_opening_result(app, &writer, parent, id)?;
    if status["status"] == "detached" { return Ok(status); }
    Ok(app.state.interop.idle.get(id).filter(|child| child.follow_up && child.parent == parent).map_or(status, |child| child.status.borrow().clone()))
}

/// The child's status updates and delivery, for [`Operation::Observe`], with the same scoping as [`task_status`].
/// Read-only: a finished result stays unacknowledged until [`Operation::Acknowledge`] arrives.
pub(crate) fn observe(app: &mut Runtime, parent: &str, id: &str) -> Result<Observation, &'static str> {
    let writer = app.sessions().get(parent).and_then(|session| session.writer.clone()).ok_or("parent_not_active")?;
    let interop = &app.state.interop;
    let live = interop.live.get(id).or_else(|| interop.idle.get(id).filter(|child| child.follow_up))
        .filter(|child| child.parent == parent);
    if let Some(child) = live {
        return interop.with_job(&writer, parent, id, |_, job| {
            (job.bool_attr(attr::DELEGATION_DETACHED) != Some(true)).then(|| (child.status.subscribe(), child.delivery.clone()))
        }).ok_or("task_not_found");
    }
    let status = interop.with_job(&writer, parent, id, |_, job| Some(stored_result(id, job))).ok_or("task_not_found")?;
    let delivery = interop.idle.get(id).filter(|child| child.parent == parent).map(|child| child.delivery.clone())
        .or_else(|| interop.pending.get(parent)?.iter().find(|result| result.id == id).map(|result| result.delivery.clone()))
        .unwrap_or_else(|| Arc::new(Mutex::new(Delivery::Waiting)));
    Ok((watch::channel(status).1, delivery))
}

/// Acknowledges one observed terminal snapshot. The child must still be at it: its status channel unchanged
/// since the observation and no follow-up turn started, so a newer turn keeps its own notice.
pub(crate) fn acknowledge_result(app: &mut Runtime, parent: &str, id: &str, snapshot: &Json, status: &watch::Receiver<Json>, delivery: &Arc<Mutex<Delivery>>) -> Json {
    if status.has_changed().unwrap_or(false) { return snapshot.clone(); }
    let Some(writer) = app.sessions().get(parent).and_then(|session| session.writer.clone()) else { return snapshot.clone() };
    let interop = &app.state.interop;
    let child = interop.child(id);
    // A follow-up turn gives the child a new delivery, even when its text is unchanged.
    if child.is_some_and(|child| child.parent != parent || !Arc::ptr_eq(&child.delivery, delivery)) { return snapshot.clone(); }
    // A durable-only observation has no live token. A timeout can enqueue
    // its first Wake after that read; validate the durable result below.
    if child.is_none() && *delivery.locked() != Delivery::Waiting
        && interop.pending.get(parent).and_then(|pending| pending.iter().find(|result| result.id == id))
            .is_some_and(|result| !Arc::ptr_eq(&result.delivery, delivery)) { return snapshot.clone(); }
    let Some(job) = interop.with_job(&writer, parent, id, |_, job| {
        if job.bool_attr(attr::DELEGATION_DETACHED) == Some(true) { return None; }
        let current = match child {
            Some(child) => *child.status.borrow() == *snapshot,
            None => stored_result(id, job) == *snapshot,
        };
        current.then_some(job.id)
    }) else { return snapshot.clone() };
    if writer.commit(Draft::set(job, attr::RESULT_ACKNOWLEDGED, true)).is_err() { return snapshot.clone(); }
    *delivery.locked() = Delivery::Acknowledged;
    app.state.interop.acknowledge_pending(parent, id);
    snapshot.clone()
}

pub(crate) fn acknowledge_opening_result(app: &mut Runtime, writer: &SessionWriter, parent: &str, id: &str) -> Result<Json, &'static str> {
    let (job, status, acknowledged) = app.state.interop.with_job(writer, parent, id, |_, job| {
        Some((job.id, stored_result(id, job), job.bool_attr(attr::RESULT_ACKNOWLEDGED).unwrap_or_default()))
    }).ok_or("task_not_found")?;
    if !acknowledged {
        writer.commit(Draft::set(job, attr::RESULT_ACKNOWLEDGED, true)).map_err(|_| "parent_journal_unavailable")?;
    }
    app.state.interop.acknowledge_pending(parent, id);
    Ok(status)
}

pub(crate) fn changed(app: &mut Runtime, change: &Change) -> Effects {
    let decisions = child_decisions::changed(app, change);
    if matches!(change, Change::Loaded(_) | Change::TurnStarted { .. } | Change::TurnEnded { .. } | Change::Closed(_)
        | Change::DecisionWaiting { .. } | Change::DecisionAnswered) {
        app.state.interop.session_tools.notify();
    }
    if let Change::Closed(id) = change { return Effects::batch([decisions, release_ready(app, id)]); }
    let id = match change {
        Change::TurnEnded { session, .. } | Change::Loaded(session) => session.as_str(),
        _ => return decisions,
    };
    if matches!(change, Change::Loaded(_))
        && let Some((root, label)) = app.state.interop.live.get_mut(id).and_then(|child| child.board_join.take())
        && let Err(error) = jam::join_as(app, &root, id, &label)
    {
        app.notify(error);
    }
    let Some(child) = app.state.interop.live.get(id) else { return decisions };
    let terminal = app.sessions().get(id).and_then(|session| session.with_journal(|dom| {
        let turn = match change {
            Change::TurnEnded { turn, .. } => dom.get(*turn)?,
            _ => sessions::turns(dom).last()?,
        };
        if child.previous_turn.is_some_and(|previous| turn.id <= previous) { return None; }
        let status = match turn.str_attr(attr::STATUS).and_then(TurnStatus::parse)? {
            TurnStatus::Done => JobStatus::Done,
            TurnStatus::Cancelled => JobStatus::Cancelled,
            TurnStatus::Error => JobStatus::Error,
            _ => return None,
        };
        let text = dom.children_of_kind(turn.id, ElementKind::Message)
            .filter(|message| message.str_attr(attr::ROLE) == Some(Role::Assistant.as_str())
                && message.str_attr(attr::KIND).is_none_or(|kind| kind == MessageKind::Text.as_str()))
            .enumerate().flat_map(|(index, message)| (index > 0).then_some('\n').into_iter().chain(message.text.chars()))
            .take(MAX_RESULT_CHARS + 1).collect::<String>();
        Some((status, text))
    }));
    Effects::batch([decisions, terminal.map_or_else(Effects::none, |(status, text)| finish(app, id, status, text))])
}

pub(crate) fn detach(app: &mut Runtime, parent: &str, id: &str) -> Effects {
    if !app.sessions().get(id).is_some_and(|session| session.is_local()) || !active_lineage(app, parent, id) {
        return Effects::none();
    }
    let Some(writer) = app.sessions().get(parent).and_then(|s| s.writer.clone()) else { return Effects::none() };
    let Some(job) = app.state.interop.with_job(&writer, parent, id, |_, job| {
        (job.bool_attr(attr::DELEGATION_DETACHED) != Some(true)).then_some(job.id)
    }) else { return Effects::none() };
    let Some(child_writer) = app.sessions().get(id).and_then(|s| s.writer.clone()) else { return Effects::none() };
    let Some(root) = child_writer.with_dom(|dom| dom.root().map(|root| root.id)) else { return Effects::none() };
    if let Err(error) = child_writer.commit(Draft::set(root, attr::DELEGATION_DETACHED, true)) {
        app.notify(format!("Can't detach this session: {error}"));
        return Effects::none();
    }
    if let Err(error) = writer.commit(Draft::set(job, attr::DELEGATION_DETACHED, true)) {
        let _ = child_writer.commit(Draft::clear(root, attr::DELEGATION_DETACHED));
        app.notify(format!("Can't detach this session: {error}"));
        return Effects::none();
    }
    if let Some(child) = app.state.interop.live.remove(id).or_else(|| app.state.interop.idle.remove(id)) {
        *child.delivery.locked() = Delivery::Acknowledged;
        child_decisions::cancel_question(app, id, child.question.as_ref());
        child_decisions::set_notice(&child, false);
        child.status.send_replace(json!({"id":id, "status":"detached"}));
    }
    app.state.interop.acknowledge_pending(parent, id);
    app.state.interop.session_tools.notify();
    sessions::open(app, SessionId::from(id))
}

pub(crate) fn closing(app: &mut Runtime, id: &str, writer: Option<&SessionWriter>) -> Effects {
    app.state.interop.pending.remove(id);
    app.state.interop.session_tools.close(id);
    let children = writer.map_or_else(Vec::new, |writer| active_children_in(app, id, writer));
    if let Some(question) = app.state.interop.live.get_mut(id).and_then(|child| child.question.take()) {
        child_decisions::cancel_question_in(writer, &question);
    }
    let mut tasks = vec![finish(app, id, JobStatus::Cancelled, String::new())];
    app.state.interop.idle.remove(id);
    for child in children {
        if let Some(child) = app.state.interop.live.get(&child) { *child.delivery.locked() = Delivery::Acknowledged; }
        tasks.push(cancel_child(app, id, &child, writer));
    }
    Effects::batch(tasks)
}

pub(crate) fn cancel(app: &mut Runtime, parent: &str, id: &str) -> Effects {
    if !is_active_child(app, parent, id) || runner_child(app, parent, id) { return Effects::none(); }
    cancel_child(app, parent, id, None)
}

fn cancel_child(app: &mut Runtime, parent: &str, id: &str, writer: Option<&SessionWriter>) -> Effects {
    if app.state.interop.live.get(id).is_some_and(|child| child.queued_delegate && child.parent == parent) {
        return finish(app, id, JobStatus::Cancelled, String::new());
    }
    if launch_review::cancel_in(app, parent, id, writer) { return finish(app, id, JobStatus::Cancelled, String::new()); }
    if app.state.interop.starting.as_deref() == Some(id) {
        app.state.interop.cancelled_start.insert(id.to_owned());
        app.state.interop.forget(id);
        finish(app, id, JobStatus::Cancelled, String::new())
    } else {
        sessions::interrupt_and_close(app, id)
    }
}

pub(crate) fn is_active_child(app: &Runtime, parent: &str, id: &str) -> bool {
    if let Some(writer) = app.sessions().get(parent).and_then(|session| session.writer)
        && app.state.interop.with_job(&writer, parent, id, |_, job| job.bool_attr(attr::DELEGATION_DETACHED)) == Some(true)
    {
        return false;
    }
    active_lineage(app, parent, id)
}

fn active_lineage(app: &Runtime, parent: &str, id: &str) -> bool {
    app.state.interop.live.get(id).is_some_and(|child| child.parent == parent)
        || app.sessions().get(id).is_some_and(|session| session.is_local() && session.with_journal(|dom| {
            dom.root().is_some_and(|root| root.bool_attr(attr::DELEGATION_DETACHED) != Some(true) && root.str_attr(attr::PARENT_SESSION) == Some(parent)
                && root.str_attr(attr::DELEGATED_ACCESS).is_some())
        }))
}

pub(crate) fn active_children(app: &Runtime, parent: &str) -> Vec<String> {
    let Some(writer) = app.sessions().get(parent).and_then(|session| session.writer) else { return Vec::new() };
    active_children_in(app, parent, &writer)
}

fn active_children_in(app: &Runtime, parent: &str, writer: &SessionWriter) -> Vec<String> {
    let mut ids = writer.with_dom(|dom| delegations(dom)
        .filter(|job| !runner_job(dom, job) && job.bool_attr(attr::DELEGATION_DETACHED) != Some(true))
        .filter_map(|job| job.str_attr(attr::SESSION).map(str::to_owned)).collect::<Vec<_>>());
    // The parent journal was checked above; read child journals only after releasing it.
    ids.retain(|id| active_lineage(app, parent, id));
    ids
}

#[doc(hidden)]
pub(crate) fn task_cancel(app: &mut Runtime, parent: &str, id: &str, caller_access: AccessLevel) -> Result<(Json, Effects), &'static str> {
    if runner_child(app, parent, id) { return Err("graph_node_use_jam_cancel"); }
    let mut tasks = vec![(parent.to_owned(), id.to_owned())];
    let mut seen = HashSet::from([parent.to_owned()]);
    while let Some((parent, child)) = tasks.pop() {
        if !seen.insert(child.clone()) { return Err("ancestor_loop"); }
        let access = app.sessions().get(&parent).and_then(|session| session.with_journal(|dom| {
            let job = task_job(dom, &child)?;
            if job.bool_attr(attr::DELEGATION_DETACHED) == Some(true) { return None; }
            AccessLevel::parse(job.str_attr(attr::DELEGATED_ACCESS)?).ok()
        })).ok_or("task_not_found")?;
        if access > caller_access { return Err("access_escalation_denied"); }
        tasks.extend(active_children(app, &child).into_iter().map(|id| (child.clone(), id)));
    }
    let status = if let Some(child) = app.state.interop.live.get(id) {
        child.writer.commit(Draft::set(child.job, attr::RESULT_ACKNOWLEDGED, true)).map_err(|_| "parent_journal_unavailable")?;
        *child.delivery.locked() = Delivery::Acknowledged;
        result(id, JobStatus::Cancelled, "", false)
    } else {
        task_status(app, parent, id, caller_access)?
    };
    let task = cancel(app, parent, id);
    Ok((status, task))
}

#[cfg(test)]
mod tests;
