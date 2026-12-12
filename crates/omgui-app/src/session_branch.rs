use std::sync::Arc;
use std::time::Duration;

use omgui_contracts_base::Summarize;
use omgui_contracts_harness::{Feature, HarnessSession, SessionConfig};
use omgui_core::{Dom, Draft, NodeId, PatchSink, attr};
use omgui_session::{Compaction, hooks::SMALL_MODEL};
use omgui_util::error::{Errc, Error, Result, fail};

use crate::Application;

impl Application {
    pub async fn fork(&self, id: &str, turn: Option<NodeId>, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        let source = match turn {
            Some(turn) => self.library().through_turn(id, turn)?,
            None => Arc::unwrap_or_clone(self.snapshot(id)?),
        };
        self.fork_source(&source, turn.map(|_| id), config).await
    }

    pub(super) async fn fork_source(&self, source: &Dom, historical: Option<&str>, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        let harness = source.root().and_then(|root| root.str_attr(attr::HARNESS)).ok_or_else(no_harness)?;
        let current = historical.filter(|_| harness == "codex").map(|id| self.snapshot(id)).transpose()?;
        // A fork from a historical turn uses the current Codex workspace and
        // permission pick, not the settings inherited from that earlier turn.
        let launch_from = (harness == "codex").then(|| current.as_deref().unwrap_or(source));
        let mut config = self.session_config(harness, config, launch_from);
        self.ensure_native_interop(harness, &mut config).await?;
        self.launch_fork(source, config, false).await
    }

    pub async fn fork_prepared(&self, source: &Dom, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        self.launch_fork(source, config, true).await
    }

    async fn launch_fork(&self, source: &Dom, mut config: SessionConfig, prepared: bool) -> Result<Arc<dyn HarnessSession>> {
        branch_allowed(source, "fork")?;
        let harness = source.root().and_then(|root| root.str_attr(attr::HARNESS)).ok_or_else(no_harness)?;
        let adapter = self.require_adapter(harness)?.adapter;
        let id = config.session_id.clone();
        let saved = (harness == "codex").then(|| crate::session_controls::launch_approval(&config)).flatten();
        self.launch_with(&id, async {
            self.stage_branch(harness, &mut config, prepared).await;
            self.stage_btw_events(harness, &mut config);
            let running = omgui_session::fork(adapter.as_ref(), self.library(), source, config).await?;
            if let Some(pref) = saved
                && let Err(error) = self.library().live(&id).ok_or_else(no_harness)
                    .and_then(|live| crate::session_controls::record_launch_approval(&live.writer, Some(&pref)))
            {
                let _ = running.shutdown().await;
                return Err(error);
            }
            Ok(Arc::from(running))
        }).await
    }

    async fn stage_branch(&self, harness: &str, config: &mut SessionConfig, prepared: bool) {
        if !prepared {
            self.add_project_context(config).await;
            if !config.app_plan { self.prepare_interop(harness, config); }
        }
        self.stage_turn_hooks(harness, config);
    }

    /// Native compaction keeps the existing session. A translated compaction launches a successor.
    pub async fn compact(&self, id: &str, mut next: SessionConfig, instructions: Option<&str>) -> Result<Option<Arc<dyn HarnessSession>>> {
        let running = self.binding(id).ok_or_else(|| Error::new(Errc::Closed, "Compaction requires a live session"))?;
        next = self.session_config(running.harness(), next, None);
        self.ensure_native_interop(running.harness(), &mut next).await?;
        self.compact_inner(id, next, instructions, None).await
    }

    pub async fn compact_prepared(&self, id: &str, next: SessionConfig, instructions: Option<&str>, summarize: Summarize) -> Result<Option<Arc<dyn HarnessSession>>> {
        self.compact_inner(id, next, instructions, Some(summarize)).await
    }

    async fn compact_inner(&self, id: &str, next: SessionConfig, instructions: Option<&str>, summarize: Option<Summarize>) -> Result<Option<Arc<dyn HarnessSession>>> {
        let slot = self.existing_slot(id).ok_or_else(|| Error::new(Errc::Closed, "Compaction requires a live session"))?;
        let _lane = slot.lane.try_write().map_err(|_| Error::new(Errc::Busy, "The session is handling another operation"))?;
        let (running, live) = self.running_journal(id, &slot)?;
        let source = live.writer.with_dom(Dom::clone);
        branch_allowed(&source, "compact")?;
        if source.iter().any(|node| node.is_open_turn()) || running.has_pending_input() {
            return fail(Errc::Busy, "Wait for the turn to end before compacting");
        }
        let adapter = self.require_adapter(running.harness())?.adapter;
        let prepared = summarize.is_some();
        let summarize = summarize.unwrap_or_else(|| self.small_model());
        let mut request = Compaction { running: running.as_ref(), source: &source, source_sink: &*live.writer, next, smol_model: SMALL_MODEL, instructions };
        if adapter.capabilities().has(Feature::Compaction) {
            return omgui_session::compact(adapter.as_ref(), self.library(), &summarize, request).await.map(|running| running.map(Arc::from));
        }
        let next_id = request.next.session_id.clone();
        if id == next_id { return fail(Errc::InvalidArgument, "Compaction needs a different successor session id"); }
        if self.library().live(&next_id).is_some() || self.library().store().inspect(&next_id).is_ok() {
            return fail(Errc::AlreadyExists, "The successor session already exists");
        }
        let running = self.launch_with(&next_id, async {
            self.stage_branch(running.harness(), &mut request.next, prepared).await;
            omgui_session::compact(adapter.as_ref(), self.library(), &summarize, request).await?
                .map(Arc::from).ok_or_else(|| Error::new(Errc::Conflict, "Compaction didn't create a successor"))
        }).await?;
        self.unbind_closed(id).await;
        Ok(Some(running))
    }

    pub async fn name_branch(&self, id: &str, running: &dyn HarnessSession, title: String) -> Result<()> {
        let live = self.library().live(id).ok_or_else(no_harness)?;
        let root = live.writer.with_dom(|dom| dom.root().map(|root| root.id)).ok_or_else(no_harness)?;
        live.writer.commit(Draft::set(root, attr::TITLE, title.as_str()))?;
        // A native rename is best effort, not part of durable branch creation.
        let _ = tokio::time::timeout(Duration::from_secs(10), running.rename(title)).await;
        Ok(())
    }
}

fn branch_allowed(dom: &Dom, verb: &str) -> Result<()> {
    if dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()) {
        return fail(Errc::PermissionDenied, format!("Can't {verb} a delegated session"));
    }
    Ok(())
}

fn no_harness() -> Error { Error::new(Errc::NotFound, "Session has no recorded harness") }
