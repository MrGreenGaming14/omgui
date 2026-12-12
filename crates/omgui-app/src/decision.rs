//! Answers for waiting decisions: the single entry point every frontend and policy answers through, and
//! the unattended policy that answers a decision nobody answered in time. Timers run on the runtime, not a
//! frontend clock; each is bound to the session's live binding instance and claimed once, so a replaced
//! binding, a changed policy or a concurrent answer never sends a second or stale answer.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use omgui_bus::SessionWriter;
use omgui_contracts_harness::{Answer, HarnessSession};
use omgui_core::{DecisionKind, DecisionStatus, Dom, DomWriter, Draft, NodeId, PatchSink, answer, attr};
use omgui_session::decision::Decision;
pub use omgui_session::decision::TIMEOUT_BY;
use omgui_settings::app::{DecisionDefault, UnattendedSettings};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use tokio::runtime::Handle;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::AbortHandle;

use crate::Application;

/// A timeout in seconds, shown as minutes when whole.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Secs(pub u64);

impl fmt::Display for Secs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 >= 60 && self.0.is_multiple_of(60) { write!(f, "{} min", self.0 / 60) } else { write!(f, "{} s", self.0) }
    }
}

/// When a waiting decision first seen at `since` is answered for nobody, and with what. The decision's own
/// timeout and default win over the policy for its kind. A delegated child's approval is only ever refused:
/// granting it would widen the access the delegating parent chose.
pub fn unattended_answer(decision: &Decision, since: i64, policy: &UnattendedSettings, delegated: bool) -> Option<(i64, Answer)> {
    if !decision.is_waiting() {
        return None;
    }
    let own = decision.timeout_ms.zip(decision.default_values()).map(|(timeout, values)| (since.saturating_add(timeout), Answer { values, reason: None, by: TIMEOUT_BY.to_owned() }));
    let (at, answer) = own.or_else(|| {
        let default = policy.for_kind(decision.kind)?;
        let after = i64::try_from(default.timeout_secs.saturating_mul(1000)).unwrap_or(i64::MAX);
        Some((since.saturating_add(after), policy_answer(default, decision)?))
    })?;
    let grants = match decision.kind {
        DecisionKind::Approval => !matches!(answer.values.as_slice(), [value] if value == answer::DENY),
        DecisionKind::Plan => !matches!(answer.values.as_slice(), [value] if value == answer::REJECT),
        _ => false,
    };
    (!(delegated && grants)).then_some((at, answer))
}

fn policy_answer(default: &DecisionDefault, decision: &Decision) -> Option<Answer> {
    let (value, refuses) = decision.policy(&default.answer)?;
    let waited = refuses.then(|| format!("Nobody answered within {}", Secs(default.timeout_secs)));
    Some(Answer { values: vec![value], reason: default.reason.clone().or(waited), by: TIMEOUT_BY.to_owned() })
}

fn delegated(dom: &Dom) -> bool { dom.root().is_some_and(|root| root.attr(attr::DELEGATED_ACCESS).is_some()) }

/// A waiting request raised by the session's harness. Orchestration cards (delegation reviews,
/// child questions, Jam incidents) and host prompt cards are settled by their owners instead.
fn harness_request(node: &omgui_core::Node) -> bool {
    node.is_waiting_decision()
        && node.str_attr(attr::REQUEST_ID).is_some_and(|request| !request.trim().is_empty())
        && !crate::host_prompts::is_host_card(node)
        && !crate::delegation::owns_decision(node)
}

fn waiting(dom: &Dom, id: NodeId) -> Result<&omgui_core::Node> {
    dom.get(id).filter(|node| node.is_waiting_decision()).ok_or_else(|| Error::new(Errc::Conflict, "the decision is no longer waiting"))
}

fn capture(dom: &Dom, node: &omgui_core::Node) -> Result<Decision> {
    Decision::from_node(dom, node).ok_or_else(|| Error::new(Errc::Conflict, "the waiting decision is no longer valid"))
}

/// Unattended state of every watched session, owned by [`Application`].
#[derive(Default)]
pub(crate) struct Decisions {
    state: Mutex<State>,
    runtime: OnceLock<Handle>,
}

