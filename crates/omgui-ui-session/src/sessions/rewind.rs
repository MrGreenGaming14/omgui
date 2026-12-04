use crate::sessions::StateAccess as _;
use crate::harness::StateAccess as _;
use std::sync::Arc;

use iced::widget::{column, container, row};
use iced::{Element, Fill, Task};
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts::harness::{DeliveryError, Feature, RewindBinding, RewindOutcome, RewindReceipt, SessionConfig, SessionState, VerifiedRewindCheckpoint};
use omgui_core::{Dom, MemorySink, NodeId, PatchSink};
use omgui_session::{library::Live, rewind as journal};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::style::{ButtonKind, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use omgui_ui_kit::widgets::{label, text_button};
use super::{Msg, Spawn, SpawnStart, Target, branch, ops};

#[derive(Clone)]
pub enum Finished {
    Rejected { reason: String, checkpoint: Option<(u64, journal::RewindDraft)> },
    Recover { retire: bool, reason: Option<String> },
}

pub struct Recovery {
    blocked: bool,
    reason: String,
    draft: Option<journal::RewindDraft>,
    fork: Option<Fork>,
    delivery: Option<UncertainDelivery>,
}

impl Recovery {
    pub(super) fn block_reason(&self) -> Option<&'static str> {
        if self.delivery.is_some() { Some("Resolve the recovered prompt delivery before continuing") }
        else { self.blocked.then_some("Recover this rewind before continuing") }
    }
}

struct UncertainDelivery {
    operation: NodeId,
    id: NodeId,
    text: String,
}

#[derive(Clone)]
pub struct Delivery {
    pub(super) delegated_send: Option<crate::sessions::delegation::DelegatedSend>,
    live: Live,
    operation: NodeId,
    id: NodeId,
}

#[derive(Clone)]
struct Fork {
    seq: u64,
    turn: usize,
    verified: VerifiedRewindCheckpoint,
}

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
    let Some(live) = app.services.library.live(id.as_str()).filter(|live| {
        open.writer.as_ref().is_some_and(|writer| Arc::ptr_eq(writer, &live.writer))
    }) else { return notify(app, "Rewind requires the local session journal") };
    let dom = live.writer.with_dom(Dom::clone);
    let Some(target) = branch::target_user(&dom, node).filter(|target| adapter.can_rewind_message(&dom, target.id)) else { return notify(app, "The selected message cannot be rewound") };
    let Some((index, text)) = branch::user_msg_pos(&dom, target.id) else { return Task::none() };
    let target = target.id;
    let resume = if running.is_none() {
        if app.services.harnesses.runnable(harness).is_none() { return notify(app, "The session's harness is unavailable") }
        let config = super::config(app, &Target { session: id, harness, capabilities: adapter.capabilities(), resume: true }, Some(&dom));
        let installation = crate::hooks::installation(app, harness);
        Some((config, installation))
    } else {
        None
    };
    let operation = match journal::begin(&live, dom.seq(), target, &text) {
        Ok(operation) => operation,
        Err(error) => {
            let ui = present(app, id, &live, journal::recover(&live), None, false);
            app.notify(format!("Can't prepare rewind: {error}"));
            return ui;
        }
    };
    if let Some(open) = app.sessions_mut().get_mut(id.as_str()) {
        open.rewinding = true;
        open.rewind_recovery = None;
    }
    let session = id.clone();
    let binding = RewindBinding { session_id: session.to_string(), operation_id: operation.to_string(), target };
    let writer = Arc::clone(&live.writer);
    Task::perform(async move {
        let recording = live.clone();
        let record = move |receipt: &RewindReceipt| journal::confirm(&recording, operation, receipt);
        let temporary = running.is_none();
        let running = match (running, resume) {
            (Some(running), _) => Ok(running),
            (None, Some((config, installation))) => {
                // Startup and shutdown of this temporary process do not change the durable transcript.
                let sink: Arc<dyn PatchSink> = Arc::new(MemorySink::from_dom(dom.clone()));
                let source = &dom;
                ops::launch_session(installation, config, move |config| async move {
                    adapter.resume_for_rewind(config, source, sink).await.map(Arc::from)
                }).await
            }
            (None, None) => unreachable!("a dormant rewind always prepares its launch"),
        };
        let outcome = match &running {
            Ok(running) => running.rewind_in_place(&binding, &dom, index, &text, &record).await,
            Err(error) => RewindOutcome::Unchanged(error.clone()),
        };
        let retire = matches!(outcome, RewindOutcome::Unknown(_));
        if (temporary || retire) && let Ok(running) = running {
            let _ = running.shutdown().await;
        }
        match outcome {
            RewindOutcome::Confirmed(_) => Finished::Recover { retire: false, reason: None },
            RewindOutcome::Unchanged(error) => {
                let checkpoint = journal::checkpoint(&live).ok().flatten();
                match journal::reject(&live, operation) {
                    Ok(()) => Finished::Rejected { reason: error.msg, checkpoint },
                    Err(error) => Finished::Recover { retire: false, reason: Some(error.msg) },
                }
            }
            RewindOutcome::Unknown(error) => Finished::Recover { retire, reason: Some(error.msg) },
        }
    }, move |result| Message::from(Msg::Rewound { session: session.clone(), writer: Arc::clone(&writer), result }))
}

