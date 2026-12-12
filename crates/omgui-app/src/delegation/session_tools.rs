use super::*;

use omgui_contracts_harness::HarnessSession;

pub const READ: &str = "session_read";
pub const MAX_WAIT_MS: u64 = 45_000;
pub const MAX_WAIT_IDS: usize = 32;
pub const MAX_QUEUE: usize = 32;

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadArgs {
    id: String,
    #[serde(default)]
    offset: usize,
    #[schemars(range(min = 1, max = 32000))]
    max_bytes: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SendMode { Queue, Steer }

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendArgs {
    id: String,
    text: String,
    mode: SendMode,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaitArgs {
    #[schemars(length(min = 1, max = 32))]
    ids: Vec<String>,
    #[schemars(range(max = 45000))]
    timeout_ms: u64,
}

#[derive(Clone, Debug)]
pub enum Operation {
    List,
    Read(ReadArgs),
    Send(SendArgs),
    Wait(Vec<String>),
    Interrupt(String),
}

#[derive(Clone, Debug)]
pub enum Answer {
    Output(ToolOutput),
    Wait(Vec<Json>, Option<WaitEvents>),
}

type Waiters = HashMap<Arc<[String]>, watch::Sender<()>>;

#[derive(Clone, Debug)]
pub struct WaitEvents {
    // Drop the receiver before checking whether this was the last listener.
    pub(super) receiver: watch::Receiver<()>,
    _registration: Registration,
}

#[derive(Clone, Debug)]
struct Registration {
    ids: Arc<[String]>,
    waiters: std::sync::Weak<Mutex<Waiters>>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let Some(waiters) = self.waiters.upgrade() else { return; };
        let mut waiters = waiters.locked();
        if waiters.get(&self.ids).is_some_and(watch::Sender::is_closed) {
            waiters.remove(&self.ids);
        }
    }
}

#[derive(Default)]
pub struct State {
    waiters: Option<Arc<Mutex<Waiters>>>,
    queues: HashMap<String, VecDeque<QueuedPrompt>>,
}

pub struct QueuedPrompt { caller: String, text: String }

impl State {
    fn subscribe(&mut self, ids: &[String]) -> WaitEvents {
        let waiters = self.waiters.get_or_insert_with(Default::default);
        let mut groups = waiters.locked();
        let (ids, receiver) = match groups.get_key_value(ids) {
            Some((key, events)) => (key.clone(), events.subscribe()),
            None => {
                let key: Arc<[String]> = ids.into();
                let (events, receiver) = watch::channel(());
                groups.insert(key.clone(), events);
                (key, receiver)
            }
        };
        WaitEvents { receiver, _registration: Registration { ids, waiters: Arc::downgrade(waiters) } }
    }

    pub(super) fn notify(&mut self) { self.wake(None); }

    // Lifecycle and lineage changes can invalidate a whole subtree. Input on an
    // already-live child only matters to requests that named that descendant.
    pub(super) fn wake(&mut self, child: Option<&str>) {
        let Some(waiters) = &self.waiters else { return; };
        for (ids, events) in waiters.locked().iter() {
            if child.is_none_or(|id| ids.iter().any(|target| target == id)) {
                let _ = events.send(());
            }
        }
    }

    pub(super) fn queued_sessions(&self) -> impl Iterator<Item = &String> {
        self.queues.keys()
    }

    pub(super) fn close(&mut self, id: &str) {
        self.queues.remove(id);
        self.queues.retain(|_, queue| {
            queue.retain(|prompt| prompt.caller != id);
            !queue.is_empty()
        });
        self.notify();
    }
}

pub fn tool<A>(send: &mpsc::Sender<Request>, name: &str, description: &str, operation: fn(A) -> Operation) -> ToolSpec
where A: serde::de::DeserializeOwned + JsonSchema + Send + 'static {
    let send = send.clone();
    ToolSpec::typed(name, description, move |ctx, args| {
        let send = send.clone();
        async move { Ok(output(submit(send, ctx.session_id, super::Operation::Session(operation(args))).await)) }
    })
}

