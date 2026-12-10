use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_session::harness::StateAccess as _;
use std::sync::Arc;

use iced::Task;
use omgui_bus::{SessionId, SessionWriter};
use omgui_app::session_rewind::RewindFinished;
use omgui_contracts_harness::{Feature, SessionConfig, SessionState};
use omgui_core::{Dom, NodeId};
use omgui_session::{library::Live, rewind as journal};

use omgui_ui_core::app::{App, Message};
use omgui_ui_session::sessions::{Msg, Spawn, SpawnStart, Target, branch};
use omgui_ui_session::sessions::rewind::{Delivery, Fork, Recovery, UncertainDelivery};
use super::ops;

fn notify(app: &mut App, message: impl Into<String>) -> Task<Message> {
    app.notify(message.into());
    Task::none()
}

pub(super) fn start(app: &mut App, id: &SessionId, node: NodeId) -> Task<Message> {
    let Some(open) = app.sessions().get(id.as_str()) else { return Task::none() };
    if let Some(reason) = open.rewind_block() { return notify(app, reason.to_owned()) }
    // Even an empty composer can still restore its recovered draft through Redo.
    if open.rewind_draft.is_some() {
        return notify(app, "The composer still owns the previous rewind draft");
    }
    let running = open.live_harness().cloned();
    if open.busy() || open.dictation.is_some() || !open.queue.is_empty()
        || app.sessions().starting.as_ref() == Some(id)
        || running.as_ref().is_some_and(|harness| harness.state() != SessionState::Idle)
    {
        return notify(app, "Wait for the current turn to finish before rewinding");
    }
    let Some(harness) = open.harness_id() else { return Task::none() };
    let Some(adapter) = app.services.harnesses.adapter(harness).filter(|adapter| adapter.capabilities().has(Feature::RewindInPlace)) else {
        return notify(app, "This harness cannot rewind the session in place");
    };
    let Some(writer) = open.writer.as_ref().cloned() else { return notify(app, "Rewind requires the local session journal") };
    let (config, installation) = if running.is_none() {
        if app.services.harnesses.runnable(harness).is_none() { return notify(app, "The session's harness is unavailable"); }
        let dom = writer.with_dom(Dom::clone);
        let config = super::config(app, &Target { session: id, harness, capabilities: adapter.capabilities(), resume: true }, Some(&dom));
        let installation = (omgui_ui_session::hooks::configuration(app).installation)(app, harness);
        (Some(config), installation)
    } else { (None, None) };
    if let Some(open) = app.sessions_mut().get_mut(id.as_str()) {
        open.rewinding = true;
        open.rewind_recovery = None;
    }
    let application = app.services.application.clone();
    let session = id.clone();
    let key = id.to_string();
    Task::perform(async move { application.rewind_native(&key, node, config, installation).await },
        move |result| Message::from(Msg::Rewound { session: session.clone(), writer: Arc::clone(&writer), result }))
}

pub(super) fn finished(app: &mut App, id: SessionId, writer: Arc<SessionWriter>, result: omgui_util::error::Result<RewindFinished>) -> Task<Message> {
    let Some(open) = app.sessions_mut().get_mut(id.as_str()).filter(|open| open.rewinding
        && open.writer.as_ref().is_some_and(|current| Arc::ptr_eq(current, &writer))) else { return Task::none() };
    open.rewinding = false;
    let recovery = match result {
        Ok(RewindFinished::Rejected { reason, checkpoint }) => {
            if let Some((seq, draft)) = checkpoint
                && let Some(live) = app.services.library.live(id.as_str())
                && let Some(fork) = verified_fork(app, &id, &live, seq)
            {
                set_recovery(app, &id, Recovery { blocked: false, reason: reason.clone(), draft: Some(draft), fork: Some(fork), delivery: None });
            }
            notify(app, format!("Can't rewind: {reason}"))
        }
        Ok(RewindFinished::Recover { retire, reason }) => {
            if retire { ops::detach_harness(open); }
            let Some(live) = app.services.library.live(id.as_str()) else { return Task::none() };
            present(app, &id, &live, journal::recover(&live), reason, true)
        }
        Err(error) => {
            let ui = app.services.library.live(id.as_str()).map_or_else(Task::none, |live| {
                present(app, &id, &live, journal::recover(&live), None, false)
            });
            app.notify(format!("Can't rewind: {error}"));
            ui
        }
    };
    Task::batch([recovery, super::maybe_restart(app, &id), (omgui_ui_session::hooks::delegation(app).release_results)(app, &id)])
}

