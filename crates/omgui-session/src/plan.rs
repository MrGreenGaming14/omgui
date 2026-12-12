use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use omgui_bus::SessionWriter;
use omgui_util::LockExt;
use super::no_session;
use omgui_contracts_harness::{Answer, HarnessSession};
use omgui_core::{DecisionKind, DecisionStatus, Dom, DomWriter, Draft, ElementKind, MessageKind, Node, NodeId, Op, Patch, PatchSink, Role, SessionMode, TodoState, TurnStatus, Value, answer, attr};
use omgui_util::error::{Errc, Result, fail};

pub const PLAN_STEP: &str = "[Plan mode] Tools that change files or run commands are blocked until the user \
approves a plan. Investigate with read-only tools only, then answer with a concise numbered plan for the \
user to review. Do not make any changes yet.";

const DENY_REASON: &str = "Plan mode is read-only: write a plan for the user to review instead.";

/// Marks a Todo as a plan step the app created, not a harness todo list entry.
const STEP_ORIGIN: &str = "plan";
const BEGIN_STEP: &str = "Write and review a plan";
const REVISE_STEP: &str = "Revise the plan";

pub fn wrap_prompt(text: &str) -> String {
    format!("{text}\n\n{PLAN_STEP}")
}

pub fn verdict(decision: &Node) -> Option<Answer> {
    decision.is_waiting_approval().then(|| Answer {
        values: vec![answer::DENY.to_owned()],
        reason: Some(DENY_REASON.to_owned()),
        by: "plan-mode".to_owned(),
    })
}

pub fn begin(dom: &Dom, sink: &dyn PatchSink) -> Result<NodeId> {
    let root = dom.root().ok_or_else(no_session)?.id;
    sink.commit(Draft::set(root, attr::MODE, SessionMode::Plan))?;
    ensure_step(dom, sink)
}

/// Keep exactly one open plan step. Idempotent, so a resumed session that already has one
/// doesn't grow a second card source.
pub fn ensure_step(dom: &Dom, sink: &dyn PatchSink) -> Result<NodeId> {
    if let Some(step) = open_step(dom) { return Ok(step); }
    let root = dom.root().ok_or_else(no_session)?.id;
    insert_step(sink, root, BEGIN_STEP)
}

fn insert_step(sink: &dyn PatchSink, root: NodeId, text: &str) -> Result<NodeId> {
    let attrs = [(attr::STATE, Value::from(TodoState::InProgress)), (attr::ORIGIN, Value::from(STEP_ORIGIN))];
    Ok(sink.commit(Draft::insert(root, ElementKind::Todo, attrs, text))?.node)
}

/// Whether a Todo is a plan step this app owns. Journals written before the origin marker are
/// recognized by their fixed step texts.
fn app_step(node: &Node) -> bool {
    match node.str_attr(attr::ORIGIN) {
        Some(origin) => origin == STEP_ORIGIN,
        None => matches!(node.text.as_str(), BEGIN_STEP | REVISE_STEP),
    }
}

fn is_open_step(node: &Node) -> bool {
    node.kind == ElementKind::Todo && app_step(node) && node.str_attr(attr::STATE) == Some(TodoState::InProgress.as_str())
}

/// The journaled app review is the committed cutoff, independent of any
/// observer installation. The host-only marker survives a removed card.
pub struct ReviewWindow {
    first_step: std::cell::OnceCell<Option<NodeId>>,
    last_card: NodeId,
    ready: BTreeMap<NodeId, u64>,
    candidates: BTreeSet<(u64, Reverse<NodeId>)>,
}

