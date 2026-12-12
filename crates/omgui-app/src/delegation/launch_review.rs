//! A delegated launch whose harness reports repository files it would run at startup without asking.
//! The user approves those files in the parent session before the child starts.

use std::sync::Arc;

use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts_harness::{Adapter, Answer, LaunchReviewFile, Prompt, SessionConfig, same_launch_review};
use omgui_core::{DecisionKind, DecisionStatus, DomWriter, Draft, ElementKind, JobStatus, NodeId, PatchSink, Value, answer, attr};
use omgui_util::time::now_ms;
use tokio::sync::mpsc;


use super::{Checkout, Effects, HOST_CAPACITY, Isolation, Operation, ParentJournal, Request, Runtime, caller_access, check_capacity, finish, launch_wait_reason, run_board_cap, run_native_mode, run_source_access, sessions, show_queued, start_child, working};
use super::admission::{self, Attempt, Entry, SESSION_TASKS};

pub(super) const REQUEST: &str = "loa-launch-review";
const ANSWERED: &str = "The launch review is already answered";
const TITLE: &str = "Repository startup files";
const DEFAULT_TIMEOUT_MS: u64 = 300_000;

pub(super) fn timeout(app: &Runtime) -> std::time::Duration {
    std::time::Duration::from_millis(app.services.config.load().ok()
        .and_then(|config| config.unattended.approval)
        .map_or(DEFAULT_TIMEOUT_MS, |default| default.timeout_secs.saturating_mul(1000)))
}

/// A validated delegation waiting for the user to approve the files its harness would run at startup.
pub(super) struct Pending {
    pub parent: String,
    pub id: String,
    pub decision: NodeId,
    pub harness: String,
    pub adapter: Arc<dyn Adapter>,
    pub isolation: Isolation,
    pub(super) checkout: Option<Checkout>,
    pub call: NodeId,
    pub title: String,
    pub config: SessionConfig,
    pub prompt: Prompt,
    pub files: Vec<LaunchReviewFile>,
    pub answer: Option<Vec<String>>,
    pub graph: bool,
}

impl Pending {
    pub(super) fn allowed(&self) -> bool {
        matches!(self.answer.as_deref(), Some([value]) if *value == answer::ALLOW_ONCE || *value == answer::ALLOW_SESSION)
    }
}

/// Shows `files` in the parent session's open turn and returns the approval card's node.
pub(super) fn raise(app: &Runtime, writer: &ParentJournal, parent: &str, harness: &str, files: &[LaunchReviewFile]) -> Result<NodeId, &'static str> {
    if app.sessions().get(parent).is_none() { return Err("parent_not_active"); }
    let label = app.target_label(harness).unwrap_or(harness);
    let timeout = i64::try_from(timeout(app).as_millis()).unwrap_or(i64::MAX);
    let owner = writer.with_dom(|dom| sessions::turns(dom).last().filter(|turn| turn.is_open_turn()).map(|turn| turn.id)
        .or_else(|| dom.root().map(|root| root.id))).ok_or("parent_not_active")?;
    let attrs = [
        (attr::KIND, Value::from(DecisionKind::Approval)),
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::REQUEST_ID, REQUEST.into()),
        (attr::HARNESS, harness.into()),
        (attr::TITLE, TITLE.into()),
        (attr::TIMEOUT_MS, timeout.into()),
        (attr::DEFAULT, Value::List(vec![answer::DENY.into()])),
        (attr::CREATED, now_ms().into()),
    ];
    writer.commit(Draft::insert(owner, ElementKind::Decision, attrs, body(label, files)))
        .map(|patch| patch.node).map_err(|_| "parent_journal_unavailable")
}

fn body(label: &str, files: &[LaunchReviewFile]) -> String {
    let mut body = format!("These repository files can configure hooks or servers for {label}. Review them before allowing this launch.");
    for file in files {
        body.push_str(&format!("\n\n`{}`\n\n```\n{}\n```", file.path.display(), file.content.trim_end_matches('\n')));
    }
    body
}

fn waiting(app: &Runtime, parent: &str, decision: NodeId) -> Option<String> {
    app.state.interop.launches.iter()
        .find(|(_, pending)| pending.parent == parent && pending.decision == decision)
        .map(|(id, _)| id.clone())
}

/// Answers the launch-review card. The queued internal request settles the launch, so a feed resync can't strand it.
pub(crate) fn answer_card(app: &mut Runtime, id: &SessionId, decision: NodeId, reply: &Answer) -> Option<Result<(), String>> {
    let writer = app.sessions().get(id.as_str()).and_then(|session| session.writer.clone())?;
    let owned = writer.with_dom(|dom| dom.get(decision).is_some_and(|node|
        node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID) == Some(REQUEST)));
    if !owned { return None; }
    let result = (|| {
        let child = waiting(app, id.as_str(), decision).ok_or("The launch review is no longer waiting")?;
        if app.state.interop.launches.get(&child).is_some_and(|pending| pending.answer.is_some()) { return Err(ANSWERED); }
        let open = writer.with_dom(|dom| dom.get(decision).is_some_and(|node| node.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str())));
        if !open { return Err("The launch review is no longer waiting"); }
        enqueue(app, &child).map_err(|()| "interop_busy")?;
        DomWriter::new(writer.as_ref()).answer(decision, reply.values.clone(), &reply.by, reply.reason.as_deref())
            .map_err(|_| "The answer could not be saved")?;
        if let Some(pending) = app.state.interop.launches.get_mut(&child) { pending.answer = Some(reply.values.clone()); }
        Ok(())
    })();
    Some(result.map_err(str::to_owned))
}

