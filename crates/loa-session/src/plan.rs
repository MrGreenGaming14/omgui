//! Plan mode on harnesses without it: tool approvals denied while a [`Permit`] is held, the plan step in each prompt,
//! and the app's `<decision kind="plan">` review under `<session>` that ends the mode.

use super::no_session;
use loa_contracts::harness::{Answer, HarnessSession};
use loa_core::{DecisionKind, DecisionStatus, Dom, Draft, ElementKind, MessageKind, Node, NodeId, PatchSink, Role, SessionMode, TodoState, Value, answer, attr};
use loa_util::LockExt;
use loa_util::error::{Errc, Result, fail};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// The plan step, put after every prompt sent while a session is in plan mode.
pub const PLAN_STEP: &str = "[Plan mode] Tools that change files or run commands are blocked until the user \
approves a plan. Investigate with read-only tools only, then answer with a concise numbered plan for the \
user to review. Do not make any changes yet.";

const DENY_REASON: &str = "Plan mode is read-only: write a plan for the user to review instead.";

/// The prompt sent for `text` in plan mode: the user's text first, then [`PLAN_STEP`].
pub fn wrap_prompt(text: &str) -> String {
    format!("{text}\n\n{PLAN_STEP}")
}

/// Per session read-only tool gate, enforced through the harness asking the app before every writing tool.
#[derive(Default)]
pub struct PlanGate {
    sessions: Mutex<HashMap<String, Entry>>,
}

#[derive(Default)]
struct Entry {
    enforced: bool,
    permits: usize,
}

/// Keeps a session in plan mode while held.
pub struct Permit {
    gate: Arc<PlanGate>,
    session: String,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(entry) = self.gate.sessions.locked().get_mut(&self.session) {
            entry.permits = entry.permits.saturating_sub(1);
        }
    }
}

impl PlanGate {
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    /// Declares that `session_id`'s harness asks the app before every tool that writes or executes.
    pub fn enforce_through_approvals(&self, session_id: &str) {
        self.sessions.locked().entry(session_id.to_owned()).or_default().enforced = true;
    }

    /// Whether `session_id` is in plan mode.
    pub fn active(&self, session_id: &str) -> bool {
        self.sessions.locked().get(session_id).is_some_and(|e| e.permits > 0)
    }

    /// A deny for a waiting tool approval of `session_id` while plan mode is on.
    pub fn verdict(&self, session_id: &str, decision: &Node) -> Option<Answer> {
        let approval = decision.kind == ElementKind::Decision
            && decision.str_attr(attr::KIND) == Some(DecisionKind::Approval.as_str())
            && decision.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str());
        (approval && self.active(session_id)).then(|| Answer {
            values: vec![answer::DENY.to_owned()],
            reason: Some(DENY_REASON.to_owned()),
            by: "plan-mode".to_owned(),
        })
    }

    /// A permit keeping `session_id` in plan mode; fails closed unless [`Self::enforce_through_approvals`] was called.
    pub fn permit(self: &Arc<Self>, session_id: &str) -> Result<Permit> {
        match self.sessions.locked().get_mut(session_id).filter(|e| e.enforced) {
            Some(entry) => entry.permits += 1,
            None => return fail(Errc::Unsupported, "this harness can't be limited to read-only tools"),
        }
        Ok(Permit { gate: Arc::clone(self), session: session_id.to_owned() })
    }
}

/// Sets the session's `mode` to plan and inserts the plan step, a `<todo>` in progress; returns the step.
pub fn begin(dom: &Dom, sink: &dyn PatchSink) -> Result<NodeId> {
    let root = dom.root().ok_or_else(no_session)?.id;
    sink.commit(Draft::set(root, attr::MODE, SessionMode::Plan))?;
    insert_step(sink, root, "Write and review a plan")
}

fn insert_step(sink: &dyn PatchSink, root: NodeId, text: &str) -> Result<NodeId> {
    Ok(sink.commit(Draft::insert(root, ElementKind::Todo, [(attr::STATE, Value::from(TodoState::InProgress))], text))?.node)
}

