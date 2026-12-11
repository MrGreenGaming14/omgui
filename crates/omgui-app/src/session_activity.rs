//! Headless projections and actions for Live Agents, Background Jobs, Session tree, and Side questions.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub use omgui_contracts_base::agent_run::transcript_ref;
pub use omgui_contracts_base::session_activity::{agent_title, attr_of, job_kind, job_label};
use omgui_contracts_base::session::{SessionSummary, turn_prompt};
use omgui_contracts_base::session_activity::{
    ChildSessionState, SessionActivitySnapshot, attr_of, can_stop_job, job_detached, job_kind,
    project_session_activity,
};
use omgui_contracts_base::session_tree::{
    SessionTreeSnapshot, TreeSessionInfo, TreeTurn, collect_family_ids, project_session_tree,
};
use omgui_contracts_harness::{
    BtwRecord, Feature, HarnessSession, SessionConfig, SessionEvent, SessionState,
};
use omgui_core::{Dom, JobKind, NodeId, attr};
use omgui_session::rewind;
use omgui_util::{
    LockExt,
    error::{Errc, Error, Result, fail},
    time::now_ms,
};
use serde::Serialize;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::AbortHandle;

use crate::Application;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BtwSnapshot {
    pub available: bool,
    pub bound: bool,
    pub running: bool,
    pub reason: Option<String>,
    pub records: Vec<BtwRecord>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RewindResult {
    pub status: String,
    pub draft: Option<String>,
    pub message: Option<String>,
}

pub(crate) fn spawn_btw_observer(
    running: Arc<dyn HarnessSession>,
    btw: Arc<Mutex<Vec<BtwRecord>>>,
    mut rx: UnboundedReceiver<SessionEvent>,
) -> AbortHandle {
    tokio::spawn(async move {
        if let Ok(records) = running.btw_history().await {
            merge_btw(&mut btw.locked(), records);
        }
        while let Some(event) = rx.recv().await {
            match event {
                SessionEvent::BtwRecord(record) => apply_btw(&mut btw.locked(), record),
                SessionEvent::BtwDelta { record_id, delta } => {
                    btw_delta(&mut btw.locked(), &record_id, &delta);
                }
                _ => {}
            }
        }
        interrupt_btw(&mut btw.locked());
    })
    .abort_handle()
}

fn apply_btw(list: &mut Vec<BtwRecord>, record: BtwRecord) {
    match list.iter_mut().find(|slot| slot.id == record.id) {
        Some(slot) => *slot = record,
        None => list.insert(0, record),
    }
}

fn merge_btw(list: &mut Vec<BtwRecord>, records: Vec<BtwRecord>) {
    for record in records.into_iter().rev() {
        match list.iter_mut().find(|slot| slot.id == record.id) {
            Some(slot) if record.updated_at > slot.updated_at => *slot = record,
            Some(_) => {}
            None => list.insert(0, record),
        }
    }
}

fn btw_delta(list: &mut Vec<BtwRecord>, id: &str, delta: &str) {
    let Some(record) = list.iter_mut().find(|record| record.id == id) else {
        return;
    };
    match record.follow_ups.last_mut() {
        Some(turn) => turn.answer.push_str(delta),
        None => record.answer.push_str(delta),
    }
}

fn interrupt_btw(list: &mut Vec<BtwRecord>) {
    for record in list {
        match record.follow_ups.last_mut() {
            Some(turn) if turn.status == "running" => turn.status = "interrupted".into(),
            None if record.status == "running" => record.status = "interrupted".into(),
            _ => {}
        }
    }
}

impl Application {
    pub fn session_activity(&self, id: &str) -> Result<SessionActivitySnapshot> {
        let dom = self.snapshot(id)?;
        let parent_live = self
            .binding(id)
            .is_some_and(|h| h.state() != SessionState::Closed);
        Ok(project_session_activity(id, &dom, parent_live, now_ms(), |child_id| {
            let open_local =
                self.library().live(child_id).is_some() && self.is_active_child(id, child_id);
            let child_state = match self.binding(child_id) {
                Some(h) if h.state() != SessionState::Closed => {
                    let busy = h.has_pending_input()
                        || self
                            .snapshot(child_id)
                            .is_ok_and(|d| crate::delegation::sessions::dom_busy(&d));
                    if busy {
                        ChildSessionState::Busy
                    } else {
                        ChildSessionState::Idle
                    }
                }
                _ if self.starting_delegation(child_id) => ChildSessionState::Starting,
                _ => ChildSessionState::Asleep,
            };
            (child_state, open_local)
        }))
    }

    pub async fn stop_session_job(&self, session_id: &str, node_id: u64) -> Result<()> {
        let dom = self.snapshot(session_id)?;
        let job = dom
            .get(NodeId(node_id))
            .filter(|node| job_kind(node).is_some())
            .ok_or_else(|| Error::new(Errc::NotFound, "Job not found"))?;
        if job_detached(job) || !can_stop_job(job) {
            return Ok(());
        }
        if job_kind(job) == Some(JobKind::Subagent) {
            if job.attr(attr::DELEGATED_ACCESS).is_some() {
                let child_id = attr_of(job, attr::SESSION)
                    .ok_or_else(|| Error::new(Errc::NotFound, "Delegated child session not found"))?;
                self.cancel_delegation(session_id, child_id);
                return Ok(());
            }
            if let Some(agent_id) = attr_of(job, attr::ID) {
                let running = self
                    .binding(session_id)
                    .ok_or_else(|| Error::new(Errc::Closed, format!("Session {session_id} isn't running")))?;
                let _ = running.cancel_subagent(agent_id).await?;
                return Ok(());
            }
        }
        self.interrupt(session_id).await
    }

    pub fn detach_session_agent(&self, session_id: &str, node_id: u64) -> Result<String> {
        let dom = self.snapshot(session_id)?;
        let job = dom
            .get(NodeId(node_id))
            .filter(|node| job_kind(node) == Some(JobKind::Subagent))
            .ok_or_else(|| Error::new(Errc::NotFound, "Subagent not found"))?;
        if job.attr(attr::DELEGATED_ACCESS).is_none() || job_detached(job) {
            return fail(Errc::Conflict, "This subagent cannot be detached");
        }
        let child_id = attr_of(job, attr::SESSION)
            .ok_or_else(|| Error::new(Errc::NotFound, "Delegated child session not found"))?;
        if !self.is_active_child(session_id, child_id) || self.library().live(child_id).is_none() {
            return fail(Errc::Conflict, "This subagent is no longer active");
        }
        self.detach_delegation(session_id, child_id);
        Ok(child_id.to_owned())
    }

    pub fn session_tree(
        &self,
        id: &str,
        harness_label: impl Fn(&str) -> String,
    ) -> Result<SessionTreeSnapshot> {
        let _ = self.snapshot(id)?;
        let ids = self.library().ids()?;
        let mut doms: HashMap<String, Arc<Dom>> = HashMap::with_capacity(ids.len());
        for member_id in ids {
            if let Ok(dom) = self.snapshot(&member_id) {
                doms.insert(member_id, dom);
            }
        }
        let mut links: HashMap<&str, (Option<&str>, Option<u64>)> = HashMap::with_capacity(doms.len());
        for (member_id, dom) in &doms {
            let root = dom.root();
            let parent = root.and_then(|r| r.str_attr(attr::PARENT_SESSION));
            let forked_at = root
                .and_then(|r| r.int_attr(attr::FORKED_AT))
                .and_then(|seq| u64::try_from(seq).ok());
            links.insert(member_id.as_str(), (parent, forked_at));
        }
        let (family, parents_with_children) = collect_family_ids(&links, id);
        let infos = family
            .iter()
            .filter_map(|member_id| {
                let dom = doms.get(member_id)?;
                let root = dom.root();
                let (parent, forked_at) = links.get(member_id.as_str()).copied().unwrap_or_default();
                let turns = if member_id == id || parents_with_children.contains(member_id) {
                    self.library()
                        .turn_seqs(member_id)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(node, seq)| TreeTurn {
                            node_id: node.0,
                            seq,
                            prompt: turn_prompt(dom, node).unwrap_or_default(),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let title = SessionSummary::from_dom(dom)
                    .map(|summary| summary.title)
                    .unwrap_or_default();
                let harness = root
                    .and_then(|r| r.str_attr(attr::HARNESS))
                    .map(str::to_owned);
                let delegated = root.is_some_and(|r| r.attr(attr::DELEGATED_ACCESS).is_some());
                Some(TreeSessionInfo {
                    id: member_id.clone(),
                    parent: parent.map(str::to_owned),
                    forked_at,
                    title,
                    harness,
                    delegated,
                    turns,
                })
            })
            .collect();
        Ok(project_session_tree(infos, id, harness_label))
    }

    pub async fn fork_at_turn(&self, id: &str, turn_node_id: u64) -> Result<String> {
        let dom = self.snapshot(id)?;
        if let Some(reason) = rewind::recovery_block(&dom)? {
            return fail(Errc::Busy, reason);
        }
        let source = self.library().through_turn(id, NodeId(turn_node_id))?;
        let new_id = omgui_util::text::unique("omgui");
        let title = format!(
            "Fork of {}",
            SessionSummary::from_dom(&source).map_or_else(|| "session".to_owned(), |s| s.title)
        );
        let running = self
            .fork(
                id,
                Some(NodeId(turn_node_id)),
                SessionConfig {
                    session_id: new_id.clone(),
                    named: true,
                    ..SessionConfig::default()
                },
            )
            .await?;
        if let Err(error) = self.name_branch(&new_id, running.as_ref(), title).await {
            let _ = self.close(&new_id, true).await;
            return Err(error);
        }
        Ok(new_id)
    }

    pub async fn rewind_to_turn(&self, id: &str, turn_node_id: u64) -> Result<RewindResult> {
        if self.library().live(id).is_none() {
            self.open_session(id)?;
        }
        let dom = self.snapshot(id)?;
        if let Some(reason) = rewind::recovery_block(&dom)? {
            return fail(Errc::Busy, reason);
        }
        let recovery = self
            .rewind(id, NodeId(turn_node_id), SessionConfig::default())
            .await?;
        match recovery {
            Some(rewind::Recovery::Completed { operation, draft }) => {
                if let Some(live) = self.library().live(id) {
                    if let Some(harness) = self.binding(id) {
                        harness.rewind_applied(&live.writer.with_dom(Dom::clone));
                    }
                    rewind::consume(&live, operation)?;
                }
                Ok(RewindResult {
                    status: "ok".into(),
                    draft: (!draft.is_empty()).then_some(draft),
                    message: None,
                })
            }
            Some(rewind::Recovery::Unconfirmed { .. }) => Ok(RewindResult {
                status: "recovery".into(),
                draft: None,
                message: Some("The harness did not confirm this rewind.".into()),
            }),
            Some(rewind::Recovery::DeliveryUncertain { submitted, .. }) => Ok(RewindResult {
                status: "recovery".into(),
                draft: (!submitted.is_empty()).then_some(submitted),
                message: Some("Recovered prompt delivery is uncertain.".into()),
            }),
            None => Ok(RewindResult {
                status: "ok".into(),
                draft: None,
                message: None,
            }),
        }
    }

    pub fn btw_snapshot(&self, id: &str) -> Result<BtwSnapshot> {
        let dom = self.snapshot(id)?;
        let root = dom.root();
        let delegated = root.is_some_and(|r| r.attr(attr::DELEGATED_ACCESS).is_some());
        let harness = root.and_then(|r| r.str_attr(attr::HARNESS));
        let supports_btw = !delegated
            && harness.is_some_and(|h| {
                self.adapter(h).map_or_else(
                    || {
                        omgui_harness::registry::find(h).is_some_and(|entry| {
                            (entry.build)(&Default::default(), None)
                                .capabilities()
                                .has(Feature::SessionExtras)
                        })
                    },
                    |adapter| adapter.capabilities().has(Feature::SessionExtras),
                )
            });
        if !supports_btw {
            return Ok(BtwSnapshot {
                available: false,
                bound: false,
                running: false,
                reason: Some("Side questions need an omp session".into()),
                records: Vec::new(),
            });
        }
        let Some((_, btw)) = self.bound_btw_handle(id) else {
            return Ok(BtwSnapshot {
                available: true,
                bound: false,
                running: false,
                reason: Some("Send a message first to start this session".into()),
                records: Vec::new(),
            });
        };
        let records = btw.locked().clone();
        let running = records.iter().any(BtwRecord::running);
        Ok(BtwSnapshot {
            available: true,
            bound: true,
            running,
            reason: None,
            records,
        })
    }

    pub async fn btw_ask(
        &self,
        id: &str,
        question: String,
        record_id: Option<String>,
    ) -> Result<BtwRecord> {
        let question = question.trim().to_owned();
        if question.is_empty() {
            return fail(Errc::InvalidArgument, "Enter a side question to ask");
        }
        let dom = self.snapshot(id)?;
        if let Some(reason) = rewind::recovery_block(&dom)? {
            return fail(Errc::Busy, reason);
        }
        let (running, btw) = self
            .bound_btw_handle(id)
            .ok_or_else(|| Error::new(Errc::Closed, "Send a message first to start this session"))?;
        if !self
            .adapter(running.harness())
            .is_some_and(|a| a.capabilities().has(Feature::SessionExtras))
        {
            return fail(Errc::Unsupported, "Side questions need an omp session");
        }
        if btw.locked().iter().any(BtwRecord::running) {
            return fail(Errc::Busy, "A side question is already running");
        }
        let record = running.btw(question, record_id).await?;
        apply_btw(&mut btw.locked(), record.clone());
        Ok(record)
    }

    pub async fn btw_cancel(&self, id: &str, record_id: Option<String>) -> Result<bool> {
        let (running, _) = self
            .bound_btw_handle(id)
            .ok_or_else(|| Error::new(Errc::Closed, format!("Session {id} isn't running")))?;
        running.btw_cancel(record_id).await
    }
}