impl ReviewWindow {
    pub fn new(dom: &Dom) -> Self {
        let recorded = dom.root().and_then(|root| root.str_attr(attr::PLAN_REVIEWED))
            .and_then(|id| id.parse::<u64>().ok()).map(NodeId).unwrap_or(NodeId::DOCUMENT);
        let last_card = dom.root().into_iter().flat_map(|root| dom.children_of_kind(root.id, ElementKind::Decision))
            .filter(|node| is_app_plan(dom, node.id)).map(|node| node.id).max().unwrap_or(NodeId::DOCUMENT).max(recorded);
        let mut window = Self {
            first_step: std::cell::OnceCell::new(), last_card,
            ready: BTreeMap::new(), candidates: BTreeSet::new(),
        };
        // A restored snapshot has no completion order. Prefer its latest usable
        // turn, then older survivors, ahead of all subsequent live completions.
        if let Some(root) = dom.root().filter(|root| root.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str())) {
            for &turn in root.children.iter().rev() {
                if window.includes(dom, turn) && dom.get(turn).is_some_and(|node| node.kind == ElementKind::Turn) && ready_turn(dom, turn) {
                    window.offer(turn, 0);
                }
            }
        }
        window
    }

    pub fn last_card(&self) -> NodeId { self.last_card }

    pub fn includes(&self, dom: &Dom, turn: NodeId) -> bool {
        turn > self.last_card && self.first_step.get_or_init(|| {
            dom.children(dom.root()?.id).filter(|node| is_open_step(node)).map(|node| node.id).min()
        }).is_none_or(|first| turn > first)
    }

    fn offer(&mut self, turn: NodeId, seq: u64) {
        let rank = *self.ready.entry(turn).or_insert(seq);
        self.candidates.insert((rank, Reverse(turn)));
    }

    /// Committed batches, not intermediate edits, determine membership.
    fn committed(&mut self, dom: &Dom, patches: &[Patch], events: &[(u64, NodeId)]) {
        let previous = self.last_card;
        for patch in patches {
            if matches!(patch.op, Op::Remove) && let Some(rank) = self.ready.remove(&patch.node) {
                self.candidates.remove(&(rank, Reverse(patch.node)));
            }
            if patch.node > self.last_card && is_app_plan(dom, patch.node) {
                self.last_card = patch.node;
            }
        }
        if patches.iter().any(|patch| matches!(&patch.op, Op::Set { name, .. } if name == attr::PLAN_REVIEWED))
            && let Some(recorded) = dom.root().and_then(|root| root.str_attr(attr::PLAN_REVIEWED))
                .and_then(|id| id.parse::<u64>().ok()).map(NodeId)
        {
            self.last_card = self.last_card.max(recorded);
        }
        if self.last_card != previous {
            self.ready.retain(|turn, _| *turn > self.last_card);
            self.candidates.retain(|&(_, Reverse(turn))| turn > self.last_card);
        }
        if dom.root().is_none_or(|root| root.str_attr(attr::MODE) != Some(SessionMode::Plan.as_str())) {
            self.ready.clear();
            self.candidates.clear();
            self.first_step.take();
            return;
        }
        self.invalidate_step(dom, patches);
        for &(seq, turn) in events {
            if dom.contains(turn) && self.includes(dom, turn) {
                self.offer(turn, seq);
            }
        }
    }

    fn invalidate_step(&mut self, dom: &Dom, patches: &[Patch]) {
        let Some(&first) = self.first_step.get() else { return; };
        for patch in patches {
            if first.is_some_and(|id| patch.node > id) { continue; }
            let changed = match patch.op {
                Op::Remove => first == Some(patch.node) || first.is_some_and(|id| !dom.contains(id)),
                _ => {
                    let open = dom.get(patch.node).is_some_and(|node| is_open_step(node)
                        && dom.root().is_some_and(|root| node.parent == root.id));
                    open != (first == Some(patch.node))
                }
            };
            if changed {
                self.first_step.take();
                break;
            }
        }
    }
}

/// Created before the writer escapes the library. The writer lock serializes
/// both commit and subscription; bindings never own or consume the turn ranks.
#[derive(Clone)]
pub struct ReviewOrder(Arc<Mutex<ReviewWindow>>);

impl ReviewOrder {
    pub(crate) fn track(writer: &SessionWriter) -> Self {
        let window = Arc::new(Mutex::new(writer.with_dom(ReviewWindow::new)));
        let state = window.clone();
        writer.track(ready_patch, move |dom, patches, events| state.locked().committed(dom, patches, events));
        Self(window)
    }

    pub fn seed(&self) -> Vec<NodeId> {
        self.0.locked().candidates.iter().map(|&(_, Reverse(turn))| turn).collect()
    }

    /// Re-admit in writer order under the answer lock. A failed check parks
    /// that turn until another usable edit; a FIFO waiter may restore it
    /// before the next admission. Never look ahead across a later effect.
    pub fn text_through<'a>(&self, dom: &'a Dom, step: NodeId, through: NodeId) -> Option<&'a str> {
        let mut window = self.0.locked();
        let end = (*window.ready.get(&through)?, Reverse(through));
        loop {
            let key @ (_, Reverse(turn)) = window.candidates.range(..=end).find(|(_, Reverse(turn))| *turn > step).copied()?;
            if dom.get(turn)?.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str())
                && let Some(text) = plan_text(dom, turn)
            {
                return Some(text);
            }
            window.candidates.remove(&key);
        }
    }

    pub fn contains(&self, turn: NodeId) -> bool { self.0.locked().ready.contains_key(&turn) }

    pub fn last_card(&self) -> NodeId { self.0.locked().last_card }
}

/// Leave Plan mode and cancel only the reviews and steps this app raised.
pub fn end(dom: &Dom, sink: &dyn PatchSink) -> Result<()> {
    let root = dom.root().ok_or_else(no_session)?.id;
    sink.commit(Draft::set(root, attr::MODE, SessionMode::Normal))?;
    let reviews: Vec<NodeId> = dom.children_of_kind(root, ElementKind::Decision)
        .filter(|node| node.is_waiting_decision() && is_app_plan(dom, node.id)).map(|node| node.id).collect();
    for review in reviews {
        sink.commit(Draft::set(review, attr::STATUS, DecisionStatus::Cancelled))?;
    }
    let steps: Vec<NodeId> = dom.children(root).filter(|node| is_open_step(node)).map(|node| node.id).collect();
    for step in steps {
        sink.commit(Draft::set(step, attr::STATE, TodoState::Cancelled))?;
    }
    Ok(())
}