/// Submits a plan for review: the plan step is done and a `<decision kind="plan">` waits under the session.
pub fn submit(sink: &dyn PatchSink, session: NodeId, step: NodeId, plan: &str) -> Result<NodeId> {
    sink.commit(Draft::set(step, attr::STATE, "done"))?;
    let attrs = [(attr::KIND, Value::from("plan")), (attr::STATUS, Value::from("waiting")), (attr::CREATED, Value::Int(loa_core::now_ms()))];
    Ok(sink.commit(Draft::insert(session, ElementKind::Decision, attrs, plan))?.node)
}

/// Whether `decision` is a plan review the app raised (directly under the session, not in a turn).
pub fn is_app_plan(dom: &Dom, decision: NodeId) -> bool {
    let Some(node) = dom.get(decision) else { return false };
    node.kind == ElementKind::Decision
        && node.str_attr(attr::KIND) == Some(DecisionKind::Plan.as_str())
        && dom.root().is_some_and(|root| root.children.contains(&decision))
}

/// The plan an agent wrote in `turn`: its last assistant text message.
pub fn plan_text(dom: &Dom, turn: NodeId) -> Option<&str> {
    dom.children_of_kind(turn, ElementKind::Message)
        .filter(|m| m.str_attr(attr::ROLE) == Some(Role::Assistant.as_str()))
        .filter(|m| m.str_attr(attr::KIND).is_none_or(|k| k == MessageKind::Text.as_str()))
        .map(|m| m.text.trim())
        .filter(|text| !text.is_empty())
        .last()
}

/// The open plan step: the last in-progress `<todo>` under the session.
pub fn open_step(dom: &Dom) -> Option<NodeId> {
    let root = dom.root()?;
    dom.children_of_kind(root.id, ElementKind::Todo)
        .filter(|t| t.str_attr(attr::STATE) == Some(TodoState::InProgress.as_str()))
        .last()
        .map(|t| t.id)
}

/// How the user answered a plan review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Approve,
    /// Approve this edited plan instead.
    Edit(String),
    /// Reject with feedback; the session stays in plan mode.
    Reject(String),
}

/// What follows a plan review.
pub enum Outcome {
    /// Plan mode is over and the gate released. Send `prompt` to carry out the plan.
    Execute { prompt: String },
    /// Still in plan mode. Send `prompt` for a revised plan; `step` is the new plan step.
    Revise { prompt: String, permit: Permit, step: NodeId },
}

/// Records the user's answer on an app plan review and ends or continues plan mode.
pub async fn answer_plan(session: &dyn HarnessSession, dom: &Dom, sink: &dyn PatchSink, decision: NodeId, by: &str, verdict: Verdict, permit: Permit) -> Result<Outcome> {
    if !is_app_plan(dom, decision) {
        return fail(Errc::InvalidArgument, format!("{decision} is not a plan review the app raised"));
    }
    let root = dom.root().ok_or_else(no_session)?.id;
    let (value, reason) = match &verdict {
        Verdict::Approve => (answer::APPROVE, None),
        Verdict::Edit(edited) => (answer::EDIT, Some(edited.as_str())),
        Verdict::Reject(feedback) => (answer::REJECT, Some(feedback.as_str())),
    };
    sink.commit(Draft::set(decision, attr::ANSWER, vec![Value::from(value)]))?;
    if let Some(reason) = reason {
        sink.commit(Draft::set(decision, attr::REASON, reason))?;
    }
    sink.commit(Draft::set(decision, attr::BY, by))?;
    sink.commit(Draft::set(decision, attr::STATUS, DecisionStatus::Answered))?;
    sink.commit(Draft::set(decision, attr::ENDED, loa_core::now_ms()))?;
    let plan = match verdict {
        Verdict::Reject(feedback) => {
            let step = insert_step(sink, root, "Revise the plan")?;
            let prompt = wrap_prompt(&format!("The user rejected the plan. Feedback: {feedback}\nRevise the plan."));
            return Ok(Outcome::Revise { prompt, permit, step });
        }
        Verdict::Edit(edited) => edited,
        Verdict::Approve => dom.get(decision).map(|d| d.text.clone()).unwrap_or_default(),
    };
    match session.set_mode(SessionMode::Normal).await {
        Err(error) if error.code != Errc::Unsupported => return Err(error),
        _ => {}
    }
    sink.commit(Draft::set(root, attr::MODE, SessionMode::Normal))?;
    drop(permit);
    Ok(Outcome::Execute { prompt: format!("The user approved this plan. Carry it out now.\n\n{plan}") })
}
