use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::task::{Poll, Waker};
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::{BoxFuture, Shared};
use omgui_bus::{Changes, SessionWriter};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{BtwRecord, DeliveryError, Feature, HarnessSession, Prompt, SessionConfig, SessionEvent, SessionState};
use omgui_core::{DecisionStatus, Dom, DomWriter, Draft, ElementKind, NodeId, Op, Patch, PatchSink, SessionMode, TurnStatus, answer, attr};
use omgui_session::{library::{Closing, Creating, Live}, plan, rewind};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock};
use tokio::task::AbortHandle;

use crate::policy::{effective_access, missing_resume_folder, plan_access_block};
use crate::decision::DecisionWatch;
use crate::session_activity::spawn_btw_observer;
use crate::session_controls;
use crate::turn_policy::TurnPolicy;
use crate::{AppEvent, Application, RegisteredAdapter};

mod prompt_queue;
pub use prompt_queue::{PromptDelivery, PromptMode, QueuedDelivery};
use prompt_queue::PromptQueue;

pub type Retirement = Shared<BoxFuture<'static, Result<()>>>;

#[derive(Default)]
pub(super) struct Sessions {
    pub(super) slots: HashMap<String, Arc<Slot>>,
    pub(super) model_catalogs: HashMap<String, Vec<session_controls::ModelChoice>>,
    stopping: bool,
}

#[derive(Default)]
pub(super) struct Slot {
    pub(super) lane: RwLock<()>,
    send: AsyncMutex<()>,
    state: Mutex<SlotState>,
}

#[derive(Default)]
struct SlotState {
    bound: Option<Bound>,
    retiring: Option<Retirement>,
    starting_hooks: Option<omgui_session::hooks::TurnHooks>,
    /// Staged under the launch lane; retained only while its binding is current.
    lsp: Option<Arc<crate::delegation::Route>>,
    starting_btw: Option<tokio::sync::mpsc::UnboundedReceiver<SessionEvent>>,
    disconnect: Option<String>,
    closing: bool,
    resume_observer: Option<Waker>,
}

struct Bound {
    running: Arc<dyn HarnessSession>,
    writer: Arc<SessionWriter>,
    /// The effective launch configuration in Normal mode, for a later verified relaunch.
    ordinary: Option<SessionConfig>,
    decisions: Arc<DecisionWatch>,
    turn_policy: Arc<Mutex<TurnPolicy>>,
    answer: Arc<AsyncMutex<()>>,
    prompts: PromptQueue,
    btw: Arc<Mutex<Vec<BtwRecord>>>,
    btw_observer: Option<AbortHandle>,
    observer: AbortHandle,
    exit_observer: AbortHandle,
}

impl Bound {
    fn closed_reason(&self) -> Option<String> {
        (self.running.state() == SessionState::Closed).then(|| {
            self.running.disconnect_reason().unwrap_or_else(|| "The harness connection closed.".into())
        })
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        if let Some(observer) = &self.btw_observer { observer.abort(); }
        self.observer.abort();
        self.exit_observer.abort();
    }
}

enum PromptTarget<'a> {
    Send,
    Queue(&'a Slot),
    Steer(Arc<dyn HarnessSession>, NodeId),
    Prepared(Option<(String, bool)>),
}

impl SlotState {
    fn binding(&self) -> Option<&Arc<dyn HarnessSession>> {
        if self.closing { return None; }
        self.bound.as_ref().filter(|b| b.running.state() != SessionState::Closed).map(|b| &b.running)
    }
}

impl Slot {
    pub(super) fn binding(&self) -> Option<Arc<dyn HarnessSession>> { self.state.locked().binding().cloned() }

    fn disconnect_reason(&self) -> Option<String> {
        let state = self.state.locked();
        if state.closing { return None; }
        match &state.bound {
            Some(bound) => bound.closed_reason(),
            None => state.disconnect.clone(),
        }
    }

    fn current(&self, binding: &Arc<dyn HarnessSession>) -> bool {
        self.state.locked().binding().is_some_and(|current| Arc::ptr_eq(current, binding))
    }

    fn has_queued(&self, running: &Arc<dyn HarnessSession>) -> bool {
        let state = self.state.locked();
        state.bound.as_ref().filter(|bound| Arc::ptr_eq(&bound.running, running)).is_some_and(|bound| bound.prompts.pending())
    }
}

/// A local journal together with the rewind state to present (if any). Opening
/// does not start a harness, and a recovery failure does not hide the transcript.
pub struct OpenSession {
    pub live: Live,
    pub dom: Dom,
    pub recovery: Result<Option<rewind::Recovery>>,
}

/// The name is reserved synchronously, before a UI can admit another operation.
pub struct CloseSession {
    app: Application,
    id: String,
    slot: Arc<Slot>,
    journal: Option<Closing>,
}

impl Drop for CloseSession {
    fn drop(&mut self) {
        let mut sessions = self.app.0.sessions.locked();
        let mut state = self.slot.state.locked();
        drop(self.journal.take());
        state.closing = false;
        if let Some(observer) = state.resume_observer.take() { observer.wake(); }
        if Arc::strong_count(&self.slot) == 2 && state.bound.is_none() && state.retiring.is_none() && state.disconnect.is_none() {
            sessions.slots.remove(&self.id);
        }
    }
}

impl CloseSession {
    pub async fn finish(mut self, delete: bool, interrupt: bool) -> Result<()> {
        let _lane = self.slot.lane.write().await;
        // A launch already holding the lane may have opened a journal since the request.
        if self.journal.is_none() { self.journal = self.app.reserve_journal_close(&self.id)?; }
        self.app.close_delegations(&self.id, self.journal.as_ref().map(Closing::writer));
        self.app.forget_host_prompts(&self.id);
        let (bound, retiring) = {
            let mut state = self.slot.state.locked();
            (state.bound.take(), state.retiring.take())
        };
        // Cancel and await integration work (for example a sandbox worker) before the binding's
        // transport goes away, so work a detached harness task started can't outlive the session.
        self.app.run_close_hooks(&self.id).await;
        let shutdown = if let Some(mut bound) = bound {
            if !delete { bound.prompts.reject_undelivered(&bound.writer); }
            self.app.settle_closing_decisions(&self.id, &bound.writer, &bound.answer).await;
            self.app.forget_decisions(&self.id, &bound.decisions);
            if interrupt { let _ = tokio::time::timeout(Duration::from_secs(5), bound.running.interrupt()).await; }
            bound.running.shutdown().await
        } else if let Some(retiring) = retiring {
            retiring.await
        } else {
            Ok(())
        };
        let result = match &self.journal {
            Some(journal) => journal.finish(delete).map(|closed| closed || delete),
            None if delete => self.app.library().delete(&self.id).map(|()| true),
            None => Ok(false),
        };
        if result.as_ref().is_ok_and(|closed| *closed) {
            self.app.publish(AppEvent::Closed { session: self.id.clone() });
        }
        result.and(shutdown)
    }
}

impl Application {
    pub(super) fn slot(&self, id: &str) -> Result<Arc<Slot>> {
        let mut sessions = self.0.sessions.locked();
        if sessions.stopping { return fail(Errc::Closed, "the application is shutting down"); }
        Ok(Arc::clone(sessions.slots.entry(id.to_owned()).or_default()))
    }

    pub(super) fn existing_slot(&self, id: &str) -> Option<Arc<Slot>> {
        self.0.sessions.locked().slots.get(id).cloned()
    }

    pub fn binding(&self, id: &str) -> Option<Arc<dyn HarnessSession>> { self.existing_slot(id)?.binding() }

    /// An observed loss of the live harness, retained until a replacement actually binds.
    pub fn session_disconnect(&self, id: &str) -> Option<String> { self.existing_slot(id)?.disconnect_reason() }

    pub fn snapshot(&self, id: &str) -> Result<Arc<Dom>> { self.library().load(id) }

    pub(super) fn require_adapter(&self, harness: &str) -> Result<RegisteredAdapter> {
        self.registered(harness).ok_or_else(|| Error::new(Errc::Unsupported, format!("Harness {harness} isn't available here")))
    }

    pub fn open_session(&self, id: &str) -> Result<OpenSession> {
        let slot = self.slot(id)?;
        let (fresh, live) = {
            let state = slot.state.locked();
            if state.closing { return fail(Errc::Busy, "the session is closing"); }
            let fresh = self.library().live(id).is_none();
            (fresh, self.library().open(id))
        };
        let live = match live {
            Ok(live) => live,
            Err(error) => { self.prune_slot(id, &slot); return Err(error); }
        };
        let recovery = rewind::recover(&live);
        let mut dom = live.writer.with_dom(Dom::clone);
        let repair = (|| -> Result<()> {
            if let Some(adapter) = dom.root().and_then(|root| root.str_attr(attr::HARNESS)).and_then(|harness| self.adapter(harness)) {
                dom = live.restore_fork_lineage(adapter.as_ref())?;
            }
            if fresh && matches!(&recovery, Ok(None | Some(rewind::Recovery::Completed { .. } | rewind::Recovery::DeliveryUncertain { .. }))) {
                omgui_harness::kit::ledger::cancel_stale(&dom, &DomWriter::new(&*live.writer))?;
                self.cancel_stale_host_prompts(id, &live.writer)?;
                if dom.seq() != live.writer.seq() { dom = live.writer.with_dom(Dom::clone); }
            }
            Ok(())
        })();
        if let Err(error) = repair {
            if fresh { let _ = self.library().close(id); }
            self.prune_slot(id, &slot);
            return Err(error);
        }
        Ok(OpenSession { live, dom, recovery })
    }

