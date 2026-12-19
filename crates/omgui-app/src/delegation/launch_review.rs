use omgui_bus::{SessionId, SessionWriter};
use omgui_harness_api::{Answer, LaunchReviewFile, Prompt, same_launch_review};
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{DecisionStatus, Draft, ElementKind, JobStatus, PatchSink, Value, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use omgui_util_api::time::now_ms;
use tokio::sync::mpsc;

use super::{Effects, HOST_CAPACITY, Operation, ParentJournal, Request, Runtime, Spawn, caller_access, check_capacity, finish, launch_wait_reason, run_native_mode, run_source_access, sessions, show_queued, working};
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

pub(super) struct Pending {
    pub spawn: Spawn,
    pub prompt: Prompt,
    pub decision: NodeId,
    pub approved: Option<bool>,
    pub graph: bool,
}

pub(super) fn raise(app: &Runtime, writer: &ParentJournal, parent: &str, harness: &str, files: &[LaunchReviewFile]) -> Result<NodeId, &'static str> {
    if app.sessions().get(parent).is_none() { return Err("parent_not_active"); }
    let label = app.target_label(harness).unwrap_or(harness);
    let timeout = i64::try_from(timeout(app).as_millis()).unwrap_or(i64::MAX);
    let owner = writer.with_dom(|dom| sessions::turns(dom).next_back().filter(|turn| turn.is_open_turn()).map(|turn| turn.id)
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

pub(crate) fn answer_card(app: &mut Runtime, id: &SessionId, decision: NodeId, reply: &Answer) -> Option<Result<(), String>> {
    let writer = app.sessions().writer(id.as_str())?;
    let owned = writer.with_dom(|dom| dom.get(decision).is_some_and(|node|
        node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID) == Some(REQUEST)));
    if !owned { return None; }
    let result = (|| {
        let interop = &mut app.state.interop;
        let (child, pending) = interop.launches.iter_mut()
            .find(|(_, pending)| pending.spawn.parent == id.as_str() && pending.decision == decision)
            .ok_or("The launch review is no longer waiting")?;
        if pending.approved.is_some() { return Err(ANSWERED); }
        let open = writer.with_dom(|dom| dom.get(decision).is_some_and(|node| node.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str())));
        if !open { return Err("The launch review is no longer waiting"); }
        enqueue(&interop.send, child).map_err(|()| "interop_busy")?;
        DomWriter::new(writer.as_ref()).answer(decision, reply.values.clone(), &reply.by, reply.reason.as_deref())
            .map_err(|_| "The answer could not be saved")?;
        pending.approved = Some(matches!(reply.values.as_slice(), [value] if *value == answer::ALLOW_ONCE || *value == answer::ALLOW_SESSION));
        Ok(())
    })();
    Some(result.map_err(str::to_owned))
}

fn enqueue(send: &mpsc::Sender<Request>, child: &str) -> Result<(), ()> {
    let request = Request { session: child.to_owned(), operation: Operation::LaunchReview(child.to_owned()), reply: Default::default(), retries: 0 };
    match send.try_send(request) {
        Ok(()) => Ok(()),
        Err(mpsc::error::TrySendError::Full(request)) => match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                let send = send.clone();
                runtime.spawn(async move { let _ = send.send(request).await; });
                Ok(())
            }
            Err(_) => Err(()),
        },
        Err(mpsc::error::TrySendError::Closed(_)) => Err(()),
    }
}

pub(crate) fn settle(app: &mut Runtime, id: &str) -> Effects {
    let Some(pending) = app.state.interop.launches.get(id) else { return Effects::none() };
    if pending.approved != Some(true) { return fail_launch(app, id, "launch_review_declined"); }
    if let Some(reason) = launch_wait_reason(app) { show_queued(app, id, reason); }
    app.state.admission.push(Entry::Review(id.to_owned()));
    admission::drive(app)
}