pub fn specs(send: &mpsc::Sender<Request>) -> Vec<ToolSpec> {
    let wait_send = send.clone();
    vec![
        tool(send, "sessions_list", "List the sessions you delegated, including indirect descendants.", |_: NoArgs| Operation::List).read_only(),
        tool(send, READ, "Read a descendant's transcript in UTF-8 byte pages.", Operation::Read).read_only(),
        tool(send, "session_send", "Send to a descendant. Queue follows the current turn. Steer sends during the current turn when supported.", Operation::Send),
        ToolSpec::typed("session_wait", "Wait for any of the specified descendants to finish or need input, up to 45 seconds.", move |ctx, args: WaitArgs| {
            let send = wait_send.clone();
            async move { Ok(wait(send, ctx.session_id, args).await) }
        }).read_only(),
        tool(send, "session_interrupt", "Interrupt a descendant's current turn.", |args: TaskId| Operation::Interrupt(args.id)).destructive(),
    ]
}

pub fn output(reply: Option<Reply>) -> ToolOutput {
    match reply {
        Some(Reply::Session(Ok(Answer::Output(output)))) => output,
        Some(Reply::Session(Ok(Answer::Wait(states, None)))) => response(json!({"sessions":states,"timed_out":false})),
        Some(Reply::Session(Err(code))) => problem(code),
        _ => problem("interop_busy"),
    }
}

pub async fn wait(send: mpsc::Sender<Request>, caller: String, args: WaitArgs) -> ToolOutput {
    if args.ids.is_empty() || args.ids.len() > MAX_WAIT_IDS { return problem("invalid_session_ids"); }
    let ids: Vec<_> = {
        let mut seen = HashSet::new();
        args.ids.into_iter().filter(|id| seen.insert(id.clone())).collect()
    };
    let deadline = tokio::time::Instant::now() + Duration::from_millis(args.timeout_ms.min(MAX_WAIT_MS));
    let read = || submit(send.clone(), caller.clone(), super::Operation::Session(Operation::Wait(ids.clone())));
    let mut reply = read().await;
    loop {
        let Some(Reply::Session(Ok(Answer::Wait(states, Some(mut events))))) = reply else { return output(reply) };
        reply = match tokio::time::timeout_at(deadline, async {
            if events.receiver.changed().await.is_err() { return None; }
            read().await
        }).await {
            Ok(reply) => reply,
            Err(_) => return response(json!({"sessions":states,"timed_out":true})),
        };
    }
}

pub struct Descendant {
    id: String,
    parent: String,
    call: Option<i64>,
    title: Option<String>,
    access: Option<AccessLevel>,
    status: &'static str,
}

pub(crate) fn with_local_dom<T>(app: &Runtime, id: &str, read: impl FnOnce(&Dom) -> T) -> Option<T> {
    match app.sessions().get(id) {
        Some(session) => session.is_local().then(|| session.with_journal(read)),
        None => app.handle.library().load(id).ok().map(|dom| read(&dom)),
    }
}

impl Descendant {
    fn with_transcript<T>(&self, app: &Runtime, read: impl FnOnce(&Dom) -> T) -> Option<T> {
        // A parent job can outlive a failed launch, deleted journal or copied transcript.
        // Require the child record to point back to the same app-created delegation.
        with_local_dom(app, &self.id, |dom| {
            let root = dom.root()?;
            (self.call.is_some() && root.int_attr(attr::PARENT_CALL) == self.call
                && root.str_attr(attr::PARENT_SESSION) == Some(self.parent.as_str())
                && root.str_attr(attr::DELEGATED_ACCESS).is_some()).then(|| read(dom))
        }).flatten()
    }