    pub async fn start(&self, harness: &str, mut config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        let saved_approval = session_controls::launch_approval(&config);
        if config.model.is_none() && config.model_role.is_some() && config.executable.is_none() {
            config.executable = self.config().load()?.harness.executables.remove(harness);
        }
        self.resolve_launch_role(harness, &mut config).await?;
        let config = self.session_config(harness, config, None);
        let saved_approval = if harness == "codex" {
            session_controls::launch_approval(&config)
        } else {
            saved_approval
        };
        self.start_inner(harness, config, None, saved_approval).await
    }

    // Probing may change the adapter's capabilities. Validate host startup here, but
    // don't replace a live caller's credentials until its destination owns the lane.
    pub(super) async fn ensure_native_interop(&self, harness: &str, config: &mut SessionConfig) -> Result<()> {
        let adapter = self.require_adapter(harness)?.adapter;
        let caps = adapter.capabilities();
        if config.app_plan || (config.mode == Some(SessionMode::Plan) && !caps.has(Feature::PlanMode)) {
            // An app-enforced plan launch runs with a verified read-only roster and no interop.
            config.app_plan = true;
            return Ok(());
        }
        let inject = self.config().load()?.interop.inject(harness);
        // The registry lock is not held across the probe: the adapter is an owned clone.
        if config.delegated_access.is_none() && inject { adapter.ensure_capabilities().await; }
        let caps = adapter.capabilities();
        if inject && adapter.interop_restriction().is_none()
            && (caps.mcp_servers || config.delegated_access.is_none() && harness == "omp" && caps.has(Feature::McpPluginDirs))
        {
            self.ensure_interop_host().await?;
        }
        Ok(())
    }

    async fn prepare_native_interop(&self, harness: &str, config: &mut SessionConfig) -> Result<()> {
        self.ensure_native_interop(harness, config).await?;
        if !config.app_plan { self.prepare_interop(harness, config); }
        Ok(())
    }

    // Keep the effective Normal launch for a later approve or explicit Normal exit.
    // Only the process being launched gets this binding's hooks and event channel.
    async fn stage_binding(&self, harness: &str, config: &mut SessionConfig, app_plan: bool) -> Result<SessionConfig> {
        let mut ordinary = config.clone();
        if app_plan {
            ordinary.app_plan = false;
            self.prepare_native_interop(harness, &mut ordinary).await?;
            config.host_tools.clear();
            config.mcp_servers.clear();
        }
        self.stage_turn_hooks(harness, config);
        self.stage_btw_events(harness, config);
        Ok(ordinary)
    }

    /// Launch into a journal already created by the frontend to display startup state.
    pub async fn start_prepared(&self, harness: &str, config: SessionConfig, writer: Arc<SessionWriter>) -> Result<Arc<dyn HarnessSession>> {
        self.start_inner(harness, config, Some(writer), None).await
    }

    async fn start_inner(&self, harness: &str, mut config: SessionConfig, writer: Option<Arc<SessionWriter>>,
        saved_approval: Option<omgui_settings::app::ApprovalPreference>) -> Result<Arc<dyn HarnessSession>>
    {
        let reg = self.require_adapter(harness)?;
        let id = config.session_id.clone();
        if let Some(access) = config.delegated_access {
            if let Some(reason) = reg.adapter.interop_restriction() { return fail(Errc::Unsupported, reason); }
            config.delegated_access = Some(access.for_child(None, reg.adapter.delegation_access())?);
        }
        let app_plan = !reg.adapter.capabilities().has(Feature::PlanMode)
            && (config.app_plan || config.mode == Some(SessionMode::Plan));
        if app_plan {
            config.app_plan = true;
            check_plan(&reg, None, None, config.approval_mode.as_deref(), config.approval_selection.as_deref())?;
            config.mode = reg.adapter.launch_session_mode(None);
        }
        self.launch_inner(&id, None, false, Some(app_plan), async {
            let (creation, writer) = match writer {
                Some(writer) => {
                    if !self.library().live(&id).is_some_and(|live| Arc::ptr_eq(&live.writer, &writer)) {
                        return fail(Errc::Closed, "the starting journal is no longer open");
                    }
                    (None, writer)
                }
                None => {
                    self.prepare_native_interop(harness, &mut config).await?;
                    let creation = self.library().stage(&id)?;
                    let writer = creation.writer.clone();
                    (Some(creation), writer)
                }
            };
            self.add_project_context(&mut config).await;
            let ordinary = self.stage_binding(harness, &mut config, app_plan).await?;
            let ceiling = config.delegated_access;
            let running = reg.adapter.start(config, writer.clone()).await?;
            let admission = persist_ceiling(self, &id, &writer, ceiling, creation.as_ref())
                .and_then(|()| session_controls::record_launch_approval(&writer, saved_approval.as_ref()))
                .and_then(|()| if app_plan { plan::begin(&writer.with_dom(Dom::clone), writer.as_ref()).map(drop) } else { Ok(()) });
            if let Err(error) = admission {
                let _ = running.shutdown().await;
                return Err(error);
            }
            Ok((Arc::from(running), creation, Some(ordinary)))
        }).await
    }

    pub async fn resume(&self, id: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        self.resume_inner(id, None, config, true).await
    }

    pub async fn resume_prepared(&self, id: &str, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        self.resume_inner(id, None, config, false).await
    }

    pub(super) async fn resume_in(&self, id: &str, expected: &Arc<SessionWriter>, config: SessionConfig) -> Result<Arc<dyn HarnessSession>> {
        self.resume_inner(id, Some(expected), config, true).await
    }

    async fn resume_inner(&self, id: &str, expected: Option<&Arc<SessionWriter>>, mut config: SessionConfig, interop: bool) -> Result<Arc<dyn HarnessSession>> {
        self.launch_inner(id, expected, true, None, async {
            let (live, mut dom) = if let Some(live) = self.library().live(id) {
                let dom = live.writer.with_dom(Dom::clone);
                if let Some(reason) = rewind::recovery_block(&dom)? { return fail(Errc::Busy, reason); }
                (live, dom)
            } else {
                let OpenSession { live, dom, recovery } = self.open_session(id)?;
                if let Some(reason) = recovery_block(recovery?.as_ref()) { return fail(Errc::Busy, reason); }
                (live, dom)
            };
            let harness = dom.root().and_then(|root| root.str_attr(attr::HARNESS)).map(str::to_owned)
                .ok_or_else(|| Error::new(Errc::NotFound, "session has no recorded harness"))?;
            let reg = self.require_adapter(&harness)?;
            config.session_id = id.to_owned();
            let requested_ceiling = config.delegated_access;
            config.delegated_access = dom.root().and_then(|root| root.str_attr(attr::DELEGATED_ACCESS))
                .map(|saved| AccessLevel::parse(saved).unwrap_or(AccessLevel::ReadOnly).for_child(requested_ceiling, reg.adapter.delegation_access()))
                .or_else(|| requested_ceiling.map(|requested| requested.for_child(None, reg.adapter.delegation_access()))).transpose()?;
            if config.delegated_access.is_some() && let Some(reason) = reg.adapter.interop_restriction() {
                return fail(Errc::Unsupported, reason);
            }
            let ceiling = config.delegated_access;
            persist_ceiling(self, id, &live.writer, ceiling, None)?;
            if live.writer.seq() != dom.seq() { dom = live.writer.with_dom(Dom::clone); }
            let pending_model = session_controls::apply_pending_model(&mut config, &dom);
            let mut config = self.session_config(&harness, config, Some(&dom));
            if let Some(reason) = missing_resume_folder(&config.cwd) { return fail(Errc::NotFound, reason); }
            let app_plan = !reg.adapter.capabilities().has(Feature::PlanMode)
                && (config.app_plan || app_plan_active(&reg, &dom) || config.mode == Some(SessionMode::Plan));
            if app_plan {
                config.app_plan = true;
                check_plan(&reg, None, Some(&dom), config.approval_mode.as_deref(), config.approval_selection.as_deref())?;
                config.mode = reg.adapter.launch_session_mode(None);
            }
            if interop { self.prepare_native_interop(&harness, &mut config).await?; }
            let ordinary = self.stage_binding(&harness, &mut config, app_plan).await?;
            let selected_role = pending_model.then(|| config.model_role.clone()).flatten();
            let running = reg.adapter.resume(config, &dom, live.writer.clone()).await?;
            if app_plan && !running.plan_only() {
                let _ = running.shutdown().await;
                return fail(Errc::Unsupported, "the harness didn't apply the requested Plan restriction");
            }
            if pending_model && let Err(error) = session_controls::finish_pending_model(&live.writer, selected_role.as_deref()) {
                let _ = running.shutdown().await;
                return Err(error);
            }
            if app_plan {
                // A restart cancels the waiting review; keep Plan mode useful by re-arming exactly
                // one plan step for the next planning turn unless a review is still waiting.
                let fresh = live.writer.with_dom(Dom::clone);
                let active = app_plan_active(&reg, &fresh);
                let waiting_review = active && fresh.iter().any(|node| waiting(node) && plan::is_app_plan(&fresh, node.id));
                if active && !waiting_review
                    && let Err(error) = plan::ensure_step(&fresh, live.writer.as_ref())
                {
                    let _ = running.shutdown().await;
                    return Err(error);
                }
            }
            Ok((Arc::from(running), None, Some(ordinary)))
        }).await
    }

