use std::sync::Arc;

use omgui_contracts_harness::{DeliveryError, Feature, RecoveredInput, RewindBinding, RewindOutcome, RewindReceipt, SessionConfig, SessionState, VerifiedRewindCheckpoint};
use omgui_core::{Dom, MemorySink, Node, NodeId, PatchSink, attr};
use omgui_session::{library::Live, plan, rewind::{self, Recovery, RewindDraft}};
use omgui_util::error::{Errc, Error, Result, fail};

use omgui_util::LockExt;
use crate::{Application, launch_session};

#[derive(Clone)]
pub enum RewindFinished {
    Rejected { reason: String, checkpoint: Option<(u64, RewindDraft)> },
    Recover { retire: bool, reason: Option<String> },
}

pub fn target_user(dom: &Dom, node: NodeId) -> Option<&Node> {
    let turn = || std::iter::once(node).chain(dom.ancestors(node).map(|n| n.id)).find(|n| dom.get(*n).is_some_and(|n| n.kind == omgui_core::ElementKind::Turn));
    dom.get(node).filter(|n| n.is_user_message()).or_else(|| dom.descendants(turn()?).find(|n| n.is_user_message()))
}

pub fn user_msg_pos(dom: &Dom, node: NodeId) -> Option<(usize, String)> {
    let target = target_user(dom, node)?.id;
    dom.descendants(dom.root()?.id).filter(|n| n.is_user_message()).enumerate()
        .find(|(_, n)| n.id == target).map(|(i, n)| (i, n.text.clone()))
}

impl Application {
    pub async fn rewind(&self, id: &str, node: NodeId, config: SessionConfig) -> Result<Option<Recovery>> {
        let report = self.rewind_native(id, node, Some(config), None).await?;
        match report {
            RewindFinished::Rejected { reason, .. } => fail(Errc::Rejected, reason),
            RewindFinished::Recover { .. } => self.recover_rewind(id),
        }
    }

    pub fn recover_rewind(&self, id: &str) -> Result<Option<Recovery>> { self.open_session(id)?.recovery }

    pub async fn rewind_native(&self, id: &str, node: NodeId, config: Option<SessionConfig>, installation: Option<(omgui_updater::Updater, String)>) -> Result<RewindFinished> {
        if self.library().live(id).is_none() { self.open_session(id)?; }
        let slot = self.existing_slot(id).ok_or_else(|| Error::new(Errc::Closed, "rewind requires an open journal"))?;
        let _lane = slot.lane.write().await;
        let live = self.library().live(id).ok_or_else(|| Error::new(Errc::Closed, "rewind requires an open journal"))?;
        if live.writer.with_dom(rewind::has_recovery_state) { return fail(Errc::Busy, "The previous rewind still has recovery state"); }
        let dom = live.writer.with_dom(Dom::clone);
        let running = slot.binding();
        if dom.has_open_turn() || running.as_ref().is_some_and(|h| h.has_pending_input() || h.state() != SessionState::Idle) {
            return fail(Errc::Busy, "Wait for the current turn to finish before rewinding");
        }
        let harness = dom.root().and_then(|root| root.str_attr(attr::HARNESS)).ok_or_else(|| Error::new(Errc::NotFound, "session has no recorded harness"))?;
        let reg = self.require_adapter(harness)?;
        if !reg.adapter.capabilities().has(Feature::RewindInPlace) { return fail(Errc::Unsupported, "This harness cannot rewind the session in place"); }
        let target = target_user(&dom, node).filter(|target| reg.adapter.can_rewind_message(&dom, target.id)).map(|target| target.id)
            .ok_or_else(|| Error::new(Errc::InvalidArgument, "The selected message cannot be rewound"))?;
        let (index, text) = user_msg_pos(&dom, target).ok_or_else(|| Error::new(Errc::NotFound, "No user message at the selected turn"))?;
        let operation = rewind::begin(&live, dom.seq(), target, &text)?;
        let binding = RewindBinding { session_id: id.to_owned(), operation_id: operation.to_string(), target };
        let recording = live.clone();
        let record = move |receipt: &RewindReceipt| rewind::confirm(&recording, operation, receipt);
        let temporary = running.is_none();
        let running = match running {
            Some(running) => Ok(running),
            None => {
                let config = SessionConfig { session_id: id.to_owned(), ..config.unwrap_or_default() };
                let config = self.session_config(harness, config, Some(&dom));
                // Reconnect and shutdown of the temporary native process must not mutate the transcript.
                let sink: Arc<dyn PatchSink> = Arc::new(MemorySink::from_dom(dom.clone()));
                let adapter = reg.adapter.as_ref();
                let source = &dom;
                launch_session(installation, config, |config| async move { adapter.resume_for_rewind(config, source, sink).await.map(Arc::from) }).await
            }
        };
        let outcome = match &running {
            Ok(running) => running.rewind_in_place(&binding, &dom, index, &text, &record).await,
            Err(error) => RewindOutcome::Unchanged(error.clone()),
        };
        let retire = matches!(outcome, RewindOutcome::Unknown(_));
        if let Ok(running) = &running {
            if temporary { let _ = running.shutdown().await; }
            else if retire && let Some(retire) = self.retire(id, running) { let _ = retire.await; }
            else if matches!(outcome, RewindOutcome::Confirmed(_)) { self.clear_rewound_notes(id, running); }
        }
        Ok(match outcome {
            RewindOutcome::Confirmed(_) => {
                rewind::recover(&live)?;
                RewindFinished::Recover { retire: false, reason: None }
            }
            RewindOutcome::Unchanged(error) => {
                let checkpoint = rewind::checkpoint(&live).ok().flatten();
                match rewind::reject(&live, operation) {
                    Ok(()) => RewindFinished::Rejected { reason: error.msg, checkpoint },
                    Err(error) => RewindFinished::Recover { retire: false, reason: Some(error.msg) },
                }
            }
            RewindOutcome::Unknown(error) => RewindFinished::Recover { retire, reason: Some(error.msg) },
        })
    }

