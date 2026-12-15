use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Poll, Waker};
use std::time::Duration;

use futures::FutureExt as _;
use futures::future::{BoxFuture, Shared};
use omgui_bus::{Changes, SessionWriter};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{BtwRecord, DeliveryError, Feature, HarnessSession, Prompt, SessionConfig, SessionEvent, SessionState};
use omgui_core::{Dom, DomWriter, Draft, ElementKind, NodeId, Op, Patch, PatchSink, SessionMode, TextUpdate, TurnStatus, answer, attr};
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

struct Retiring {
    shutdown: Retirement,
    writer: Weak<SessionWriter>,
    next_request: NodeId,
}

/// A managed producer can finish its journal writes after retirement, but
/// cannot open another turn or ask the replacement to answer its requests.
struct BindingSink {
    writer: Arc<SessionWriter>,
    retired: Mutex<bool>,
}

impl BindingSink {
    fn new(writer: &Arc<SessionWriter>) -> Arc<Self> {
        Arc::new(Self { writer: writer.clone(), retired: Mutex::new(false) })
    }
}

impl PatchSink for BindingSink {
    fn commit_at(&self, draft: Draft, ts: i64) -> Result<Patch> {
        let _admission = if matches!(draft, Draft::Insert { kind: ElementKind::Turn | ElementKind::Decision, .. }) {
            let retired = self.retired.locked();
            if *retired { return fail(Errc::Closed, "the harness binding was retired"); }
            Some(retired)
        } else { None };
        self.writer.commit_at(draft, ts)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        self.writer.reconcile_text_at(node, update, ts)
    }
}

struct ManagedLaunch {
    ordinary: SessionConfig,
    sink: Arc<BindingSink>,
}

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
    retiring: Option<Retiring>,
    staged: Staged,
    disconnect: Option<String>,
    closing: bool,
    resume_observer: Option<Waker>,
}

/// Only the launch lane populates these. A successful bind moves them
/// together; cancellation drops them without touching the installed binding.
#[derive(Default)]
struct Staged {
    policy: TurnPolicy,
    lsp: Option<Arc<crate::delegation::Route>>,
    btw: Option<tokio::sync::mpsc::UnboundedReceiver<SessionEvent>>,
}

struct Bound {
    running: Arc<dyn HarnessSession>,
    writer: Arc<SessionWriter>,
    managed: Option<ManagedLaunch>,
    lsp: Option<Arc<crate::delegation::Route>>,
    decisions: Arc<DecisionWatch>,
    orchestration_revision: Arc<AtomicU64>,
    turn_policy: Arc<Mutex<TurnPolicy>>,
    answer: Arc<AsyncMutex<()>>,
    prompts: PromptQueue,
    btw: Arc<Mutex<Vec<BtwRecord>>>,
    btw_observer: Option<AbortHandle>,
    observer: AbortHandle,
    exit_observer: AbortHandle,
}

impl Bound {
    /// Close admission exactly once, before a successor can start. The sink
    /// still accepts final writes to existing turns during shutdown.
    fn stop_requests(&mut self) -> Option<SessionConfig> {
        self.lsp = None;
        let launch = self.managed.take()?;
        *launch.sink.retired.locked() = true;
        Some(launch.ordinary)
    }

    async fn settle(&mut self, id: &str, delete: bool) {
        drop(self.stop_requests());
        if !delete { self.prompts.reject_undelivered(&self.writer); }
        self.decisions.settle(id, &self.writer, &self.answer).await;
    }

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
    fn unused(&self) -> bool {
        !self.closing && self.bound.is_none() && self.retiring.is_none() && self.disconnect.is_none()
    }

    fn live(&self) -> Option<&Bound> {
        if self.closing { return None; }
        self.bound.as_ref().filter(|bound| bound.running.state() != SessionState::Closed)
    }
}