    /// Run a specialized launch (for example a native fork or delegated setup)
    /// under the same binding admission and shutdown protocol as a normal start.
    pub async fn launch_with(&self, id: &str, start: impl Future<Output = Result<Arc<dyn HarnessSession>>>) -> Result<Arc<dyn HarnessSession>> {
        self.launch_inner(id, None, false, None, async move { Ok((start.await?, None, None)) }).await
    }

    async fn launch_inner(&self, id: &str, expected: Option<&Arc<SessionWriter>>, reuse: bool, expect_plan: Option<bool>,
        start: impl Future<Output = Result<(Arc<dyn HarnessSession>, Option<Creating>, Option<SessionConfig>)>>
    ) -> Result<Arc<dyn HarnessSession>> {
        let slot = self.slot(id)?;
        let _lane = slot.lane.write().await;
        self.launch_locked(&slot, id, expected, reuse, expect_plan, start).await
    }

    /// The callers hold the slot's exclusive lane. `expect_plan` is the restriction the app asked
    /// for; the binding is accepted only when the process itself reports it.
    async fn launch_locked(&self, slot: &Arc<Slot>, id: &str, expected: Option<&Arc<SessionWriter>>, reuse: bool, expect_plan: Option<bool>,
        start: impl Future<Output = Result<(Arc<dyn HarnessSession>, Option<Creating>, Option<SessionConfig>)>>
    ) -> Result<Arc<dyn HarnessSession>> {
        verify_writer(self, id, expected)?;
        let (retiring, closed) = {
            let mut state = slot.state.locked();
            if state.closing { return fail(Errc::Closed, "the session is closing"); }
            if let Some(bound) = state.bound.as_ref().filter(|bound| bound.running.state() != SessionState::Closed) {
                return if reuse { Ok(bound.running.clone()) } else { fail(Errc::AlreadyExists, "the session is already running") };
            }
            if let Some(bound) = &state.bound {
                state.disconnect = bound.closed_reason();
            }
            (state.retiring.clone(), state.bound.take())
        };
        // A replacement binding starts after the previous one's integration work has stopped.
        self.run_close_hooks(id).await;
        if let Some(mut closed) = closed {
            closed.prompts.reject_undelivered(&closed.writer);
            self.settle_closing_decisions(id, &closed.writer, &closed.answer).await;
            self.forget_decisions(id, &closed.decisions);
            self.forget_host_prompts(id);
            let _ = closed.running.shutdown().await;
        }
        if let Some(retiring) = retiring { let _ = retiring.await; }
        {
            let mut state = slot.state.locked();
            state.retiring = None;
            state.lsp = None;
        }
        // Only this lane stages hooks and event receivers. Binding consumes them;
        // failure or cancellation drops them before another launch or close can enter.
        struct ClearStagedLaunch<'a>(&'a Slot);
        impl Drop for ClearStagedLaunch<'_> {
            fn drop(&mut self) {
                let mut state = self.0.state.locked();
                state.starting_hooks = None;
                if state.bound.is_none() { state.lsp = None; }
                state.starting_btw = None;
            }
        }
        let clear_staged = ClearStagedLaunch(slot);
        let (running, creation, ordinary) = match start.await {
            Ok(launch) => launch,
            Err(error) => {
                drop(clear_staged);
                if self.library().live(id).is_none() { self.prune_slot(id, slot); }
                return Err(error);
            }
        };
        if expect_plan.is_some_and(|plan| plan != running.plan_only()) {
            drop(clear_staged);
            let _ = running.shutdown().await;
            return fail(Errc::Unsupported, "the harness didn't apply the requested Plan restriction");
        }
        if let Err(error) = self.bind_slot(id, slot, Arc::clone(&running), creation, ordinary) {
            drop(clear_staged);
            let _ = running.shutdown().await;
            if self.library().live(id).is_none() { self.prune_slot(id, slot); }
            return Err(error);
        }
        drop(clear_staged);
        Ok(running)
    }

    fn prune_slot(&self, id: &str, slot: &Arc<Slot>) {
        let mut sessions = self.0.sessions.locked();
        if Arc::strong_count(slot) == 2 && sessions.slots.get(id).is_some_and(|current| Arc::ptr_eq(current, slot)) {
            let state = slot.state.locked();
            if !state.closing && state.bound.is_none() && state.retiring.is_none() && state.disconnect.is_none() {
                sessions.slots.remove(id);
            }
        }
    }

    pub fn bind(&self, id: &str, running: Arc<dyn HarnessSession>) -> Result<()> {
        let slot = self.slot(id)?;
        let _lane = slot.lane.try_write().map_err(|_| Error::new(Errc::Busy, "the session is changing bindings"))?;
        self.bind_slot(id, &slot, running, None, None)
    }

    fn bind_slot(&self, id: &str, slot: &Slot, running: Arc<dyn HarnessSession>, creation: Option<Creating>, ordinary: Option<SessionConfig>) -> Result<()> {
        self.start_orchestration();
        self.start_host_prompts();
        let mut state = slot.state.locked();
        if state.closing {
            return fail(Errc::Closed, "the session is closing");
        }
        if let Some(bound) = &state.bound {
            if Arc::ptr_eq(&bound.running, &running) {
                return Ok(());
            }
            return fail(Errc::AlreadyExists, "the session already has a binding");
        }
        // No fallible binding steps may follow publication of a new session.
        let writer = match creation {
            Some(creation) => self.library().publish(creation),
            None => self.library().live(id).ok_or_else(|| Error::new(Errc::Closed, "the local session journal isn't open")).map(|live| live.writer),
        }?;
        let ((seq, delegated, completed, last_card), revisions) = writer.watch(|dom| {
            let root = dom.root();
            let delegated = root.is_some_and(|node| node.attr(attr::DELEGATED_ACCESS).is_some());
            let window = plan::ReviewWindow::new(dom);
            let completed = completed_plan_turn(dom).filter(|turn| window.includes(dom, *turn));
            ((dom.seq(), delegated, completed, window.last_card()), window)
        }, Change::project, Revision::apply);
        let (begin, ready) = tokio::sync::oneshot::channel();
        let decisions = self.install_decision_watch(id, &running, &writer, delegated);
        let prompts = PromptQueue::default();
        let observer = BindingObserver {
            id: id.to_owned(), running: running.clone(), writer: writer.clone(),
            decisions: decisions.clone(), changed: prompts.changed.clone(), last_card,
        };
        let task = tokio::spawn(observer.run(Arc::downgrade(&self.0), seq, completed, revisions, ready));
        let exit_observer = {
            let (app, id, binding) = (Arc::downgrade(&self.0), id.to_owned(), Arc::clone(&running));
            tokio::spawn(async move {
                binding.wait_closed().await;
                let Some(app) = app.upgrade().map(Application) else { return; };
                let Some(slot) = app.existing_slot(&id) else { return; };
                if let Ok(close) = app.begin_close(&id, slot, Some(&binding)) {
                    // Closing drops the bound observers. Give shutdown its own task.
                    tokio::spawn(async move {
                        if let Err(error) = close.finish(false, false).await { tracing::warn!(%id, %error, "closing exited harness"); }
                    });
                }
            }).abort_handle()
        };
        let mut policy = TurnPolicy::default();
        if let Some(hooks) = state.starting_hooks.take() { policy.hooks = hooks; }
        let btw = Arc::new(Mutex::new(Vec::new()));
        let btw_observer = state.starting_btw.take().map(|rx| {
            spawn_btw_observer(Arc::clone(&running), Arc::clone(&btw), rx)
        });
        state.disconnect = None;
        state.bound = Some(Bound { running: running.clone(), writer, ordinary, decisions, turn_policy: Arc::new(Mutex::new(policy)), observer: task.abort_handle(), exit_observer, answer: Arc::default(), prompts, btw, btw_observer });
        drop(state);
        self.publish(AppEvent::Bound { session: id.to_owned() });
        let _ = begin.send(());
        Ok(())
    }

    /// Invalidate the binding before scheduling shutdown. Resume waits for the
    /// retired process, including its final journal writes, before taking a snapshot.
    pub fn retire(&self, id: &str, running: &Arc<dyn HarnessSession>) -> Option<Retirement> {
        let slot = self.existing_slot(id)?;
        let mut state = slot.state.locked();
        let bound = state.bound.take_if(|bound| Arc::ptr_eq(&bound.running, running))?;
        Some(self.retire_locked(id, state, bound))
    }

    fn retire_locked(&self, id: &str, mut state: std::sync::MutexGuard<'_, SlotState>, mut bound: Bound) -> Retirement {
        state.lsp = None;
        state.disconnect = bound.closed_reason();
        let decisions = Arc::clone(&bound.decisions);
        let app = self.clone();
        let session = id.to_owned();
        let hooks = self.take_close_hooks(id);
        // Settlement is part of the shared retirement, so a replacement launch, which waits for it,
        // can neither start before this binding's decisions are settled nor have its own settled.
        let retire = async move {
            futures::future::join_all(hooks.into_iter().map(|hook| hook())).await;
            bound.prompts.reject_undelivered(&bound.writer);
            app.settle_closing_decisions(&session, &bound.writer, &bound.answer).await;
            bound.running.shutdown().await
        }.boxed().shared();
        state.retiring = Some(retire.clone());
        drop(state);
        self.forget_decisions(id, &decisions);
        self.forget_host_prompts(id);
        self.publish(AppEvent::Unbound { session: id.to_owned() });
        retire
    }

    pub(super) async fn unbind_closed(&self, id: &str) {
        self.run_close_hooks(id).await;
        let closed = self.existing_slot(id).and_then(|slot| slot.state.locked().bound.take());
        if let Some(mut bound) = closed {
            bound.prompts.reject_undelivered(&bound.writer);
            self.settle_closing_decisions(id, &bound.writer, &bound.answer).await;
            self.forget_decisions(id, &bound.decisions);
            self.forget_host_prompts(id);
            self.publish(AppEvent::Unbound { session: id.to_owned() });
        }
    }

    pub(super) fn stage_turn_hooks(&self, harness: &str, config: &mut SessionConfig) {
        if let Some(slot) = self.existing_slot(&config.session_id) {
            let hooks = self.create_turn_hooks(harness, config);
            let lsp = self.stage_lsp(harness, config);
            let mut state = slot.state.locked();
            state.starting_hooks = Some(hooks);
            state.lsp = lsp;
        }
    }

    pub(super) fn stage_btw_events(&self, harness: &str, config: &mut SessionConfig) {
        if config.session_events.is_some()
            || config.delegated_access.is_some()
            || !self.registered(harness).is_some_and(|reg| reg.adapter.capabilities().has(Feature::SessionExtras))
        {
            return;
        }
        if let Some(slot) = self.existing_slot(&config.session_id) {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            config.session_events = Some(tx);
            slot.state.locked().starting_btw = Some(rx);
        }
    }

    pub(crate) fn bound_btw_handle(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, Arc<Mutex<Vec<BtwRecord>>>)> {
        let slot = self.existing_slot(id)?;
        let state = slot.state.locked();
        if state.closing { return None; }
        let bound = state.bound.as_ref().filter(|b| b.running.state() != SessionState::Closed)?;
        Some((Arc::clone(&bound.running), Arc::clone(&bound.btw)))
    }

    pub(super) fn turn_policy(&self, id: &str, expected: &Arc<dyn HarnessSession>) -> Option<Arc<Mutex<TurnPolicy>>> {
        let slot = self.existing_slot(id)?;
        let state = slot.state.locked();
        if state.closing { return None; }
        state.bound.as_ref().filter(|bound| Arc::ptr_eq(&bound.running, expected)).map(|bound| bound.turn_policy.clone())
    }

    /// Capture a live local binding together with the exact journal it owns.
    pub fn binding_and_writer(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, Arc<SessionWriter>)> {
        let slot = self.existing_slot(id)?;
        let state = slot.state.locked();
        if state.closing { return None; }
        state.bound.as_ref().filter(|bound| bound.running.state() != SessionState::Closed)
            .map(|bound| (bound.running.clone(), bound.writer.clone()))
    }

    pub async fn send(&self, id: &str, prompt: Prompt) -> Result<()> {
        self.send_with_delivery(id, prompt).await.map_err(DeliveryError::into_error)
    }

    pub async fn send_with_delivery(&self, id: &str, prompt: Prompt) -> Result<(), DeliveryError> {
        self.send_with_mode(id, prompt, None).await.map(drop)
    }

    pub async fn send_with_mode(&self, id: &str, prompt: Prompt, mode: Option<PromptMode>) -> Result<PromptDelivery, DeliveryError> {
        self.send_inner(id, None, None, true, prompt, None, mode).await
    }

    pub(super) async fn send_in(&self, id: &str, expected: &Arc<SessionWriter>, prompt: Prompt) -> Result<()> {
        self.send_inner(id, None, Some(expected), true, prompt, None, None).await.map(drop).map_err(DeliveryError::into_error)
    }

    pub async fn send_bound(&self, id: &str, binding: &Arc<dyn HarnessSession>, prompt: Prompt, shell: Option<(String, bool)>) -> Result<()> {
        self.send_inner(id, Some(binding), None, false, prompt, shell, None).await.map(drop).map_err(DeliveryError::into_error)
    }

    pub async fn send_prepared(&self, id: &str, prompt: Prompt, shell: Option<(String, bool)>) -> Result<()> {
        self.send_inner(id, None, None, false, prompt, shell, None).await.map(drop).map_err(DeliveryError::into_error)
    }

    async fn send_inner(&self, id: &str, expected: Option<&Arc<dyn HarnessSession>>, writer: Option<&Arc<SessionWriter>>,
        orchestrate: bool, prompt: Prompt, shell: Option<(String, bool)>, mode: Option<PromptMode>) -> Result<PromptDelivery, DeliveryError>
    {
        use DeliveryError::Rejected;
        let slot = self.existing_slot(id).ok_or_else(|| Rejected(missing_binding(id)))?;
        let target = match mode {
            Some(PromptMode::Steer { turn }) => {
                // Capture the turn before waiting behind another sender or the queue
                // drain. That work may complete or replace the turn before we dispatch.
                let (binding, live) = self.running_journal(id, &slot).map_err(Rejected)?;
                let active = steering_turn(binding.as_ref(), &live.writer, turn).map_err(Rejected)?;
                PromptTarget::Steer(binding, active)
            }
            Some(PromptMode::Queue) => PromptTarget::Queue(&slot),
            None if orchestrate => PromptTarget::Send,
            None => PromptTarget::Prepared(shell),
        };
        let _serial = slot.send.lock().await;
        let _lane = slot.lane.read().await;
        let (running, live) = self.running_journal(id, &slot).map_err(Rejected)?;
        check_binding(&running, expected).map_err(Rejected)?;
        if writer.is_some_and(|expected| !Arc::ptr_eq(expected, &live.writer)) {
            return Err(Rejected(Error::new(Errc::Conflict, "the selected journal was replaced")));
        }
        self.dispatch_prompt(id, &running, &live, prompt, target).await
    }

    // The journal mode and the running process must agree; a native mode switch or a stale
    // journal never admits input to a binding that doesn't match its enforcement.
    pub(super) fn check_send_plan(&self, running: &dyn HarnessSession, live: &Live, shell: bool) -> Result<bool> {
        let reg = self.require_adapter(running.harness())?;
        let plan = live.writer.with_dom(|dom| {
            if !app_plan_active(&reg, dom) { return Ok(false); }
            self.check_live_plan(&reg, running.harness(), running, dom)?;
            if dom.iter().any(|node| waiting(node) && plan::is_app_plan(dom, node.id)) { return fail(Errc::Busy, "Answer the plan review before sending another prompt"); }
            Ok(true)
        })?;
        if running.plan_only() != plan {
            return fail(Errc::Conflict, "Plan mode isn't enforced by the running process. Leave and re-enter Plan mode, then send again.");
        }
        if plan && shell { return fail(Errc::PermissionDenied, "Shell commands are blocked in Plan mode"); }
        Ok(plan)
    }

    fn check_live_plan(&self, reg: &RegisteredAdapter, harness: &str, running: &dyn HarnessSession, dom: &Dom) -> Result<()> {
        let pref = session_controls::journal_approval(dom).or_else(|| self.config().load().ok()?.harness.approval_modes.remove(harness));
        check_plan(reg, Some(running), Some(dom), pref.as_ref().map(|p| p.mode.as_str()), pref.as_ref().map(|p| p.selection.as_str()))
    }

    async fn dispatch_prompt(&self, id: &str, running: &Arc<dyn HarnessSession>, live: &Live,
        mut prompt: Prompt, target: PromptTarget<'_>) -> Result<PromptDelivery, DeliveryError>
    {
        use DeliveryError::{Rejected, Uncertain};
        use std::ops::ControlFlow;
        // Recheck at dispatch even for a prompt admitted to the queue in a different mode.
        let shell = matches!(target, PromptTarget::Prepared(Some(_)));
        let plan = self.check_send_plan(running.as_ref(), live, shell).map_err(Rejected)?;
        let reserve = || self.reserve_delegated_turn(id).map_err(|reason| Rejected(Error::new(Errc::Busy, reason)));
        let shell = match target {
            PromptTarget::Prepared(shell) => shell,
            PromptTarget::Steer(binding, turn) => {
                check_binding(running, Some(&binding)).map_err(Rejected)?;
                steering_turn(running.as_ref(), &live.writer, Some(turn)).map_err(Rejected)?;
                reserve()?;
                if prompt.by.is_empty() { prompt.by.clone_from(&self.0.node); }
                if plan { prompt.text = plan::wrap_prompt(&prompt.text); }
                return running.steer_with_delivery(turn, prompt).await.map(|()| PromptDelivery::Sent);
            }
            PromptTarget::Send | PromptTarget::Queue(_) => {
                if let PromptTarget::Queue(slot) = target {
                    match self.admit_prompt(id, slot, running, &live.writer, prompt)? {
                        ControlFlow::Break(queued) => return Ok(queued),
                        ControlFlow::Continue(ready) => prompt = ready,
                    }
                }
                reserve()?;
                self.prepare_orchestrated_prompt(id, &mut prompt);
                None
            }
        };
        if prompt.by.is_empty() { prompt.by.clone_from(&self.0.node); }
        let turn_policy = self.turn_policy(id, running);
        if shell.is_none() && let Some(policy) = &turn_policy {
            self.before_turn(running.as_ref(), &live.writer, policy, &mut prompt);
        }
        if plan { prompt.text = plan::wrap_prompt(&prompt.text); }
        self.track_orchestration_send(id);
        let role_note = if shell.is_none() { session_controls::prepare_role_note(&live.writer, &mut prompt) } else { None };
        let result = match shell {
            Some((command, exclude)) => running.shell(command, exclude).await.map_err(Uncertain),
            None => running.send_with_delivery(prompt).await,
        };
        if result.is_err() {
            self.clear_orchestration_send(id);
            if let Some(policy) = turn_policy { policy.locked().hooks.clear_rules(); }
        }
        if result.is_ok() && let Some(root) = role_note && let Err(error) = session_controls::finish_role_note(&live.writer, root) {
            tracing::warn!(%error, "could not clear delivered role note");
        }
        result.map(|()| PromptDelivery::Sent)
    }

    pub async fn interrupt(&self, id: &str) -> Result<()> {
        self.interrupt_inner(id, None).await
    }

    pub async fn interrupt_bound(&self, id: &str, binding: &Arc<dyn HarnessSession>) -> Result<()> {
        self.interrupt_inner(id, Some(binding)).await
    }

    async fn interrupt_inner(&self, id: &str, expected: Option<&Arc<dyn HarnessSession>>) -> Result<()> {
        let slot = self.existing_slot(id).ok_or_else(|| missing_binding(id))?;
        let _lane = slot.lane.read().await;
        let (running, _) = self.running_journal(id, &slot)?;
        check_binding(&running, expected)?;
        running.interrupt().await
    }

    pub(crate) async fn dispatch_answer(&self, id: &str, claim: &mut crate::decision::DispatchClaim) -> Result<()> {
        let slot = self.existing_slot(id).ok_or_else(|| missing_binding(id))?;
        let decision = claim.decision();
        let app_plan = slot.binding().is_some_and(|running| {
            self.registered(running.harness()).is_some_and(|reg| {
                self.library().live(id).is_some_and(|live| live.writer.with_dom(|dom| app_plan_active(&reg, dom) && plan::is_app_plan(dom, decision)))
            })
        });
        // An app-plan answer may relaunch the binding, so it takes exclusive admission before the
        // answer lock instead of upgrading a read lane.
        if app_plan {
            let _lane = slot.lane.write().await;
            return self.answer_decision(id, &slot, claim, true).await;
        }
        let _lane = slot.lane.read().await;
        self.answer_decision(id, &slot, claim, false).await
    }

    async fn answer_decision(&self, id: &str, slot: &Arc<Slot>, claim: &mut crate::decision::DispatchClaim, exclusive: bool) -> Result<()> {
        let (running, live) = self.running_journal(id, slot)?;
        if !claim.matches_binding(&running, &live.writer) { return fail(Errc::Conflict, "the selected binding was replaced"); }
        let serial = answer_lock(slot, &running)?;
        let answer_guard = serial.lock().await;
        {
            // Reserve-close takes these locks in this order. Don't mistake a
            // temporary close reservation for a permanently replaced writer.
            let state = slot.state.locked();
            if !state.binding().is_some_and(|current| Arc::ptr_eq(current, &running)) {
                return fail(Errc::Closed, "the selected binding was retired");
            }
            verify_writer(self, id, Some(&live.writer))?;
        }
        let decision = claim.decision();
        // Snapshot the journal before touching the slot: the queue path takes the slot lock and
        // then the journal, so holding the journal here would invert that order.
        let dom = live.writer.with_dom(Dom::clone);
        let planning_review = self.registered(running.harness()).is_some_and(|reg| app_plan_active(&reg, &dom) && plan::is_app_plan(&dom, decision));
        // A writable process must never answer an app plan review, including a rejection whose
        // revision prompt would be delivered without a relaunch.
        if planning_review && !running.plan_only() {
            return fail(Errc::Conflict, "Plan mode isn't enforced by the running process. Leave and re-enter Plan mode, then answer the review.");
        }
        // Relaunch preconditions are checked before the claim is consumed, so a busy approval
        // leaves the review answerable instead of retiring a running process.
        let executes = claim.manual_answer().is_some_and(|answer| answer.values.first().is_some_and(|value| value == answer::APPROVE || value == answer::EDIT));
        if exclusive && executes && planning_review {
            plan_transition_ready(slot, &running, &dom, Some(decision))?;
        }
        let (app_plan, answer) = live.writer.with_dom(|dom| -> Result<_> {
            let node = dom.get(decision).filter(|n| waiting(n)).ok_or_else(|| Error::new(Errc::Conflict, "the decision is no longer waiting"))?;
            let planning = self.registered(running.harness()).is_some_and(|reg| app_plan_active(&reg, dom));
            let denial = planning.then(|| plan::verdict(node)).flatten();
            if denial.is_some() && claim.manual_answer().is_some_and(|manual| manual.values.first().is_none_or(|value| value != answer::DENY)) {
                return fail(Errc::PermissionDenied, "Plan mode blocks tool approval");
            }
            let answer = claim.begin_dispatch(dom, denial)?;
            Ok((plan::is_app_plan(dom, decision), answer))
        })?;
        if let Some(result) = self.answer_host_card(id, &running, &live.writer, decision, &answer) { return result; }
        if app_plan {
            if !exclusive { return fail(Errc::Conflict, "Plan mode changed; answer the plan review again"); }
            let verdict = match answer.values.first().map(String::as_str) {
                Some(answer::APPROVE) => plan::Verdict::Approve,
                Some(answer::EDIT) => plan::Verdict::Edit(answer.reason.unwrap_or_default()),
                _ => plan::Verdict::Reject(answer.reason.unwrap_or_default()),
            };
            // The exclusive lane still serializes this review. Relaunch waits for retirement,
            // which needs the answer lock to settle the old binding's harness requests.
            drop(answer_guard);
            return self.finish_plan(id, slot, &running, &live, decision, &answer.by, verdict).await;
        }
        if let Some(result) = self.answer_delegation_card(id, decision, &answer) {
            return result.map_err(|error| Error::new(Errc::Rejected, error));
        }
        running.answer(decision, answer).await
    }

    async fn finish_plan(&self, id: &str, slot: &Arc<Slot>, running: &Arc<dyn HarnessSession>, live: &Live,
        decision: NodeId, by: &str, verdict: plan::Verdict) -> Result<()> {
        let dom = live.writer.with_dom(Dom::clone);
        let reg = self.require_adapter(running.harness())?;
        if !app_plan_active(&reg, &dom) || !dom.get(decision).is_some_and(waiting) {
            return fail(Errc::Conflict, "the plan review is no longer waiting");
        }
        let executes = matches!(&verdict, plan::Verdict::Approve | plan::Verdict::Edit(_));
        if executes { plan_transition_ready(slot, running, &dom, Some(decision))?; }
        let by = if by.is_empty() { self.node() } else { by };
        let outcome = plan::answer_plan(running.as_ref(), &dom, &*live.writer, decision, by, verdict).await?;
        let text = match outcome { plan::Outcome::Execute { prompt } | plan::Outcome::Revise { prompt, .. } => prompt };
        let prompt = Prompt { text, by: by.to_owned(), ..Prompt::default() };
        if !executes {
            // Reject stays on the restricted process with a revised plan step.
            return running.send(prompt).await;
        }
        // Approve and edit restore ordinary launch configuration, interop and a writable process
        // before the execution prompt is delivered.
        self.swap_restriction(slot, id, running, &reg, false).await?;
        let running = slot.binding().ok_or_else(|| missing_binding(id))?;
        running.send(prompt).await
    }

    pub async fn set_mode(&self, id: &str, mode: SessionMode) -> Result<()> {
        let slot = self.existing_slot(id).ok_or_else(|| missing_binding(id))?;
        let _lane = slot.lane.write().await;
        let live = self.library().live(id).ok_or_else(|| missing_binding(id))?;
        let dom = live.writer.with_dom(Dom::clone);
        let root = dom.root().ok_or_else(|| missing_binding(id))?;
        let harness = root.str_attr(attr::HARNESS).ok_or_else(|| missing_binding(id))?.to_owned();
        let reg = self.require_adapter(&harness)?;
        let running = slot.binding();
        if reg.adapter.capabilities().has(Feature::PlanMode) {
            return running.ok_or_else(|| missing_binding(id))?.set_mode(mode).await;
        }
        let active = app_plan_active(&reg, &dom);
        let restricted = running.as_ref().is_some_and(|running| running.plan_only());
        match mode {
            SessionMode::Plan if restricted => Ok(()),
            SessionMode::Plan => {
                let running = running.ok_or_else(|| missing_binding(id))?;
                if running.state() != SessionState::Idle || transition_busy(&slot, &running, &dom) {
                    return fail(Errc::Busy, "Wait until the current turn ends");
                }
                self.check_live_plan(&reg, &harness, running.as_ref(), &dom)?;
                // Relaunch read-only first; Plan is published only after verified startup.
                self.swap_restriction(&slot, id, &running, &reg, true).await?;
                plan::begin(&live.writer.with_dom(Dom::clone), live.writer.as_ref())?;
                Ok(())
            }
            SessionMode::Normal if active || restricted => {
                let running = running.ok_or_else(|| missing_binding(id))?;
                plan_transition_ready(&slot, &running, &dom, None)?;
                plan::end(&live.writer.with_dom(Dom::clone), live.writer.as_ref())?;
                if restricted { self.swap_restriction(&slot, id, &running, &reg, false).await?; }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Relaunch the live session with (or without) the app-enforced plan restriction. The caller
    /// holds the slot's exclusive lane and has verified that the session is idle.
    async fn swap_restriction(&self, slot: &Arc<Slot>, id: &str, running: &Arc<dyn HarnessSession>, reg: &RegisteredAdapter, plan: bool) -> Result<()> {
        // A close can reserve the slot without taking the lane. Move the Normal
        // launch inputs only with the exact installation we actually retire.
        let base = {
            let mut state = slot.state.locked();
            if state.closing { return fail(Errc::Closed, "the session is closing"); }
            let mut bound = state.bound.take_if(|bound| Arc::ptr_eq(&bound.running, running))
                .ok_or_else(|| missing_binding(id))?;
            let base = bound.ordinary.take();
            drop(self.retire_locked(id, state, bound));
            base
        };
        let harness = reg.adapter.harness();
        let start = async {
            let live = self.library().live(id).ok_or_else(|| missing_binding(id))?;
            let dom = live.writer.with_dom(Dom::clone);
            if let Some(reason) = rewind::recovery_block(&dom)? { return fail(Errc::Busy, reason); }
            let mut ordinary = match base {
                Some(base) => base,
                None => {
                    // A binding without a recorded launch (for example an in-place fork) rebuilds
                    // from the journal, then prepares the destination it is switching to.
                    let mut rebuilt = self.session_config(harness, SessionConfig { session_id: id.to_owned(), ..Default::default() }, Some(&dom));
                    rebuilt.app_plan = false;
                    rebuilt.mode = reg.adapter.launch_session_mode(None);
                    if !plan { self.prepare_native_interop(harness, &mut rebuilt).await?; }
                    rebuilt
                }
            };
            // Selection fields are mutable during a session. Refresh them from the journal after
            // retirement; executable, disabled tools and contributions stay from the launch.
            if let Some(root) = dom.root() {
                if let Some(model) = root.str_attr(attr::MODEL) { ordinary.model = Some(model.to_owned()); }
                if let Some(role) = root.str_attr(attr::MODEL_ROLE).filter(|role| !role.is_empty()) { ordinary.model_role = Some(role.to_owned()); }
                if let Some(effort) = root.str_attr(attr::EFFORT) { ordinary.effort = Some(effort.to_owned()); }
            }
            if let Some(pref) = session_controls::journal_approval(&dom) {
                ordinary.approval_mode = Some(pref.mode);
                ordinary.approval_selection = Some(pref.selection);
            }
            if let Some(reason) = missing_resume_folder(&ordinary.cwd) { return fail(Errc::NotFound, reason); }
            let mut config = ordinary.clone();
            config.app_plan = plan;
            config.mode = reg.adapter.launch_session_mode(None);
            if plan {
                check_plan(reg, None, Some(&dom), config.approval_mode.as_deref(), config.approval_selection.as_deref())?;
                config.host_tools.clear();
                config.mcp_servers.clear();
            }
            self.stage_turn_hooks(harness, &mut config);
            self.stage_btw_events(harness, &mut config);
            let running = reg.adapter.resume(config, &dom, live.writer.clone()).await?;
            Ok((Arc::from(running), None, Some(ordinary)))
        };
        self.launch_locked(slot, id, None, false, Some(plan), start).await.map(drop)
    }

    fn begin_close(&self, id: &str, slot: Arc<Slot>, expected: Option<&Arc<dyn HarnessSession>>) -> Result<CloseSession> {
        let journal = {
            let mut state = slot.state.locked();
            if state.closing { return fail(Errc::Busy, "the session is already closing"); }
            if let Some(binding) = expected {
                let Some(bound) = state.bound.as_mut().filter(|bound| Arc::ptr_eq(&bound.running, binding)) else {
                    return fail(Errc::Conflict, "the selected binding was retired");
                };
                // Record pending deliveries while this binding's journal is still writable.
                bound.prompts.reject_undelivered(&bound.writer);
            }
            let journal = self.reserve_journal_close(id)?;
            state.disconnect = expected.and_then(|_| state.bound.as_ref().and_then(Bound::closed_reason));
            state.closing = true;
            journal
        };
        Ok(CloseSession { app: self.clone(), id: id.to_owned(), slot, journal })
    }

    fn reserve_journal_close(&self, id: &str) -> Result<Option<Closing>> {
        self.library().live(id).map(|live| self.library().defer_close(&live.writer)).transpose()
    }

    pub fn request_close(&self, id: &str) -> Result<CloseSession> { self.begin_close(id, self.slot(id)?, None) }

    pub async fn close(&self, id: &str, delete: bool) -> Result<()> { self.request_close(id)?.finish(delete, false).await }

    pub async fn shutdown(&self) -> Result<()> {
        let slots = {
            let mut state = self.0.sessions.locked();
            state.stopping = true;
            state.slots.iter().map(|(id, slot)| (id.clone(), Arc::clone(slot))).collect::<Vec<_>>()
        };
        self.shutdown_orchestration();
        self.stop_peer_node().await;
        let results = futures::future::join_all(slots.into_iter().map(|(id, slot)| async move {
            match self.begin_close(&id, Arc::clone(&slot), None) {
                Ok(close) => close.finish(false, false).await,
                Err(_) => {
                    // A separately requested close owns this journal; wait for its lane.
                    let _lane = slot.lane.write().await;
                    Ok(())
                }
            }
        })).await;
        results.into_iter().find(|result| result.is_err()).unwrap_or(Ok(()))
    }

    pub(super) fn running_journal(&self, id: &str, slot: &Slot) -> Result<(Arc<dyn HarnessSession>, Live)> {
        let running = slot.binding().ok_or_else(|| {
            slot.disconnect_reason().map_or_else(|| missing_binding(id), |reason| Error::new(Errc::Closed, reason))
        })?;
        let live = self.library().live(id).ok_or_else(|| missing_binding(id))?;
        if let Some(reason) = live.writer.with_dom(rewind::recovery_block)? { return fail(Errc::Busy, reason); }
        Ok((running, live))
    }
}

pub(super) fn check_binding(running: &Arc<dyn HarnessSession>, expected: Option<&Arc<dyn HarnessSession>>) -> Result<()> {
    if expected.is_some_and(|expected| !Arc::ptr_eq(running, expected)) { return fail(Errc::Conflict, "the selected binding was replaced"); }
    Ok(())
}

fn missing_binding(id: &str) -> Error { Error::new(Errc::Closed, format!("Session {id} isn't running")) }

fn steering_turn(running: &dyn HarnessSession, writer: &SessionWriter, expected: Option<NodeId>) -> Result<NodeId> {
    let state = running.state();
    writer.with_dom(|dom| {
        if state == SessionState::Waiting || dom.iter().any(waiting) {
            return fail(Errc::Busy, "Answer the pending decision before steering the current turn.");
        }
        if state == SessionState::Running
            && let Some(turn) = crate::delegation::sessions::turns(dom).last()
                .filter(|turn| turn.str_attr(attr::STATUS) == Some(TurnStatus::Running.as_str()))
        {
            if expected.is_some_and(|expected| expected != turn.id) {
                return fail(Errc::Conflict, "The selected turn has already ended. Use Send or Queue instead.");
            }
            return Ok(turn.id);
        }
        fail(Errc::Busy, "There is no active turn to steer. Use Send or Queue instead.")
    })
}

fn waiting(node: &omgui_core::Node) -> bool { node.kind == ElementKind::Decision && node.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str()) }

/// A pending answer's relaunch is admitted only when nothing else is executing, queued, or
/// waiting; `exclude` is the review being resolved.
fn plan_transition_ready(slot: &Slot, running: &Arc<dyn HarnessSession>, dom: &Dom, exclude: Option<NodeId>) -> Result<()> {
    let other_waiting = dom.iter().any(|node| waiting(node) && Some(node.id) != exclude && !plan::is_app_plan(dom, node.id));
    if other_waiting || running.state() == SessionState::Running || transition_busy(slot, running, dom) {
        return fail(Errc::Busy, "Wait until the current turn ends and answer the pending decision before changing Plan mode");
    }
    Ok(())
}

/// A mode change retires the process, so nothing may still be executing or waiting to be sent.
fn transition_busy(slot: &Slot, running: &Arc<dyn HarnessSession>, dom: &Dom) -> bool {
    dom.iter().any(|node| node.is_open_turn())
        || running.has_pending_input()
        || slot.has_queued(running)
        || crate::delegation::sessions::dom_busy(dom)
}

fn answer_lock(slot: &Slot, running: &Arc<dyn HarnessSession>) -> Result<Arc<AsyncMutex<()>>> {
    slot.state.locked().bound.as_ref().filter(|b| Arc::ptr_eq(&b.running, running)).map(|b| b.answer.clone())
        .ok_or_else(|| Error::new(Errc::Closed, "the selected binding was retired"))
}

pub(super) fn recovery_block(recovery: Option<&rewind::Recovery>) -> Option<&'static str> {
    match recovery {
        Some(rewind::Recovery::Unconfirmed { .. }) => Some("Resolve the previous rewind before using this session"),
        Some(rewind::Recovery::DeliveryUncertain { .. }) => Some("Resolve the recovered draft delivery before using this session"),
        _ => None,
    }
}

fn app_plan_active(adapter: &RegisteredAdapter, dom: &Dom) -> bool {
    !adapter.adapter.capabilities().has(Feature::PlanMode) && dom.root().is_some_and(|node| node.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str()))
}

