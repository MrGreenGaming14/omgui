pub(super) mod child_decisions;
mod session_tools;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iced::{Subscription, Task};
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts::harness::{AccessLevel, Prompt, SessionConfig, check_delegation_limits};
use omgui_contracts::tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_core::{CallStatus, Dom, Draft, ElementKind, JobKind, JobStatus, MessageKind, Node, NodeId, PatchSink, Role, TurnStatus, Value, attr};
use omgui_mcp::{HttpHost, ToolServer};
use omgui_settings::app::ConfigStore;
use omgui_util::{LockExt, time::now_ms};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use tokio::sync::{mpsc, oneshot, watch};

use crate::app::{App, Message};
use crate::sessions::{self, Change, Spawn, SpawnStart, Target};
use crate::watch::{PtrKey, Source};

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Isolation { #[default] Shared, Worktree }

#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Mode { #[default] Wait, Async }

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Delegate {
    task: String,
    harness: String,
    title: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    role: Option<String>,
    access: Option<String>,
    #[serde(default)]
    isolation: Isolation,
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    answer_by: child_decisions::AnswerBy,
    timeout_ms: Option<u64>,
    request_id: Option<String>,
}

#[derive(Clone, Debug)]
enum Operation { Capabilities, Delegate(Delegate), Status(String), Cancel(String), Answer(child_decisions::Args), Question(child_decisions::QuestionArgs), Session(session_tools::Operation), Wake(String, Arc<Mutex<Delivery>>) }

type Outcome = Result<(String, watch::Receiver<Json>, Arc<Mutex<Delivery>>), &'static str>;

#[derive(Clone, Debug)]
enum Reply { Capabilities(Json), Delegate(Outcome), Status(Result<Json, &'static str>), Cancel(Result<Json, &'static str>), Answer(Result<Json, &'static str>), Question(Result<Json, &'static str>), Session(Result<session_tools::Answer, &'static str>) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Delivery { Waiting, Wake, Acknowledged }

#[derive(Clone, Debug)]
pub struct Request {
    session: String,
    operation: Operation,
    reply: Arc<Mutex<Option<oneshot::Sender<Reply>>>>,
    retries: u8,
}

impl Request {
    fn reply(&self, value: Reply) -> bool {
        self.reply.locked().take().is_some_and(|reply| reply.send(value).is_ok())
    }

    fn has_listener(&self) -> bool {
        self.reply.locked().as_ref().is_some_and(|reply| !reply.is_closed())
    }
}

struct Requests(Arc<tokio::sync::Mutex<mpsc::Receiver<Request>>>);

impl Source for Requests {
    type Item = Request;
    async fn next(&mut self) -> Option<Request> { self.0.lock().await.recv().await }
}

struct Child {
    parent: String,
    job: NodeId,
    writer: Arc<SessionWriter>,
    status: watch::Sender<Json>,
    delivery: Arc<Mutex<Delivery>>,
    answer_by: child_decisions::AnswerBy,
    opening_send: bool,
    follow_up: bool,
    previous_turn: Option<NodeId>,
    announced: HashSet<NodeId>,
    question: Option<(NodeId, Request)>,
}

struct PendingResult { id: String, delivery: Arc<Mutex<Delivery>> }

pub(super) struct Interop {
    pub host: Option<Arc<HttpHost>>,
    callers: Arc<Mutex<HashMap<String, CallCtx>>>,
    send: mpsc::Sender<Request>,
    recv: Arc<tokio::sync::Mutex<mpsc::Receiver<Request>>>,
    live: HashMap<String, Child>,
    idle: HashMap<String, Child>,
    pending: HashMap<String, VecDeque<PendingResult>>,
    session_tools: session_tools::State,
}

impl Default for Interop {
    fn default() -> Self {
        let (send, recv) = mpsc::channel(32);
        Self { host: None, callers: Default::default(), send, recv: Arc::new(tokio::sync::Mutex::new(recv)), live: HashMap::new(), idle: HashMap::new(), pending: HashMap::new(), session_tools: Default::default() }
    }
}

fn response(value: Json) -> ToolOutput { ToolOutput::text(value.to_string()) } // lint:allow MCP tool response payload
fn problem(code: &str) -> ToolOutput { ToolOutput::error(json!({"code":code}).to_string()) }

async fn submit(send: mpsc::Sender<Request>, session: String, operation: Operation) -> Option<Reply> {
    let (reply, recv) = oneshot::channel();
    let request = Request { session, operation, reply: Arc::new(Mutex::new(Some(reply))), retries: 0 };
    send.try_send(request).ok()?;
    recv.await.ok()
}

fn working(id: &str) -> Json { json!({"id": id, "status": "working"}) }

fn terminal(result: &Json) -> bool { matches!(result["status"].as_str(), Some("done" | "failed" | "cancelled" | "detached")) }

async fn delegate_result(send: mpsc::Sender<Request>, parent: String, id: String, mut status: watch::Receiver<Json>, delivery: Arc<Mutex<Delivery>>, mode: Mode, timeout: Duration) -> Json {
    if matches!(mode, Mode::Async) {
        let current = status.borrow();
        if terminal(&current) {
            *delivery.locked() = Delivery::Acknowledged;
            return current.clone();
        }
        return working(&id);
    }
    let result = match tokio::time::timeout(timeout, status.wait_for(|value| {
        terminal(value) || value["status"] == "waiting_for_input"
    })).await {
        Ok(Ok(result)) => result.clone(),
        _ => working(&id),
    };
    if terminal(&result) {
        *delivery.locked() = Delivery::Acknowledged;
        return result;
    }
    {
        let mut delivery = delivery.locked();
        if *delivery != Delivery::Waiting { return result; }
        *delivery = Delivery::Wake;
    }
    let request = Request { session: parent, operation: Operation::Wake(id.clone(), delivery), reply: Default::default(), retries: 0 };
    // Hand off even if the ordinary tool queue is full, without extending the caller's wait.
    if let Err(mpsc::error::TrySendError::Full(request)) = send.try_send(request) {
        tokio::spawn(async move { let _ = send.send(request).await; });
    }
    result
}

impl Interop {
    pub fn server(&self, config: ConfigStore) -> ToolServer {
        ToolServer::new(self.tools(config), "loa")
    }

    pub fn tools(&self, config: ConfigStore) -> Vec<ToolSpec> {
        let callers = Arc::clone(&self.callers);
        let info = ToolSpec {
            name: "session_info".into(),
            description: "Read the calling session's identity, harness, approval mode and parent.".into(),
            input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
            read_only: true,
            destructive: false,
            run: Arc::new(move |caller, _| {
                let ctx = callers.locked().get(&caller.session_id).cloned();
                let output = match ctx {
                    Some(ref ctx) if !config.load().is_ok_and(|config| {
                        ctx.harness.as_deref().is_some_and(|harness| config.interop.inject(harness))
                    }) => problem("interop_disabled"),
                    Some(ctx) => response(json!({
                        "session": ctx.session_id, "harness": ctx.harness,
                        "approval_mode": ctx.approval_mode, "parent": ctx.parent,
                    })),
                    None => problem("parent_not_active"),
                };
                Box::pin(async move { Ok(output) })
            }),
        };
        let send = self.send.clone();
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
        let send = self.send.clone();
        let delegate = ToolSpec::typed("delegate", "Start a child session in your project to run a task. Use interop_capabilities to see available targets and access. Set answer_by to parent to receive and answer the child’s questions.", move |ctx, args: Delegate| {
            let send = send.clone();
            async move {
                let timeout = Duration::from_millis(args.timeout_ms.unwrap_or(45_000).min(45_000));
                let mode = args.mode.clone();
                let result = submit(send.clone(), ctx.session_id.clone(), Operation::Delegate(args)).await;
                let output = match result {
                    Some(Reply::Delegate(Ok((id, status, delivery)))) => {
                        response(delegate_result(send, ctx.session_id, id, status, delivery, mode, timeout).await)
                    }
                    Some(Reply::Delegate(Err(code))) => problem(code),
                    _ => problem("interop_busy"),
                };
                Ok(output)
            }
        });
        let send = self.send.clone();
        let status = ToolSpec::typed("task_status", "Read a delegated task’s status and acknowledge its result when it finishes.", move |ctx, args: TaskId| {
            let send = send.clone();
            async move { Ok(match submit(send, ctx.session_id, Operation::Status(args.id)).await {
                Some(Reply::Status(Ok(value))) => response(value),
                Some(Reply::Status(Err(code))) => problem(code),
                _ => problem("interop_busy"),
            }) }
        }).read_only();
        let send = self.send.clone();
        let cancel = ToolSpec::typed("task_cancel", "Interrupt and close a task you delegated, including its descendants.", move |ctx, args: TaskId| {
            let send = send.clone();
            async move { Ok(match submit(send, ctx.session_id, Operation::Cancel(args.id)).await {
                Some(Reply::Cancel(Ok(value))) => response(value),
                Some(Reply::Cancel(Err(code))) => problem(code),
                _ => problem("interop_busy"),
            }) }
        }).destructive();
        let mut tools = vec![info, caps, delegate, status, cancel, child_decisions::spec(&self.send)];
        tools.extend(session_tools::specs(&self.send));
        tools
    }

    pub fn delegated_tools(&self, config: ConfigStore) -> Vec<ToolSpec> {
        let mut tools = self.tools(config);
        tools.push(child_decisions::question_spec(&self.send));
        tools
    }

    pub fn register(&self, config: &mut SessionConfig, target: &Target<'_>, parent: Option<String>) {
        let approval_mode = config.delegated_access.map(|access| access.as_str().to_owned()).or_else(|| config.approval_mode.clone());
        let ctx = CallCtx {
            session_id: config.session_id.clone(),
            harness: Some(target.harness.to_owned()),
            approval_mode,
            parent,
        };
        self.callers.locked().insert(ctx.session_id.clone(), ctx.clone());
        if target.capabilities.mcp_servers && let Some(host) = &self.host {
            host.forget(&ctx.session_id);
            config.mcp_servers.push(host.spec("loa", "loa", &host.token(ctx)));
        }
    }

    pub fn forget(&self, session: &str) {
        self.callers.locked().remove(session);
        if let Some(host) = &self.host { host.forget(session); }
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let recv = Arc::clone(&self.recv);
        crate::watch::watch(PtrKey(&self.recv), move || Requests(recv), |request| Some(Message::Tools(super::Msg::Interop(request))))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TaskId { id: String }

fn source_access(mode: Option<&str>, harness: &str, dom: &Dom) -> AccessLevel {
    use AccessLevel::{Ask, Edits, Full, ReadOnly};
    let root = dom.root();
    if let Some(access) = root.and_then(|root| root.str_attr(attr::DELEGATED_ACCESS)) {
        return AccessLevel::parse(access).unwrap_or(ReadOnly);
    }
    if root.and_then(|root| root.str_attr(attr::MODE)) == Some("plan") { return ReadOnly; }
    // Only OMP uses the app's approval setting. Other source modes are harness-owned.
    match (harness, mode) {
        ("omp", Some("yolo")) => Full,
        ("omp", Some("write")) => Edits,
        ("omp", Some("always-ask" | "always-ask-cached") | None) => Ask,
        _ => ReadOnly,
    }
}

fn caller_access(app: &App, id: &str, config: Option<&omgui_settings::app::Config>) -> Result<AccessLevel, &'static str> {
    let caller = app.tools.interop.callers.locked().get(id).cloned().ok_or("parent_not_active")?;
    let session = app.sessions.get(id).filter(|session| session.is_local() && session.harness.is_some()).ok_or("parent_not_active")?;
    let harness = caller.harness.as_deref().ok_or("parent_not_active")?;
    if !config.is_some_and(|config| config.interop.inject(harness)) { return Err("interop_disabled"); }
    Ok(session.with_journal(|dom| source_access(caller.approval_mode.as_deref(), harness, dom)))
}

pub(super) fn handle(app: &mut App, mut request: Request) -> Task<Message> {
    if let Operation::Wake(id, delivery) = &request.operation {
        return queue_result(app, &request.session, id, delivery.clone());
    }
    let config = app.services.config.load().ok();
    if let Operation::Answer(args) = &request.operation {
        let result = caller_access(app, &request.session, config.as_ref())
            .and_then(|access| child_decisions::answer(app, &request, args, access));
        return match result {
            Ok(task) => task,
            Err(code) => { request.reply(Reply::Answer(Err(code))); Task::none() }
        };
    }
    if let Operation::Question(args) = &request.operation {
        if let Err(code) = caller_access(app, &request.session, config.as_ref())
            .and_then(|_| child_decisions::raise(app, &request, args))
        {
            request.reply(Reply::Question(Err(code)));
        }
        return Task::none();
    }
    let result = (|| {
        let access = caller_access(app, &request.session, config.as_ref())?;
        let policy = &config.as_ref().ok_or("interop_disabled")?.interop;
        match &request.operation {
            Operation::Capabilities => {
                let targets: Vec<_> = app.services.harnesses.list.iter().filter(|h| h.available && policy.target(&h.id)).filter_map(|target| {
                    let levels: Vec<_> = target.adapter.delegation_access().iter().copied().filter(|level| *level <= access).map(AccessLevel::as_str).collect();
                    (!levels.is_empty()).then(|| json!({
                        "harness": target.id, "access": levels,
                        "models": crate::settings::models::delegation_models(app, &target.id),
                    }))
                }).collect();
                Ok((Reply::Capabilities(json!({"caller_access":access.as_str(),"targets":targets})), Task::none()))
            }
            Operation::Delegate(args) => start(app, &request.session, args, policy, access),
            Operation::Status(id) => task_status(app, &request.session, id, access).map(|status| (Reply::Status(Ok(status)), Task::none())),
            Operation::Cancel(id) => task_cancel(app, &request.session, id, access).map(|(status, task)| (Reply::Cancel(Ok(status)), task)),
            Operation::Session(operation) => session_tools::handle(app, &request.session, operation, access).map(|(answer, task)| (Reply::Session(Ok(answer)), task)),
            Operation::Wake(..) | Operation::Answer(..) | Operation::Question(..) => unreachable!(),
        }
    })();
    match result {
        Ok((reply, task)) => { request.reply(reply); task }
        Err("parent_call_pending") if request.retries < 80 => {
            request.retries += 1;
            Task::perform(tokio::time::sleep(Duration::from_millis(25)), move |()| Message::Tools(super::Msg::Interop(request.clone())))
        }
        Err(code) => {
            request.reply(match &request.operation {
                Operation::Delegate(_) => Reply::Delegate(Err(code)),
                Operation::Capabilities => Reply::Capabilities(json!({"code":code})),
                Operation::Status(_) => Reply::Status(Err(code)),
                Operation::Cancel(_) => Reply::Cancel(Err(code)),
                Operation::Session(_) => Reply::Session(Err(code)),
                Operation::Wake(..) | Operation::Answer(..) | Operation::Question(..) => unreachable!(),
            });
            Task::none()
        }
    }
}

fn start(app: &mut App, parent_id: &str, args: &Delegate, policy: &omgui_settings::app::InteropSettings, caller_access: AccessLevel) -> Result<(Reply, Task<Message>), &'static str> {
    let parent = app.sessions.get(parent_id).ok_or("parent_not_active")?;
    let writer = parent.writer.clone().ok_or("parent_not_active")?;
    if let Some(session) = args.request_id.as_deref().and_then(|id| writer.with_dom(|dom| prior_request(dom, id))) {
        let (updates, delivery) = match app.tools.interop.live.get(&session).filter(|child| !child.follow_up && child.parent == parent_id) {
            Some(child) => (child.status.subscribe(), child.delivery.clone()),
            None => {
                let status = acknowledge_opening_result(app, &writer, parent_id, &session)?;
                (watch::channel(status).1, Arc::new(Mutex::new(Delivery::Acknowledged)))
            }
        };
        return Ok((Reply::Delegate(Ok((session, updates, delivery))), Task::none()));
    }
    if !policy.target(&args.harness) { return Err("target_disabled"); }
    let adapter = app.services.harnesses.runnable(&args.harness).ok_or("target_unavailable")?;
    let requested = args.access.as_deref().map(AccessLevel::parse).transpose().map_err(|_| "unknown_access_level")?;
    let access = caller_access.for_child(requested, adapter.delegation_access()).map_err(|error|
        if error.msg == "access_escalation_denied" { "access_escalation_denied" } else { "target_access_unsupported" })?;
    validate(args)?;
    let (call, cwd, project) = writer.with_dom(|dom| -> Result<_, &'static str> {
        let root = dom.root().ok_or("parent_not_active")?;
        let call = call_node(dom, args).ok_or("parent_call_pending")?;
        let cwd = root.str_attr(attr::CWD).filter(|cwd| !cwd.is_empty()).ok_or("parent_cwd_unavailable")?;
        Ok((call, PathBuf::from(cwd), root.str_attr(attr::PROJECT).map(str::to_owned)))
    })?;
    if !cwd.is_absolute() || !cwd.is_dir() { return Err("parent_cwd_unavailable"); }
    if app.sessions.starting.is_some() { return Err("session_starting"); }
    let id = sessions::new_session_id();
    check_capacity(app, parent_id, &id, policy)?;
    let role = args.role.as_deref().unwrap_or("general");
    let title = args.title.as_deref().map(str::trim).filter(|title| !title.is_empty()).unwrap_or(role);
    let (config, prompt) = (
        SessionConfig {
            session_id: id.clone(), node: app.services.node.key.clone(), cwd, project,
            executable: app.services.harnesses.get(&args.harness).and_then(|h| h.executable.clone()),
            model: args.model.clone(), effort: args.effort.clone(), delegated_access: Some(access), named: true,
            ..Default::default()
        },
        Prompt { text: format!("Act as the {role} sub-agent.\n\n{}", args.task.trim()), by: "delegate".into(), ..Default::default() },
    );
    let mut attrs = vec![(attr::KIND, JobKind::Subagent.into()), (attr::STATUS, JobStatus::Running.into()), (attr::CALL, call.into()),
        (attr::ID, Value::from(id.as_str())), (attr::SESSION, id.as_str().into()), (attr::DELEGATED_ACCESS, access.as_str().into()), (attr::TITLE, title.into()), (attr::AGENT, role.into()), (attr::STARTED, now_ms().into())];
    attrs.push((attr::HARNESS, args.harness.as_str().into()));
    attrs.extend(args.model.as_deref().map(|model| (attr::MODEL, model.into())));
    attrs.extend(args.request_id.as_deref().map(|value| (attr::REQUEST_ID, value.into())));
    let job = writer.commit(Draft::insert(call, ElementKind::Job, attrs, "")).map_err(|_| "parent_journal_unavailable")?.node;
    let (status, updates) = watch::channel(working(&id));
    let delivery = Arc::new(Mutex::new(if matches!(args.mode, Mode::Async) { Delivery::Wake } else { Delivery::Waiting }));
    app.tools.interop.live.insert(id.clone(), Child { parent: parent_id.to_owned(), job, writer, status, delivery: delivery.clone(), answer_by: args.answer_by, opening_send: true, follow_up: false, previous_turn: None, announced: HashSet::new(), question: None });
    let start = start_child(app, args, parent_id, call, title, adapter);
    let task = sessions::spawn(app, Spawn { id: SessionId::from(id.as_str()), harness: args.harness.clone(), start, prompt: Some(prompt), delegated: Some((config, parent_id.to_owned())) });
    Ok((Reply::Delegate(Ok((id, updates, delivery))), task))
}

fn running_counts(app: &App, parent_id: &str, id: &str) -> (usize, usize) {
    let live = &app.tools.interop.live;
    let mut total = live.len();
    let mut siblings = live.values().filter(|child| child.parent == parent_id).count();
    // Reopened and user-detached sessions can run without an owner in this process.
    for (session_id, session) in &app.sessions.open {
        if session_id.as_str() == id || live.contains_key(session_id.as_str()) || !session.is_local()
            || (app.tools.interop.idle.contains_key(session_id.as_str()) && session.live_harness().is_some()) { continue; }
        if session.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some())
            && (session.busy() || (session.live_harness().is_some() && sessions::dom_busy(dom)))) {
            total += 1;
            if is_active_child(app, parent_id, session_id.as_str()) { siblings += 1; }
        }
    }
    (siblings, total)
}