pub fn submit(sink: &dyn PatchSink, session: NodeId, step: NodeId, plan: &str) -> Result<NodeId> {
    sink.commit(Draft::set(step, attr::STATE, "done"))?;
    let attrs = [(attr::KIND, Value::from("plan")), (attr::STATUS, Value::from("waiting")), (attr::CREATED, Value::Int(omgui_util::time::now_ms()))];
    let card = sink.commit(Draft::insert(session, ElementKind::Decision, attrs, plan))?.node;
    sink.commit(Draft::set(session, attr::PLAN_REVIEWED, card.0.to_string()))?;
    Ok(card)
}

pub fn is_app_plan(dom: &Dom, decision: NodeId) -> bool {
    let Some(node) = dom.get(decision) else { return false };
    // A free-text editor request is also journaled as a plan decision, but it carries an
    // explicit (usually empty) option list; app reviews never do.
    node.kind == ElementKind::Decision
        && node.str_attr(attr::KIND) == Some(DecisionKind::Plan.as_str())
        && node.attr(attr::OPTIONS).is_none()
        && dom.root().is_some_and(|root| node.parent == root.id)
}

fn message_text(message: &Node) -> Option<&str> {
    if message.kind != ElementKind::Message || message.str_attr(attr::ROLE) != Some(Role::Assistant.as_str())
        || message.str_attr(attr::KIND).is_some_and(|k| k != MessageKind::Text.as_str())
    {
        return None;
    }
    let text = message.text.trim();
    (!text.is_empty()).then_some(text)
}

pub fn plan_text(dom: &Dom, turn: NodeId) -> Option<&str> {
    dom.children(turn).filter_map(message_text).last()
}

fn ready_turn(dom: &Dom, turn: NodeId) -> bool {
    dom.get(turn).is_some_and(|n| n.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str()))
        && dom.root().is_some_and(|root| root.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str()))
        && dom.children(turn).any(|message| message_text(message).is_some())
}

/// A turn may already be Done when its first usable text arrives. Capture the
/// turn at publication: the message itself can disappear before review.
pub fn ready_patch(dom: &Dom, patch: &Patch) -> Option<NodeId> {
    match &patch.op {
        Op::Set { name, .. } if name == attr::STATUS => {
            return (dom.get(patch.node)?.kind == ElementKind::Turn && ready_turn(dom, patch.node)).then_some(patch.node);
        }
        Op::Insert { kind: ElementKind::Message, .. } | Op::Append { .. } => {}
        Op::Set { name, .. } if matches!(name.as_str(), omgui_core::schema::TEXT | attr::ROLE | attr::KIND) => {}
        _ => return None,
    }
    if dom.root()?.str_attr(attr::MODE) != Some(SessionMode::Plan.as_str()) { return None; }
    let message = dom.get(patch.node)?;
    let turn = dom.get(message.parent)?;
    if turn.kind != ElementKind::Turn || turn.str_attr(attr::STATUS) != Some(TurnStatus::Done.as_str()) { return None; }
    if let Op::Append { text } = &patch.op
        && (text.trim().is_empty() || message.text.trim_start().len() > text.len())
    {
        return None;
    }
    message_text(message).map(|_| turn.id)
}

pub fn open_step(dom: &Dom) -> Option<NodeId> {
    dom.root()?.children.iter().rev().copied().find(|id| dom.get(*id).is_some_and(is_open_step))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Approve,
    Edit(String),
    Reject(String),
}

pub enum Outcome {
    Execute { prompt: String },
    Revise { prompt: String, step: NodeId },
}

pub async fn answer_plan(session: &dyn HarnessSession, dom: &Dom, sink: &dyn PatchSink, decision: NodeId, by: &str, verdict: Verdict) -> Result<Outcome> {
    if !is_app_plan(dom, decision) {
        return fail(Errc::InvalidArgument, format!("{decision} is not a plan review the app raised"));
    }
    let root = dom.root().ok_or_else(no_session)?.id;
    let (value, reason) = match &verdict {
        Verdict::Approve => (answer::APPROVE, None),
        Verdict::Edit(edited) => (answer::EDIT, Some(edited.as_str())),
        Verdict::Reject(feedback) => (answer::REJECT, Some(feedback.as_str())),
    };
    DomWriter::new(sink).answer(decision, vec![Value::from(value)], by, reason)?;
    let plan = match verdict {
        Verdict::Reject(feedback) => {
            let step = insert_step(sink, root, REVISE_STEP)?;
            let prompt = wrap_prompt(&format!("The user rejected the plan. Feedback: {feedback}\nRevise the plan."));
            return Ok(Outcome::Revise { prompt, step });
        }
        Verdict::Edit(edited) => edited,
        Verdict::Approve => dom.get(decision).map(|d| d.text.clone()).unwrap_or_default(),
    };
    match session.set_mode(SessionMode::Normal).await {
        Err(error) if error.code != Errc::Unsupported => return Err(error),
        _ => {}
    }
    sink.commit(Draft::set(root, attr::MODE, SessionMode::Normal))?;
    Ok(Outcome::Execute { prompt: format!("The user approved this plan. Carry it out now.\n\n{plan}") })
}
