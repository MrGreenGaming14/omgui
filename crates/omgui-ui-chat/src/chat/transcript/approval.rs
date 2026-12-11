use omgui_core::{DecisionKind, DecisionStatus, Dom, ElementKind, Node, NodeId, answer, attr};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Approval { Awaiting, Denied, Cancelled }

impl Approval {
    pub(super) const ALL: [Self; 3] = [Self::Awaiting, Self::Denied, Self::Cancelled];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Awaiting => "Awaiting approval",
            Self::Denied => "Denied — not run",
            Self::Cancelled => "Cancelled — not run",
        }
    }

    pub(super) fn decision(dom: &Dom, node: &Node) -> Option<(NodeId, Self)> {
        if node.str_attr(attr::KIND) != Some(DecisionKind::Approval.as_str()) { return None }
        let call = if dom.get(node.parent).is_some_and(|parent| parent.kind == ElementKind::Call) {
            node.parent
        } else {
            explicit_call(node)?
        };
        // Journals can deliver the answer before the decision's status changes.
        let status = match node.attr(attr::ANSWER).and_then(|value| value.str_items().next()) {
            Some(answer::DENY) => Self::Denied,
            None if node.is_waiting_decision() => Self::Awaiting,
            None if node.str_attr(attr::STATUS) == Some(DecisionStatus::Cancelled.as_str()) => Self::Cancelled,
            _ => return None,
        };
        Some((call, status))
    }
}

pub(super) fn explicit_call(node: &Node) -> Option<NodeId> {
    u64::try_from(node.int_attr(attr::CALL)?).ok().map(NodeId)
}

/// Maintained as the transcript consumes patches, including links across disclosure rows.
#[derive(Default)]
pub(super) struct Approvals {
    decisions: HashMap<NodeId, (NodeId, Approval)>,
    counts: HashMap<NodeId, [usize; Approval::ALL.len()]>,
    job_calls: HashMap<NodeId, NodeId>,
    jobs: BTreeSet<(NodeId, NodeId)>,
}

impl Approvals {
    pub(super) fn get(&self, call: NodeId) -> Option<Approval> {
        let &[waiting, denied, _] = self.counts.get(&call)?;
        Some(if denied > 0 {
            Approval::Denied
        } else if waiting > 0 {
            Approval::Awaiting
        } else {
            Approval::Cancelled
        })
    }

    pub(super) fn set_decision(&mut self, id: NodeId, next: Option<(NodeId, Approval)>) -> [Option<NodeId>; 2] {
        let old = self.decisions.get(&id).copied();
        if old == next { return [None, None] }
        if let Some((call, status)) = old {
            self.decisions.remove(&id);
            let counts = self.counts.get_mut(&call).unwrap();
            counts[status as usize] -= 1;
            if *counts == [0; Approval::ALL.len()] { self.counts.remove(&call); }
        }
        if let Some((call, status)) = next {
            self.decisions.insert(id, (call, status));
            self.counts.entry(call).or_default()[status as usize] += 1;
        }
        let (old, next) = (old.map(|(call, _)| call), next.map(|(call, _)| call));
        [old, next.filter(|call| Some(*call) != old)]
    }

    pub(super) fn set_job(&mut self, id: NodeId, next: Option<NodeId>) {
        let old = self.job_calls.get(&id).copied();
        if old == next { return }
        if let Some(call) = old {
            self.job_calls.remove(&id);
            self.jobs.remove(&(call, id));
        }
        if let Some(call) = next {
            self.job_calls.insert(id, call);
            self.jobs.insert((call, id));
        }
    }

    pub(super) fn affected(&self, call: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::once(call).chain(self.jobs.range((call, NodeId::DOCUMENT)..=(call, NodeId(u64::MAX))).map(|&(_, job)| job))
    }
}
