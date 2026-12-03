use std::sync::Arc;

use iced::widget::{column, container, row};
use iced::{Element, Fill, Task};
use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts::harness::{Feature, RewindBinding, RewindOutcome, RewindReceipt, SessionConfig, SessionState, VerifiedRewindCheckpoint};
use omgui_core::{Dom, MemorySink, NodeId, PatchSink};
use omgui_session::{library::Live, rewind as journal};

use crate::app::{App, Message};
use crate::kit::style::{ButtonKind, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, sp};
use crate::kit::widgets::{label, text_button};
use super::{Msg, Spawn, SpawnStart, Target, branch, ops};

#[derive(Clone)]
pub enum Finished {
    Rejected { reason: String, checkpoint: Option<(u64, String)> },
    Recover { retire: bool, reason: Option<String> },
}

pub struct Recovery {
    pub(super) blocked: bool,
    reason: String,
    draft: Option<String>,
    fork: Option<Fork>,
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
    let Some(open) = app.sessions.get(id.as_str()) else { return Task::none() };
    if let Some(reason) = open.rewind_block() { return notify(app, reason.to_owned()) }
    let running = open.live_harness().cloned();
    if open.busy() || open.dictation.is_some() || !open.queue.is_empty()
        || app.sessions.starting.as_ref() == Some(id)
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
    let Some(target) = branch::target_user(&dom, node) else { return notify(app, "The selected message cannot be rewound") };
    let Some((index, text)) = branch::user_msg_pos(&dom, target.id) else { return Task::none() };
    let target = target.id;
    let resume = if running.is_none() {
        if app.services.harnesses.runnable(harness).is_none() { return notify(app, "The session's harness is unavailable") }
        let config = super::config(app, &Target { session: id, harness, capabilities: adapter.capabilities(), resume: true }, Some(&dom));
        let installation = crate::settings::updates::installation(app, harness);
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
    if let Some(open) = app.sessions.get_mut(id.as_str()) {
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
    }, move |result| Message::Sessions(Msg::Rewound { session: session.clone(), writer: Arc::clone(&writer), result }))
}

pub(super) fn finished(app: &mut App, id: SessionId, writer: Arc<SessionWriter>, result: Finished) -> Task<Message> {
    let Some(open) = app.sessions.get_mut(id.as_str()).filter(|open| open.rewinding
        && open.writer.as_ref().is_some_and(|current| Arc::ptr_eq(current, &writer))) else { return Task::none() };
    open.rewinding = false;
    match result {
        Finished::Rejected { reason, checkpoint } => {
            if let Some((seq, draft)) = checkpoint
                && let Some(live) = app.services.library.live(id.as_str())
                && let Some(fork) = verified_fork(app, &id, &live, seq)
            {
                set_recovery(app, &id, Recovery { blocked: false, reason: reason.clone(), draft: Some(draft), fork: Some(fork) });
            }
            notify(app, format!("Can't rewind: {reason}"))
        }
        Finished::Recover { retire, reason } => {
            if retire { ops::detach_harness(open); }
            let Some(live) = app.services.library.live(id.as_str()) else { return Task::none() };
            present(app, &id, &live, journal::recover(&live), reason, true)
        }
    }
}

pub(super) fn present(app: &mut App, id: &SessionId, live: &Live,
    recovery: omgui_util::error::Result<Option<journal::Recovery>>, reason: Option<String>, expected: bool,
) -> Task<Message> {
    match recovery {
        Ok(Some(journal::Recovery::Completed { operation, draft })) => {
            let Some(open) = app.sessions.get_mut(id.as_str()) else { return Task::none() };
            if open.rewind_draft.replace(operation) == Some(operation) { return Task::none() }
            if draft.is_empty() {
                consume(app, id);
                return Task::none();
            }
            let task = crate::chat::rewind_draft(app, id, &draft);
            remember_draft(app, id);
            task
        }
        Ok(Some(journal::Recovery::Unconfirmed { checkpoint, draft, .. })) => {
            let reason = reason.unwrap_or_else(|| "The harness did not confirm this rewind".into());
            let fork = verified_fork(app, id, live, checkpoint);
            set_recovery(app, id, Recovery { blocked: true, reason, draft: Some(draft), fork });
            Task::none()
        }
        Err(error) => {
            let candidate = journal::checkpoint(live).ok().flatten();
            let fork = candidate.as_ref().and_then(|(seq, _)| verified_fork(app, id, live, *seq));
            let draft = candidate.map(|(_, draft)| draft);
            set_recovery(app, id, Recovery { blocked: true, reason: format!("Can't recover the rewind journal: {error}"), draft, fork });
            Task::none()
        }
        Ok(None) if expected => {
            set_recovery(app, id, Recovery { blocked: true, reason: "The rewind has no durable confirmation".into(), draft: None, fork: None });
            Task::none()
        }
        Ok(None) => Task::none(),
    }
}