impl Slot {
    pub(super) fn binding(&self) -> Option<Arc<dyn HarnessSession>> { Some(self.state.locked().live()?.running.clone()) }

    fn disconnect_reason(&self) -> Option<String> {
        let state = self.state.locked();
        if state.closing { return None; }
        match &state.bound {
            Some(bound) => bound.closed_reason(),
            None => state.disconnect.clone(),
        }
    }

    fn current(&self, binding: &Arc<dyn HarnessSession>) -> bool {
        self.state.locked().live().is_some_and(|current| Arc::ptr_eq(&current.running, binding))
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
        if Arc::strong_count(&self.slot) == 2 && state.unused() {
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
        let retired = match retiring {
            Some(previous) => previous.shutdown.await,
            None => Ok(()),
        };
        let shutdown = if let Some(mut bound) = bound {
            bound.settle(&self.id, delete).await;
            self.app.forget_decisions(&self.id, &bound.decisions);
            if interrupt { let _ = tokio::time::timeout(Duration::from_secs(5), bound.running.interrupt()).await; }
            bound.running.shutdown().await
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
        result.and(retired).and(shutdown)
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

    pub(crate) fn orchestration_revision(&self, id: &str) -> Option<(Arc<SessionWriter>, Arc<AtomicU64>)> {
        let slot = self.existing_slot(id)?;
        let state = slot.state.locked();
        let bound = state.live()?;
        Some((bound.writer.clone(), bound.orchestration_revision.clone()))
    }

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
        let repair = (|| -> Result<Dom> {
            let harness = live.writer.with_dom(|dom| dom.root()?.str_attr(attr::HARNESS).map(str::to_owned));
            let mut dom = match harness.as_deref().and_then(|name| self.adapter(name)) {
                Some(adapter) => live.restore_fork_lineage(adapter.as_ref())?,
                None => live.writer.with_dom(Dom::clone),
            };
            if fresh && matches!(&recovery, Ok(None | Some(rewind::Recovery::Completed { .. } | rewind::Recovery::DeliveryUncertain { .. }))) {
                omgui_harness::kit::ledger::cancel_stale(&dom, &DomWriter::new(&*live.writer))?;
                self.cancel_stale_host_prompts(id, &live.writer)?;
                if dom.seq() != live.writer.seq() { dom = live.writer.with_dom(Dom::clone); }
            }
            Ok(dom)
        })();
        let dom = match repair {
            Ok(dom) => dom,
            Err(error) => {
                if fresh { let _ = self.library().close(id); }
                self.prune_slot(id, &slot);
                return Err(error);
            }
        };
        Ok(OpenSession { live, dom, recovery })
    }

    // A restored desktop may not have probed the CLI yet. Only start_job
    // collects fresh user consent for repository startup files.
    async fn check_native_child(&self, reg: &RegisteredAdapter, grant: AccessLevel, cwd: &std::path::Path) -> Result<()> {
        let adapter = &reg.adapter;
        let harness = adapter.harness();
        if !matches!(harness, "claude-code" | "codex") { return Ok(()); }
        if !self.config().load()?.interop.target(harness) { return fail(Errc::PermissionDenied, "target_disabled"); }
        if !adapter.launch_review(cwd)?.is_empty() {
            return fail(Errc::PermissionDenied, "launch_review_required: start a new delegation to review repository startup files");
        }
        if adapter.delegation_access().is_empty() { adapter.availability().await; }
        if !adapter.delegation_access().contains(&grant) {
            return fail(Errc::Unsupported, "target_access_unsupported");
        }
        Ok(())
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
            self.check_native_child(&reg, access, &config.cwd).await?;
            config.delegated_access = Some(access.for_child(None, reg.adapter.delegation_access())?);
        }
        let app_plan = configure_plan(&reg, &mut config, None)?;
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
            let sink = BindingSink::new(&writer);
            let running = reg.adapter.start(config, sink.clone()).await?;
            let admission = persist_ceiling(self, &id, &writer, ceiling, creation.as_ref())
                .and_then(|()| session_controls::record_launch_approval(&writer, saved_approval.as_ref()))
                .and_then(|()| if app_plan { plan::begin(&writer.with_dom(Dom::clone), writer.as_ref()).map(drop) } else { Ok(()) });
            if let Err(error) = admission {
                let _ = running.shutdown().await;
                return Err(error);
            }
            Ok((Arc::from(running), creation, Some(ManagedLaunch { ordinary, sink })))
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
            let root = dom.root();
            let saved = root.and_then(|root| root.attr(attr::DELEGATED_ACCESS))
                .map(|value| value.as_str().and_then(|text| AccessLevel::parse(text).ok()).unwrap_or(AccessLevel::ReadOnly));
            if let Some(grant) = requested_ceiling.or(saved) {
                if saved.is_some_and(|ceiling| grant > ceiling) {
                    return fail(Errc::InvalidArgument, "access_escalation_denied");
                }
                let cwd = root.and_then(|root| root.str_attr(attr::CWD)).filter(|path| !path.is_empty())
                    .map(std::path::Path::new).unwrap_or(&config.cwd);
                self.check_native_child(&reg, grant, cwd).await?;
                config.delegated_access = Some(grant.for_child(None, reg.adapter.delegation_access())?);
            }
            if config.delegated_access.is_some() && let Some(reason) = reg.adapter.interop_restriction() {
                return fail(Errc::Unsupported, reason);
            }
            let ceiling = config.delegated_access;
            persist_ceiling(self, id, &live.writer, ceiling, None)?;
            if live.writer.seq() != dom.seq() { dom = live.writer.with_dom(Dom::clone); }
            let pending_model = session_controls::apply_pending_model(&mut config, &dom);
            let mut config = self.session_config(&harness, config, Some(&dom));
            if let Some(reason) = missing_resume_folder(&config.cwd) { return fail(Errc::NotFound, reason); }
            let app_plan = configure_plan(&reg, &mut config, Some(&dom))?;
            if interop { self.prepare_native_interop(&harness, &mut config).await?; }
            let ordinary = self.stage_binding(&harness, &mut config, app_plan).await?;
            let selected_role = pending_model.then(|| config.model_role.clone()).flatten();
            let sink = BindingSink::new(&live.writer);
            let running = reg.adapter.resume(config, &dom, sink.clone()).await?;
            let admission = if app_plan && !running.plan_only() {
                fail(Errc::Unsupported, "the harness didn't apply the requested Plan restriction")
            } else {
                let model = if pending_model { session_controls::finish_pending_model(&live.writer, selected_role.as_deref()) } else { Ok(()) };
                model.and_then(|()| if app_plan { plan::rearm(&live.writer) } else { Ok(()) })
            };
            if let Err(error) = admission {
                let _ = running.shutdown().await;
                return Err(error);
            }
            Ok((Arc::from(running), None, Some(ManagedLaunch { ordinary, sink })))
        }).await
    }

    /// Run a specialized launch (for example a native fork or delegated setup)
    /// under the same binding admission and shutdown protocol as a normal start.
    pub async fn launch_with(&self, id: &str, start: impl Future<Output = Result<Arc<dyn HarnessSession>>>) -> Result<Arc<dyn HarnessSession>> {
        self.launch_inner(id, None, false, None, async move { Ok((start.await?, None, None)) }).await
    }

    async fn launch_inner(&self, id: &str, expected: Option<&Arc<SessionWriter>>, reuse: bool, expect_plan: Option<bool>,
        start: impl Future<Output = Result<(Arc<dyn HarnessSession>, Option<Creating>, Option<ManagedLaunch>)>>
    ) -> Result<Arc<dyn HarnessSession>> {
        let slot = self.slot(id)?;
        let _lane = slot.lane.write().await;
        self.launch_locked(&slot, id, expected, reuse, expect_plan, start).await
    }

    /// The callers hold the slot's exclusive lane. `expect_plan` is the restriction the app asked
    /// for; the binding is accepted only when the process itself reports it.
    async fn launch_locked(&self, slot: &Arc<Slot>, id: &str, expected: Option<&Arc<SessionWriter>>, reuse: bool, expect_plan: Option<bool>,
        start: impl Future<Output = Result<(Arc<dyn HarnessSession>, Option<Creating>, Option<ManagedLaunch>)>>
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
            (state.retiring.as_ref().map(|old| old.shutdown.clone()), state.bound.take())
        };
        // A replacement binding starts after the previous one's integration work has stopped.
        self.run_close_hooks(id).await;
        if let Some(mut closed) = closed {
            closed.settle(id, false).await;
            self.forget_decisions(id, &closed.decisions);
            self.forget_host_prompts(id);
            let _ = closed.running.shutdown().await;
        }
        if let Some(retiring) = retiring {
            let _ = retiring.await;
            slot.state.locked().retiring = None;
        }
        // Only this lane stages hooks and event receivers. Binding consumes them;
        // failure or cancellation drops them before another launch or close can enter.
        struct ClearStagedLaunch<'a>(&'a Slot);
        impl Drop for ClearStagedLaunch<'_> {
            fn drop(&mut self) { self.0.state.locked().staged = Staged::default(); }
        }
        let clear_staged = ClearStagedLaunch(slot);
        let result = start.await.map(|(running, creation, managed)| {
            let admission = if expect_plan.is_some_and(|plan| plan != running.plan_only()) {
                fail(Errc::Unsupported, "the harness didn't apply the requested Plan restriction")
            } else {
                self.bind_slot(id, slot, running.clone(), creation, managed)
            };
            (running, admission)
        });
        drop(clear_staged);
        let error = match result {
            Ok((running, Ok(()))) => return Ok(running),
            Ok((running, Err(error))) => { let _ = running.shutdown().await; error }
            Err(error) => error,
        };
        if self.library().live(id).is_none() { self.prune_slot(id, slot); }
        Err(error)
    }

    fn prune_slot(&self, id: &str, slot: &Arc<Slot>) {
        let mut sessions = self.0.sessions.locked();
        if Arc::strong_count(slot) == 2 && sessions.slots.get(id).is_some_and(|current| Arc::ptr_eq(current, slot)) {
            let state = slot.state.locked();
            if state.unused() {
                sessions.slots.remove(id);
            }
        }
    }

    /// An externally started harness owns its sink. Its caller must stop
    /// producing new requests when retiring it, before starting a replacement.
    pub fn bind(&self, id: &str, running: Arc<dyn HarnessSession>) -> Result<()> {
        let slot = self.slot(id)?;
        let _lane = slot.lane.try_write().map_err(|_| Error::new(Errc::Busy, "the session is changing bindings"))?;
        self.bind_slot(id, &slot, running, None, None)
    }

    fn bind_slot(&self, id: &str, slot: &Slot, running: Arc<dyn HarnessSession>, creation: Option<Creating>, managed: Option<ManagedLaunch>) -> Result<()> {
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
        let (writer, order) = match creation {
            Some(creation) => {
                let order = creation.reviews.clone();
                (self.library().publish(creation)?, order)
            }
            None => {
                let live = self.library().live(id).ok_or_else(|| Error::new(Errc::Closed, "the local session journal isn't open"))?;
                (live.writer, live.reviews)
            }
        };
        let first_request = state.retiring.as_ref().filter(|old| old.writer.as_ptr() == Arc::as_ptr(&writer))
            .map_or(NodeId::DOCUMENT, |old| old.next_request);
        let ((seq, delegated, orchestration_revision), revisions) = writer.watch(|dom| {
            let root = dom.root();
            let delegated = root.is_some_and(|node| node.attr(attr::DELEGATED_ACCESS).is_some());
            let revision = Arc::new(AtomicU64::new(dom.seq()));
            ((dom.seq(), delegated, revision.clone()), (order.clone(), revision))
        }, Change::project, |batch: &mut Revision, (order, revision), dom, patches, changes| {
            // Consumers compare this marker under the same writer lock. Appends
            // cannot change turn or decision membership, even across drains.
            if patches.iter().any(|p| !matches!(p.op, Op::Append { .. })) {
                revision.store(dom.seq(), Ordering::Relaxed);
            }
            batch.apply(order, dom, patches, changes);
        });
        let (begin, ready) = tokio::sync::oneshot::channel();
        let decisions = self.install_decision_watch(id, &running, &writer, delegated, first_request);
        let prompts = PromptQueue::default();
        let observer = BindingObserver {
            id: id.to_owned(), running: running.clone(), writer: writer.clone(),
            decisions: decisions.clone(), changed: prompts.changed.clone(), order,
        };
        let task = tokio::spawn(observer.run(Arc::downgrade(&self.0), seq, revisions, ready));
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
        let Staged { policy, lsp, btw: events } = std::mem::take(&mut state.staged);
        let btw = Arc::new(Mutex::new(Vec::new()));
        let btw_observer = events.map(|rx| {
            spawn_btw_observer(Arc::clone(&running), Arc::clone(&btw), rx)
        });
        state.disconnect = None;
        state.bound = Some(Bound {
            running: running.clone(), writer, managed, lsp, decisions, orchestration_revision, turn_policy: Arc::new(Mutex::new(policy)),
            observer: task.abort_handle(), exit_observer, answer: Arc::default(), prompts, btw, btw_observer,
        });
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
        Some(self.retire_locked(id, state, bound).0)
    }

    fn retire_locked(&self, id: &str, mut state: std::sync::MutexGuard<'_, SlotState>, mut bound: Bound) -> (Retirement, Option<SessionConfig>) {
        state.disconnect = bound.closed_reason();
        let decisions = Arc::clone(&bound.decisions);
        // Seal before returning the deferred shutdown. A replacement can
        // already have emitted requests by the time it calls bind().
        let ordinary = bound.stop_requests();
        let writer = Arc::downgrade(&bound.writer);
        let next_request = bound.writer.with_dom(Dom::next_id);
        decisions.retire(next_request);
        let previous = state.retiring.take();
        let session = id.to_owned();
        let hooks = self.take_close_hooks(id);
        // A direct replacement may itself retire before its predecessor
        // finishes. Keep the entire shutdown obligation on the slot.
        let retire = async move {
            if let Some(previous) = previous { let _ = previous.shutdown.await; }
            futures::future::join_all(hooks.into_iter().map(|hook| hook())).await;
            bound.settle(&session, false).await;
            bound.running.shutdown().await
        }.boxed().shared();
        state.retiring = Some(Retiring { shutdown: retire.clone(), writer, next_request });
        drop(state);
        self.forget_decisions(id, &decisions);
        self.forget_host_prompts(id);
        self.publish(AppEvent::Unbound { session: id.to_owned() });
        (retire, ordinary)
    }

    pub(super) async fn unbind_closed(&self, id: &str) {
        self.run_close_hooks(id).await;
        let closed = self.existing_slot(id).and_then(|slot| slot.state.locked().bound.take());
        if let Some(mut bound) = closed {
            bound.settle(id, false).await;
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
            state.staged.policy.hooks = hooks;
            state.staged.lsp = lsp;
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
            slot.state.locked().staged.btw = Some(rx);
        }
    }

    pub(crate) fn bound_btw_handle(&self, id: &str) -> Option<(Arc<dyn HarnessSession>, Arc<Mutex<Vec<BtwRecord>>>)> {
        let slot = self.existing_slot(id)?;
        let state = slot.state.locked();
        let bound = state.live()?;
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
        let bound = state.live()?;
        Some((bound.running.clone(), bound.writer.clone()))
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
            if dom.waiting_decisions().any(|node| plan::is_app_plan(dom, node.id)) { return fail(Errc::Busy, "Answer the plan review before sending another prompt"); }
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
            if !state.live().is_some_and(|current| Arc::ptr_eq(&current.running, &running)) {
                return fail(Errc::Closed, "the selected binding was retired");
            }
            verify_writer(self, id, Some(&live.writer))?;
        }
        let decision = claim.decision();
        // Queue admission locks the slot before the writer. Read process state
        // first, then check the review and consume its claim in one DOM read.
        let executes = exclusive && claim.manual_answer().is_some_and(|answer|
            answer.values.first().is_some_and(|value| value == answer::APPROVE || value == answer::EDIT));
        let busy = executes && binding_busy(slot, &running);
        let restricted = running.plan_only();
        let (app_plan, answer) = live.writer.with_dom(|dom| -> Result<_> {
            let node = dom.get(decision).filter(|n| waiting(n)).ok_or_else(|| Error::new(Errc::Conflict, "the decision is no longer waiting"))?;
            let planning = self.registered(running.harness()).is_some_and(|reg| app_plan_active(&reg, dom));
            let review = plan::is_app_plan(dom, decision);
            if planning && review {
                if !restricted {
                    return fail(Errc::Conflict, "Plan mode isn't enforced by the running process. Leave and re-enter Plan mode, then answer the review.");
                }
                if executes { plan_transition_ready(dom, Some(decision), busy)?; }
            }
            let denial = planning.then(|| plan::verdict(node)).flatten();
            if denial.is_some() && claim.manual_answer().is_some_and(|manual| manual.values.first().is_none_or(|value| value != answer::DENY)) {
                return fail(Errc::PermissionDenied, "Plan mode blocks tool approval");
            }
            let answer = claim.begin_dispatch(dom, denial)?;
            Ok((review, answer))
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
        if executes { plan_transition_ready(&dom, Some(decision), binding_busy(slot, running))?; }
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
                if running.state() != SessionState::Idle || running.has_pending_input() || slot.has_queued(&running) || crate::delegation::sessions::dom_busy(&dom) {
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
                plan_transition_ready(&dom, None, binding_busy(&slot, &running))?;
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
            let bound = state.bound.take_if(|bound| Arc::ptr_eq(&bound.running, running))
                .ok_or_else(|| missing_binding(id))?;
            self.retire_locked(id, state, bound).1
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
            let sink = BindingSink::new(&live.writer);
            let running = reg.adapter.resume(config, &dom, sink.clone()).await?;
            Ok((Arc::from(running), None, Some(ManagedLaunch { ordinary, sink })))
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
        if state == SessionState::Waiting || dom.waiting_decisions().len() != 0 {
            return fail(Errc::Busy, "Answer the pending decision before steering the current turn.");
        }
        if state == SessionState::Running
            && let Some(turn) = crate::delegation::sessions::turns(dom).next_back()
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

fn waiting(node: &omgui_core::Node) -> bool { node.is_waiting_decision() }

/// A pending answer's relaunch is admitted only when nothing else is executing, queued, or
/// waiting; `exclude` is the review being resolved.
fn plan_transition_ready(dom: &Dom, exclude: Option<NodeId>, busy: bool) -> Result<()> {
    let other_waiting = dom.waiting_decisions().any(|node| Some(node.id) != exclude && !plan::is_app_plan(dom, node.id));
    if other_waiting || busy || crate::delegation::sessions::dom_busy(dom) {
        return fail(Errc::Busy, "Wait until the current turn ends and answer the pending decision before changing Plan mode");
    }
    Ok(())
}

/// A mode change retires the process, so nothing may still be executing or waiting to be sent.
fn binding_busy(slot: &Slot, running: &Arc<dyn HarnessSession>) -> bool {
    running.state() == SessionState::Running || running.has_pending_input() || slot.has_queued(running)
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

fn configure_plan(reg: &RegisteredAdapter, config: &mut SessionConfig, dom: Option<&Dom>) -> Result<bool> {
    let plan = !reg.adapter.capabilities().has(Feature::PlanMode) && (config.app_plan || config.mode == Some(SessionMode::Plan)
        || dom.and_then(Dom::root).is_some_and(|root| root.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str())));
    if plan {
        check_plan(reg, None, dom, config.approval_mode.as_deref(), config.approval_selection.as_deref())?;
        config.app_plan = true;
        config.mode = reg.adapter.launch_session_mode(None);
    }
    Ok(plan)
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
    last_advisor: Option<NodeId>,
}

#[derive(Clone, Copy)]
enum Review {
    Plan(u64),
    Decision(NodeId),
    Advisor(NodeId),
}

enum Change {
    Rescan,
    Plan(NodeId),
    Done { turn: NodeId, ready: bool },
    Decision(NodeId),
}

impl Change {
    fn project(dom: &Dom, patch: &Patch) -> Option<Self> {
        match &patch.op {
            Op::Insert { kind: ElementKind::Decision, .. } => Some(Self::Decision(patch.node)),
            Op::Set { name, .. } => {
                let node = dom.get(patch.node)?;
                match node.kind {
                    ElementKind::Decision if name == attr::STATUS => Some(Self::Decision(node.id)),
                    ElementKind::Decision => Some(Self::Rescan),
                    ElementKind::Session if name == attr::DELEGATED_ACCESS => Some(Self::Rescan),
                    ElementKind::Turn if name == attr::STATUS =>
                        (node.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str())).then(|| Self::Done {
                            turn: node.id, ready: plan::ready_patch(dom, patch).is_some(),
                        }),
                    _ => plan::ready_patch(dom, patch).map(Self::Plan),
                }
            }
            _ => plan::ready_patch(dom, patch).map(Self::Plan),
        }
    }
}

impl Revision {
    fn plan(&mut self, seq: u64) {
        match self.reviews.last_mut() {
            Some(Review::Plan(through)) => *through = seq,
            _ => self.reviews.push(Review::Plan(seq)),
        }
    }

    fn apply(&mut self, order: &mut plan::ReviewOrder, dom: &Dom, patches: &[Patch], changes: &mut [(u64, Change)]) {
        self.seq = dom.seq();
        self.removed |= patches.iter().any(|patch| matches!(patch.op, Op::Remove));
        for (seq, change) in changes {
            if let Change::Plan(turn) | Change::Done { turn, ready: true } = *change && order.contains(turn) {
                self.plan(*seq);
            }
            let effect = match *change {
                Change::Rescan => { self.decisions = true; continue; }
                Change::Decision(node) => {
                    self.decisions = true;
                    if !dom.get(node).is_some_and(|node| node.is_waiting_approval()) { continue; }
                    self.last_advisor = None;
                    Review::Decision(node)
                }
                Change::Done { turn, .. } if self.last_advisor != Some(turn) => {
                    self.last_advisor = Some(turn);
                    Review::Advisor(turn)
                }
                _ => continue,
            };
            self.reviews.push(effect);
        }
        if dom.root().is_some_and(|root| root.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str())) && order.reconsider() {
            self.plan(self.seq);
        }
    }
}

struct BindingObserver {
    id: String,
    running: Arc<dyn HarnessSession>,
    writer: Arc<SessionWriter>,
    decisions: Arc<DecisionWatch>,
    changed: Arc<Notify>,
    order: plan::ReviewOrder,
}

impl BindingObserver {
    async fn run(self, inner: Weak<crate::Inner>, seq: u64,
        mut revisions: Changes<Revision>, ready: tokio::sync::oneshot::Receiver<()>)
    {
        if ready.await.is_err() { return; }
        let Some(app) = inner.upgrade().map(Application) else { return; };
        if !self.current(&app).await { return; }
        app.rescan_decisions(&self.id, &self.decisions);
        self.publish(&app, seq);
        self.reconcile_plan(&app, seq).await;
        drop(app);
        loop {
            let batch = tokio::select! {
                biased;
                _ = self.decisions.released.notified() => {
                    let Some(app) = inner.upgrade().map(Application) else { return; };
                    for node in app.released_denials(&self.id, &self.decisions) {
                        if !self.current(&app).await { return; }
                        if app.library().live_for_read(&self.id).is_some_and(|live| Arc::ptr_eq(&live.writer, &self.writer)) {
                            self.deny(&app, node).await;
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
            self.review(&app, batch.reviews.into_iter()).await;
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

    async fn reconcile_plan(&self, app: &Application, seq: u64) {
        let Some(reg) = app.registered(self.running.harness()) else { return; };
        let approvals = self.writer.with_dom(|dom| {
            if !app_plan_active(&reg, dom) { return Vec::new(); }
            dom.waiting_decisions().filter(|node| node.is_waiting_approval()).map(|node| node.id).collect()
        });
        let decisions = approvals.into_iter().map(Review::Decision);
        let plan = self.order.has_candidates().then_some(Review::Plan(seq));
        self.review(app, decisions.chain(plan)).await;
    }

    async fn review(&self, app: &Application, reviews: impl Iterator<Item = Review>) {
        for review in reviews {
            if !self.current(app).await { return; }
            match review {
                Review::Decision(node) => self.deny(app, node).await,
                Review::Plan(through) => self.submit(app, through).await,
                Review::Advisor(turn) if self.writer.with_dom(|dom| dom.get(turn).is_some_and(|node|
                    node.kind == ElementKind::Turn && node.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str()))) =>
                {
                    app.observe_advisor(&self.id, &self.running, &self.writer, turn);
                }
                _ => {}
            }
        }
    }

    async fn deny(&self, app: &Application, event: NodeId) {
        let Self { id, running, writer, .. } = self;
        let Some(reg) = app.registered(running.harness()) else { return; };
        if writer.with_dom(|dom| app_plan_active(&reg, dom) && dom.get(event).is_some_and(|node| node.is_waiting_approval()))
            && let Err(error) = app.deny_for_plan(id, &self.decisions, event).await
            && !matches!(error.code, Errc::Busy | Errc::Conflict | Errc::Closed)
        {
            app.publish(AppEvent::Problem { session: id.to_owned(), message: error.msg });
        }
    }

    async fn submit(&self, app: &Application, through: u64) {
        let Some(reg) = app.registered(self.running.harness()) else { return; };
        let Self { id, running, writer, .. } = self;
        while let Some(wait) = writer.with_dom(|dom| {
            if !app_plan_active(&reg, dom) { return None; }
            self.order.opportunity(dom, through)
        }) {
            let Some(slot) = app.existing_slot(id) else { return; };
            let Ok(serial) = answer_lock(&slot, running) else { return; };
            let guard = serial.lock().await;
            if !slot.current(running) {
                // A real close needs this lock to settle decisions. Release
                // before parking, then retry only for the same installation.
                drop(guard);
                if !self.current(app).await { return; }
                continue;
            }
            let review = writer.with_dom(|dom| {
                if !app_plan_active(&reg, dom) { return None; }
                let (step, text) = self.order.after_wait(dom, wait)?;
                Some((dom.root()?.id, step, text.to_owned()))
            });
            let Some((root, step, text)) = review else { continue; };
            if let Err(error) = plan::submit(writer.as_ref(), root, step, &text) {
                app.publish(AppEvent::Problem { session: id.to_owned(), message: error.msg });
            }
            break;
        }
    }
}

#[cfg(test)]
mod tests;