fn check_capacity(app: &App, parent_id: &str, id: &str, policy: &omgui_settings::app::InteropSettings) -> Result<(), &'static str> {
    let ancestors = ancestors(app, parent_id)?;
    let ancestor_refs: Vec<_> = ancestors.iter().map(String::as_str).collect();
    let (siblings, total) = running_counts(app, parent_id, id);
    check_delegation_limits(&ancestor_refs, id, siblings, total, policy.max_depth, policy.max_children, policy.max_live)
        .map_err(|error| match error.msg.as_str() {
            "depth_exceeded" => "depth_exceeded",
            "too_many_children" => "too_many_children",
            "ancestor_loop" => "ancestor_loop",
            _ => "parent_not_active",
        })
}

// The app update loop serializes the capacity check and the move into the running set.
// The opening delegation owns its result and wake. Explicit later sends own separate turns.
pub(super) fn reserve_turn(app: &mut App, id: &str) -> Result<(), &'static str> {
    let Some(session) = app.sessions.get(id) else { return Ok(()) };
    if let Some(reason) = session.binding_send_block() { return Err(reason); }
    if app.tools.interop.live.contains_key(id) { return Ok(()) }
    if !session.with_journal(|dom| dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some())) { return Ok(()) }
    if !app.tools.interop.idle.contains_key(id) && (session.sent || session.with_journal(sessions::dom_busy)) { return Ok(()) }
    let config = app.services.config.load().map_err(|_| "interop_disabled")?;
    let Some(child) = app.tools.interop.idle.get(id) else {
        // A reopened child still belongs to the parent recorded in its journal, unless detached.
        let parent = session.with_journal(|dom| dom.root()?.str_attr(attr::PARENT_SESSION).map(str::to_owned));
        if let Some(parent) = parent.filter(|parent| is_active_child(app, parent, id)) {
            return check_capacity(app, &parent, id, &config.interop);
        }
        return if running_counts(app, "", id).1 < config.interop.max_live { Ok(()) } else { Err("too_many_children") };
    };
    check_capacity(app, &child.parent, id, &config.interop)?;
    if session.live_harness().is_none() { return Ok(()) }
    let previous = session.with_journal(|dom| sessions::turns(dom).filter(|turn| !turn.is_open_turn()).last().map(|turn| turn.id));
    let Some(mut child) = app.tools.interop.idle.remove(id) else { return Ok(()) };
    child.opening_send = true;
    child.follow_up = true;
    child.previous_turn = previous;
    child.status = watch::channel(working(id)).0;
    child.delivery = Arc::new(Mutex::new(Delivery::Acknowledged));
    app.tools.interop.live.insert(id.to_owned(), child);
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) struct DelegatedSend(Option<Arc<Mutex<Delivery>>>);