fn check_plan(adapter: &RegisteredAdapter, running: Option<&dyn HarnessSession>, dom: Option<&Dom>, mode: Option<&str>, selection: Option<&str>) -> Result<()> {
    let pref = mode.map(|mode| omgui_settings::app::ApprovalPreference { mode: mode.to_owned(), selection: selection.unwrap_or_default().to_owned() });
    let effective = effective_access(adapter.adapter.as_ref(), adapter.approval_modes, running, dom, pref.as_ref());
    if let Some(reason) = plan_access_block(false, adapter.approval_modes, &effective) { return fail(Errc::PermissionDenied, reason); }
    Ok(())
}

fn verify_writer(app: &Application, id: &str, expected: Option<&Arc<SessionWriter>>) -> Result<()> {
    if let Some(expected) = expected
        && !app.library().live(id).is_some_and(|live| Arc::ptr_eq(&live.writer, expected))
    {
        return fail(Errc::Conflict, "the selected journal was replaced");
    }
    Ok(())
}

fn persist_ceiling(app: &Application, id: &str, writer: &Arc<SessionWriter>, ceiling: Option<AccessLevel>, creation: Option<&Creating>) -> Result<()> {
    let Some(ceiling) = ceiling else { return Ok(()); };
    let change = writer.with_dom(|dom| dom.root().map(|root| (root.id, root.str_attr(attr::DELEGATED_ACCESS) != Some(ceiling.as_str()))))
        .ok_or_else(|| Error::new(Errc::Corrupt, "delegated session has no journal root"))?;
    if change.1 { writer.commit(Draft::set(change.0, attr::DELEGATED_ACCESS, ceiling.as_str()))?; }
    if let Some(creation) = creation { return creation.sync(); }
    let live = app.library().live(id).filter(|live| Arc::ptr_eq(&live.writer, writer)).ok_or_else(|| missing_binding(id))?;
    live.journal.sync()
}