pub(super) fn present(app: &mut App, id: &SessionId, live: &Live,
    recovery: omgui_util::error::Result<Option<journal::Recovery>>, reason: Option<String>, expected: bool,
) -> Task<Message> {
    if matches!(&recovery, Ok(Some(journal::Recovery::Completed { .. })))
        && let Some(harness) = app.sessions().get(id.as_str()).and_then(|open| open.live_harness())
    {
        // Do not hold the writer lock while the adapter locks its projection cache.
        harness.rewind_applied(&live.writer.with_dom(Dom::clone));
    }
    match recovery {
        Ok(Some(journal::Recovery::Completed { operation, draft })) if draft.is_empty()
            && journal::draft_attachments(live, operation).is_ok_and(|attachments| attachments.files.is_empty()) => {
            if let Err(error) = journal::consume(live, operation) {
                return notify(app, format!("Can't clear the empty recovered draft: {error}"));
            }
            Task::none()
        }
        Ok(Some(journal::Recovery::Completed { operation, draft })) => show_draft(app, id, live, operation, &draft, ""),
        Ok(Some(journal::Recovery::DeliveryUncertain { operation, delivery, draft, submitted })) => {
            let editor = show_draft(app, id, live, operation, &draft, &submitted);
            show_uncertain(app, id, UncertainDelivery { operation, id: delivery, text: submitted });
            editor
        }
        Ok(Some(journal::Recovery::Unconfirmed { checkpoint, draft, .. })) => {
            let reason = reason.unwrap_or_else(|| "The harness did not confirm this rewind".into());
            let fork = verified_fork(app, id, live, checkpoint);
            set_recovery(app, id, Recovery { blocked: true, reason, draft: Some(draft), fork, delivery: None });
            Task::none()
        }
        Err(error) => {
            let candidate = journal::checkpoint(live).ok().flatten();
            let fork = candidate.as_ref().and_then(|(seq, _)| verified_fork(app, id, live, *seq));
            let draft = candidate.map(|(_, draft)| draft);
            set_recovery(app, id, Recovery { blocked: true, reason: format!("Can't recover the rewind journal: {error}"), draft, fork, delivery: None });
            Task::none()
        }
        Ok(None) if expected => {
            set_recovery(app, id, Recovery { blocked: true, reason: "The rewind has no durable confirmation".into(), draft: None, fork: None, delivery: None });
            Task::none()
        }
        Ok(None) => Task::none(),
    }
}

fn verified_fork(app: &App, id: &SessionId, live: &Live, seq: u64) -> Option<Fork> {
    let harness = app.sessions().get(id.as_str())?.harness_id()?;
    let adapter = app.services.harnesses.runnable(harness)?;
    let prefix = live.journal.load_at(seq).ok()?;
    let verified = adapter.verify_rewind_checkpoint(&prefix)?;
    Some(Fork { seq, turn: super::turns(&prefix).count(), verified })
}

fn set_recovery(app: &mut App, id: &SessionId, recovery: Recovery) {
    if let Some(open) = app.sessions_mut().get_mut(id.as_str()) {
        open.rewind_recovery = Some(recovery);
    }
}

fn show_uncertain(app: &mut App, id: &SessionId, delivery: UncertainDelivery) {
    set_recovery(app, id, Recovery {
        blocked: true,
        reason: "The harness may have received the submitted text. Choose whether to put it back in the composer.".into(),
        draft: None,
        fork: None,
        delivery: Some(delivery),
    });
}