impl DelegatedSend {
    pub(crate) fn begin(app: &mut App, id: &str) -> Option<Self> {
        let child = app.tools.interop.live.get_mut(id)?;
        Some(Self(std::mem::take(&mut child.opening_send).then(|| child.delivery.clone())))
    }

    pub(crate) fn opens_current_turn(&self, app: &App, id: &str) -> bool {
        app.tools.interop.live.get(id).is_some_and(|child|
            self.0.as_ref().is_some_and(|delivery| Arc::ptr_eq(delivery, &child.delivery)))
    }
}

fn validate(args: &Delegate) -> Result<(), &'static str> {
    let safe_selector = |value: &str| {
        !value.is_empty() && value.len() <= 256 && value.as_bytes()[0].is_ascii_alphanumeric()
            && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._:+-".contains(&b))
    };
    if args.task.trim().is_empty() || args.task.len() > 128 * 1024 { return Err("invalid_task"); }
    if args.model.as_deref().is_some_and(|model| !safe_selector(model)) { return Err("invalid_model"); }
    if args.effort.as_deref().is_some_and(|effort| !matches!(effort, "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "auto")) {
        return Err("invalid_effort");
    }
    if args.role.as_deref().is_some_and(|role| role.trim().is_empty() || role.len() > 128 || role.chars().any(char::is_control)) {
        return Err("invalid_role");
    }
    if args.request_id.as_ref().is_some_and(|id| id.trim().is_empty() || id.len() > 256) { return Err("invalid_request_id"); }
    if args.title.as_ref().is_some_and(|title| title.len() > 256) { return Err("invalid_title"); }
    Ok(())
}

fn call_node(dom: &Dom, args: &Delegate) -> Option<NodeId> {
    let expected = serde_json::to_value(args).ok()?;
    let mut calls = dom.iter().filter(|node| {
        node.kind == ElementKind::Call
            && matches!(node.str_attr(attr::TOOL), Some("delegate" | "mcp__loa__delegate" | "loa/delegate"))
            && node.str_attr(attr::STATUS) == Some(CallStatus::Running.as_str())
            && dom.children_of_kind(node.id, ElementKind::Job).next().is_none()
            && dom.children_of_kind(node.id, ElementKind::Input).any(|input| {
                serde_json::from_str::<Delegate>(&input.text).ok().and_then(|actual| serde_json::to_value(actual).ok()).as_ref() == Some(&expected)
            })
    }).map(|node| node.id);
    // Equivalent retries share a child. Anchor it to the oldest matching call.
    if args.request_id.is_some() { return calls.min(); }
    let call = calls.next()?;
    calls.next().is_none().then_some(call)
}

fn prior_request(dom: &Dom, request_id: &str) -> Option<String> {
    let job = delegations(dom).find(|node| node.str_attr(attr::REQUEST_ID) == Some(request_id))?;
    job.str_attr(attr::SESSION).map(str::to_owned)
}

fn delegations(dom: &Dom) -> impl Iterator<Item = &Node> {
    dom.iter().filter(|node| node.kind == ElementKind::Job && node.str_attr(attr::KIND) == Some(JobKind::Subagent.as_str())
        && node.str_attr(attr::DELEGATED_ACCESS).is_some())
}

fn task_job<'a>(dom: &'a Dom, id: &str) -> Option<&'a Node> {
    delegations(dom).find(|job| job.str_attr(attr::SESSION) == Some(id))
}

fn stored_result(id: &str, job: &Node) -> Json {
    if job.bool_attr(attr::DELEGATION_DETACHED) == Some(true) { return json!({"id":id, "status":"detached"}); }
    let status = job.str_attr(attr::STATUS).and_then(JobStatus::parse).unwrap_or(JobStatus::Cancelled);
    // A running record without a live entry belongs to a previous app run.
    let status = if status == JobStatus::Running { JobStatus::Cancelled } else { status };
    result(id, status, &job.text, job.bool_attr(attr::TRUNCATED).unwrap_or_default())
}

fn result(id: &str, status: JobStatus, text: &str, truncated: bool) -> Json {
    let status = match status {
        JobStatus::Done => "done",
        JobStatus::Error => "failed",
        JobStatus::Cancelled => "cancelled",
        JobStatus::Running => "working",
    };
    json!({"id": id, "status": status, "text": text, "truncated": truncated, "read": {"id": id}})
}

fn ancestors(app: &App, parent: &str) -> Result<Vec<String>, &'static str> {
    let mut ancestors = Vec::new();
    let mut current = Some(parent.to_owned());
    while let Some(id) = current {
        if ancestors.contains(&id) { return Err("ancestor_loop"); }
        let read = |dom: &Dom| dom.root().filter(|root| root.bool_attr(attr::DELEGATION_DETACHED) != Some(true)).and_then(|r| r.int_attr(attr::PARENT_CALL).and_then(|_| r.str_attr(attr::PARENT_SESSION))).map(str::to_owned);
        current = match app.sessions.get(&id) {
            Some(session) => session.with_journal(read),
            None => read(app.services.library.load(&id).map_err(|_| "parent_not_active")?.as_ref()),
        };
        ancestors.push(id);
    }
    Ok(ancestors)
}

fn start_child(app: &App, args: &Delegate, parent: &str, call: NodeId, title: &str, adapter: Arc<dyn omgui_contracts::harness::Adapter>) -> SpawnStart {
    let library = Arc::clone(&app.services.library);
    let worktree = matches!(args.isolation, Isolation::Worktree).then(|| app.services.dirs.data.join("delegations"));
    let (parent, title) = (parent.to_owned(), title.to_owned());
    Arc::new(move |mut config| {
        let (library, worktree, parent, title, adapter) = (library.clone(), worktree.clone(), parent.clone(), title.clone(), Arc::clone(&adapter));
        Box::pin(async move {
            let checkout = if let Some(worktree) = worktree {
                let (cwd, child) = (config.cwd.clone(), config.session_id.clone());
                let checkout = tokio::task::spawn_blocking(move || Worktree::create(&cwd, &worktree.join(child))).await
                    .map_err(|error| error.to_string())??;
                config.cwd = checkout.cwd.clone();
                Some(checkout)
            } else { None };
            let id = config.session_id.clone();
            let access = config.delegated_access.ok_or("target_access_unsupported")?;
            let writer = library.create(&id).map_err(|error| error.to_string())?.writer;
            let harness = adapter.start(config, Arc::clone(&writer) as Arc<dyn PatchSink>).await.map_err(|error| error.to_string())?;
            if let Err(error) = record_lineage(&writer, &parent, call, &title, access) {
                let _ = harness.shutdown().await;
                return Err(error);
            }
            if let Some(checkout) = checkout { checkout.keep(); }
            Ok(Arc::from(harness))
        })
    })
}

fn record_lineage(writer: &SessionWriter, parent: &str, call: NodeId, title: &str, access: AccessLevel) -> Result<(), String> {
    let root = writer.with_dom(|dom| dom.root().map(|root| root.id)).ok_or("child_journal_unavailable")?;
    for (name, value) in [(attr::PARENT_SESSION, Value::from(parent)), (attr::PARENT_CALL, call.into()),
        (attr::TITLE, title.into()), (attr::DELEGATED_ACCESS, access.as_str().into())] {
        writer.commit(Draft::set(root, name, value)).map_err(|error| error.to_string())?;
    }
    Ok(())
}

struct Worktree { source: PathBuf, root: PathBuf, cwd: PathBuf, keep: bool }

fn git(cwd: &Path, args: &[&str], path: Option<&Path>) -> Result<String, String> {
    use omgui_util::exec::NoWindow;
    let mut command = std::process::Command::new("git");
    command.no_window().current_dir(cwd).args(args).args(path);
    let output = command.output().map_err(|error| format!("worktree_unavailable: {error}"))?;
    if !output.status.success() { return Err(format!("worktree_unavailable: {}", String::from_utf8_lossy(&output.stderr).trim())); }
    String::from_utf8(output.stdout).map_err(|error| format!("worktree_unavailable: {error}"))
}

impl Worktree {
    fn create(cwd: &Path, path: &Path) -> Result<Self, String> {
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
        if !self.keep { let _ = git(&self.source, &["worktree", "remove", "--"], Some(&self.root)); }
    }
}

const MAX_RESULT_CHARS: usize = 16_384;

pub(super) fn finish(app: &mut App, id: &str, status: JobStatus, mut text: String) -> Task<Message> {
    let Some(mut child) = app.tools.interop.live.remove(id) else { return Task::none() };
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
    app.tools.interop.session_tools.notify();
    let wake = queue_result(app, &child.parent, id, child.delivery.clone());
    if app.sessions.get(id).is_some() { app.tools.interop.idle.insert(id.to_owned(), child); }
    wake
}