    pub async fn deliver_recovered(&self, id: &str, operation: NodeId, delivery: NodeId, input: RecoveredInput) -> Result<()> {
        self.deliver_inner(id, None, operation, delivery, input).await
    }

    pub async fn deliver_recovered_bound(&self, id: &str, binding: &Arc<dyn omgui_contracts_harness::HarnessSession>, operation: NodeId, delivery: NodeId, input: RecoveredInput) -> Result<()> {
        self.deliver_inner(id, Some(binding), operation, delivery, input).await
    }

    async fn deliver_inner(&self, id: &str, expected: Option<&Arc<dyn omgui_contracts_harness::HarnessSession>>, operation: NodeId, delivery: NodeId, mut input: RecoveredInput) -> Result<()> {
        let slot = self.existing_slot(id).ok_or_else(|| Error::new(Errc::Closed, "recovered delivery requires an open journal"))?;
        let _lane = slot.lane.read().await;
        let (running, live) = self.running_journal(id, &slot)?;
        crate::session::check_binding(&running, expected)?;
        // Unlike ordinary prompts, recovered prompts are wrapped before rename detection and hooks.
        let plan = self.check_send_plan(running.as_ref(), &live, matches!(input, RecoveredInput::Shell { .. }))?;
        if plan && let RecoveredInput::Prompt(prompt) = &mut input { prompt.text = plan::wrap_prompt(&prompt.text); }
        let policy = self.turn_policy(id, &running);
        if let RecoveredInput::Prompt(prompt) = &mut input
            && !running.is_recovered_rename(prompt)
            && let Some(policy) = &policy
        {
            self.before_turn(running.as_ref(), &live.writer, policy, prompt);
        }
        self.track_orchestration_send(id);
        let result = send_delivery(&live, operation, delivery, running.deliver_recovered(input)).await;
        if result.is_err() {
            self.clear_orchestration_send(id);
            if let Some(policy) = policy { policy.locked().hooks.clear_rules(); }
        }
        result
    }

    pub async fn send_recovered(&self, id: &str, prompt: omgui_contracts_harness::Prompt) -> Result<()> {
        let live = self.library().live(id).ok_or_else(|| Error::new(Errc::Closed, "recovered delivery requires an open journal"))?;
        let Some(Recovery::Completed { operation, .. }) = rewind::recover(&live)? else {
            return fail(Errc::Conflict, "there is no recovered draft to send");
        };
        let delivery = rewind::submit_draft(&live, operation, prompt.text.trim())?;
        let sent = self.deliver_recovered(id, operation, delivery, RecoveredInput::Prompt(prompt)).await;
        rewind::finish_delivery(&live, operation, delivery)?;
        sent
    }