/// Queues the launch's settlement on the interop request channel, even if the ordinary queue is full.
fn enqueue(app: &Runtime, child: &str) -> Result<(), ()> {
    let send = app.state.interop.send.clone();
    let request = Request { session: child.to_owned(), operation: Operation::LaunchReview(child.to_owned()), reply: Default::default(), retries: 0 };
    match send.try_send(request) {
        Ok(()) => Ok(()),
        Err(mpsc::error::TrySendError::Full(request)) => match tokio::runtime::Handle::try_current() {
            Ok(runtime) => { runtime.spawn(async move { let _ = send.send(request).await; }); Ok(()) }
            Err(_) => Err(()),
        },
        Err(mpsc::error::TrySendError::Closed(_)) => Err(()),
    }
}

/// Deny immediately, or admit the reviewed launch with the same queue as other background work.
pub(crate) fn settle(app: &mut Runtime, id: &str) -> Effects {
    let Some(pending) = app.state.interop.launches.get(id) else { return Effects::none() };
    if !pending.allowed() { return fail_launch(app, id, "launch_review_declined"); }
    if let Some(reason) = launch_wait_reason(app) { show_queued(app, id, reason); }
    app.state.admission.push(Entry::Review(id.to_owned()));
    admission::drive(app)
}

pub(super) fn resume(app: &mut Runtime, id: String) -> Attempt {
    let Some(pending) = app.state.interop.launches.get(&id) else { return Attempt::done(Effects::none()) };
    if app.state.interop.starting.is_some() || pending.graph && super::jam::runner::launch_paused(app, &id) {
        return Attempt::Retry(Entry::Review(id), Effects::none());
    }
    if !app.state.admission.has_task_room(SESSION_TASKS) {
        show_queued(app, &id, HOST_CAPACITY);
        return Attempt::Retry(Entry::Review(id), Effects::none());
    }
    match validate(app, pending) {
        Ok(()) => {}
        Err("too_many_children") => return Attempt::Retry(Entry::Review(id), Effects::none()),
        Err(code) => return Attempt::done(fail_launch(app, &id, code)),
    }
    let pending = app.state.interop.launches.remove(&id).unwrap();
    app.state.interop.live[&id].status.send_replace(working(&id));
    let capabilities = pending.adapter.capabilities();
    let start = start_child(app, &pending.isolation, pending.checkout, &pending.parent, pending.call, &pending.title, pending.adapter, pending.files);
    Attempt::launched(sessions::spawn(app, sessions::Spawn {
        id: SessionId::from(pending.id.as_str()), harness: pending.harness, capabilities, start,
        prompt: pending.prompt, config: pending.config, parent: pending.parent,
    }))
}

fn validate(app: &Runtime, pending: &Pending) -> Result<(), &'static str> {
    let child = app.state.interop.live.get(&pending.id).filter(|child| child.parent == pending.parent).ok_or("parent_not_active")?;
    let config = app.services.config.load().map_err(|_| "interop_disabled")?;
    let policy = &config.interop;
    if !policy.target(&pending.harness) || pending.graph && !policy.inject("omp") { return Err("target_disabled"); }
    if !app.target_adapter(&pending.harness).is_ok_and(|adapter| Arc::ptr_eq(&adapter, &pending.adapter)) {
        return Err("target_unavailable");
    }
    let access = if pending.graph {
        let cap = run_board_cap(app, &pending.parent)?;
        let mode = run_native_mode(app, &pending.parent, policy);
        let source = child.writer.read(|dom| dom.root().map(|root| run_source_access(app, &pending.parent, dom, root, mode.as_deref())))
            .map_err(|_| "parent_not_active")?.ok_or("parent_not_active")?;
        cap.min(source)
    } else {
        caller_access(app, &pending.parent, Some(&config))?
    };
    if pending.config.delegated_access.is_some_and(|grant| grant > access) { return Err("access_escalation_denied"); }
    if policy.max_live == 0 || !pending.graph && policy.max_children == 0 { return Err("too_many_children_disabled"); }
    check_capacity(app, &pending.parent, &pending.id, policy, pending.graph)?;
    // A selected checkout is verified before reading it again in `start_child`.
    if pending.checkout.is_none() && !pending.adapter.launch_review(&pending.config.cwd)
        .is_ok_and(|files| same_launch_review(&files, &pending.files))
    {
        return Err("launch_review_changed");
    }
    Ok(())
}

fn fail_launch(app: &mut Runtime, id: &str, code: &str) -> Effects {
    let child = finish(app, id, JobStatus::Error, code.into());
    let node = super::jam::runner::send_failed(app, id);
    Effects::batch([child, node])
}

/// Drops a waiting launch for a cancelled child and cancels its card.
pub(crate) fn cancel(app: &mut Runtime, parent: &str, id: &str) -> bool {
    cancel_in(app, parent, id, None)
}

pub(super) fn cancel_in(app: &mut Runtime, parent: &str, id: &str, writer: Option<&SessionWriter>) -> bool {
    if !app.state.interop.launches.get(id).is_some_and(|pending| pending.parent == parent) { return false; }
    let Some(pending) = app.state.interop.launches.remove(id) else { return false };
    let live = if writer.is_none() { app.sessions().get(parent).and_then(|session| session.writer) } else { None };
    if pending.answer.is_none() && let Some(writer) = writer.or(live.as_deref()) {
        let _ = writer.commit(Draft::set(pending.decision, attr::STATUS, DecisionStatus::Cancelled));
    }
    true
}