#[derive(Default)]
struct Revision {
    seq: u64,
    decisions: bool,
    removed: bool,
    reviews: Vec<Review>,
    replay: Option<Replay>,
}

#[derive(Default)]
struct Replay {
    controls: Option<(u64, u64)>,
    // Every ready edge can be a retry until the binding actually submits.
    // Preserve writer order even when several edges name the same turn.
    ready: Vec<ReadyRun>,
}

struct ReadyRun {
    turn: NodeId,
    first: u64,
    last: u64,
}

// Only status transitions trigger the advisor. A turn inserted Done has no
// children yet; its first eligible message, not the empty insert, is the edge.
#[derive(Clone, Copy)]
enum Review {
    Plan(NodeId),
    Decision(NodeId),
    Status(NodeId),
    Advisor(NodeId),
}

enum Change {
    Rescan,
    Review(Review),
}

impl Change {
    fn project(dom: &Dom, patch: &Patch) -> Option<Self> {
        let review = match &patch.op {
            Op::Insert { kind: ElementKind::Decision, .. } => Review::Decision(patch.node),
            Op::Set { name, .. } => match dom.get(patch.node)?.kind {
                ElementKind::Decision if name == attr::STATUS => Review::Decision(patch.node),
                ElementKind::Decision => return Some(Self::Rescan),
                ElementKind::Session if name == attr::DELEGATED_ACCESS => return Some(Self::Rescan),
                ElementKind::Turn if name == attr::STATUS => {
                    if plan::ready_turn(dom, patch.node) { Review::Status(patch.node) } else { Review::Advisor(patch.node) }
                }
                _ => Review::Plan(plan::completed_message(dom, patch)?),
            },
            _ => Review::Plan(plan::completed_message(dom, patch)?),
        };
        Some(Self::Review(review))
    }
}

