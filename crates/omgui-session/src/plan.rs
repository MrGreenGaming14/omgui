use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Unbounded};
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

/// A resumed restricted process needs a step only if no review survived.
/// Project the root id, not a second copy of the entire transcript.
pub fn rearm(writer: &SessionWriter) -> Result<()> {
    let root = writer.with_dom(|dom| {
        let root = dom.root()?;
        if root.str_attr(attr::MODE) != Some(SessionMode::Plan.as_str()) || open_step(dom).is_some()
            || dom.children_of_kind(root.id, ElementKind::Decision).any(|node| node.is_waiting_decision() && is_app_plan(dom, node.id))
        { return None; }
        Some(root.id)
    });
    if let Some(root) = root { insert_step(writer, root, BEGIN_STEP)?; }
    Ok(())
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

type Rank = (u64, Reverse<NodeId>);

/// Permission to service one committed interval. The observer's drain or
/// subscription sequence can limit scheduling, but cannot grant permission.
pub struct ReviewWait {
    interval: u64,
    restored: Option<(Rank, u64)>,
}

/// The journaled app review is the committed cutoff, independent of any
/// observer installation. The host-only marker survives a removed card.
pub struct ReviewWindow {
    step: Option<NodeId>,
    reconsider: bool,
    last_card: NodeId,
    // Step changes range over Done turns only. Withdrawal keeps the old
    // precedence for a later Done, but cannot cost work on each step change.
    ready: BTreeMap<NodeId, u64>,
    withdrawn: BTreeMap<NodeId, u64>,
    // FIFO precedence survives withdrawal. Eligibility for a wake before
    // an advisor or denial starts afresh when the turn becomes permitted.
    candidates: BTreeMap<Rank, u64>,
    // Adjacent Plan wakes coalesce, even if a reader drained midway.
    // Only an intervening advisor or denial separates their intervals.
    interval_start: u64,
    // Only dispatch under the answer lock can let a blank head yield.
    yielded: Option<Rank>,
    // A pure fact about this commit, never a cursor into the FIFO.
    usable: OnceCell<Option<(Rank, u64)>>,
}

impl ReviewWindow {
    pub fn new(dom: &Dom) -> Self {
        let recorded = dom.root().and_then(|root| root.str_attr(attr::PLAN_REVIEWED))
            .and_then(|id| id.parse::<u64>().ok()).map(NodeId).unwrap_or(NodeId::DOCUMENT);
        let last_card = dom.root().into_iter().flat_map(|root| dom.children_of_kind(root.id, ElementKind::Decision))
            .filter(|node| is_app_plan(dom, node.id)).map(|node| node.id).max().unwrap_or(NodeId::DOCUMENT).max(recorded);
        let mut window = Self {
            step: None, reconsider: false, last_card,
            ready: BTreeMap::new(), withdrawn: BTreeMap::new(), candidates: BTreeMap::new(),
            interval_start: 0, yielded: None, usable: OnceCell::new(),
        };
        // A restored snapshot has no completion order. Prefer its latest usable
        // turn, then older survivors, ahead of all subsequent live completions.
        if let Some(root) = dom.root().filter(|root| root.str_attr(attr::MODE) == Some(SessionMode::Plan.as_str())) {
            window.step = open_step(dom);
            for &turn in root.children.iter().rev() {
                if turn > last_card && dom.get(turn).is_some_and(|node| node.kind == ElementKind::Turn) && ready_turn(dom, turn) {
                    window.offer(turn, 0, 0);
                }
            }
        }
        window
    }

    pub fn last_card(&self) -> NodeId { self.last_card }

    pub fn includes(&self, turn: NodeId) -> bool {
        turn > self.last_card && self.step.is_some_and(|step| turn > step)
    }

    fn offer(&mut self, turn: NodeId, seq: u64, since: u64) {
        let rank = *self.ready.entry(turn).or_insert(seq);
        if self.includes(turn) { self.candidates.entry((rank, Reverse(turn))).or_insert(since); }
    }

    fn select_step(&mut self, dom: &Dom) {
        let next = open_step(dom);
        if next == self.step { return; }
        // Only turns between the two steps can gain or lose permission.
        match (self.step, next) {
            (_, None) => self.candidates.clear(),
            (Some(old), Some(new)) if old < new => {
                for (&turn, &seq) in self.ready.range((Excluded(old), Excluded(new))) {
                    self.candidates.remove(&(seq, Reverse(turn)));
                }
            }
            (old, Some(new)) => {
                let since = self.interval_start.min(dom.seq());
                for (&turn, &seq) in self.ready.range((Excluded(new), old.map_or(Unbounded, Excluded))) {
                    self.candidates.insert((seq, Reverse(turn)), since);
                }
                self.reconsider = !self.candidates.is_empty();
            }
        }
        self.step = next;
    }

    fn update_turn(&mut self, turn: &Node, patch: &Patch) {
        // Membership is atomic, but an advisor runs after the Done edge.
        if turn.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str()) {
            if let Some(seq) = self.withdrawn.remove(&turn.id) {
                self.offer(turn.id, seq, self.interval_start);
            }
        } else if let Some(seq) = self.ready.remove(&turn.id) {
            self.candidates.remove(&(seq, Reverse(turn.id)));
            self.withdrawn.insert(turn.id, seq);
        }
        if matches!(&patch.op, Op::Set { value: Some(Value::Str(status)), .. } if status == TurnStatus::Done.as_str()) {
            self.interval_start = patch.seq.saturating_add(1);
        }
    }

    fn observe_patch(&mut self, dom: &Dom, patch: &Patch) {
        let status = match &patch.op {
            Op::Remove => {
                self.withdrawn.remove(&patch.node);
                if let Some(seq) = self.ready.remove(&patch.node) {
                    self.candidates.remove(&(seq, Reverse(patch.node)));
                }
                return;
            }
            Op::Set { name, .. } => name == attr::STATUS,
            Op::Insert { kind: ElementKind::Decision, .. } => false,
            _ => return,
        };
        let Some(node) = dom.get(patch.node) else { return };
        if node.kind == ElementKind::Turn && status { self.update_turn(node, patch); }
        if node.kind != ElementKind::Decision { return; }
        if (status || matches!(patch.op, Op::Insert { .. })) && node.is_waiting_approval() {
            self.interval_start = patch.seq.saturating_add(1);
        }
        if patch.node > self.last_card && is_app_plan(dom, patch.node) {
            self.last_card = patch.node;
        }
    }

    fn update_membership(&mut self, dom: &Dom, patches: &[Patch], events: &[(u64, NodeId)]) {
        let previous = self.last_card;
        let mut events = events.iter().peekable();
        for patch in patches {
            // A ready edge belongs before its own advisor. Order comes from
            // staging, but only the committed DOM can confer membership.
            let since = self.interval_start;
            self.observe_patch(dom, patch);
            if let Some(&(seq, turn)) = events.next_if(|(seq, _)| *seq == patch.seq)
                && turn > self.last_card && (patches.len() == 1 || ready_turn(dom, turn))
            {
                self.offer(turn, seq, since);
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
            self.withdrawn.retain(|turn, _| *turn > self.last_card);
            self.candidates.retain(|&(_, Reverse(turn)), _| turn > self.last_card);
        }
        if previous == self.last_card && patches.iter().any(|patch| patch.node == self.last_card)
            && !dom.get(self.last_card).is_some_and(Node::is_waiting_decision)
        {
            self.reconsider = !self.candidates.is_empty();
        }
    }

    /// Committed batches, not intermediate edits, determine membership.
    fn committed(&mut self, dom: &Dom, patches: &[Patch], events: &[(u64, NodeId)]) {
        self.usable.take();
        self.reconsider = false;
        self.update_membership(dom, patches, events);
        if dom.root().is_none_or(|root| root.str_attr(attr::MODE) != Some(SessionMode::Plan.as_str())) {
            self.interval_start = dom.seq().saturating_add(1);
            self.ready.clear();
            self.withdrawn.clear();
            self.yielded = None;
            self.candidates.clear();
            self.step = None;
            return;
        }
        // A changed permission can expose older completions even when no
        // message changes. Only a root Todo can change the selected step.
        if patches.iter().any(|patch| Some(patch.node) == self.step || dom.get(patch.node)
            .is_some_and(|node| is_open_step(node) && dom.root().is_some_and(|root| node.parent == root.id))
            || matches!(&patch.op, Op::Set { name, .. } if name == attr::MODE))
        {
            self.select_step(dom);
        }
        if self.yielded.is_some() && self.candidates.keys().next() != self.yielded.as_ref() {
            self.yielded = None;
        }
    }

    fn usable_from(&self, dom: &Dom, start: std::ops::Bound<Rank>) -> Option<(Rank, u64)> {
        self.candidates.range((start, Unbounded)).find_map(|(&rank, &since)| {
            let (_, Reverse(turn)) = rank;
            dom.children(turn).any(|message| message_text(message).is_some()).then_some((rank, since))
        })
    }

    // Until the blank head yields, the first opportunity belongs to the
    // earlier of its interval and the first usable proposal's. Reinstatement
    // can give an older FIFO rank a *later* interval than its successor.
    fn due(&self, dom: &Dom, through: u64) -> Option<(Rank, Rank, u64)> {
        let (&head, &since) = self.candidates.first_key_value()?;
        let (live, live_since) = (*self.usable.get_or_init(|| {
            if dom.get(self.last_card).is_some_and(Node::is_waiting_decision) { return None; }
            self.usable_from(dom, Unbounded)
        }))?;
        let interval = if self.yielded.is_some() { live_since } else { since.min(live_since) };
        (interval <= through).then_some((head, live, interval))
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

    pub fn has_candidates(&self) -> bool { !self.0.locked().candidates.is_empty() }

    pub fn reconsider(&self) -> bool { self.0.locked().reconsider }

    pub fn contains(&self, turn: NodeId) -> bool {
        let window = self.0.locked();
        window.includes(turn) && window.ready.contains_key(&turn)
    }

    /// A wait cannot outlive the callback interval that admitted it.
    pub fn opportunity(&self, dom: &Dom, through: u64) -> Option<ReviewWait> {
        let window = self.0.locked();
        let (head, live, interval) = window.due(dom, through)?;
        // A restored head has first refusal, but its interval cannot be
        // transferred to a successor across an advisor or denial boundary.
        if window.yielded == Some(live) && let Some((_, successor)) = window.usable_from(dom, Excluded(head))
            && successor <= through
        {
            return Some(ReviewWait { interval: successor, restored: Some((head, interval)) });
        }
        Some(ReviewWait { interval, restored: None })
    }

    pub fn after_wait<'a>(&self, dom: &'a Dom, wait: ReviewWait) -> Option<(NodeId, &'a str)> {
        let mut window = self.0.locked();
        let (head, live @ (_, Reverse(winner)), interval) = window.due(dom, u64::MAX)?;
        let allowed = wait.restored.filter(|&(rank, _)| rank == live).map_or(wait.interval, |(_, since)| since);
        if interval > allowed { return None; }
        if head < live && window.yielded.is_none() {
            window.yielded = Some(head);
            return None;
        }
        Some((window.step?, plan_text(dom, winner)?))
    }
}

/// Leave Plan mode and cancel only the reviews and steps this app raised.
pub fn end(dom: &Dom, sink: &dyn PatchSink) -> Result<()> {
    let root = dom.root().ok_or_else(no_session)?.id;
    sink.commit(Draft::set(root, attr::MODE, SessionMode::Normal))?;
    for review in dom.children_of_kind(root, ElementKind::Decision).filter(|node| node.is_waiting_decision() && is_app_plan(dom, node.id)) {
        sink.commit(Draft::set(review.id, attr::STATUS, DecisionStatus::Cancelled))?;
    }
    for step in dom.children(root).filter(|node| is_open_step(node)) {
        sink.commit(Draft::set(step.id, attr::STATE, TodoState::Cancelled))?;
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
    dom.get(turn)?.children.iter().rev().find_map(|&id| message_text(dom.get(id)?))
}

fn done(dom: &Dom, turn: NodeId) -> bool {
    dom.get(turn).is_some_and(|n| n.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str()))
}

fn ready_turn(dom: &Dom, turn: NodeId) -> bool {
    done(dom, turn)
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