pub(super) fn finished(app: &mut App, id: SessionId, writer: Arc<SessionWriter>, result: Finished) -> Task<Message> {
    let Some(open) = app.sessions_mut().get_mut(id.as_str()).filter(|open| open.rewinding
        && open.writer.as_ref().is_some_and(|current| Arc::ptr_eq(current, &writer))) else { return Task::none() };
    open.rewinding = false;
    let recovery = match result {
        Finished::Rejected { reason, checkpoint } => {
            if let Some((seq, draft)) = checkpoint
                && let Some(live) = app.services.library.live(id.as_str())
                && let Some(fork) = verified_fork(app, &id, &live, seq)
            {
                set_recovery(app, &id, Recovery { blocked: false, reason: reason.clone(), draft: Some(draft), fork: Some(fork), delivery: None });
            }
            notify(app, format!("Can't rewind: {reason}"))
        }
        Finished::Recover { retire, reason } => {
            if retire { ops::detach_harness(open); }
            let Some(live) = app.services.library.live(id.as_str()) else { return Task::none() };
            present(app, &id, &live, journal::recover(&live), reason, true)
        }
    };
    Task::batch([recovery, super::maybe_restart(app, &id), crate::hooks::release_delegation_results(app, &id)])
}

pub(super) fn present(app: &mut App, id: &SessionId, live: &Live,
    recovery: omgui_util::error::Result<Option<journal::Recovery>>, reason: Option<String>, expected: bool,
) -> Task<Message> {
    match recovery {
        Ok(Some(journal::Recovery::Completed { operation, draft })) if draft.is_empty() => {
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
    let task = crate::hooks::rewind_draft(app, id, draft, files, submitted);
    remember_draft(app, id);
    task
}

#[doc(hidden)]
pub fn has_draft(app: &App, id: &SessionId) -> bool {
    app.sessions().get(id.as_str()).is_some_and(|session| session.rewind_draft.is_some())
}

#[doc(hidden)]
pub fn remember_draft(app: &mut App, id: &SessionId) {
    let Some(operation) = app.sessions().get(id.as_str()).and_then(|session| session.rewind_draft) else { return };
    let Some(live) = app.services.library.live(id.as_str()) else { return };
    let Some((draft, files)) = crate::hooks::recovered_editor(app, id) else { return };
    let keep_empty = draft.is_empty() && crate::hooks::has_editor_history(app, id);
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

impl Delivery {
    pub(super) async fn send(&self, send: impl Future<Output = Result<(), DeliveryError>>) -> Result<(), String> {
        if let Err(error) = journal::dispatch_draft(&self.live, self.operation, self.id) {
            let _ = journal::record_delivery(&self.live, self.operation, self.id, false);
            return Err(format!("Can't prepare the recovered draft for delivery: {error}"));
        }
        let result = match send.await {
            Ok(()) => Ok(()),
            Err(DeliveryError::Rejected(error)) => Err(error),
            Err(DeliveryError::Uncertain(error)) => return Err(error.msg),
        };
        journal::record_delivery(&self.live, self.operation, self.id, result.is_ok())
            .map_err(|error| format!("Can't save the recovered draft delivery result: {error}"))?;
        result.map_err(|error| error.msg)
    }

    pub(super) fn reject_before_send(self, app: &mut App, id: &SessionId, reason: String) -> Task<Message> {
        let result = journal::record_delivery(&self.live, self.operation, self.id, false)
            .map_err(|error| format!("Can't restore the recovered draft: {error}"));
        self.finished(app, id, false, result.and(Err(reason)))
    }

    pub(super) fn finished(self, app: &mut App, id: &SessionId, shell: bool, result: Result<(), String>) -> Task<Message> {
        let current = app.sessions().get(id.as_str()).is_some_and(|open| {
            open.rewind_draft == Some(self.operation)
                && open.writer.as_ref().is_some_and(|writer| Arc::ptr_eq(writer, &self.live.writer))
        });
        if !current { return Task::none() }
        let outcome = match journal::finish_delivery(&self.live, self.operation, self.id) {
            Ok(journal::DeliveryResult::Stale) => return Task::none(),
            Ok(outcome) => outcome,
            Err(error) => return notify(app, format!("Can't settle the recovered draft delivery: {error}")),
        };
        if let Err(error) = &result { app.notify(error.clone()); }
        match outcome {
            journal::DeliveryResult::Finished { draft, rejected } => {
                if let Some(open) = app.sessions_mut().get_mut(id.as_str()) {
                    open.rewind_draft = draft.as_ref().map(|_| self.operation);
                    if shell || rejected { open.sent = false; }
                }
                if rejected {
                    restore_settled_editor(app, id, &self.live, self.operation, draft.as_deref());
                }
                crate::hooks::finish_image_delivery(app, id);
                let settle = if (rejected || shell) && self.delegated_send.as_ref().is_some_and(|send| send.opens_current_turn(app, id.as_str())) {
                    let status = if rejected { omgui_core::JobStatus::Error } else { omgui_core::JobStatus::Done };
                    crate::hooks::finish_delegation(app, id.as_str(), status, result.err().unwrap_or_default())
                } else { Task::none() };
                let next = if rejected {
                    Task::batch([super::maybe_restart(app, id), crate::hooks::release_delegation_results(app, id)])
                } else if shell {
                    super::turn_ended(app, id)
                } else {
                    Task::none()
                };
                Task::batch([settle, next])
            }
            journal::DeliveryResult::Uncertain { submitted } => {
                if let Some(open) = app.sessions_mut().get_mut(id.as_str()) { open.sent = false; }
                show_uncertain(app, id, UncertainDelivery { operation: self.operation, id: self.id, text: submitted });
                Task::none()
            }
            journal::DeliveryResult::Stale => Task::none(),
        }
    }
}

fn restore_settled_editor(app: &mut App, id: &SessionId, live: &Live, operation: NodeId, text: Option<&str>) {
    let files = match text.map(|_| journal::draft_attachments(live, operation)).transpose() {
        Ok(files) => files.unwrap_or_default(),
        Err(error) => { app.notify(format!("Can't read the recovered attachments: {error}")); return }
    };
    crate::hooks::replace_recovered_draft(app, id, text.unwrap_or_default(), files);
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
            crate::hooks::finish_image_delivery(app, id);
            crate::hooks::release_delegation_results(app, id)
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
    let harness = open.harness_id().and_then(|id| app.services.harnesses.runnable(id).map(|adapter| (id.to_owned(), adapter)));
    let (harness, adapter) = match (harness, fork) {
        (Some(available), _) => available,
        (None, true) => return notify(app, "The session's harness is unavailable"),
        (None, false) => {
            let Some(id) = app.harness().default.clone() else { return notify(app, "No harness is available") };
            let Some(adapter) = app.services.harnesses.runnable(&id) else { return notify(app, "No harness is available") };
            (id, adapter)
        }
    };
    if app.sessions().starting.is_some() { return notify(app, "A session is already starting") }
    let id = SessionId::from(super::new_session_id());
    let library = Arc::clone(&app.services.library);
    if checkpoint.is_some() { app.sessions_mut().branching = Some((id.clone(), branch::Branching::Tree)); }
    let start: SpawnStart = Arc::new(move |config: SessionConfig| {
        let (adapter, library, original, checkpoint, draft) = (adapter.clone(), library.clone(), original.clone(), checkpoint.clone(), draft.clone());
        Box::pin(async move {
            let id = config.session_id.clone();
            if let Some(checkpoint) = checkpoint {
                let (live, dom, launch) = library.fork_rewind(original.as_str(), checkpoint.seq, &config, &checkpoint.verified, draft)
                    .map_err(|error| error.msg)?;
                return match launch(config, dom, live.writer).await {
                    Ok(running) => Ok(Arc::from(running)),
                    Err(error) => {
                        let _ = library.close(&id);
                        Err(error.msg)
                    }
                };
            }
            let live = library.create(&id).map_err(|error| error.msg)?;
            let result = adapter.start(config, live.writer.clone()).await;
            let running = match result {
                Ok(running) => running,
                Err(error) => {
                    let _ = library.delete(&id);
                    return Err(error.msg);
                }
            };
            if let Err(error) = journal::stage_draft(&live, draft) {
                let _ = running.shutdown().await;
                let _ = library.delete(&id);
                return Err(error.msg);
            }
            Ok(Arc::from(running))
        })
    });
    let spawn = Spawn { id, harness, start, prompt: None, delegated: None };
    if fork { ops::spawn_recovery_fork(app, spawn) } else { super::spawn(app, spawn) }
}

pub fn view<'a>(session: &'a super::Session, id: &SessionId) -> Option<Element<'a, Message>> {
    let recovery = session.rewind_recovery.as_ref()?;
    if let Some(delivery) = &recovery.delivery {
        let action = |restore| Some(Message::from(Msg::ResolveDraftDelivery { session: id.clone(), restore }));
        return Some(container(column![
            label("Recovered prompt delivery is uncertain", T::Body, Tone::Danger),
            label(&recovery.reason, T::Caption, Tone::Muted),
            label(&delivery.text, T::Body, Tone::Muted),
            row![
                text_button("Restore submitted text", ButtonKind::Ghost, action(true)),
                text_button("Keep current draft", ButtonKind::Ghost, action(false)),
            ].spacing(sp(Sp::S)),
        ].spacing(sp(Sp::Xs))).padding(sp(Sp::M)).width(Fill).into());
    }
    let action = |fork| Message::from(Msg::RecoverRewind { session: id.clone(), fork });
    let actions = row![
        recovery.fork.as_ref().map(|fork| text_button(format!("Fork from turn {}", fork.turn), ButtonKind::Ghost, Some(action(true)))),
        (recovery.blocked && recovery.draft.is_some()).then(|| text_button("Start fresh with draft", ButtonKind::Ghost, Some(action(false)))),
    ].spacing(sp(Sp::S));
    Some(container(column![
        label(if recovery.blocked { "Rewind needs recovery" } else { "Rewind rejected" }, T::Body, Tone::Danger),
        label(&recovery.reason, T::Caption, Tone::Muted),
        actions,
    ].spacing(sp(Sp::Xs))).padding(sp(Sp::M)).width(Fill).into())
}