    pub fn resolve_recovered_delivery(&self, id: &str, operation: NodeId, delivery: NodeId, restore: bool) -> Result<Option<String>> {
        let live = self.library().open(id)?;
        rewind::resolve_delivery(&live, operation, delivery, restore)
    }

    pub async fn recover_to_new(&self, original: &str, harness: &str, mut config: SessionConfig, draft: RewindDraft,
        checkpoint: Option<(u64, VerifiedRewindCheckpoint)>) -> Result<Arc<dyn omgui_contracts_harness::HarnessSession>>
    {
        let source = self.snapshot(original)?;
        if source.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()) {
            return fail(Errc::PermissionDenied, "A delegated session cannot recover into a new session");
        }
        let id = config.session_id.clone();
        self.launch_with(&id, async {
            self.stage_turn_hooks(harness, &mut config);
            if let Some((seq, verified)) = checkpoint {
                let (live, dom, launch) = self.library().fork_rewind(original, seq, &config, &verified, draft)?;
                return match launch(config, dom, live.writer).await {
                    Ok(running) => Ok(Arc::from(running)),
                    Err(error) => { let _ = self.library().close(&id); Err(error) }
                };
            }
            let adapter = self.require_adapter(harness)?.adapter;
            let live = self.library().create(&id)?;
            let running = match adapter.start(config, live.writer.clone()).await {
                Ok(running) => running,
                Err(error) => { let _ = self.library().delete(&id); return Err(error); }
            };
            if let Err(error) = rewind::stage_draft(&live, draft) {
                let _ = running.shutdown().await;
                let _ = self.library().delete(&id);
                return Err(error);
            }
            Ok(Arc::from(running))
        }).await
    }
}

async fn send_delivery(live: &Live, operation: NodeId, id: NodeId, send: impl Future<Output = std::result::Result<(), DeliveryError>>) -> Result<()> {
    if let Err(error) = rewind::dispatch_draft(live, operation, id) {
        let _ = rewind::record_delivery(live, operation, id, false);
        return Err(error);
    }
    let result = match send.await {
        Ok(()) => Ok(()),
        Err(DeliveryError::Rejected(error)) => Err(error),
        Err(DeliveryError::Uncertain(error)) => return Err(error),
    };
    rewind::record_delivery(live, operation, id, result.is_ok())?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_bus::NodeKey;
    use omgui_contracts_harness::{Adapter, Capabilities, HarnessSession};
    use omgui_core::{DomWriter, ElementKind, Role, TurnStatus};

    struct RewindAdapter;

    #[async_trait::async_trait]
    impl Adapter for RewindAdapter {
        fn harness(&self) -> &'static str { "rewind-fixture" }
        fn capabilities(&self) -> Capabilities { Capabilities::builder().features(&[Feature::RewindInPlace]).build() }

        async fn start(&self, _: SessionConfig, _: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            panic!("rewind must not start a new session");
        }

        async fn resume(&self, _: SessionConfig, _: &Dom, _: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            panic!("rewind must not resume a normal session");
        }

        async fn resume_for_rewind(&self, _: SessionConfig, _: &Dom, _: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            panic!("the adapter must not launch before the rewind intent is durable");
        }
    }

    #[tokio::test]
    async fn closed_journal_rejects_rewind_before_launching_the_adapter() {
        let data = tempfile::tempdir().unwrap();
        let app = Application::open_local(data.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
        let harness = RewindAdapter.harness();
        app.register_adapter(Arc::new(RewindAdapter), &[]);
        let config = SessionConfig { session_id: "saved".into(), cwd: data.path().into(), ..Default::default() };
        let live = app.library().create(&config.session_id).unwrap();
        let w = DomWriter::new(&*live.writer).at(1);
        let root = omgui_harness::kit::ledger::insert_root(&w, harness, &config).unwrap();
        let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "").unwrap();
        let target = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User)], "revise me").unwrap();
        app.open_session(&config.session_id).unwrap().recovery.unwrap();
        live.journal.close().unwrap();

        let error = app.rewind(&config.session_id, target, config.clone()).await.unwrap_err();
        assert_eq!(error.code, Errc::Closed);
    }
}