#[derive(Default)]
struct State {
    /// Loaded from the config on first use; frontends replace it through [`Application::set_unattended`].
    policy: Option<UnattendedSettings>,
    generation: u64,
    sessions: HashMap<String, Watch>,
    tokens: u64,
}

/// A particular installation of a native binding, including its exact local journal.
pub(crate) struct DecisionWatch {
    binding: Weak<dyn HarnessSession>,
    writer: Weak<SessionWriter>,
    first_request: NodeId,
    end_requests: OnceLock<NodeId>,
    delegated: bool,
    pub(crate) released: tokio::sync::Notify,
}

impl DecisionWatch {
    fn is_binding(&self, binding: &Arc<dyn HarnessSession>) -> bool { std::ptr::addr_eq(self.binding.as_ptr(), Arc::as_ptr(binding)) }
    fn is_writer(&self, writer: &Arc<SessionWriter>) -> bool { self.writer.as_ptr() == Arc::as_ptr(writer) }

    pub(crate) fn retire(&self, next: NodeId) {
        let _ = self.end_requests.set(next);
    }

    fn includes(&self, id: NodeId) -> bool {
        id >= self.first_request && self.end_requests.get().is_none_or(|&end| id < end)
    }
}

struct Watch {
    origin: Arc<DecisionWatch>,
    entries: HashMap<NodeId, Entry>,
    denials: Vec<NodeId>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        for entry in self.entries.values_mut() {
            entry.stop_timer();
        }
    }
}

impl State {
    fn policy(&mut self, app: &Application) -> &UnattendedSettings {
        self.policy.get_or_insert_with(|| app.config().load().map(|config| config.unattended).unwrap_or_else(|error| {
            tracing::warn!(%error, "unattended prompt settings unavailable; waiting decisions wait for someone");
            UnattendedSettings::default()
        }))
    }