    fn check_access(&self, app: &Runtime, caller_access: AccessLevel) -> Result<(), &'static str> {
        let recorded = self.access.ok_or("access_escalation_denied")?;
        let journal = self.with_transcript(app, |dom| {
            dom.root().and_then(|root| root.str_attr(attr::DELEGATED_ACCESS)).and_then(|value| AccessLevel::parse(value).ok())
        });
        if recorded > caller_access || journal.is_some_and(|access| access.is_none_or(|access| access > caller_access)) {
            return Err("access_escalation_denied");
        }
        Ok(())
    }

    fn binding(&self, app: &Runtime) -> Option<Arc<dyn HarnessSession>> {
        let harness = app.sessions().get(&self.id).filter(|session| session.is_local())?.live_harness()?;
        self.with_transcript(app, |_| ()).map(|()| harness)
    }

    fn active(&self, app: &Runtime) -> bool {
        self.binding(app).is_some()
    }

    fn status(&self, app: &Runtime) -> &'static str {
        if self.active(app) {
            let status = self.with_transcript(app, |dom| {
                let turn = sessions::turns(dom).last();
                let status = turn.and_then(|turn| turn.str_attr(attr::STATUS)).and_then(TurnStatus::parse);
                if status == Some(TurnStatus::Waiting) || turn.is_some_and(|turn| {
                    turn.is_open_turn() && dom.descendants(turn.id).any(Node::is_waiting_decision)
                }) {
                    return "waiting_for_input";
                }
                if sessions::dom_busy(dom) || self.live(app)
                    || app.sessions().get(&self.id).is_some_and(|session| session.sent)
                {
                    "working"
                } else {
                    match status {
                        Some(TurnStatus::Done) => "done",
                        Some(TurnStatus::Cancelled) => "cancelled",
                        Some(TurnStatus::Error) => "failed",
                        _ => self.status,
                    }
                }
            });
            return status.unwrap_or(self.status);
        }
        if self.live(app) { "working" } else { self.status }
    }

    fn live(&self, app: &Runtime) -> bool {
        app.state.interop.live.get(&self.id).is_some_and(|child| child.parent == self.parent)
    }

    fn info(&self, app: &Runtime) -> Json {
        json!({"id":self.id,"parent":self.parent,"title":self.title,"status":self.status(app),"access":self.access.map(AccessLevel::as_str)})
    }
}

pub fn direct_children(dom: &Dom, parent: &str) -> Vec<Descendant> {
    delegations(dom).filter(|job| job.bool_attr(attr::DELEGATION_DETACHED) != Some(true)).filter_map(|job| {
        let id = job.str_attr(attr::SESSION)?.to_owned();
        let status = match job.str_attr(attr::STATUS).and_then(JobStatus::parse) {
            Some(JobStatus::Done) => "done",
            Some(JobStatus::Error) => "failed",
            _ => "cancelled",
        };
        let call = if runner_job(dom, job) { Some(job.id.0 as i64) } else { job.int_attr(attr::CALL) };
        Some(Descendant { id, parent: parent.to_owned(), call,
            title: job.str_attr(attr::TITLE).map(str::to_owned),
            access: job.str_attr(attr::DELEGATED_ACCESS).and_then(|value| AccessLevel::parse(value).ok()), status })
    }).collect()
}

pub(crate) fn descendants(app: &Runtime, caller: &str) -> Vec<Descendant> {
    let mut seen = HashSet::from([caller.to_owned()]);
    let mut pending = with_local_dom(app, caller, |dom| direct_children(dom, caller)).unwrap_or_default();
    let mut children = Vec::new();
    while let Some(child) = pending.pop() {
        if !seen.insert(child.id.clone()) { continue; }
        if let Some(nested) = child.with_transcript(app, |dom| direct_children(dom, &child.id)) {
            pending.extend(nested);
        }
        children.push(child);
    }
    children.sort_by(|a, b| a.id.cmp(&b.id));
    children
}