pub(super) fn resume(app: &mut Runtime, id: &str) -> Attempt {
    let Some(pending) = app.state.interop.launches.get(id) else { return Attempt::Done(Effects::none()) };
    if app.state.interop.starting.is_some() || pending.graph && app.state.interop.extensions.paused(id) {
        return Attempt::Retry(Effects::none());
    }
    if !app.state.admission.has_task_room(SESSION_TASKS) {
        show_queued(app, id, HOST_CAPACITY);
        return Attempt::Retry(Effects::none());
    }
    match validate(app, &pending.spawn, pending.graph) {
        Ok(()) => {}
        Err("too_many_children") => return Attempt::Retry(Effects::none()),
        Err(code) => return Attempt::Done(fail_launch(app, id, code)),
    }
    let pending = app.state.interop.launches.remove(id).unwrap();
    app.state.interop.live[id].status.send_replace(working(id));
    Attempt::Launched(sessions::spawn(app, pending.spawn, pending.prompt))
}

fn validate(app: &Runtime, pending: &Spawn, graph: bool) -> Result<(), &'static str> {
    let id = &pending.config.session_id;
    let child = app.state.interop.live.get(id).filter(|child| child.parent == pending.parent).ok_or("parent_not_active")?;
    let config = app.services.config.load().map_err(|_| "interop_disabled")?;
    let policy = &config.interop;
    if !policy.target(&pending.harness) || graph && !policy.inject("omp") { return Err("target_disabled"); }
    if let Some((owner, _)) = &child.extension
        && (!app.state.interop.extensions.enabled(owner) || !policy.inject(&pending.harness)) {
        return Err("extension_disabled");
    }
    if !app.target_adapter(&pending.harness).is_ok_and(|adapter| std::sync::Arc::ptr_eq(&adapter, &pending.adapter)) {
        return Err("target_unavailable");
    }
    let access = if graph {
        let (owner, _) = child.extension.as_ref().ok_or("extension_disabled")?;
        let cap = app.state.interop.extensions.access(owner, &pending.parent)?;
        let mode = run_native_mode(app, &pending.parent, policy);
        let source = child.writer.read(|dom| dom.root().map(|root| run_source_access(app, &pending.parent, dom, root, mode.as_deref())))
            .map_err(|_| "parent_not_active")?.ok_or("parent_not_active")?;
        cap.min(source)
    } else {
        caller_access(app, &pending.parent, Some(&config))?
    };
    if pending.config.delegated_access.is_some_and(|grant| grant > access) { return Err("access_escalation_denied"); }
    if policy.max_live == 0 || !graph && policy.max_children == 0 { return Err("too_many_children_disabled"); }
    check_capacity(app, &pending.parent, id, policy, graph)?;
    if pending.checkout.is_none() && !pending.adapter.launch_review(&pending.config.cwd)
        .is_ok_and(|files| same_launch_review(&files, &pending.files))
    {
        return Err("launch_review_changed");
    }
    Ok(())
}

fn fail_launch(app: &mut Runtime, id: &str, code: &str) -> Effects {
    let child = finish(app, id, JobStatus::Error, code.into());
    crate::extensions::hooks(app, id, "sendFailed", serde_json::Value::Null);
    child
}

pub(crate) fn cancel(app: &mut Runtime, parent: &str, id: &str) -> bool {
    cancel_in(app, parent, id, None)
}

pub(super) fn cancel_in(app: &mut Runtime, parent: &str, id: &str, writer: Option<&SessionWriter>) -> bool {
    if !app.state.interop.launches.get(id).is_some_and(|pending| pending.spawn.parent == parent) { return false; }
    let Some(pending) = app.state.interop.launches.remove(id) else { return false };
    let live = if writer.is_none() { app.sessions().writer(parent) } else { None };
    if pending.approved.is_none() && let Some(writer) = writer.or(live.as_deref()) {
        let _ = writer.commit(Draft::set(pending.decision, attr::STATUS, DecisionStatus::Cancelled));
    }
    true
}