fn verified_fork(app: &App, id: &SessionId, live: &Live, seq: u64) -> Option<Fork> {
    let harness = app.sessions.get(id.as_str())?.harness_id()?;
    let adapter = app.services.harnesses.runnable(harness)?;
    let prefix = live.journal.load_at(seq).ok()?;
    let verified = adapter.verify_rewind_checkpoint(&prefix)?;
    Some(Fork { seq, turn: super::turns(&prefix).count(), verified })
}

fn set_recovery(app: &mut App, id: &SessionId, recovery: Recovery) {
    if let Some(open) = app.sessions.get_mut(id.as_str()) {
        open.rewind_recovery = Some(recovery);
    }
}

pub(crate) fn remember_draft(app: &mut App, id: &SessionId) {
    let Some(operation) = app.sessions.get(id.as_str()).and_then(|session| session.rewind_draft) else { return };
    let Some(live) = app.services.library.live(id.as_str()) else { return };
    let draft = crate::chat::draft_text(app, Some(id));
    if let Err(error) = journal::update_draft(&live, operation, &draft) {
        app.notify(format!("Can't save the recovered draft: {error}"));
    }
}

pub(super) fn consume_sent(app: &mut App, id: &SessionId, text: &str) {
    let Some(operation) = app.sessions.get(id.as_str()).and_then(|session| session.rewind_draft) else { return };
    if !crate::chat::draft_text(app, Some(id)).is_empty() { return }
    let Some(live) = app.services.library.live(id.as_str()) else { return };
    if matches!(journal::recover(&live), Ok(Some(journal::Recovery::Completed { operation: saved, draft }))
        if saved == operation && draft.trim() == text.trim())
    {
        consume(app, id);
    }
}

fn consume(app: &mut App, id: &SessionId) {
    let Some(operation) = app.sessions.get(id.as_str()).and_then(|session| session.rewind_draft) else { return };
    let Some(live) = app.services.library.live(id.as_str()) else { return };
    match journal::consume(&live, operation) {
        Ok(()) => {
            if let Some(session) = app.sessions.get_mut(id.as_str()) { session.rewind_draft = None; }
        }
        Err(error) => app.notify(format!("Can't save the recovered draft handoff: {error}")),
    }
}

pub(super) fn recover_to_new(app: &mut App, original: SessionId, fork: bool) -> Task<Message> {
    let Some(open) = app.sessions.get(original.as_str()) else { return Task::none() };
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
            let Some(id) = app.harness.default.clone() else { return notify(app, "No harness is available") };
            let Some(adapter) = app.services.harnesses.runnable(&id) else { return notify(app, "No harness is available") };
            (id, adapter)
        }
    };
    if app.sessions.starting.is_some() { return notify(app, "A session is already starting") }
    let id = SessionId::from(super::new_session_id());
    let library = Arc::clone(&app.services.library);
    if checkpoint.is_some() { app.sessions.branching = Some((id.clone(), branch::Branching::Tree)); }
    let start: SpawnStart = Arc::new(move |config: SessionConfig| {
        let (adapter, library, original, checkpoint, draft) = (adapter.clone(), library.clone(), original.clone(), checkpoint.clone(), draft.clone());
        Box::pin(async move {
            let id = config.session_id.clone();
            let live = match &checkpoint {
                Some(checkpoint) => library.fork(original.as_str(), checkpoint.seq, &id),
                None => library.create(&id),
            }.map_err(|error| error.msg)?;
            let result = match checkpoint {
                Some(checkpoint) => checkpoint.verified.fork(config, live.writer.clone()).await,
                None => adapter.start(config, live.writer.clone()).await,
            };
            let running = match result {
                Ok(running) => running,
                Err(error) => {
                    let _ = library.delete(&id);
                    return Err(error.msg);
                }
            };
            if let Err(error) = journal::stage_draft(&live, &draft) {
                let _ = running.shutdown().await;
                let _ = library.delete(&id);
                return Err(error.msg);
            }
            Ok(Arc::from(running))
        })
    });
    super::spawn(app, Spawn { id, harness, start, prompt: None })
}

pub fn view<'a>(session: &'a super::Session, id: &SessionId) -> Option<Element<'a, Message>> {
    let recovery = session.rewind_recovery.as_ref()?;
    let action = |fork| Message::Sessions(Msg::RecoverRewind { session: id.clone(), fork });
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