fn show_draft(app: &mut App, id: &SessionId, live: &Live, operation: NodeId, draft: &str, submitted: &str) -> Task<Message> {
    let Some(open) = app.sessions_mut().get_mut(id.as_str()) else { return Task::none() };
    if open.rewind_draft.replace(operation) == Some(operation) { return Task::none() }
    let files = match journal::draft_attachments(live, operation) {
        Ok(files) => files,
        Err(error) => return notify(app, format!("Can't read the recovered attachments: {error}")),
    };
    let task = (omgui_ui_session::hooks::chat(app).rewind_draft)(app, id, draft, files, submitted);
    remember_draft(app, id);
    task
}

pub(super) fn remember_draft(app: &mut App, id: &SessionId) {
    let Some(operation) = app.sessions().get(id.as_str()).and_then(|session| session.rewind_draft) else { return };
    let Some(live) = app.services.library.live(id.as_str()) else { return };
    let Some((draft, files)) = (omgui_ui_session::hooks::chat(app).recovered_editor)(app, id) else { return };
    let keep_empty = draft.is_empty() && (omgui_ui_session::hooks::chat(app).has_editor_history)(app, id);
    match journal::save_editor(&live, operation, &draft, Some(files), keep_empty) {
        Ok(true) => {}
        Ok(false) => {
            if let Some(open) = app.sessions_mut().get_mut(id.as_str()) { open.rewind_draft = None; }
        }
        Err(error) => app.notify(format!("Can't save the recovered draft: {error}")),
    }
}

pub(super) fn prepare_delivery(app: &App, id: &SessionId, text: &str) -> omgui_util::error::Result<Delivery> {
    use omgui_util::error::{Errc, Error};
    let operation = app.sessions().get(id.as_str()).and_then(|session| session.rewind_draft)
        .ok_or_else(|| Error::new(Errc::Conflict, "The recovered draft is no longer current"))?;
    let live = app.services.library.live(id.as_str())
        .ok_or_else(|| Error::new(Errc::Closed, "The local draft journal is closed"))?;
    let id = journal::submit_draft(&live, operation, text)?;
    Ok(Delivery { live, operation, id, delegated_send: None })
}

pub(super) fn reject_before_send(delivery: Delivery, app: &mut App, id: &SessionId, reason: String) -> Task<Message> {
    let result = journal::record_delivery(&delivery.live, delivery.operation, delivery.id, false)
        .map_err(|error| format!("Can't restore the recovered draft: {error}"));
    finish_delivery(delivery, app, id, false, result.and(Err(reason)))
}

pub(super) fn finish_delivery(delivery: Delivery, app: &mut App, id: &SessionId, shell: bool, result: Result<(), String>) -> Task<Message> {
    let current = app.sessions().get(id.as_str()).is_some_and(|open| {
        open.rewind_draft == Some(delivery.operation)
            && open.writer.as_ref().is_some_and(|writer| Arc::ptr_eq(writer, &delivery.live.writer))
    });
    if !current { return Task::none() }
    let outcome = match journal::finish_delivery(&delivery.live, delivery.operation, delivery.id) {
        Ok(journal::DeliveryResult::Stale) => return Task::none(),
        Ok(outcome) => outcome,
        Err(error) => return notify(app, format!("Can't settle the recovered draft delivery: {error}")),
    };
    if let Err(error) = &result { app.notify(error.clone()); }
    match outcome {
        journal::DeliveryResult::Finished { draft, rejected } => {
            if let Some(open) = app.sessions_mut().get_mut(id.as_str()) {
                open.rewind_draft = draft.as_ref().map(|_| delivery.operation);
                if shell || rejected { open.sent = false; }
            }
            if rejected {
                restore_settled_editor(app, id, &delivery.live, delivery.operation, draft.as_deref());
            }
            (omgui_ui_session::hooks::chat(app).finish_image_delivery)(app, id);
            let settle = if (rejected || shell) && delivery.delegated_send.as_ref().is_some_and(|send| app.services.application.opens_delegated_turn(send, id.as_str())) {
                let status = if rejected { omgui_core::JobStatus::Error } else { omgui_core::JobStatus::Done };
                (omgui_ui_session::hooks::delegation(app).finish)(app, id.as_str(), status, result.err().unwrap_or_default())
            } else { Task::none() };
            let next = if rejected {
                Task::batch([super::maybe_restart(app, id), (omgui_ui_session::hooks::delegation(app).release_results)(app, id)])
            } else if shell {
                super::turn_ended(app, id)
            } else {
                Task::none()
            };
            Task::batch([settle, next])
        }
        journal::DeliveryResult::Uncertain { submitted } => {
            if let Some(open) = app.sessions_mut().get_mut(id.as_str()) { open.sent = false; }
            show_uncertain(app, id, UncertainDelivery { operation: delivery.operation, id: delivery.id, text: submitted });
            Task::none()
        }
        journal::DeliveryResult::Stale => Task::none(),
    }
}