impl Revision {
    fn apply(&mut self, window: &mut plan::ReviewWindow, dom: &Dom, patches: &[Patch], changes: &mut [(u64, Change)]) {
        self.seq = dom.seq();
        self.removed |= patches.iter().any(|patch| matches!(patch.op, Op::Remove));
        let previous_card = window.last_card();
        window.committed(dom, patches);
        let last_card = window.last_card();
        if last_card != previous_card {
            // Retire Plan work, not the advisor half of a status change.
            self.reviews.retain_mut(|review| match *review {
                Review::Plan(turn) => turn > last_card,
                Review::Status(turn) if turn <= last_card => {
                    *review = Review::Advisor(turn);
                    true
                }
                _ => true,
            });
            if let Some(tail) = &mut self.replay {
                tail.ready.retain(|run| run.turn > last_card);
            }
        }
        for (seq, change) in changes {
            let review = match change {
                Change::Rescan => { self.decisions = true; continue; }
                Change::Review(review) => *review,
            };
            let review = match review {
                Review::Decision(_) => { self.decisions = true; review }
                Review::Plan(turn) if !window.includes(dom, turn) => continue,
                Review::Status(turn) if !window.includes(dom, turn) => Review::Advisor(turn),
                _ => review,
            };
            self.push(*seq, review);
        }
    }

