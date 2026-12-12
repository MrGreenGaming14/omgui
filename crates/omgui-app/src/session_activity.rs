//! Headless projections and actions for Live Agents, Background Jobs, Session tree, and Side questions.

use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use omgui_contracts_base::agent_run::transcript_ref;
pub use omgui_contracts_base::session_activity::{MAX_FULL_OUTPUT_BYTES, agent_title, attr_of, full_output_ref, job_kind, job_label, omp_bash_result, omp_bash_spill};
use omgui_contracts_base::session::{SessionSummary, turn_prompt};
use omgui_contracts_base::session_activity::{
    ChildSessionState, SessionActivitySnapshot, can_stop_job, job_detached,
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

pub(super) struct TreeDetails {
    title: String,
    harness: Option<String>,
    delegated: bool,
    turns: Option<Vec<TreeTurn>>,
}

impl TreeDetails {
    fn of(dom: &Dom) -> Self {
        let root = dom.root();
        Self {
            title: SessionSummary::from_dom(dom).map(|summary| summary.title).unwrap_or_default(),
            harness: root.and_then(|r| r.str_attr(attr::HARNESS)).map(str::to_owned),
            delegated: root.is_some_and(|r| r.attr(attr::DELEGATED_ACCESS).is_some()),
            turns: None,
        }
    }
}

const BTW_HISTORY_DEADLINE: Duration = Duration::from_secs(10);

pub(crate) fn spawn_btw_observer(
    running: Arc<dyn HarnessSession>,
    btw: Arc<Mutex<Vec<BtwRecord>>>,
    rx: UnboundedReceiver<SessionEvent>,
) -> AbortHandle {
    tokio::spawn(run_btw_observer(running, btw, rx)).abort_handle()
}

async fn run_btw_observer(
    running: Arc<dyn HarnessSession>,
    btw: Arc<Mutex<Vec<BtwRecord>>>,
    mut rx: UnboundedReceiver<SessionEvent>,
) {
    let mut history = std::pin::pin!(tokio::time::timeout(
        BTW_HISTORY_DEADLINE,
        running.btw_history(),
    ));
    let mut channel_open = true;
    loop {
        tokio::select! {
            result = &mut history => {
                if let Ok(Ok(records)) = result {
                    let mut guard = btw.locked();
                    merge_btw(&mut guard, records);
                    if !channel_open {
                        interrupt_btw(&mut guard);
                    }
                }
                break;
            }
            event = rx.recv(), if channel_open => match event {
                Some(event) => handle_btw_event(&btw, event),
                None => {
                    channel_open = false;
                    interrupt_btw(&mut btw.locked());
                }
            }
        }
    }
    if channel_open {
        while let Some(event) = rx.recv().await {
            handle_btw_event(&btw, event);
        }
        interrupt_btw(&mut btw.locked());
    }
}

fn handle_btw_event(btw: &Mutex<Vec<BtwRecord>>, event: SessionEvent) {
    match event {
        SessionEvent::BtwRecord(record) => apply_btw(&mut btw.locked(), record),
        SessionEvent::BtwDelta { record_id, delta } => {
            btw_delta(&mut btw.locked(), &record_id, &delta);
        }
        _ => {}
    }
}

fn active_btw_turn(record: &BtwRecord) -> (&str, &str) {
    match record.follow_ups.last() {
        Some(turn) => (turn.status.as_str(), turn.answer.as_str()),
        None => (record.status.as_str(), record.answer.as_str()),
    }
}

fn should_merge_btw(current: &BtwRecord, incoming: &BtwRecord) -> bool {
    if incoming.follow_ups.len() != current.follow_ups.len() {
        return incoming.follow_ups.len() > current.follow_ups.len();
    }
    let (cur_status, cur_answer) = active_btw_turn(current);
    let (inc_status, inc_answer) = active_btw_turn(incoming);
    if cur_status != "running" && inc_status == "running" {
        return false;
    }
    if cur_status == "running" && inc_status != "running" {
        return true;
    }
    if cur_status == "running" && inc_status == "running" {
        return incoming.updated_at > current.updated_at
            && inc_answer.len() >= cur_answer.len();
    }
    incoming.updated_at > current.updated_at
}

fn apply_btw(list: &mut Vec<BtwRecord>, record: BtwRecord) {
    match list.iter_mut().find(|slot| slot.id == record.id) {
        Some(slot) => *slot = record,
        None => list.insert(0, record),
    }
}

fn merge_btw_reply(list: &mut Vec<BtwRecord>, record: BtwRecord) {
    match list.iter_mut().find(|slot| slot.id == record.id) {
        Some(slot) if should_merge_btw(slot, &record) => *slot = record,
        Some(_) => {}
        None => list.insert(0, record),
    }
}

fn merge_btw(list: &mut Vec<BtwRecord>, records: Vec<BtwRecord>) {
    for record in records.into_iter().rev() {
        merge_btw_reply(list, record);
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
        let mut catalog = self.session_catalog(false)?;
        let current = catalog.entries.entry(id.to_owned()).or_default();
        if current.lineage.is_none() {
            current.lineage = Some(omgui_bus::SessionLineage::from_dom(self.snapshot(id)?.as_ref()));
        }
        let (family, parents_with_children) = {
            let links = catalog.entries.iter().filter_map(|(id, entry)| {
                let lineage = entry.lineage.as_ref()?;
                Some((id.as_str(), (lineage.parent.as_deref(), lineage.forked_at)))
            }).collect();
            collect_family_ids(&links, id)
        };

        let mut infos = Vec::with_capacity(family.len());
        for member_id in &family {
            let entry = catalog.entries.get_mut(member_id).expect("family member is in the catalog");
            let needs_turns = member_id == id || parents_with_children.contains(member_id);
            if entry.tree.as_ref().is_none_or(|tree| needs_turns && tree.turns.is_none()) {
                let dom = match self.snapshot(member_id) {
                    Ok(dom) => dom,
                    Err(error) if member_id == id => return Err(error),
                    Err(_) => continue,
                };
                let tree = entry.tree.get_or_insert_with(|| TreeDetails::of(&dom));
                if needs_turns {
                    tree.turns = self.library().turn_seqs_for(member_id, &dom).ok().map(|turns| {
                        turns.into_iter().map(|(node, seq)| TreeTurn {
                            node_id: node.0,
                            seq,
                            prompt: turn_prompt(&dom, node).unwrap_or_default(),
                        }).collect()
                    });
                }
            }
            let tree = entry.tree.as_ref().expect("family member was projected");
            let lineage = entry.lineage.as_ref().expect("family member has lineage");
            infos.push(TreeSessionInfo {
                id: member_id.clone(),
                parent: lineage.parent.clone(),
                forked_at: lineage.forked_at,
                title: tree.title.clone(),
                harness: tree.harness.clone(),
                delegated: tree.delegated,
                turns: if needs_turns { tree.turns.clone().unwrap_or_default() } else { Vec::new() },
            });
        }
        drop(catalog);

        // A valid fork header doesn't prove its body is readable. Don't keep
        // members that were only connected through an unreadable journal.
        if infos.len() != family.len() {
            let links = infos.iter().map(|info| (info.id.as_str(), (info.parent.as_deref(), info.forked_at))).collect();
            let (connected, _) = collect_family_ids(&links, id);
            infos.retain(|info| connected.contains(&info.id));
        }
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
        let mut records = btw.locked();
        merge_btw_reply(&mut records, record.clone());
        Ok(records
            .iter()
            .find(|slot| slot.id == record.id)
            .cloned()
            .unwrap_or(record))
    }

    pub async fn btw_cancel(&self, id: &str, record_id: Option<String>) -> Result<bool> {
        let (running, _) = self
            .bound_btw_handle(id)
            .ok_or_else(|| Error::new(Errc::Closed, format!("Session {id} isn't running")))?;
        running.btw_cancel(record_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
    use omgui_contracts_harness::{Adapter, Answer, Capabilities, Prompt};
    use omgui_core::{DomWriter, Draft, PatchSink};
    use omgui_session::library::Library;
    use tokio::sync::{Notify, mpsc::UnboundedSender};

    struct LocalOnly;
    impl Authorize for LocalOnly {
        fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
            fail(Errc::PermissionDenied, "local only")
        }
    }

    #[derive(Clone)]
    struct MockBtwState {
        events_tx: Arc<Mutex<Option<UnboundedSender<SessionEvent>>>>,
        release_ask: Arc<Notify>,
        ask_entered: Arc<Notify>,
        release_history: Arc<Notify>,
        history_records: Arc<Mutex<Vec<BtwRecord>>>,
        fail_start: Arc<Mutex<Option<Error>>>,
        hang_start: Arc<Mutex<Option<Arc<Notify>>>>,
    }

    impl MockBtwState {
        fn new() -> Self {
            Self {
                events_tx: Arc::default(),
                release_ask: Arc::new(Notify::new()),
                ask_entered: Arc::new(Notify::new()),
                release_history: Arc::new(Notify::new()),
                history_records: Arc::default(),
                fail_start: Arc::default(),
                hang_start: Arc::default(),
            }
        }
    }

    struct MockBtwAdapter {
        state: MockBtwState,
    }

    #[async_trait]
    impl Adapter for MockBtwAdapter {
        fn harness(&self) -> &'static str {
            "omp"
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities::builder()
                .features(&[Feature::SessionExtras])
                .build()
        }

        async fn start(
            &self,
            config: SessionConfig,
            sink: Arc<dyn PatchSink>,
        ) -> Result<Box<dyn HarnessSession>> {
            *self.state.events_tx.locked() = config.session_events.clone();
            let hang = self.state.hang_start.locked().clone();
            if let Some(gate) = hang {
                gate.notified().await;
            }
            if let Some(error) = self.state.fail_start.locked().take() {
                return Err(error);
            }
            let w = DomWriter::new(&*sink);
            let _root = omgui_harness::kit::insert_root(&w, "omp", &config)?;
            Ok(Box::new(MockBtwSession {
                state: self.state.clone(),
            }))
        }

        async fn resume(
            &self,
            _config: SessionConfig,
            _dom: &Dom,
            _sink: Arc<dyn PatchSink>,
        ) -> Result<Box<dyn HarnessSession>> {
            fail(Errc::Unsupported, "resume unused")
        }
    }

    struct MockBtwSession {
        state: MockBtwState,
    }

    #[async_trait]
    impl HarnessSession for MockBtwSession {
        async fn send(&self, _prompt: Prompt) -> Result<()> {
            Ok(())
        }

        async fn interrupt(&self) -> Result<()> {
            Ok(())
        }

        async fn answer(&self, _decision: NodeId, _answer: Answer) -> Result<()> {
            Ok(())
        }

        async fn btw(&self, question: String, _record_id: Option<String>) -> Result<BtwRecord> {
            let running = BtwRecord {
                id: "r1".into(),
                question,
                answer: String::new(),
                status: "running".into(),
                error: None,
                follow_ups: Vec::new(),
                updated_at: 1.0,
            };
            if let Some(tx) = self.state.events_tx.locked().as_ref() {
                let _ = tx.send(SessionEvent::BtwRecord(running.clone()));
                let _ = tx.send(SessionEvent::BtwDelta {
                    record_id: "r1".into(),
                    delta: "Because ".into(),
                });
                let _ = tx.send(SessionEvent::BtwDelta {
                    record_id: "r1".into(),
                    delta: "done.".into(),
                });
                let _ = tx.send(SessionEvent::BtwRecord(BtwRecord {
                    answer: "Because done.".into(),
                    status: "complete".into(),
                    updated_at: 2.0,
                    ..running.clone()
                }));
            }
            self.state.ask_entered.notify_one();
            self.state.release_ask.notified().await;
            Ok(running)
        }

        async fn btw_history(&self) -> Result<Vec<BtwRecord>> {
            self.state.release_history.notified().await;
            Ok(self.state.history_records.locked().clone())
        }

        fn harness(&self) -> &'static str {
            "omp"
        }

        fn state(&self) -> SessionState {
            SessionState::Idle
        }

        async fn wait_idle(&self) -> Result<()> {
            Ok(())
        }

        async fn shutdown(&self) -> Result<()> {
            Ok(())
        }
    }

    fn test_app(dir: &std::path::Path, state: MockBtwState) -> Application {
        let store = Store::new(dir.join("sessions"), JournalOptions::default()).unwrap();
        let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
        let app = Application::new(library, dir.to_owned(), "test-node".into());
        app.register_adapter(Arc::new(MockBtwAdapter { state }), &["always-ask"]);
        app
    }

    fn session_root(id: &str, title: &str) -> Draft {
        Draft::insert(NodeId::DOCUMENT, omgui_core::ElementKind::Session, [
            (attr::ID, omgui_core::Value::from(id)),
            (attr::TITLE, title.into()),
            (attr::NODE, "test-node".into()),
            (attr::HARNESS, "omp".into()),
            (attr::CREATED, 1_i64.into()),
        ], "")
    }

    #[test]
    fn recents_follow_user_messages_and_turn_endings_across_reloads() {
        use omgui_core::ElementKind;

        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path(), MockBtwState::new());
        let chat = |id: &str| {
            let journal = app.library().store().create(id).unwrap();
            let mut dom = Dom::new();
            let mut append = move |draft, at| {
                let patch = dom.commit(draft, at).unwrap();
                journal.append(&patch).unwrap();
                patch.node
            };
            let root = append(session_root(id, id), 1);
            let turn = append(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, "running")], ""), 2);
            (turn, append)
        };
        let (a, mut write_a) = chat("a");
        let (b, mut write_b) = chat("b");
        let prompt = |turn| Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "user")], "Continue");
        let assert_newest = |app: &Application, id: &str, updated| {
            let row = app.list().unwrap().remove(0);
            assert_eq!((row.id.as_str(), row.updated), (id, updated));
        };

        write_b(prompt(b), 10);
        assert_newest(&app, "b", 10);
        write_a(prompt(a), 20);
        assert_newest(&app, "a", 20);
        write_b(prompt(b), 30);
        assert_newest(&app, "b", 30);

        let reply = write_a(Draft::insert(a, ElementKind::Message, [(attr::ROLE, "assistant")], "Working"), 40);
        write_a(Draft::append(reply, "..."), 41);
        let call = write_a(Draft::insert(a, ElementKind::Call, [(attr::TOOL, "read")], ""), 42);
        write_a(Draft::set(call, attr::ENDED, 43_i64), 43);
        let job = write_a(Draft::insert(a, ElementKind::Job, [(attr::KIND, "shell")], ""), 44);
        write_a(Draft::set(job, attr::ENDED, 45_i64), 45);
        assert_newest(&app, "b", 30);

        write_a(Draft::set(a, attr::STATUS, "done"), 50);
        write_a(Draft::set(a, attr::ENDED, 50_i64), 50);
        assert_newest(&app, "a", 50);
        write_b(Draft::set(b, attr::STATUS, "done"), 60);
        write_b(Draft::set(b, attr::ENDED, 60_i64), 60);
        assert_newest(&app, "b", 60);
        drop((write_a, write_b, app));
        assert_newest(&test_app(dir.path(), MockBtwState::new()), "b", 60);
    }

    #[test]
    fn cached_rows_and_snapshots_follow_external_append_rewrite_and_damage() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path(), MockBtwState::new());
        let store = app.library().store();
        let journal = store.create("history").unwrap();
        let mut dom = Dom::new();
        let root = dom.commit(session_root("history", "Original"), 1).unwrap();
        journal.append(&root).unwrap();
        assert_eq!(app.list().unwrap()[0].title, "Original");

        let rename = dom.commit(Draft::set(root.node, attr::TITLE, "Appended"), 2).unwrap();
        journal.append(&rename).unwrap();
        assert_eq!(app.list().unwrap()[0].title, "Appended");
        assert_eq!(app.snapshot("history").unwrap().seq(), rename.seq);
        journal.close().unwrap();

        let replacement = Store::new(dir.path().join("other"), JournalOptions::default()).unwrap();
        let other = replacement.create("history").unwrap();
        let mut dom = Dom::new();
        dom.apply(&root).unwrap();
        other.append(&root).unwrap();
        other.append(&dom.commit(Draft::set(root.node, attr::TITLE, "Replaced"), 2).unwrap()).unwrap();
        other.close().unwrap();

        let path = store.root().join("history/journal.loaj");
        let len = std::fs::metadata(&path).unwrap().len();
        let mut bytes = std::fs::read(replacement.root().join("history/journal.loaj")).unwrap();
        assert_eq!(bytes.len() as u64, len, "exercise a rewrite with unchanged length and seq");
        let overwrite = |bytes: &[u8], seconds| {
            std::fs::write(&path, bytes).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(seconds))).unwrap();
        };
        overwrite(&bytes, 10);
        let row = app.list().unwrap().remove(0);
        assert_eq!((row.title.as_str(), row.seq), ("Replaced", rename.seq));
        assert_eq!(app.snapshot("history").unwrap().root().unwrap().str_attr(attr::TITLE), Some("Replaced"));

        let payload = bytes.windows(b"Original".len()).position(|chunk| chunk == b"Original").unwrap();
        bytes[payload] ^= 0xff;
        overwrite(&bytes, 20);
        assert!(app.list().unwrap().is_empty(), "a warm catalog must skip a newly unreadable journal");
        assert_eq!(app.snapshot("history").unwrap_err().code, Errc::Corrupt);
    }

    #[tokio::test]
    async fn cached_row_clears_working_when_binding_disappears_without_a_patch() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path(), MockBtwState::new());
        app.start("omp", SessionConfig {
            session_id: "active".into(),
            cwd: dir.path().to_owned(),
            ..Default::default()
        }).await.unwrap();
        let idle = app.list().unwrap().remove(0);
        assert!(idle.bound && !idle.working);

        let live = app.library().live("active").unwrap();
        let root = live.writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = live.writer.commit(Draft::insert(root, omgui_core::ElementKind::Turn, [
            (attr::STATUS, "running"),
        ], "")).unwrap();
        let busy = app.list().unwrap().remove(0);
        assert_eq!((busy.bound, busy.working, busy.seq), (true, true, turn.seq));

        app.unbind_closed("active").await;
        let history = app.list().unwrap().remove(0);
        assert_eq!((history.bound, history.working, history.seq), (false, false, busy.seq));
        app.close("active", false).await.unwrap();
    }

    #[test]
    fn cold_tree_keeps_fork_points_and_legacy_delegation_during_external_writes() {
        use omgui_contracts_base::session_tree::SessionTreeRowKind;
        use omgui_core::ElementKind;

        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path(), MockBtwState::new());
        let library = app.library();
        let parent = library.create("parent").unwrap();
        let root = parent.writer.commit(session_root("parent", "Parent")).unwrap();
        let turn = parent.writer.commit(Draft::insert(root.node, ElementKind::Turn, std::iter::empty::<(&str, &str)>(), "")).unwrap();
        let prompt = parent.writer.commit(Draft::insert(turn.node, ElementKind::Message, [(attr::ROLE, "user")], "Before the fork")).unwrap();
        library.fork("parent", prompt.seq, "fork").unwrap();
        library.close("fork").unwrap();
        library.close("parent").unwrap();

        let delegated = library.create("delegated").unwrap();
        let delegated_root = delegated.writer.commit(session_root("delegated", "Legacy agent")).unwrap().node;
        delegated.writer.commit(Draft::set(delegated_root, attr::PARENT_SESSION, "parent")).unwrap();
        delegated.writer.commit(Draft::set(delegated_root, attr::DELEGATED_ACCESS, "read-only")).unwrap();
        delegated.writer.with_dom(|dom| delegated.journal.write_snapshot(dom)).unwrap();
        library.close("delegated").unwrap();

        let external = library.store().open("parent").unwrap();
        let snap = app.session_tree("fork", str::to_owned).unwrap();
        let point = snap.rows.iter().find(|row| row.kind == SessionTreeRowKind::ForkPoint).unwrap();
        assert_eq!((point.seq, point.turn_node_id, point.label.as_str()), (Some(turn.seq), Some(turn.node.0), "Before the fork"));
        assert!(snap.rows.iter().any(|row| row.session_id == "delegated" && row.delegated && row.depth == 1));
        let sessions = app.list().unwrap();
        assert!(sessions.iter().any(|row| row.id == "delegated" && row.delegated));
        assert!(sessions.iter().any(|row| row.id == "fork" && !row.delegated));

        let delegated = library.store().open("delegated").unwrap();
        let mut dom = delegated.load().unwrap();
        delegated.append(&dom.commit(Draft::clear(delegated_root, attr::PARENT_SESSION), 3).unwrap()).unwrap();
        let changed = app.session_tree("fork", str::to_owned).unwrap();
        assert!(!changed.rows.iter().any(|row| row.session_id == "delegated"));
        external.close().unwrap();
    }

    #[tokio::test]
    async fn completion_before_ask_continuation_keeps_event_stream_answer() {
        let dir = tempfile::tempdir().unwrap();
        let state = MockBtwState::new();
        state.release_history.notify_one();
        let app = test_app(dir.path(), state.clone());
        app.start(
            "omp",
            SessionConfig {
                session_id: "s1".into(),
                cwd: dir.path().to_owned(),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let ask_app = app.clone();
        let ask = tokio::spawn(async move { ask_app.btw_ask("s1", "why?".into(), None).await });
        state.ask_entered.notified().await;

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snap = app.btw_snapshot("s1").unwrap();
                if snap
                    .records
                    .first()
                    .is_some_and(|r| r.status == "complete" && r.answer == "Because done.")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("event stream completion should land before btw_ask continues");

        state.release_ask.notify_one();
        let returned = ask.await.unwrap().unwrap();
        assert_eq!(returned.status, "complete");
        assert_eq!(returned.answer, "Because done.");

        let final_snap = app.btw_snapshot("s1").unwrap();
        assert!(!final_snap.running);
        assert_eq!(final_snap.records.len(), 1);
        assert_eq!(final_snap.records[0].status, "complete");
        assert_eq!(final_snap.records[0].answer, "Because done.");
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn btw_observer_drains_events_while_history_runs_and_merges() {
        let dir = tempfile::tempdir().unwrap();
        let state = MockBtwState::new();
        *state.history_records.locked() = vec![
            BtwRecord {
                id: "r-live".into(),
                question: "live".into(),
                answer: String::new(),
                status: "running".into(),
                error: None,
                follow_ups: Vec::new(),
                updated_at: 1.0,
            },
            BtwRecord {
                id: "r-old".into(),
                question: "old".into(),
                answer: "old answer".into(),
                status: "complete".into(),
                error: None,
                follow_ups: Vec::new(),
                updated_at: 0.5,
            },
        ];
        let app = test_app(dir.path(), state.clone());
        app.start(
            "omp",
            SessionConfig {
                session_id: "s1".into(),
                cwd: dir.path().to_owned(),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        {
            let tx = state.events_tx.locked();
            let tx = tx.as_ref().unwrap();
            tx.send(SessionEvent::BtwRecord(BtwRecord {
                id: "r-live".into(),
                question: "live".into(),
                answer: "streamed answer".into(),
                status: "complete".into(),
                error: None,
                follow_ups: Vec::new(),
                updated_at: 2.0,
            }))
            .unwrap();
        }

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snap = app.btw_snapshot("s1").unwrap();
                if snap
                    .records
                    .first()
                    .is_some_and(|r| r.id == "r-live" && r.answer == "streamed answer")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("events should drain while btw_history is still pending");

        state.release_history.notify_one();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snap = app.btw_snapshot("s1").unwrap();
                if snap.records.iter().any(|r| r.id == "r-old") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("history records should merge once btw_history completes");

        let snap = app.btw_snapshot("s1").unwrap();
        let live = snap.records.iter().find(|r| r.id == "r-live").unwrap();
        assert_eq!(live.status, "complete");
        assert_eq!(live.answer, "streamed answer");
        app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn failed_and_cancelled_launches_clear_starting_btw() {
        let dir = tempfile::tempdir().unwrap();
        let state = MockBtwState::new();
        *state.fail_start.locked() = Some(Error::new(Errc::Unsupported, "launch failed"));
        let app = test_app(dir.path(), state.clone());
        let err = app
            .start(
                "omp",
                SessionConfig {
                    session_id: "s-fail".into(),
                    cwd: dir.path().to_owned(),
                    ..Default::default()
                },
            )
            .await
            .err()
            .unwrap();
        assert_eq!(err.code, Errc::Unsupported);
        assert!(
            state.events_tx.locked().as_ref().unwrap().is_closed(),
            "failed launch must drop staged starting_btw receiver"
        );

        let gate = Arc::new(Notify::new());
        *state.hang_start.locked() = Some(Arc::clone(&gate));
        *state.events_tx.locked() = None;
        let cancel_app = app.clone();
        let cwd = dir.path().to_owned();
        let handle = tokio::spawn(async move {
            cancel_app
                .start(
                    "omp",
                    SessionConfig {
                        session_id: "s-cancel".into(),
                        cwd,
                        ..Default::default()
                    },
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if state.events_tx.locked().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("start staged btw channel");
        handle.abort();
        let _ = handle.await;
        assert!(
            state.events_tx.locked().as_ref().unwrap().is_closed(),
            "cancelled launch must drop staged starting_btw receiver"
        );
        app.shutdown().await.unwrap();
    }
}