    fn watch(&mut self, id: &str, origin: &Arc<DecisionWatch>) -> Option<&mut Watch> {
        self.sessions.get_mut(id).filter(|watch| Arc::ptr_eq(&watch.origin, origin))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Schedule {
    generation: u64,
    at: i64,
}

enum Phase {
    Waiting,
    Armed { token: u64, due: Schedule, abort: AbortHandle },
    Claimed { token: u64, denial_pending: bool },
    /// Delivery may have occurred. Only the journal can settle this entry, not cancellation or an RPC error.
    Submitted,
}

struct Entry {
    /// Node IDs are never reused within a writer. The insertion time also distinguishes a changed snapshot.
    created: i64,
    seen: i64,
    phase: Phase,
    /// A definitive preflight failure must not re-arm the same expired timeout in a loop.
    suppressed: Option<Schedule>,
}

impl Entry {
    fn new(created: i64, seen: i64) -> Self { Self { created, seen, phase: Phase::Waiting, suppressed: None } }

    fn stop_timer(&mut self) {
        if let Phase::Armed { abort, .. } = &self.phase {
            abort.abort();
            self.phase = Phase::Waiting;
        }
    }

    fn claim(&mut self, token: u64, plan_denial: bool) -> Result<()> {
        // Register the missed review under the same lock as release. Once
        // submitted, even an uncertain delivery must never schedule a retry.
        if let Phase::Claimed { denial_pending, .. } = &mut self.phase {
            *denial_pending |= plan_denial;
        }
        if matches!(self.phase, Phase::Claimed { .. } | Phase::Submitted) {
            return Err(Error::new(Errc::Busy, "this decision is already being answered"));
        }
        self.stop_timer();
        self.phase = Phase::Claimed { token, denial_pending: false };
        Ok(())
    }

    fn answer_at(&self, decision: &Decision, policy: &UnattendedSettings, delegated: bool) -> Option<(i64, Answer)> {
        unattended_answer(decision, decision.created.unwrap_or(self.seen), policy, delegated)
    }
}

enum Source {
    Manual { captured: Decision, request: Option<String>, answer: Answer },
    Plan,
    Timer(Schedule),
}

enum Cleanup {
    Release,
    RetryDenial,
    RearmTimer,
    SuppressTimer,
    Submitted,
}

/// Owned by the answer future from admission to dispatch. Dropping it before dispatch releases
/// only this token on this decision of this installation; dropping it after dispatch does not retry.
pub(crate) struct DispatchClaim {
    app: Application,
    id: Arc<str>,
    origin: Arc<DecisionWatch>,
    decision: NodeId,
    created: i64,
    token: u64,
    source: Source,
    cleanup: Cleanup,
}

impl DispatchClaim {
    pub(crate) fn decision(&self) -> NodeId { self.decision }

    pub(crate) fn matches_binding(&self, binding: &Arc<dyn HarnessSession>, writer: &Arc<SessionWriter>) -> bool {
        self.origin.is_binding(binding) && self.origin.is_writer(writer)
    }

    pub(crate) fn manual_answer(&self) -> Option<&Answer> {
        match &self.source {
            Source::Manual { answer, .. } => Some(answer),
            Source::Plan | Source::Timer(_) => None,
        }
    }

    /// Called with the exact writer's DOM and session answer lock held, immediately before delivery.
    /// The current policy, ceiling and deadline are read here; a timer carries no cached answer.
    pub(crate) fn begin_dispatch(&mut self, dom: &Dom, mut denial: Option<Answer>) -> Result<Answer> {
        let node = waiting(dom, self.decision)?;
        let decision = capture(dom, node)?;
        if node.created != self.created {
            return Err(Error::new(Errc::Conflict, "the selected decision was replaced"));
        }
        let mut state = self.app.0.decisions.state.locked();
        let State { sessions, generation, policy, .. } = &mut *state;
        let entry = sessions.get_mut(self.id.as_ref()).filter(|watch| Arc::ptr_eq(&watch.origin, &self.origin))
            .and_then(|watch| watch.entries.get_mut(&self.decision))
            .filter(|entry| entry.created == self.created && matches!(entry.phase, Phase::Claimed { token, .. } if token == self.token))
            .ok_or_else(|| Error::new(Errc::Conflict, "the answer claim is no longer current"))?;
        // Plan refuses the live approval, not the wording seen before lane admission.
        // Manual answers still require the exact request the caller selected.
        let mut answer = match &mut self.source {
            Source::Plan => denial.take().ok_or_else(|| Error::new(Errc::Conflict, "Plan mode no longer blocks this decision"))?,
            Source::Manual { captured, request, answer } => {
                if *captured != decision || request.as_deref() != node.str_attr(attr::REQUEST_ID) {
                    return Err(Error::new(Errc::Conflict, "the selected decision changed"));
                }
                std::mem::take(answer)
            }
            Source::Timer(due) => {
                let current = policy.as_ref().filter(|_| *generation == due.generation)
                    .and_then(|policy| entry.answer_at(&decision, policy, self.origin.delegated || delegated(dom)));
                match current {
                    Some((at, answer)) if at == due.at && at <= omgui_util::time::now_ms() => answer,
                    _ => {
                        self.cleanup = Cleanup::RearmTimer;
                        return Err(Error::new(Errc::Conflict, "the unattended answer is no longer due"));
                    }
                }
            }
        };
        let incident = node.str_attr(attr::REQUEST_ID).is_some_and(|request| request.starts_with("jam-incident:"));
        // A rejected local choice never leaves this process. Keep the claim retryable;
        // once delivery starts, only the journal can release it.
        if incident && !matches!(answer.values.as_slice(), [label] if decision.options.contains(label)) {
            return Err(Error::new(Errc::Rejected, "Choose one of the incident options"));
        }
        if answer.by.is_empty() {
            answer.by.push_str(if incident { omgui_jam::USER } else { self.app.node() });
        }
        entry.phase = Phase::Submitted;
        self.cleanup = Cleanup::Submitted;
        Ok(denial.unwrap_or(answer))
    }
}

impl Drop for DispatchClaim {
    fn drop(&mut self) {
        if matches!(self.cleanup, Cleanup::Submitted) { return; }
        {
            let mut state = self.app.0.decisions.state.locked();
            let Some(watch) = state.watch(&self.id, &self.origin) else { return };
            let Some(entry) = watch.entries.get_mut(&self.decision) else { return };
            let Phase::Claimed { token, denial_pending } = entry.phase else { return };
            if entry.created != self.created || token != self.token { return; }
            if denial_pending || matches!(self.cleanup, Cleanup::RetryDenial) {
                watch.denials.push(self.decision);
                self.origin.released.notify_one();
            }
            entry.phase = Phase::Waiting;
            if matches!(self.cleanup, Cleanup::SuppressTimer) && let Source::Timer(due) = &self.source {
                entry.suppressed = Some(*due);
            }
        }
        self.app.rescan_decisions(&self.id, &self.origin);
    }
}

impl Application {
    /// Only binding installation can create or replace a watch.
    pub(crate) fn install_decision_watch(&self, id: &str, binding: &Arc<dyn HarnessSession>, writer: &Arc<SessionWriter>,
        delegated: bool, first_request: NodeId) -> Arc<DecisionWatch>
    {
        let decisions = &self.0.decisions;
        decisions.runtime.get_or_init(Handle::current);
        let origin = Arc::new(DecisionWatch {
            binding: Arc::downgrade(binding), writer: Arc::downgrade(writer), delegated, released: Default::default(),
            first_request, end_requests: OnceLock::new(),
        });
        let mut state = decisions.state.locked();
        state.policy(self);
        state.sessions.insert(id.to_owned(), Watch { origin: Arc::clone(&origin), entries: HashMap::new(), denials: Vec::new() });
        origin
    }

    pub(crate) fn released_denials(&self, id: &str, origin: &Arc<DecisionWatch>) -> Vec<NodeId> {
        self.0.decisions.state.locked().watch(id, origin).map(|watch| std::mem::take(&mut watch.denials)).unwrap_or_default()
    }

    pub(crate) fn has_watched_decisions(&self, id: &str, origin: &Arc<DecisionWatch>) -> bool {
        self.0.decisions.state.locked().watch(id, origin).is_some_and(|watch| !watch.entries.is_empty())
    }

    /// Reconcile waiting decisions and their delegation ceiling from the current binding.
    pub(crate) fn rescan_decisions(&self, id: &str, origin: &Arc<DecisionWatch>) {
        let Some(writer) = origin.writer.upgrade() else { return };
        writer.with_dom(|dom| {
            let mut state = self.0.decisions.state.locked();
            let State { sessions, tokens, generation, policy, .. } = &mut *state;
            let Some(watch) = sessions.get_mut(id).filter(|watch| Arc::ptr_eq(&watch.origin, origin)) else { return };
            let delegated = origin.delegated || delegated(dom);
            let now = omgui_util::time::now_ms();
            watch.entries.retain(|id, entry| {
                let live = dom.get(*id).is_some_and(|node| node.created == entry.created && node.is_waiting_decision());
                if !live { entry.stop_timer(); }
                live
            });
            for node in dom.iter().filter(|node| node.is_waiting_decision() && (origin.includes(node.id) || !harness_request(node))) {
                let entry = watch.entries.entry(node.id).or_insert_with(|| Entry::new(node.created, now));
                if matches!(entry.phase, Phase::Claimed { .. } | Phase::Submitted) { continue; }
                let due = Decision::from_node(dom, node).and_then(|decision| entry.answer_at(&decision, policy.as_ref().unwrap(), delegated))
                    .map(|(at, _)| Schedule { generation: *generation, at });
                if matches!(&entry.phase, Phase::Armed { due: armed, .. } if Some(*armed) == due) { continue; }
                entry.stop_timer();
                if let Some(due) = due.filter(|due| Some(*due) != entry.suppressed) {
                    *tokens += 1;
                    entry.phase = Phase::Armed { token: *tokens, due, abort: self.arm(id, node.id, *tokens, due.at.saturating_sub(now)) };
                }
            }
        });
    }
}

impl DecisionWatch {
    pub(crate) async fn settle(&self, id: &str, writer: &SessionWriter, answers: &AsyncMutex<()>) {
        let _serial = answers.lock().await;
        let Some((reason, decisions)) = writer.with_dom(|dom| {
            let decisions = dom.iter().filter(|node| self.includes(node.id) && harness_request(node)).map(|node| node.id).collect::<Vec<_>>();
            if decisions.is_empty() { return None; }
            let harness = dom.root().and_then(|root| root.str_attr(attr::HARNESS)).unwrap_or("The harness");
            Some((format!("{harness} stopped before this was answered"), decisions))
        }) else { return };
        for decision in decisions {
            // An answer or the harness itself may have settled it since the scan; only a still
            // waiting request of this binding is written, and the reason never replaces an answer's.
            if !writer.with_dom(|dom| dom.get(decision).is_some_and(harness_request)) {
                continue;
            }
            let settled = writer.commit(Draft::set(decision, attr::REASON, reason.as_str()));
            if let Err(error) = settled {
                tracing::warn!(%id, decision = decision.0, %error, "could not settle the decision of a closing binding");
                continue;
            }
            if writer.with_dom(|dom| dom.get(decision).is_some_and(harness_request)) {
                let closed = DomWriter::new(writer).close(decision, DecisionStatus::Cancelled);
                if let Err(error) = closed {
                    tracing::warn!(%id, decision = decision.0, %error, "could not close the decision of a closing binding");
                }
            }
        }
    }
}

impl Application {
    /// Stop watching only the binding and journal that actually closed.
    pub(crate) fn forget_decisions(&self, id: &str, origin: &Arc<DecisionWatch>) {
        let mut state = self.0.decisions.state.locked();
        if state.sessions.get(id).is_some_and(|watch| Arc::ptr_eq(&watch.origin, origin)) {
            state.sessions.remove(id);
        }
    }

    pub fn unattended(&self) -> UnattendedSettings { self.0.decisions.state.locked().policy(self).clone() }

    /// Replace the unattended policy and re-arm current watches. Saving the policy is the caller's.
    pub fn set_unattended(&self, policy: UnattendedSettings) {
        let watches = {
            let mut state = self.0.decisions.state.locked();
            if state.policy.as_ref() == Some(&policy) { return; }
            state.policy = Some(policy);
            state.generation += 1;
            state.sessions.iter().map(|(id, watch)| (id.clone(), Arc::clone(&watch.origin))).collect::<Vec<_>>()
        };
        for (id, origin) in watches {
            self.rescan_decisions(&id, &origin);
        }
    }

    /// Capture a waiting decision before the returned future can be queued.
    pub fn answer(&self, id: &str, decision: NodeId, answer: Answer) -> impl Future<Output = Result<()>> + Send + 'static {
        self.answer_for(id, None, None, decision, answer)
    }

    /// Capture an answer only if the binding the caller selected still owns the decision.
    pub fn answer_bound(&self, id: &str, binding: &Arc<dyn HarnessSession>, decision: NodeId, answer: Answer) -> impl Future<Output = Result<()>> + Send + 'static {
        self.answer_for(id, Some(binding), None, decision, answer)
    }