fn queue_result(app: &mut App, parent: &str, id: &str, delivery: Arc<Mutex<Delivery>>) -> Task<Message> {
    if *delivery.locked() != Delivery::Wake || app.tools.interop.live.get(id).is_some_and(|child| !child.follow_up)
        || app.sessions.get(parent).is_none()
    {
        return Task::none();
    }
    let pending = app.tools.interop.pending.entry(parent.to_owned()).or_default();
    if !pending.iter().any(|result| result.id == id) {
        pending.push_back(PendingResult { id: id.to_owned(), delivery });
    }
    release_results(app, &SessionId::from(parent))
}

pub(super) fn release_results(app: &mut App, parent: &SessionId) -> Task<Message> {
    if let Some(task) = child_decisions::release(app, parent) { return task; }
    let Some(session) = app.sessions.get(parent.as_str()) else { return Task::none() };
    let Some(writer) = session.writer.clone().filter(|_| session.harness.is_some()) else { return Task::none() };
    if session.busy() || session.with_journal(sessions::dom_busy) { return Task::none(); }
    let Some(mut pending) = app.tools.interop.pending.remove(parent.as_str()) else { return Task::none() };
    while let Some(PendingResult { id, delivery }) = pending.pop_front() {
        let mut state = delivery.locked();
        if *state != Delivery::Wake { continue; }
        let Some((job, value)) = writer.with_dom(|dom| {
            let job = task_job(dom, &id)?;
            (!job.bool_attr(attr::RESULT_ACKNOWLEDGED).unwrap_or_default()).then(|| (job.id, stored_result(&id, job)))
        }) else { continue };
        if reserve_turn(app, parent.as_str()).is_err() {
            drop(state);
            pending.push_front(PendingResult { id, delivery });
            app.tools.interop.pending.insert(parent.as_str().to_owned(), pending);
            return Task::none();
        }
        if writer.commit(Draft::set(job, attr::RESULT_ACKNOWLEDGED, true)).is_err() { continue; }
        *state = Delivery::Acknowledged;
        if !pending.is_empty() { app.tools.interop.pending.insert(parent.as_str().to_owned(), pending); }
        let text = format!("Delegated task result from the app. The `text` field contains the child's output.\n\n{value}");
        return sessions::send(app, parent.clone(), Prompt { text, by: "delegate".into(), ..Default::default() });
    }
    Task::none()
}

pub(super) fn release_ready(app: &mut App, id: &SessionId) -> Task<Message> {
    let mut parents = HashSet::from([id.as_str().to_owned()]);
    parents.extend(app.tools.interop.pending.keys().cloned());
    parents.extend(app.tools.interop.live.values().filter(|child| child.answer_by == child_decisions::AnswerBy::Parent).map(|child| child.parent.clone()));
    let mut tasks: Vec<_> = parents.into_iter().map(|parent| release_results(app, &SessionId::from(parent.as_str()))).collect();
    let queued: Vec<_> = app.tools.interop.session_tools.queued_sessions().cloned().collect();
    tasks.extend(queued.into_iter().map(|id| session_tools::release(app, &SessionId::from(id.as_str()))));
    Task::batch(tasks)
}

fn task_status(app: &mut App, parent: &str, id: &str, access: AccessLevel) -> Result<Json, &'static str> {
    let writer = app.sessions.get(parent).and_then(|session| session.writer.clone()).ok_or("parent_not_active")?;
    if app.tools.interop.live.get(id).is_some_and(|child| child.parent == parent) {
        if !writer.with_dom(|dom| task_job(dom, id).is_some()) { return Err("task_not_found"); }
        return Ok(child_decisions::status(app, id, Some(access)));
    }
    let status = acknowledge_opening_result(app, &writer, parent, id)?;
    Ok(app.tools.interop.idle.get(id).filter(|child| child.follow_up && child.parent == parent).map_or(status, |child| child.status.borrow().clone()))
}

fn acknowledge_opening_result(app: &mut App, writer: &SessionWriter, parent: &str, id: &str) -> Result<Json, &'static str> {
    let (job, status, acknowledged) = writer.with_dom(|dom| {
        task_job(dom, id).map(|job| (job.id, stored_result(id, job), job.bool_attr(attr::RESULT_ACKNOWLEDGED).unwrap_or_default()))
    }).ok_or("task_not_found")?;
    if !acknowledged {
        writer.commit(Draft::set(job, attr::RESULT_ACKNOWLEDGED, true)).map_err(|_| "parent_journal_unavailable")?;
    }
    if let Some(pending) = app.tools.interop.pending.get_mut(parent) {
        pending.retain(|result| {
            if result.id != id { return true; }
            *result.delivery.locked() = Delivery::Acknowledged;
            false
        });
    }
    Ok(status)
}