pub(crate) fn handle(app: &mut Runtime, caller: &str, operation: &Operation, access: AccessLevel) -> Result<(Answer, Effects), &'static str> {
    let children = descendants(app, caller);
    let find = |id: &str| children.iter().find(|child| child.id == id).ok_or("session_not_found");
    let no_task = |output| Ok((Answer::Output(output), Effects::none()));
    match operation {
        Operation::List => no_task(response(json!({"sessions":children.iter().map(|child| child.info(app)).collect::<Vec<_>>()}))),
        Operation::Read(args) => {
            let child = find(&args.id)?;
            let output = child.with_transcript(app, |dom| dom.root().map(|root|
                omgui_projects::transcript_page(dom, root.id, &args.id, READ, args.offset, args.max_bytes)
            )).flatten().ok_or("session_not_found")?;
            no_task(output)
        }
        Operation::Send(args) => send_prompt(app, caller, find(&args.id)?, args, access),
        Operation::Wait(ids) => {
            let states = ids.iter().map(|id| find(id).map(|child| child.info(app))).collect::<Result<Vec<_>, _>>()?;
            // Snapshot and registration are atomic. Only a surviving caller formats the reply.
            let events = states.iter().all(|state| state["status"] == "working")
                .then(|| app.state.interop.session_tools.subscribe(ids));
            Ok((Answer::Wait(states, events), Effects::none()))
        }
        Operation::Interrupt(id) => {
            let child = find(id)?;
            let harness = child.binding(app).ok_or("session_not_active")?;
            for target in std::iter::once(child).chain(descendants(app, id).iter()) {
                target.check_access(app, access)?;
            }
            app.state.interop.session_tools.queues.remove(id);
            let task = sessions::interrupt(app, &SessionId::from(id.as_str()), harness);
            Ok((Answer::Output(response(json!({"id":id,"status":"interrupt_requested"}))), task))
        }
    }
}

pub(crate) fn busy(app: &Runtime, id: &str) -> bool {
    app.sessions().get(id).is_some_and(|session| session.sent || session.with_journal(sessions::dom_busy))
}

pub(crate) fn send_prompt(app: &mut Runtime, caller: &str, child: &Descendant, args: &SendArgs, access: AccessLevel) -> Result<(Answer, Effects), &'static str> {
    child.check_access(app, access)?;
    let harness = child.binding(app).ok_or("session_not_active")?;
    if args.text.trim().is_empty() || args.text.len() > 128 * 1024 { return Err("invalid_text"); }
    let id = SessionId::from(child.id.as_str());
    let (status, task) = match args.mode {
        SendMode::Queue if busy(app, id.as_str()) => {
            let queue = app.state.interop.session_tools.queues.entry(child.id.clone()).or_default();
            if queue.len() >= MAX_QUEUE { return Err("session_queue_full"); }
            queue.push_back(QueuedPrompt { caller: caller.to_owned(), text: args.text.clone() });
            ("queued", Effects::none())
        }
        SendMode::Steer if busy(app, id.as_str()) && !sessions::steerable(app, Some(&id)) => {
            return Err("session_steering_unsupported");
        }
        _ => {
            super::reserve_turn(app, id.as_str())?;
            ("sent", sessions::send(app, id, prompt(args.text.clone()), harness))
        }
    };
    Ok((Answer::Output(response(json!({"id":child.id,"status":status}))), task))
}

pub fn prompt(text: String) -> Prompt { Prompt { text, by: "delegate".into(), ..Default::default() } }

pub(crate) fn release(app: &mut Runtime, id: &SessionId) -> Effects {
    if busy(app, id.as_str()) { return Effects::none(); }
    let Some(mut queue) = app.state.interop.session_tools.queues.remove(id.as_str()) else { return Effects::none() };
    while let Some(QueuedPrompt { caller, text }) = queue.pop_front() {
        let config = app.services.config.load().ok();
        let Ok(access) = super::caller_access(app, &caller, config.as_ref()) else { continue };
        let children = descendants(app, &caller);
        let Some(harness) = children.iter().find(|child| child.id == id.as_str() && child.check_access(app, access).is_ok())
            .and_then(|child| child.binding(app)) else { continue };
        if super::reserve_turn(app, id.as_str()).is_err() {
            queue.push_front(QueuedPrompt { caller, text });
            app.state.interop.session_tools.queues.insert(id.as_str().to_owned(), queue);
            return Effects::none();
        }
        if !queue.is_empty() { app.state.interop.session_tools.queues.insert(id.as_str().to_owned(), queue); }
        return sessions::send(app, id.clone(), prompt(text), harness);
    }
    Effects::none()
}

#[cfg(test)]
mod tests;