    /// Capture an answer only in the journal where the caller's answer was accepted.
    pub fn answer_in(&self, id: &str, writer: &Arc<SessionWriter>, decision: NodeId, answer: Answer) -> impl Future<Output = Result<()>> + Send + 'static {
        self.answer_for(id, None, Some(writer), decision, answer)
    }

    pub(crate) fn answer_for(&self, id: &str, binding: Option<&Arc<dyn HarnessSession>>, writer: Option<&Arc<SessionWriter>>, decision: NodeId, answer: Answer)
        -> impl Future<Output = Result<()>> + Send + 'static
    {
        let claim = self.claim_answer(id, binding, writer, decision, answer);
        async move {
            let mut claim = claim?;
            let (app, id) = (claim.app.clone(), claim.id.clone());
            app.dispatch_answer(&id, &mut claim).await
        }
    }

    fn decision_origin(&self, id: &str, binding: Option<&Arc<dyn HarnessSession>>, writer: Option<&Arc<SessionWriter>>) -> Option<Arc<DecisionWatch>> {
        let state = self.0.decisions.state.locked();
        let origin = &state.sessions.get(id)?.origin;
        (binding.is_none_or(|binding| origin.is_binding(binding)) && writer.is_none_or(|writer| origin.is_writer(writer))).then(|| Arc::clone(origin))
    }

    fn claim_answer(&self, id: &str, binding: Option<&Arc<dyn HarnessSession>>, writer: Option<&Arc<SessionWriter>>, decision: NodeId, answer: Answer) -> Result<DispatchClaim> {
        let origin = self.decision_origin(id, binding, writer).ok_or_else(|| Error::new(Errc::Closed, "the selected binding is no longer running"))?;
        self.claim_on(id, origin, decision, Some(answer))
    }

    pub(crate) async fn deny_for_plan(&self, id: &str, origin: &Arc<DecisionWatch>, decision: NodeId) -> Result<()> {
        let mut claim = self.claim_on(id, origin.clone(), decision, None)?;
        let result = self.dispatch_answer(id, &mut claim).await;
        // Close can be reserved while dispatch waits on the answer lock.
        if matches!(claim.cleanup, Cleanup::Release) && result.as_ref().is_err_and(|error| error.code == Errc::Closed) {
            claim.cleanup = Cleanup::RetryDenial;
        }
        result
    }

    fn claim_on(&self, id: &str, origin: Arc<DecisionWatch>, decision: NodeId, manual: Option<Answer>) -> Result<DispatchClaim> {
        let writer = origin.writer.upgrade().ok_or_else(|| Error::new(Errc::Closed, "the selected journal is no longer open"))?;
        writer.with_dom(|dom| {
            let node = waiting(dom, decision)?;
            if !origin.includes(node.id) && harness_request(node) {
                return Err(Error::new(Errc::Conflict, "the decision belongs to a retired binding"));
            }
            let source = match manual {
                Some(answer) => Source::Manual { captured: capture(dom, node)?, request: node.str_attr(attr::REQUEST_ID).map(str::to_owned), answer },
                None => Source::Plan,
            };
            let mut state = self.0.decisions.state.locked();
            state.tokens += 1;
            let token = state.tokens;
            let watch = state.watch(id, &origin).ok_or_else(|| Error::new(Errc::Conflict, "the selected binding was replaced"))?;
            let entry = watch.entries.entry(decision).or_insert_with(|| Entry::new(node.created, omgui_util::time::now_ms()));
            if entry.created != node.created {
                entry.stop_timer();
                *entry = Entry::new(node.created, omgui_util::time::now_ms());
            }
            entry.claim(token, matches!(source, Source::Plan))?;
            Ok(DispatchClaim { app: self.clone(), id: Arc::from(id), origin, decision, created: node.created, token, source, cleanup: Cleanup::Release })
        })
    }

    fn arm(&self, id: &str, decision: NodeId, token: u64, delay_ms: i64) -> AbortHandle {
        let runtime = self.0.decisions.runtime.get().expect("decision watch has a runtime");
        let (app, id) = (Arc::downgrade(&self.0), id.to_owned());
        let delay = Duration::from_millis(u64::try_from(delay_ms).unwrap_or(0));
        runtime.spawn(async move {
            tokio::time::sleep(delay).await;
            if let Some(inner) = app.upgrade() {
                Application(inner).time_out(&id, decision, token).await;
            }
        }).abort_handle()
    }

    fn claim_timeout(&self, id: &str, decision: NodeId, token: u64) -> Option<DispatchClaim> {
        let mut state = self.0.decisions.state.locked();
        let watch = state.sessions.get_mut(id)?;
        let entry = watch.entries.get_mut(&decision)?;
        let Phase::Armed { token: armed, due, .. } = &entry.phase else { return None };
        if *armed != token { return None; }
        let due = *due;
        // This is the timer's own task; drop the abort handle without aborting it.
        entry.phase = Phase::Claimed { token, denial_pending: false };
        Some(DispatchClaim {
            app: self.clone(), id: Arc::from(id), origin: Arc::clone(&watch.origin), decision, created: entry.created,
            token, source: Source::Timer(due), cleanup: Cleanup::Release,
        })
    }

    async fn time_out(&self, id: &str, decision: NodeId, token: u64) {
        let Some(mut claim) = self.claim_timeout(id, decision, token) else { return };
        if let Err(error) = self.dispatch_answer(id, &mut claim).await {
            if matches!(claim.cleanup, Cleanup::Release) {
                claim.cleanup = Cleanup::SuppressTimer;
            }
            if !matches!(claim.cleanup, Cleanup::RearmTimer) {
                tracing::warn!(session = id, decision = decision.0, %error, "the unattended answer wasn't taken");
            }
        }
    }
}

#[cfg(test)]
mod tests;