pub(super) fn changed(app: &mut App, change: &Change) -> Task<Message> {
    let decisions = child_decisions::changed(app, change);
    if matches!(change, Change::Loaded(_) | Change::TurnStarted { .. } | Change::TurnEnded { .. } | Change::Closed(_)
        | Change::DecisionWaiting { .. } | Change::DecisionAnswered { .. }) {
        app.tools.interop.session_tools.notify();
    }
    if let Change::Closed(id) = change { return Task::batch([decisions, release_ready(app, id)]); }
    let id = match change {
        Change::TurnEnded { session, .. } | Change::Loaded(session) => session.as_str(),
        _ => return decisions,
    };
    let Some(child) = app.tools.interop.live.get(id) else { return decisions };
    let terminal = app.sessions.get(id).and_then(|session| session.with_journal(|dom| {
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
    Task::batch([decisions, terminal.map_or_else(Task::none, |(status, text)| finish(app, id, status, text))])
}

pub(super) fn detach(app: &mut App, parent: &str, id: &str) -> Task<Message> {
    if !app.sessions.get(id).is_some_and(|session| session.is_local()) || !is_active_child(app, parent, id) {
        return Task::none();
    }
    let Some(writer) = app.sessions.get(parent).and_then(|s| s.writer.clone()) else { return Task::none() };
    let Some(job) = writer.with_dom(|dom| task_job(dom, id).map(|job| job.id)) else { return Task::none() };
    let Some(child_writer) = app.sessions.get(id).and_then(|s| s.writer.clone()) else { return Task::none() };
    let Some(root) = child_writer.with_dom(|dom| dom.root().map(|root| root.id)) else { return Task::none() };
    if let Err(error) = child_writer.commit(Draft::set(root, attr::DELEGATION_DETACHED, true)) {
        app.notify(format!("Can't detach this session: {error}"));
        return Task::none();
    }
    if let Err(error) = writer.commit(Draft::set(job, attr::DELEGATION_DETACHED, true)) {
        let _ = child_writer.commit(Draft::clear(root, attr::DELEGATION_DETACHED));
        app.notify(format!("Can't detach this session: {error}"));
        return Task::none();
    }
    if let Some(child) = app.tools.interop.live.remove(id).or_else(|| app.tools.interop.idle.remove(id)) {
        *child.delivery.locked() = Delivery::Acknowledged;
        child_decisions::cancel_question(app, id, child.question.as_ref());
        child_decisions::set_notice(&child, false);
        child.status.send_replace(json!({"id":id, "status":"detached"}));
    }
    if let Some(pending) = app.tools.interop.pending.get_mut(parent) {
        pending.retain(|result| {
            if result.id != id { return true; }
            *result.delivery.locked() = Delivery::Acknowledged;
            false
        });
    }
    app.tools.interop.session_tools.notify();
    sessions::open(app, SessionId::from(id))
}

pub(super) fn closing(app: &mut App, id: &str) -> Task<Message> {
    app.tools.interop.pending.remove(id);
    app.tools.interop.session_tools.close(id);
    let children = active_children(app, id);
    let mut tasks = vec![finish(app, id, JobStatus::Cancelled, String::new())];
    app.tools.interop.idle.remove(id);
    for child in children {
        if let Some(child) = app.tools.interop.live.get(&child) { *child.delivery.locked() = Delivery::Acknowledged; }
        tasks.push(cancel(app, id, &child));
    }
    Task::batch(tasks)
}

pub(super) fn cancel(app: &mut App, parent: &str, id: &str) -> Task<Message> {
    if !is_active_child(app, parent, id) { return Task::none(); }
    if app.sessions.starting.as_ref().is_some_and(|starting| starting.as_str() == id) {
        app.tools.interop.forget(id);
        finish(app, id, JobStatus::Cancelled, String::new())
    } else {
        sessions::interrupt_and_close(app, id)
    }
}

pub(super) fn is_active_child(app: &App, parent: &str, id: &str) -> bool {
    if app.sessions.get(parent).is_some_and(|s| s.with_journal(|dom| task_job(dom, id)
        .is_some_and(|job| job.bool_attr(attr::DELEGATION_DETACHED) == Some(true)))) { return false; }
    app.tools.interop.live.get(id).is_some_and(|child| child.parent == parent)
        || app.sessions.get(id).is_some_and(|session| session.is_local() && session.with_journal(|dom| {
            dom.root().is_some_and(|root| root.bool_attr(attr::DELEGATION_DETACHED) != Some(true) && root.str_attr(attr::PARENT_SESSION) == Some(parent)
                && root.str_attr(attr::DELEGATED_ACCESS).is_some())
        }))
}

fn active_children(app: &App, parent: &str) -> Vec<String> {
    app.sessions.get(parent).map_or_else(Vec::new, |session| {
        let ids = session.with_journal(|dom| delegations(dom).filter_map(|job| job.str_attr(attr::SESSION).map(str::to_owned)).collect::<Vec<_>>());
        ids.into_iter().filter(|id| is_active_child(app, parent, id)).collect()
    })
}

fn task_cancel(app: &mut App, parent: &str, id: &str, caller_access: AccessLevel) -> Result<(Json, Task<Message>), &'static str> {
    let mut tasks = vec![(parent.to_owned(), id.to_owned())];
    let mut seen = HashSet::from([parent.to_owned()]);
    while let Some((parent, child)) = tasks.pop() {
        if !seen.insert(child.clone()) { return Err("ancestor_loop"); }
        let access = app.sessions.get(&parent).and_then(|session| session.with_journal(|dom| {
            let job = task_job(dom, &child)?;
            if job.bool_attr(attr::DELEGATION_DETACHED) == Some(true) { return None; }
            AccessLevel::parse(job.str_attr(attr::DELEGATED_ACCESS)?).ok()
        })).ok_or("task_not_found")?;
        if access > caller_access { return Err("access_escalation_denied"); }
        tasks.extend(active_children(app, &child).into_iter().map(|id| (child.clone(), id)));
    }
    let status = if let Some(child) = app.tools.interop.live.get(id) {
        child.writer.commit(Draft::set(child.job, attr::RESULT_ACKNOWLEDGED, true)).map_err(|_| "parent_journal_unavailable")?;
        *child.delivery.locked() = Delivery::Acknowledged;
        result(id, JobStatus::Cancelled, "", false)
    } else {
        task_status(app, parent, id, caller_access)?
    };
    let task = cancel(app, parent, id);
    Ok((status, task))
}

pub(super) fn starting_child(app: &App, id: &str) -> bool { app.tools.interop.live.contains_key(id) }

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_contracts::harness::Capabilities;
    use omgui_harness::testing::ScriptedAdapter;

    fn call(writer: &SessionWriter, args: &Json) -> NodeId {
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
        let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, Value::from("mcp__loa__delegate")), (attr::STATUS, CallStatus::Running.into())], "")).unwrap().node;
        writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
        call
    }

    fn request(session: &str, operation: Operation) -> (Message, oneshot::Receiver<Reply>) {
        let (reply, recv) = oneshot::channel();
        let request = Request { session: session.to_owned(), operation, reply: Arc::new(Mutex::new(Some(reply))), retries: 0 };
        (Message::Tools(super::super::Msg::Interop(request)), recv)
    }

    fn target(app: &mut App) -> ScriptedAdapter {
        let target = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().queue_mid_turn().build())
            .with_delegation_access(&[AccessLevel::ReadOnly]);
        app.services.harnesses.add_adapter(Arc::new(target.clone()), "omp", true, None, None);
        target
    }

    #[test]
    fn delegation_starts_a_child_in_the_callers_workspace_and_reuses_its_request_id() {
        let mut test = App::test("claude");
        let target = target(&mut test.app);
        test.prompt("Private parent prompt");
        let parent = test.app.sessions.active.clone().unwrap();
        let writer = test.app.sessions.get(parent.as_str()).unwrap().writer.clone().unwrap();
        let parent_root = writer.with_dom(|dom| dom.root().unwrap().id);
        writer.commit(Draft::set(parent_root, attr::PROJECT, "original-project")).unwrap();
        let args = json!({"harness":"omp","model":"test-model","role":"reviewer","task":"Check the supplied text","title":"Review","request_id":"review-1","mode":"async"});
        let call = call(&writer, &args);
        let args: Delegate = serde_json::from_value(args).unwrap();
        let (capabilities, mut recv) = request(parent.as_str(), Operation::Capabilities);
        test.send(capabilities);
        let Reply::Capabilities(capabilities) = recv.try_recv().unwrap() else { panic!("expected capabilities") };
        assert_eq!(capabilities["caller_access"], "read-only");
        assert_eq!(capabilities["targets"][0]["harness"], "omp");
        assert_eq!(capabilities["targets"][0]["access"], json!(["read-only"]));

        let escalate = Delegate { access: Some("full".into()), ..args.clone() };
        let (message, mut recv) = request(parent.as_str(), Operation::Delegate(escalate));
        test.send(message);
        assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Err("access_escalation_denied"))));
        assert!(target.seen().configs.is_empty());
        let (message, mut recv) = request(parent.as_str(), Operation::Delegate(args.clone()));
        test.send(message);
        let Reply::Delegate(Ok((child, status, _))) = recv.try_recv().unwrap() else { panic!("expected a delegation") };
        assert_eq!(test.app.sessions.active.as_ref(), Some(&parent));
        let child_session = test.app.sessions.get(&child).unwrap();
        child_session.with_journal(|dom| {
            let root = dom.root().unwrap();
            assert_eq!(root.str_attr(attr::PARENT_SESSION), Some(parent.as_str()));
            assert_eq!(root.int_attr(attr::PARENT_CALL), i64::try_from(call.0).ok());
            assert_eq!(root.str_attr(attr::DELEGATED_ACCESS), Some("read-only"));
            assert_eq!(root.str_attr(attr::TITLE), Some("Review"));
        });
        let seen = target.seen();
        assert_eq!(seen.configs.len(), 1);
        assert_eq!(seen.configs[0].cwd, test.app.sessions.get(parent.as_str()).unwrap().cwd().unwrap());
        assert_eq!(seen.configs[0].project.as_deref(), Some("original-project"));
        assert!(seen.configs[0].mcp_servers.is_empty());
        let tools: Vec<_> = seen.configs[0].host_tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(tools, ["session_info", "interop_capabilities", "delegate", "task_status", "task_cancel", "task_answer", "sessions_list", "session_read", "session_send", "session_wait", "session_interrupt", "task_question"]);
        assert_eq!(seen.prompts, ["Act as the reviewer sub-agent.\n\nCheck the supplied text"]);
        let generation = test.app.sessions.get(parent.as_str()).unwrap().feed_generation;
        test.send(Message::Sessions(sessions::Msg::Feed(parent.clone(), generation, sessions::Feed::Synced(Arc::new(writer.with_dom(Dom::clone))))));
        {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), crate::shell::view(&test.app));
            assert!(ui.find("omp · test-model").is_ok(), "the parent shows the delegated tab and target");
        }
        assert!(!crate::panels::subagents::showing_child(&test.app), "a new tab keeps the parent selected");
        test.send(Message::Subagents(crate::panels::subagents::Msg::Select(Some(child.clone()))));
        assert!(crate::panels::subagents::showing_child(&test.app));
        let in_recents = |app: &App| crate::shell::sidebar::recents(app).iter().any(|row| row.id == child);
        assert!(!in_recents(&test.app));
        test.send(Message::Shell(crate::shell::Msg::Sidebar(crate::shell::sidebar::Msg::ShowDelegated(true))));
        assert!(in_recents(&test.app));
        let completion = changed(&mut test.app, &Change::Loaded(SessionId::from(child.as_str())));
        test.run(completion);
        assert_eq!(status.borrow()["text"], "ok");
        writer.with_dom(|dom| {
            let job = dom.children_of_kind(call, ElementKind::Job).next().unwrap();
            assert_eq!(job.str_attr(attr::SESSION), Some(child.as_str()));
            assert_eq!(job.str_attr(attr::STATUS), Some("done"));
        });
        use iced::futures::FutureExt;
        let transport = Interop::default();
        let tools = transport.tools(test.app.services.config.clone());
        let delegate = tools.iter().find(|tool| tool.name == "delegate").unwrap();
        let args = serde_json::to_value(args).unwrap();
        reserve_turn(&mut test.app, &child).unwrap();
        assert!(test.app.tools.interop.live[&child].follow_up);
        let retry_opening = |test: &mut crate::app::tests::TestApp| {
            let mut retry = (delegate.run)(CallCtx { session_id: parent.as_str().to_owned(), ..Default::default() }, args.clone());
            assert!(retry.as_mut().now_or_never().is_none());
            let request = transport.recv.try_lock().unwrap().try_recv().unwrap();
            test.send(Message::Tools(super::super::Msg::Interop(request)));
            let output = retry.now_or_never().unwrap().unwrap();
            assert!(!output.is_error);
            assert_eq!(serde_json::from_str::<Json>(&output.joined_text()).unwrap(), result(&child, JobStatus::Done, "ok", false));
            assert!(test.app.tools.interop.pending.get(parent.as_str()).is_none_or(VecDeque::is_empty));
            assert!(transport.recv.try_lock().unwrap().try_recv().is_err());
        };
        retry_opening(&mut test);
        assert_eq!(test.app.tools.interop.live[&child].status.borrow()["status"], "working");
        let completion = finish(&mut test.app, &child, JobStatus::Done, "Follow-up answer".into());
        test.run(completion);
        assert_eq!(test.app.tools.interop.idle[&child].status.borrow()["text"], "Follow-up answer");
        retry_opening(&mut test);
        assert_eq!(target.seen().configs.len(), 1);
    }

    #[test]
    fn overlapping_retries_share_the_job_on_the_oldest_equivalent_call() {
        let mut test = App::test("claude");
        let target = target(&mut test.app);
        test.prompt("Delegate a task");
        let parent = test.app.sessions.active.clone().unwrap();
        let writer = test.app.sessions.get(parent.as_str()).unwrap().writer.clone().unwrap();
        let input = json!({"harness":"omp","task":"Review","request_id":"retry","mode":"async"});
        let first = call(&writer, &input);
        let second = call(&writer, &input);
        let args: Delegate = serde_json::from_value(input).unwrap();
        let (original, mut original_reply) = request(parent.as_str(), Operation::Delegate(args.clone()));
        let (retry, mut retry_reply) = request(parent.as_str(), Operation::Delegate(args));
        test.send(original);
        test.send(retry);
        let Reply::Delegate(Ok((child, _, _))) = original_reply.try_recv().unwrap() else { panic!("expected a child") };
        let Reply::Delegate(Ok((same, _, _))) = retry_reply.try_recv().unwrap() else { panic!("expected the existing child") };
        assert_eq!(child, same);
        assert_eq!(target.seen().configs.len(), 1);
        writer.with_dom(|dom| {
            assert_eq!(delegations(dom).count(), 1);
            assert_eq!(dom.children_of_kind(first, ElementKind::Job).next().unwrap().str_attr(attr::SESSION), Some(child.as_str()));
            assert!(dom.children_of_kind(second, ElementKind::Job).next().is_none());
        });
    }

    #[tokio::test]
    async fn wait_returns_the_terminal_answer_or_upgrades_on_timeout() {
        let (send, mut requests) = mpsc::channel(1);
        let (_, completed) = watch::channel(result("child", JobStatus::Done, "answer", false));
        let delivery = Arc::new(Mutex::new(Delivery::Waiting));
        let value = delegate_result(send.clone(), "parent".into(), "child".into(), completed, delivery.clone(), Mode::Wait, Duration::ZERO).await;
        assert_eq!(value["text"], "answer");
        assert_eq!(*delivery.locked(), Delivery::Acknowledged);
        assert!(requests.try_recv().is_err());

        let (_running, updates) = watch::channel(working("child"));
        let delivery = Arc::new(Mutex::new(Delivery::Waiting));
        let value = delegate_result(send, "parent".into(), "child".into(), updates, delivery.clone(), Mode::Wait, Duration::from_millis(1)).await;
        assert_eq!(value, working("child"));
        assert_eq!(*delivery.locked(), Delivery::Wake);
        let request = requests.try_recv().unwrap();
        assert_eq!(request.session, "parent");
        assert!(matches!(request.operation, Operation::Wake(id, state) if id == "child" && Arc::ptr_eq(&state, &delivery)));
    }

    #[test]
    fn stopping_parent_routes_attached_workers_and_supported_native_jobs_to_their_owners() {
        use omgui_contracts::harness::{Feature, SessionState};
        use crate::app::tests::TestBinding;

        for native in [true, false] {
            let mut test = App::test("claude");
            let adapter = target(&mut test.app).with_question();
            test.app.services.harnesses.add_adapter(Arc::new(adapter.clone()), "omp", true, None, None);
            let parent = SessionId::from(test.session("Parent prompt"));
            let writer = test.app.sessions.get(parent.as_str()).unwrap().writer.clone().unwrap();
            let mut launch = |title: &str| {
                let args = json!({"harness":"omp","task":title,"title":title});
                call(&writer, &args);
                let (message, mut recv) = request(parent.as_str(), Operation::Delegate(serde_json::from_value(args).unwrap()));
                test.send(message);
                let Reply::Delegate(Ok((id, _, _))) = recv.try_recv().unwrap() else { panic!("expected child") };
                test.until("child is waiting", |app| task_job(&app.sessions.get(parent.as_str()).unwrap().dom, &id)
                    .is_some_and(|job| job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true)));
                id
            };
            let keep = launch("Independent");
            let stop = launch("Attached");
            let detached = detach(&mut test.app, parent.as_str(), &keep);
            test.run(detached);
            let reopen = sessions::open(&mut test.app, parent.clone());
            test.run(reopen);
            let features = if native { &[Feature::CancelSubagent][..] } else { &[] };
            let fake = ScriptedAdapter::new("fake").capabilities(Capabilities::builder().features(features).build());
            test.app.services.harnesses.add_adapter(Arc::new(fake), "fake", true, None, None);
            let binding = Arc::new(TestBinding::new(SessionState::Idle));
            let session = test.app.sessions.get_mut(parent.as_str()).unwrap();
            session.harness = Some(binding.clone());
            let turn = writer.with_dom(|dom| sessions::turns(dom).last().unwrap().id);
            writer.commit(Draft::insert(turn, ElementKind::Job, [(attr::ID, "coordinator"), (attr::KIND, "subagent"), (attr::STATUS, "running")], "")).unwrap();
            session.dom = writer.with_dom(Clone::clone);
            session.stop = true;
            let ended = sessions::react(&mut test.app, &Change::TurnEnded { session: parent.clone(), turn, status: TurnStatus::Cancelled });
            test.run(ended);
            let ask = test.app.shell.ask.take().expect("attached workers can be stopped");
            assert_eq!(ask.text, if native { "2 agents are still running. Stop them too?" } else { "1 agent is still running. Stop them too?" });
            test.send(ask.yes);
            assert!(test.app.sessions.get(&stop).is_none());
            assert!(test.app.sessions.get(&keep).is_some());
            assert_eq!(adapter.seen().interrupts, 1);
            assert_eq!(binding.cancelled(), if native { vec!["coordinator".to_owned()] } else { Vec::new() });
        }
    }

    #[test]
    fn delegated_tab_renders_streamed_output_and_stops_the_child() {
        use crate::shell::chat_tile;

        let mut test = App::test("claude");
        let adapter = target(&mut test.app).with_question();
        test.app.services.harnesses.add_adapter(Arc::new(adapter.clone()), "omp", true, None, None);
        let parent = test.session("Parent prompt");
        let writer = test.app.sessions.get(&parent).unwrap().writer.clone().unwrap();
        let args = json!({"harness":"omp","title":"Check streaming","task":"Pick a color","mode":"async"});
        call(&writer, &args);
        let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((child, status, _))) = reply.try_recv().unwrap() else { panic!("expected a child") };
        test.until("the delegated tab is waiting for input", |app| {
            task_job(&app.sessions.get(&parent).unwrap().dom, &child).and_then(|job| job.bool_attr(attr::WAITING_FOR_INPUT)) == Some(true)
        });

        let messages = {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), chat_tile(&test.app));
            assert!(ui.find("Waiting for input").is_ok());
            ui.click("Check streaming").expect("the parent shows a selectable delegated tab");
            ui.into_messages()
        };
        for message in messages { test.send(message); }
        assert!(crate::panels::subagents::showing_child(&test.app));

        let writer = test.app.sessions.get(&child).unwrap().writer.clone().unwrap();
        let turn = writer.with_dom(|dom| sessions::turns(dom).next().unwrap().id);
        let output = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "")).unwrap();
        writer.commit(Draft::append(output.node, "Transcript update for this child")).unwrap();
        test.until("the child feed applies the streamed output", |app| {
            app.sessions.get(&child).and_then(|session| session.dom.get(output.node))
                .is_some_and(|message| message.text == "Transcript update for this child")
        });

        let messages = {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), chat_tile(&test.app));
            assert!(ui.find("Transcript update for this child").is_ok());
            ui.click("Stop").expect("the live delegated tab shows Stop");
            ui.into_messages()
        };
        for message in messages { test.send(message); }
        assert_eq!(status.borrow()["status"], "cancelled");
        assert!(test.app.sessions.get(&child).is_none());
        assert_eq!(adapter.seen().interrupts, 1);
        assert_eq!(test.app.sessions.active.as_ref().map(SessionId::as_str), Some(parent.as_str()));
    }

    #[test]
    fn async_result_wakes_the_parent_once_unless_status_acknowledges_it() {
        for poll in [false, true] {
            let mut test = App::test("claude");
            target(&mut test.app);
            let parent = test.session("Parent prompt");
            let writer = test.app.sessions.get(&parent).unwrap().writer.clone().unwrap();
            let args = json!({"harness":"omp","task":"Check the supplied text","mode":"async","request_id":"review"});
            let call = call(&writer, &args);
            let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(args.clone()).unwrap()));
            test.send(message);
            let Reply::Delegate(Ok((child, status, _))) = recv.try_recv().unwrap() else { panic!("expected a delegation") };
            test.until("the child finishes", |_| terminal(&status.borrow()));
            assert_eq!(test.harness.seen().prompts, ["Parent prompt"]);

            if poll {
                let (message, mut recv) = request(&parent, Operation::Status(child.clone()));
                test.send(message);
                let Reply::Status(Ok(value)) = recv.try_recv().unwrap() else { panic!("expected a task status") };
                assert_eq!(value["status"], "done");
                assert_eq!(value["text"], "ok");
                assert_eq!(value["read"]["id"], child);
            }

            let turn = writer.with_dom(|dom| dom.get(call).unwrap().parent);
            let finished = writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap().seq;
            test.until("the parent processes its completed turn", |app| {
                app.sessions.get(&parent).is_some_and(|session| session.dom.seq() >= finished && !session.busy())
            });
            let (message, _) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
            test.send(message);
            let repeat = queue_result(&mut test.app, &parent, &child, Arc::new(Mutex::new(Delivery::Wake)));
            test.run(repeat);
            let prompts = test.harness.seen().prompts;
            assert_eq!(prompts.len(), if poll { 1 } else { 2 });
            if !poll {
                assert!(prompts[1].contains(&child));
                assert!(prompts[1].contains("\"text\":\"ok\""));
            }
        }
    }

    #[test]
    fn child_decisions_notify_the_user_and_only_relay_opted_in_questions() {
        use omgui_core::{DecisionKind, DecisionStatus, answer};

        for parent_answers in [false, true] {
            let mut test = App::test("claude");
            let adapter = target(&mut test.app).with_question();
            test.app.services.harnesses.add_adapter(Arc::new(adapter), "omp", true, None, None);
            let parent = test.session("Parent prompt");
            let writer = test.app.sessions.get(&parent).unwrap().writer.clone().unwrap();
            let mut args = json!({"harness":"omp","task":"Pick a color","mode":"async"});
            if parent_answers { args["answer_by"] = json!("parent"); }
            let call = call(&writer, &args);
            let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
            test.send(message);
            let Reply::Delegate(Ok((child, status, _))) = reply.try_recv().unwrap() else { panic!("expected a child") };
            let job = task_job(&test.app.sessions.get(&parent).unwrap().with_journal(Dom::clone), &child).unwrap().id;
            test.until("the child decision is shown on its parent’s subagent row", |app| {
                app.sessions.get(&parent).unwrap().dom.get(job).and_then(|job| job.bool_attr(attr::WAITING_FOR_INPUT)) == Some(true)
            });
            assert_eq!(test.harness.seen().prompts, ["Parent prompt"]);

            let child_writer = test.app.sessions.get(&child).unwrap().writer.clone().unwrap();
            let (decision, turn, root) = child_writer.with_dom(|dom| {
                let decision = dom.iter().find(|node| node.is_waiting_decision()).unwrap();
                (decision.id, decision.parent, dom.root().unwrap().id)
            });
            assert!(crate::decisions::is_open(test.app.sessions.get(&child).unwrap(), decision));
            let (message, mut reply) = request(&parent, Operation::Status(child.clone()));
            test.send(message);
            let Reply::Status(Ok(polled)) = reply.try_recv().unwrap() else { panic!("expected status") };
            assert_eq!(polled["status"], "waiting_for_input");
            assert_eq!(polled, *status.borrow());
            assert_eq!(polled["questions"][0]["decision"], if parent_answers { json!(decision) } else { Json::Null });

            let answer_request = |test: &mut crate::app::tests::TestApp, caller: &str, decision: NodeId, value: &str| {
                let args = serde_json::from_value(json!({"id":child,"decision":decision,"answer":value})).unwrap();
                let (message, mut reply) = request(caller, Operation::Answer(args));
                test.send(message);
                let Reply::Answer(result) = reply.try_recv().unwrap() else { panic!("expected answer result") };
                result
            };
            assert_eq!(answer_request(&mut test, &child, decision, "Blue"), Err("task_not_found"));
            if parent_answers {
                for kind in [DecisionKind::Approval, DecisionKind::Plan, DecisionKind::Form] {
                    let blocked = child_writer.commit(Draft::insert(root, ElementKind::Decision, [
                        (attr::KIND, Value::from(kind)), (attr::STATUS, DecisionStatus::Waiting.into())
                    ], "User must decide")).unwrap();
                    assert_eq!(answer_request(&mut test, &parent, blocked.node, answer::ALLOW_SESSION), Err("decision_requires_user"));
                    child_writer.commit(Draft::set(blocked.node, attr::STATUS, DecisionStatus::Cancelled)).unwrap();
                }
                child_writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, "full")).unwrap();
                assert_eq!(answer_request(&mut test, &parent, decision, "Blue"), Err("access_escalation_denied"));
                child_writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, "read-only")).unwrap();
            } else {
                assert_eq!(answer_request(&mut test, &parent, decision, "Blue"), Err("parent_answer_not_enabled"));
            }

            let parent_turn = writer.with_dom(|dom| dom.get(call).unwrap().parent);
            let done = writer.commit(Draft::set(parent_turn, attr::STATUS, TurnStatus::Done)).unwrap().seq;
            test.until("the parent is ready for its queued notice", |app| {
                app.sessions.get(&parent).unwrap().dom.seq() >= done
                    && (app.sessions.get(&parent).unwrap().busy() || !parent_answers)
            });
            if parent_answers {
                let prompts = test.harness.seen().prompts;
                assert_eq!(prompts.len(), 2);
                assert!(prompts[1].contains("Which color should I use?"));
                assert!(prompts[1].contains(&child));
                assert!(matches!(answer_request(&mut test, &parent, decision, "Blue"), Ok(value) if value["status"] == "answered"));
            } else {
                assert_eq!(test.harness.seen().prompts, ["Parent prompt"]);
                let open = crate::panels::subagents::open_child(&mut test.app, child.clone());
                test.run(open);
                assert!(crate::decisions::focused(&test.app));
                test.send(Message::Decisions(crate::decisions::Msg::Key(crate::decisions::Shortcut::Pick(1))));
                test.send(Message::Decisions(crate::decisions::Msg::Key(crate::decisions::Shortcut::Confirm)));
            }
            assert_eq!(answer_request(&mut test, &parent, decision, "Red"), Err(if parent_answers { "decision_not_waiting" } else { "parent_answer_not_enabled" }));
            child_writer.with_dom(|dom| {
                let answered = dom.get(decision).unwrap();
                assert_eq!(answered.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), ["Blue"]);
                assert_eq!(dom.get(turn).unwrap().str_attr(attr::STATUS), Some("done"));
            });
            test.until("the notice clears", |app| app.sessions.get(&parent).unwrap().dom.get(job)
                .is_some_and(|job| job.str_attr(attr::STATUS) == Some("done") && job.bool_attr(attr::WAITING_FOR_INPUT) == Some(false)));
        }
    }

    #[test]
    fn child_question_tool_uses_the_same_pending_card_and_answer_path() {
        let mut test = App::test("claude");
        let adapter = target(&mut test.app).with_question();
        test.app.services.harnesses.add_adapter(Arc::new(adapter.clone()), "omp", true, None, None);
        let parent = test.session("Parent prompt");
        assert!(!test.app.tools.interop.tools(test.app.services.config.clone()).iter().any(|tool| tool.name == "task_question"));
        let writer = test.app.sessions.get(&parent).unwrap().writer.clone().unwrap();
        let args = json!({"harness":"omp","task":"Pick a color","answer_by":"parent"});
        call(&writer, &args);
        let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((child, _, _))) = reply.try_recv().unwrap() else { panic!("expected a child") };
        assert!(adapter.seen().configs[0].host_tools.iter().any(|tool| tool.name == "task_question"));

        let ask = || Operation::Question(serde_json::from_value(json!({"question":"Which format?","options":["Text","JSON"]})).unwrap());
        let (message, mut reply) = request(&parent, ask());
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Question(Err("task_not_found"))));

        let (message, mut answer) = request(&child, ask());
        test.send(message);
        assert!(matches!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        let decision = test.app.tools.interop.live.get(&child).unwrap().question.as_ref().unwrap().0;
        let (message, mut reply) = request(&child, ask());
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Question(Err("question_already_waiting"))));
        test.until("the tool question has a decision card", |app| crate::decisions::is_open(app.sessions.get(&child).unwrap(), decision));

        let (message, mut reply) = request(&parent, Operation::Answer(serde_json::from_value(
            json!({"id":child,"decision":decision,"answer":"JSON"})
        ).unwrap()));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Answer(Ok(value)) if value["status"] == "answered"));
        assert!(matches!(answer.try_recv().unwrap(), Reply::Question(Ok(value)) if value["answers"] == json!(["JSON"])));
        assert!(test.app.tools.interop.live.get(&child).unwrap().question.is_none());

        let (message, mut answer) = request(&child, ask());
        test.send(message);
        let (message, mut reply) = request(&parent, Operation::Cancel(child));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Ok(_))));
        assert!(matches!(answer.try_recv().unwrap(), Reply::Question(Err("question_cancelled"))));
    }

    #[test]
    fn task_status_and_cancel_are_scoped_and_cancel_checks_descendant_access() {
        let mut test = App::test("claude");
        let target = target(&mut test.app);
        let parent = test.session("Parent prompt");
        let writer = test.app.sessions.get(&parent).unwrap().writer.clone().unwrap();
        let args = json!({"harness":"omp","task":"first child"});
        call(&writer, &args);
        let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((child, _, _))) = recv.try_recv().unwrap() else { panic!("expected a child") };
        let child_writer = test.app.sessions.get(&child).unwrap().writer.clone().unwrap();
        let turn = child_writer.with_dom(|dom| sessions::turns(dom).next().unwrap().id);
        child_writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Waiting)).unwrap();

        let (message, mut reply) = request(&parent, Operation::Status(child.clone()));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Status(Ok(value)) if value["status"] == "waiting_for_input"));
        let (message, mut reply) = request(&child, Operation::Status(parent.clone()));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Status(Err("task_not_found"))));

        let args = json!({"harness":"omp","task":"grandchild"});
        let call = call(&child_writer, &args);
        let (message, mut recv) = request(&child, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((grandchild, _, _))) = recv.try_recv().unwrap() else { panic!("expected a grandchild") };
        let job = child_writer.with_dom(|dom| dom.children_of_kind(call, ElementKind::Job).next().unwrap().id);
        child_writer.commit(Draft::set(job, attr::DELEGATED_ACCESS, AccessLevel::Full.as_str())).unwrap();
        let (message, mut reply) = request(&parent, Operation::Cancel(child.clone()));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Err("access_escalation_denied"))));
        assert_eq!(target.seen().interrupts, 0);

        child_writer.commit(Draft::set(job, attr::DELEGATED_ACCESS, AccessLevel::ReadOnly.as_str())).unwrap();
        let (message, mut reply) = request(&parent, Operation::Cancel(child.clone()));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Ok(value)) if value["status"] == "cancelled"));
        assert!(test.app.sessions.get(&child).is_none());
        assert!(test.app.sessions.get(&grandchild).is_none());
        assert_eq!(target.seen().interrupts, 2);
    }

    #[test]
    fn explicit_ui_detach_keeps_the_child_and_its_subtree_after_parent_close() {
        use crate::panels::agents;
        let mut test = App::test("claude");
        let adapter = target(&mut test.app);
        let parent = test.session("Start delegated work");
        let launch = |test: &mut crate::app::tests::TestApp, owner: &str, task: &str| {
            let writer = test.app.sessions.get(owner).unwrap().writer.clone().unwrap();
            let args = json!({"harness":"omp","task":task});
            call(&writer, &args);
            let (message, mut recv) = request(owner, Operation::Delegate(serde_json::from_value(args).unwrap()));
            test.send(message);
            let Reply::Delegate(Ok(reply)) = recv.try_recv().unwrap() else { panic!("expected child") };
            reply
        };
        let (child, status, delivery) = launch(&mut test, &parent, "keep");
        test.until("completed child retains idle ownership", |app| app.tools.interop.idle.contains_key(&child));
        let (sibling, _, _) = launch(&mut test, &parent, "close");
        let (grandchild, _, _) = launch(&mut test, &child, "keep subtree");
        let writer = test.app.sessions.get(&parent).unwrap().writer.clone().unwrap();
        let job = writer.with_dom(|dom| task_job(dom, &child).unwrap().id);
        let generation = test.app.sessions.get(parent.as_str()).unwrap().feed_generation;
        test.send(Message::Sessions(sessions::Msg::Feed(SessionId::from(parent.as_str()), generation, sessions::Feed::Synced(Arc::new(writer.with_dom(Dom::clone))))));
        {
            let panel = agents::view_tab(&test.app, "agents").unwrap();
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), panel);
            assert!(ui.find("Detach").is_ok());
            assert!(ui.find("Transcript").is_ok());
        }
        test.send(Message::Jobs(agents::Msg::Transcript(job)));
        let window = test.app.shell.windows.detached.iter().find_map(|(window, shown)| {
            matches!(shown, crate::shell::windows::Detached::Transcript(id) if id.as_str() == child).then_some(*window)
        }).unwrap();
        test.send(Message::Window(window, iced::window::Event::Closed));
        assert!(is_active_child(&test.app, &parent, &child));
        test.send(Message::Jobs(agents::Msg::Detach(job)));
        assert_eq!(status.borrow()["status"], "detached");
        assert_eq!(*delivery.locked(), Delivery::Acknowledged);
        assert!(test.app.sessions.is_active(&child));
        assert!(!is_active_child(&test.app, &parent, &child));
        assert!(!test.app.tools.interop.idle.contains_key(&child));
        let args = serde_json::from_value(json!({"id":child,"mode":"queue","text":"old parent send"})).unwrap();
        let (message, mut reply) = request(&parent, Operation::Session(session_tools::Operation::Send(args)));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Err("session_not_found"))));
        let (message, mut reply) = request(&parent, Operation::Cancel(child.clone()));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Err("task_not_found"))));
        let args = serde_json::from_value(json!({"id":child,"decision":1,"answer":"yes"})).unwrap();
        let (message, mut reply) = request(&parent, Operation::Answer(args));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Answer(Err("task_not_found"))));
        let close = sessions::delete(&mut test.app, &parent);
        test.run(close);
        assert!(test.app.services.library.load(&parent).is_err());
        assert_eq!(ancestors(&test.app, &child).unwrap(), vec![child.clone()]);
        let send = sessions::send(&mut test.app, SessionId::from(child.as_str()), Prompt { text: "independent follow-up".into(), ..Default::default() });
        test.run(send);
        assert!(adapter.seen().prompts.iter().any(|text| text == "independent follow-up"));
        assert!(test.app.sessions.get(&sibling).is_none());
        let survivor = test.app.sessions.get(&child).unwrap();
        assert!(survivor.harness.is_some());
        survivor.with_journal(|dom| assert_eq!(dom.root().unwrap().str_attr(attr::DELEGATED_ACCESS), Some("read-only")));
        assert!(is_active_child(&test.app, &child, &grandchild));
        assert!(!test.app.tools.interop.pending.contains_key(&parent));
    }

    #[test]
    fn session_tools_authorize_transitive_descendants_and_scope_mutations() {
        use session_tools::{Answer, Operation as Session};

        let mut test = App::test("claude");
        let target = target(&mut test.app);
        let parent = test.session("Private parent prompt");
        let launch = |test: &mut crate::app::tests::TestApp, owner: &str, text: &str| {
            let writer = test.app.sessions.get(owner).unwrap().writer.clone().unwrap();
            let args = json!({"harness":"omp","task":text});
            call(&writer, &args);
            let (message, mut recv) = request(owner, Operation::Delegate(serde_json::from_value(args).unwrap()));
            test.send(message);
            let Reply::Delegate(Ok((id, _, _))) = recv.try_recv().unwrap() else { panic!("expected a child") };
            id
        };
        let child = launch(&mut test, &parent, "first child");
        let sibling = launch(&mut test, &parent, "second child");
        let grandchild = launch(&mut test, &child, "grandchild transcript");
        let session_request = |test: &mut crate::app::tests::TestApp, caller: &str, operation: Session| {
            let (message, mut recv) = request(caller, Operation::Session(operation));
            test.send(message);
            let Reply::Session(result) = recv.try_recv().unwrap() else { panic!("expected a session reply") };
            result
        };
        let read = |id: &str| Session::Read(serde_json::from_value(json!({"id":id})).unwrap());
        let send = |id: &str, mode: &str, text: &str| Session::Send(serde_json::from_value(json!({"id":id,"mode":mode,"text":text})).unwrap());
        for denied in [&parent, &sibling, &child] {
            for operation in [read(denied), send(denied, "steer", "Forbidden"), Session::Wait(vec![grandchild.clone(), denied.clone()]), Session::Interrupt(denied.clone())] {
                assert!(matches!(session_request(&mut test, &child, operation), Err("session_not_found")));
            }
        }
        let Answer::Output(list) = session_request(&mut test, &child, Session::List).unwrap() else { panic!("expected a list") };
        let list: Json = serde_json::from_str(&list.joined_text()).unwrap();
        assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(list["sessions"][0]["id"], grandchild);
        let Answer::Output(read) = session_request(&mut test, &parent, read(&grandchild)).unwrap() else { panic!("expected a transcript") };
        assert!(read.joined_text().contains("grandchild transcript"));

        let writer = test.app.sessions.get(&grandchild).unwrap().writer.clone().unwrap();
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
        let Answer::Wait(states, _) = session_request(&mut test, &parent, Session::Wait(vec![grandchild.clone()])).unwrap() else { panic!("expected a status") };
        assert_eq!(states[0]["status"], "working");
        let Answer::Output(output) = session_request(&mut test, &parent, send(&grandchild, "queue", "Follow up")).unwrap() else { panic!("expected a queued prompt") };
        assert!(output.joined_text().contains("queued"));
        assert!(!target.seen().prompts.iter().any(|prompt| prompt == "Follow up"));
        session_request(&mut test, &parent, send(&grandchild, "steer", "Adjust your work")).unwrap();
        assert!(target.seen().prompts.iter().any(|prompt| prompt == "Adjust your work"));
        writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
        test.until("the queued prompt is delivered after the running turn", |_| target.seen().prompts.iter().any(|prompt| prompt == "Follow up"));

        writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, AccessLevel::Full.as_str())).unwrap();
        assert!(matches!(session_request(&mut test, &parent, send(&grandchild, "queue", "Forbidden")), Err("access_escalation_denied")));
        assert!(matches!(session_request(&mut test, &parent, Session::Interrupt(child.clone())), Err("access_escalation_denied")));
        writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, AccessLevel::ReadOnly.as_str())).unwrap();
        session_request(&mut test, &parent, Session::Interrupt(grandchild.clone())).unwrap();
        assert_eq!(target.seen().interrupts, 1);
        assert!(test.app.sessions.get(&grandchild).is_some());
    }

    #[test]
    fn follow_up_turns_share_capacity_and_keep_their_parent() {
        use session_tools::Operation as Session;

        let mut test = App::test("claude");
        let adapter = target(&mut test.app);
        let parent = test.session("Parent");
        test.app.edit_config("interop", |config| config.interop.max_live = 1);
        let writer = test.app.sessions.get(&parent).unwrap().writer.clone().unwrap();
        let mut children = Vec::new();
        for task in ["First child", "Second child"] {
            let args = json!({"harness":"omp","task":task,"answer_by":"parent"});
            call(&writer, &args);
            let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
            test.send(message);
            let Reply::Delegate(Ok((id, _, _))) = reply.try_recv().unwrap() else { panic!("expected delegation") };
            test.until("opening turn frees its slot", |app| app.tools.interop.idle.contains_key(&id));
            children.push(id);
        }
        let (first, second) = (&children[0], &children[1]);
        let send = |id: &str, text: &str| request(&parent, Operation::Session(Session::Send(
            serde_json::from_value(json!({"id":id,"mode":"queue","text":text})).unwrap()
        )));
        let (message, mut reply) = send(first, "ask");
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Ok(_))));
        let (message, mut reply) = send(second, "blocked tool send");
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Err("too_many_children"))));
        let blocked = sessions::send(&mut test.app, SessionId::from(second.as_str()), Prompt { text: "blocked desktop send".into(), ..Default::default() });
        test.run(blocked);
        assert!(!adapter.seen().prompts.iter().any(|text| text.starts_with("blocked")));

        let binding = Arc::downgrade(test.app.sessions.get(first).unwrap().harness.as_ref().unwrap());
        let failed_steer = DelegatedSend::begin(&mut test.app, first).unwrap();
        test.send(Message::Sessions(sessions::Msg::DelegatedSendFailed(
            SessionId::from(first.as_str()), binding, failed_steer, "Rejected steer".into(), "Queue is full".into(),
        )));
        assert!(test.app.tools.interop.live.contains_key(first));
        let ask = serde_json::from_value(json!({"question":"Follow-up format?"})).unwrap();
        let (message, mut question) = request(first, Operation::Question(ask));
        test.send(message);
        let decision = test.app.tools.interop.live[first].question.as_ref().unwrap().0;
        test.until("follow-up has a question card", |app| crate::decisions::is_open(app.sessions.get(first).unwrap(), decision));
        for (caller, allowed) in [(second, false), (&parent, true)] {
            let args = serde_json::from_value(json!({"id":first,"decision":decision,"answer":"JSON"})).unwrap();
            let (message, mut reply) = request(caller, Operation::Answer(args));
            test.send(message);
            match reply.try_recv().unwrap() {
                Reply::Answer(Ok(_)) if allowed => {}
                Reply::Answer(Err("task_not_found")) if !allowed => {}
                other => panic!("unexpected answer {other:?}"),
            }
        }
        assert!(matches!(question.try_recv().unwrap(), Reply::Question(Ok(_))));
        let (message, mut reply) = request(&parent, Operation::Cancel(first.clone()));
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Ok(value)) if value["status"] == "cancelled"));
        assert!(!test.app.tools.interop.idle.contains_key(first));
        for text in ["Next turn", "One more turn"] {
            let (message, mut reply) = send(second, text);
            test.send(message);
            assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Ok(_))));
            test.until("follow-up frees the slot", |app| app.tools.interop.idle.contains_key(second));
            let status = task_status(&mut test.app, &parent, second, AccessLevel::ReadOnly).unwrap();
            assert_eq!(status["status"], "done");
            assert!(adapter.seen().prompts.iter().any(|prompt| prompt == text));
        }

        // A restarted app rebuilds ownership from the two journals with empty run maps.
        let args = json!({"harness":"omp","task":"Third child"});
        call(&writer, &args);
        let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((third, _, _))) = reply.try_recv().unwrap() else { panic!("expected delegation") };
        test.until("third child settles", |app| app.tools.interop.idle.contains_key(&third));
        test.app.tools.interop.idle.clear();
        test.app.edit_config("interop", |config| {
            config.interop.max_live = 4;
            config.interop.max_children = 1;
        });
        let (message, mut reply) = send(second, "ask");
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Ok(_))));
        let (message, mut reply) = send(&third, "second reopened sibling");
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Err("too_many_children"))));
    }

    #[test]
    fn invalid_selectors_and_unknown_launch_fields_are_rejected() {
        for model in ["--config=bad", "x y", "model\nother", ""] {
            let args = serde_json::from_value(json!({"harness":"omp","task":"check","model":model})).unwrap();
            assert_eq!(validate(&args), Err("invalid_model"));
        }
        assert!(serde_json::from_value::<Delegate>(json!({"harness":"omp","task":"check","env":{"a":"b"}})).is_err());
    }

    #[test]
    fn worktree_starts_at_head_and_preserves_the_callers_relative_folder() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("subdir")).unwrap();
        git(&repo, &["init"], None).unwrap();
        std::fs::write(repo.join("subdir/example"), "committed").unwrap();
        git(&repo, &["add", "."], None).unwrap();
        git(&repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "initial"], None).unwrap();
        std::fs::write(repo.join("subdir/example"), "working").unwrap();
        let path = temp.path().join("delegate");
        let worktree = Worktree::create(&repo.join("subdir"), &path).unwrap();
        assert_eq!(worktree.cwd, path.join("subdir").canonicalize().unwrap());
        assert_eq!(std::fs::read_to_string(worktree.cwd.join("example")).unwrap(), "committed");
        drop(worktree);
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(repo.join("subdir/example")).unwrap(), "working");
    }

    fn targets(test: &mut crate::app::tests::TestApp, parent: &str) -> Vec<Json> {
        let (message, mut recv) = request(parent, Operation::Capabilities);
        test.send(message);
        let Reply::Capabilities(capabilities) = recv.try_recv().unwrap() else { panic!("expected capabilities") };
        capabilities["targets"].as_array().cloned().unwrap_or_default()
    }

    #[test]
    fn antigravity_opt_in_requires_an_enforceable_access_level() {
        let mut test = App::test("omp");
        let agy = ScriptedAdapter::new("antigravity").capabilities(Capabilities::builder().mcp_servers().build());
        test.app.services.harnesses.add_adapter(Arc::new(agy.clone()), "antigravity", true, None, None);
        test.prompt("Parent prompt");
        let parent = test.app.sessions.active.clone().unwrap();
        let agy_target = |targets: Vec<Json>| targets.into_iter().find(|target| target["harness"] == "antigravity");
        assert_eq!(agy_target(targets(&mut test, parent.as_str())), None, "Antigravity is opt-in");
        let args: Delegate = serde_json::from_value(json!({"harness":"antigravity","task":"Summarize the README"})).unwrap();
        let (message, mut recv) = request(parent.as_str(), Operation::Delegate(args.clone()));
        test.send(message);
        assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Err("target_disabled"))));

        test.app.edit_config("interop", |config| config.interop.allow("antigravity", false, true));
        assert_eq!(agy_target(targets(&mut test, parent.as_str())), None);
        let (message, mut recv) = request(parent.as_str(), Operation::Delegate(args));
        test.send(message);
        assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Err("target_access_unsupported"))));
        assert!(agy.seen().configs.is_empty());
    }
}