    fn push(&mut self, seq: u64, review: Review) {
        // Pruning can free prefix slots, but new controls must stay behind replay.
        if self.replay.is_none() && self.reviews.len() < 4096 {
            self.reviews.push(review);
        } else {
            let tail = self.replay.get_or_insert_with(Replay::default);
            if let Review::Plan(turn) | Review::Status(turn) = review {
                if let Some(run) = tail.ready.last_mut().filter(|run| run.turn == turn && run.last + 1 == seq) {
                    run.last = seq;
                } else {
                    tail.ready.push(ReadyRun { turn, first: seq, last: seq });
                }
            }
            if !matches!(review, Review::Plan(_)) {
                tail.controls.get_or_insert((seq, seq)).1 = seq;
            }
        }
    }
}

// Only a turn already complete at the subscription cut may precede the ordered
// reviews. Looking up the latest turn on first poll can skip the first plan.
fn completed_plan_turn(dom: &Dom) -> Option<NodeId> {
    let root = dom.root()?;
    if root.str_attr(attr::MODE) != Some(SessionMode::Plan.as_str()) { return None; }
    let turn = root.children.iter().rev().filter_map(|id| dom.get(*id)).find(|n| n.kind == ElementKind::Turn)?;
    plan::ready_turn(dom, turn.id).then_some(turn.id)
}