fn restore_settled_editor(app: &mut App, id: &SessionId, live: &Live, operation: NodeId, text: Option<&str>) {
    let files = match text.map(|_| journal::draft_attachments(live, operation)).transpose() {
        Ok(files) => files.unwrap_or_default(),
        Err(error) => { app.notify(format!("Can't read the recovered attachments: {error}")); return }
    };
    (omgui_ui_session::hooks::chat(app).replace_recovered_draft)(app, id, text.unwrap_or_default(), files);
}

pub(super) fn resolve_delivery(app: &mut App, id: &SessionId, restore: bool) -> Task<Message> {
    let Some(delivery) = app.sessions().get(id.as_str()).and_then(|open| open.rewind_recovery.as_ref()?.delivery.as_ref()) else {
        return Task::none();
    };
    let Some(live) = app.services.library.live(id.as_str()) else { return Task::none() };
    let operation = delivery.operation;
    match journal::resolve_delivery(&live, operation, delivery.id, restore) {
        Ok(text) => {
            if let Some(open) = app.sessions_mut().get_mut(id.as_str()) {
                open.rewind_recovery = None;
                open.rewind_draft = text.as_ref().map(|_| operation);
            }
            restore_settled_editor(app, id, &live, operation, text.as_deref());
            (omgui_ui_session::hooks::chat(app).finish_image_delivery)(app, id);
            (omgui_ui_session::hooks::delegation(app).release_results)(app, id)
        }
        Err(error) => notify(app, format!("Can't resolve the recovered draft delivery: {error}")),
    }
}

pub(super) fn recover_to_new(app: &mut App, original: SessionId, fork: bool) -> Task<Message> {
    let Some(open) = app.sessions().get(original.as_str()) else { return Task::none() };
    if open.is_delegated() { return notify(app, "A delegated session cannot recover into a new session"); }
    let Some(recovery) = &open.rewind_recovery else { return Task::none() };
    let Some(draft) = recovery.draft.clone() else { return Task::none() };
    if !fork && !recovery.blocked { return Task::none() }
    let checkpoint = if fork {
        let Some(checkpoint) = recovery.fork.clone() else { return notify(app, "No native checkpoint could be verified") };
        Some(checkpoint)
    } else {
        None
    };
    let available = open.harness_id().filter(|id| app.services.harnesses.runnable(id).is_some()).map(str::to_owned);
    let harness = match (available, fork) {
        (Some(available), _) => available,
        (None, true) => return notify(app, "The session's harness is unavailable"),
        (None, false) => {
            let Some(id) = app.harness().default.clone() else { return notify(app, "No harness is available") };
            if app.services.harnesses.runnable(&id).is_none() { return notify(app, "No harness is available"); }
            id
        }
    };
    if app.sessions().starting.is_some() { return notify(app, "A session is already starting") }
    let id = SessionId::from(super::new_session_id());
    let application = app.services.application.clone();
    if checkpoint.is_some() { app.sessions_mut().branching = Some((id.clone(), branch::Branching::Tree)); }
    let target = harness.clone();
    let start: SpawnStart = Arc::new(move |config: SessionConfig| {
        let (application, original, checkpoint, draft, target) = (application.clone(), original.clone(), checkpoint.clone(), draft.clone(), target.clone());
        Box::pin(async move {
            application.recover_to_new(original.as_str(), &target, config, draft, checkpoint.map(|checkpoint| (checkpoint.seq, checkpoint.verified)))
                .await.map_err(|error| error.msg)
        })
    });
    let spawn = Spawn { id, harness, start, prompt: None, delegated: None };
    if fork { ops::spawn_recovery_fork(app, spawn) } else { super::spawn(app, spawn) }
}
