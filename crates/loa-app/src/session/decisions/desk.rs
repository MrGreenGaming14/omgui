//! Waiting decisions of every open session: badges, background notices and unattended timeouts.

use super::TIMEOUT_BY;
use super::card::kind_for;
use super::model::Decision;
use super::unattended::Unattended;
use crate::adapters::notifier::Notice;
use loa_contracts::harness::Answer;
use loa_core::{DecisionKind, Dom, NodeId, attr};
use std::collections::{BTreeMap, HashMap};

/// An unattended timeout that passed: hand `answer` to the session's harness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expired {
    pub session: String,
    pub decision: NodeId,
    pub answer: Answer,
}

#[derive(Debug)]
struct Waiting {
    decision: Decision,
    /// Unix ms the wait started: `created`, else when first seen.
    since: i64,
    /// The decision's own valid default and deadline; wins over the policy.
    own: Option<(i64, Answer)>,
    fired: bool,
}

/// Waiting decisions of every open session: badges, notices, unattended timeouts.
#[derive(Debug, Default)]
pub struct Tracker {
    pub background: bool,
    pub policy: Unattended,
    sessions: HashMap<String, BTreeMap<NodeId, Waiting>>,
}

impl Tracker {
    /// Reads the waiting decisions of the session in `dom` at `now_ms`.
    pub fn observe(&mut self, dom: &Dom, now_ms: i64) -> Vec<Notice> {
        let Some((root, id)) = dom.root().and_then(|r| Some((r, r.str_attr(attr::ID)?))) else { return Vec::new() };
        let known = self.sessions.entry(id.to_owned()).or_default();
        let mut still = BTreeMap::new();
        let mut notices = Vec::new();
        for decision in Decision::all(dom).filter(Decision::is_waiting) {
            let waiting = known.remove(&decision.id).unwrap_or_else(|| {
                if self.background {
                    let summary = summary(&decision);
                    let title = root.str_attr(attr::TITLE).map(str::to_owned);
                    let heading = heading(title.as_deref(), decision.kind);
                    notices.push(Notice { session: id.to_owned(), session_title: title, decision: decision.id, kind: decision.kind, heading, summary });
                }
                let since = decision.created.unwrap_or(now_ms);
                let own = decision.timeout_ms.zip(decision.default_answer(TIMEOUT_BY)).map(|(t, a)| (since.saturating_add(t), a));
                Waiting { decision, since, own, fired: false }
            });
            still.insert(waiting.decision.id, waiting);
        }
        *known = still;
        notices
    }

    pub fn forget(&mut self, session: &str) { self.sessions.remove(session); }
    pub fn total(&self) -> usize { self.sessions.values().map(BTreeMap::len).sum() }

    fn deadline(&self, w: &Waiting) -> Option<i64> {
        match &w.own {
            Some((deadline, _)) => Some(*deadline),
            None => self.policy.timeout_ms(w.decision.kind).map(|t| w.since.saturating_add(t)),
        }
    }

    /// Default answers whose timeout passed at `now_ms`, each decision once.
    pub fn tick(&mut self, now_ms: i64) -> Vec<Expired> {
        let mut due: Vec<(String, NodeId)> =
            self.sessions.iter().flat_map(|(s, w)| w.iter().filter(|(_, w)| !w.fired && self.deadline(w).is_some_and(|d| d <= now_ms)).map(move |(id, _)| (s.clone(), *id))).collect();
        due.sort();
        let policy = self.policy.clone();
        due.into_iter().filter_map(|(session, decision)| {
                let w = self.sessions.get_mut(&session)?.get_mut(&decision)?;
                w.fired = true;
                // A hand-edited default that doesn't fit leaves it waiting for someone.
                let answer = w.own.as_ref().map(|(_, a)| a.clone()).or_else(|| policy.answer(&w.decision, TIMEOUT_BY))?;
                Some(Expired { session, decision, answer })
            }).collect()
    }

    /// The earliest pending timeout.
    pub fn next_deadline(&self) -> Option<i64> { self.sessions.values().flat_map(BTreeMap::values).filter(|w| !w.fired).filter_map(|w| self.deadline(w)).min() }
}

fn summary(d: &Decision) -> String {
    let first = d.body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let lead = match (d.kind, &d.tool, &d.title) {
        (DecisionKind::Approval, Some(tool), _) => Some(tool),
        (_, _, title) => title.as_ref(),
    };
    match lead {
        Some(lead) if first.is_empty() => lead.clone(),
        Some(lead) => format!("{lead}: {first}"),
        None => first.to_owned(),
    }
}

/// The title of a notice about a `kind` decision in the session titled `title`.
fn heading(title: Option<&str>, kind: DecisionKind) -> String { format!("{} {}", title.unwrap_or("A session"), kind_for(kind).notice()) }