struct BindingObserver {
    id: String,
    running: Arc<dyn HarnessSession>,
    writer: Arc<SessionWriter>,
    decisions: Arc<DecisionWatch>,
    changed: Arc<Notify>,
    // A revision step is inserted after the card. No turn that predates
    // that card can submit again, even if its text changes in a later batch.
    last_card: NodeId,
}

impl BindingObserver {
    async fn run(mut self, inner: Weak<crate::Inner>, seq: u64, completed: Option<NodeId>,
        mut revisions: Changes<Revision>, ready: tokio::sync::oneshot::Receiver<()>)
    {
        if ready.await.is_err() { return; }
        let Some(app) = inner.upgrade().map(Application) else { return; };
        if !self.current(&app).await { return; }
        app.rescan_decisions(&self.id, &self.decisions);
        self.publish(&app, seq);
        self.reconcile_plan(&app, completed).await;
        drop(app);
        loop {
            let batch = tokio::select! {
                biased;
                _ = self.decisions.released.notified() => {
                    let Some(app) = inner.upgrade().map(Application) else { return; };
                    for node in app.released_denials(&self.id, &self.decisions) {
                        if !self.current(&app).await { return; }
                        if app.library().live_for_read(&self.id).is_some_and(|live| Arc::ptr_eq(&live.writer, &self.writer)) {
                            observe_plan(&app, &mut self, node).await;
                        }
                    }
                    continue;
                }
                next = revisions.recv() => match next {
                    Some(batch) => batch,
                    None => return,
                }
            };
            let Some(app) = inner.upgrade().map(Application) else { return; };
            if batch.decisions || batch.removed && app.has_watched_decisions(&self.id, &self.decisions) {
                if !self.current(&app).await { return; }
                app.rescan_decisions(&self.id, &self.decisions);
            }
            for review in batch.reviews {
                self.review(&app, review).await;
            }
            if let Some(tail) = batch.replay
                && let Err(error) = self.replay(&app, tail).await
            {
                app.publish(AppEvent::Problem { session: self.id.clone(), message: format!("Can't recover session reviews: {error}") });
                self.reconcile_plan(&app, self.writer.with_dom(completed_plan_turn)).await;
            }
            if !self.current(&app).await { return; }
            self.publish(&app, batch.seq);
        }
    }

    // A close reservation pauses the sole observer, not its subscription. Check the
    // installation again on wake: retirement can reuse both the name and journal.
    async fn current(&self, app: &Application) -> bool {
        std::future::poll_fn(|cx| {
            let Some(slot) = app.existing_slot(&self.id) else { return Poll::Ready(false); };
            let mut state = slot.state.locked();
            if !state.bound.as_ref().is_some_and(|bound| Arc::ptr_eq(&bound.decisions, &self.decisions)) {
                return Poll::Ready(false);
            }
            if !state.closing { return Poll::Ready(self.running.state() != SessionState::Closed); }
            state.resume_observer = Some(cx.waker().clone());
            Poll::Pending
        }).await
    }

    fn publish(&self, app: &Application, seq: u64) {
        app.publish(AppEvent::Journal { session: self.id.clone(), seq });
        self.changed.notify_one();
    }

    async fn reconcile_plan(&mut self, app: &Application, completed: Option<NodeId>) {
        let Some(reg) = app.registered(self.running.harness()) else { return; };
        let approvals = self.writer.with_dom(|dom| {
            if !app_plan_active(&reg, dom) { return Vec::new(); }
            dom.iter().filter(|node| node.is_waiting_approval()).map(|node| node.id).collect()
        });
        for node in approvals {
            self.review(app, Review::Decision(node)).await;
        }
        if let Some(turn) = completed {
            self.review(app, Review::Plan(turn)).await;
        }
    }

    async fn review(&mut self, app: &Application, review: Review) {
        let (node, plan, advisor) = match review {
            Review::Decision(node) => (node, true, false),
            Review::Plan(node) => (node, node > self.last_card, false),
            Review::Status(node) => (node, node > self.last_card, true),
            Review::Advisor(node) => (node, false, true),
        };
        if plan && self.current(app).await {
            observe_plan(app, self, node).await;
        }
        // Status has two ordered effects. Admit the advisor separately, just
        // as in replay: Plan may have suspended on another harness answer.
        if advisor && self.current(app).await
            && self.writer.with_dom(|dom| dom.get(node).is_some_and(|node| node.kind == ElementKind::Turn
            && node.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str())))
        {
            app.observe_advisor(&self.id, &self.running, &self.writer, node);
        }
    }

    async fn replay(&mut self, app: &Application, Replay { controls, ready }: Replay) -> Result<()> {
        // Only decision and advisor triggers need the journal. On a tie,
        // recheck the Plan before starting advisor work, as in the prefix.
        let card = self.last_card;
        let mut turns = ready.into_iter().filter(move |run| run.turn > card)
            .flat_map(|run| (run.first..=run.last).map(move |seq| (run.turn, seq))).peekable();
        if let Some((from, through)) = controls {
            // A close reservation can start during the last prefix answer.
            let Some(live) = app.library().live_for_read(&self.id).filter(|live| Arc::ptr_eq(&live.writer, &self.writer)) else { return Ok(()) };
            for patch in live.journal.patches(from)?.take((through - from + 1) as usize) {
                let patch = patch?;
                while self.last_card == card && let Some((turn, _)) = turns.next_if(|&(_, seq)| seq <= patch.seq) {
                    self.review(app, Review::Plan(turn)).await;
                }
                let review = match &patch.op {
                    Op::Set { name, .. } if name == attr::STATUS => self.writer.with_dom(|dom| match dom.get(patch.node)?.kind {
                        ElementKind::Decision => Some(Review::Decision(patch.node)),
                        ElementKind::Turn => Some(Review::Advisor(patch.node)),
                        _ => None,
                    }),
                    Op::Insert { kind: ElementKind::Decision, .. } => Some(Review::Decision(patch.node)),
                    _ => None,
                };
                if let Some(review) = review { self.review(app, review).await; }
            }
        }
        for (turn, _) in turns {
            if self.last_card != card { break; }
            self.review(app, Review::Plan(turn)).await;
        }
        Ok(())
    }
}

async fn observe_plan(app: &Application, observer: &mut BindingObserver, event: NodeId) {
    let BindingObserver { id, running, writer, .. } = &*observer;
    let Some(reg) = app.registered(running.harness()) else { return; };
    let (denial, done) = writer.with_dom(|dom| {
        if !app_plan_active(&reg, dom) { return (false, false); }
        let node = dom.get(event);
        (node.is_some_and(|node| node.is_waiting_approval()), node.is_some_and(|node| node.kind == ElementKind::Turn && node.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str())))
    });
    if denial {
        if let Err(error) = app.deny_for_plan(id, &observer.decisions, event).await
            && !matches!(error.code, Errc::Busy | Errc::Conflict | Errc::Closed)
        {
            app.publish(AppEvent::Problem { session: id.to_owned(), message: error.msg });
        }
    } else if done && event > observer.last_card
        && writer.with_dom(|dom| plan::open_step(dom).is_some_and(|step| event > step))
    {
        let Some(slot) = app.existing_slot(id) else { return; };
        let Ok(serial) = answer_lock(&slot, running) else { return; };
        let _answer = loop {
            let guard = serial.lock().await;
            if slot.current(running) { break guard; }
            // A real close needs this lock to settle decisions. Release it
            // before parking, then retry only for the same installation.
            drop(guard);
            if !observer.current(app).await { return; }
        };
        let review = writer.with_dom(|dom| {
            if !app_plan_active(&reg, dom) || dom.get(event)?.str_attr(attr::STATUS) != Some(TurnStatus::Done.as_str())
                || dom.get(observer.last_card).is_some_and(waiting)
            {
                return None;
            }
            let root = dom.root()?.id;
            let step = plan::open_step(dom)?;
            if event <= step { return None; }
            Some((root, step, plan::plan_text(dom, event)?.to_owned()))
        });
        if let Some((root, step, text)) = review {
            match plan::submit(writer.as_ref(), root, step, &text) {
                Ok(card) => observer.last_card = card,
                Err(error) => app.publish(AppEvent::Problem { session: id.to_owned(), message: error.msg }),
            }
        }
    }
}

#[cfg(test)]
mod tests;
