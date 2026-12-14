use super::*;
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Prompt, SessionConfig};
use omgui_core::{Draft, PatchSink, Value};
use omgui_harness::testing::ScriptedAdapter;
use omgui_session::library::Library;
use tempfile::TempDir;

const SESSION: &str = "decisions";

struct LocalOnly;

impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        Err(Error::new(Errc::PermissionDenied, "local only"))
    }
}

struct TestSession {
    app: Application,
    directory: TempDir,
}

impl TestSession {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::new(directory.path().join("sessions"), JournalOptions::default()).unwrap();
        let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
        let app = Application::new(library, directory.path().to_owned(), "test-node".into());
        let adapter = ScriptedAdapter::new("omp").with_delegation_access(&[AccessLevel::Ask]);
        app.register_adapter(Arc::new(adapter), &["always-ask"]);
        Self { app, directory }
    }

    async fn start(&self) -> (Arc<dyn HarnessSession>, Arc<SessionWriter>, NodeId) {
        self.start_with_access(None).await
    }

    async fn start_with_access(&self, access: Option<AccessLevel>) -> (Arc<dyn HarnessSession>, Arc<SessionWriter>, NodeId) {
        let running = self.app.start("omp", SessionConfig {
            session_id: SESSION.into(), cwd: self.directory.path().into(), approval_mode: Some("always-ask".into()),
            delegated_access: access, ..Default::default()
        }).await.unwrap();
        self.app.send(SESSION, Prompt { text: "ask".into(), ..Default::default() }).await.unwrap();
        let writer = self.app.library().live(SESSION).unwrap().writer;
        let id = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).unwrap().id);
        (running, writer, id)
    }
}

fn policy(value: &str) -> UnattendedSettings {
    UnattendedSettings { approval: Some(DecisionDefault { timeout_secs: 0, answer: value.into(), reason: None }), ..Default::default() }
}

fn reply(value: &str) -> Answer { Answer { values: vec![value.into()], ..Default::default() } }

fn recorded_answer(writer: &SessionWriter, id: NodeId) -> Vec<String> {
    writer.with_dom(|dom| dom.get(id).unwrap().attr(attr::ANSWER).into_iter().flat_map(Value::str_items).map(str::to_owned).collect())
}

fn armed_token(app: &Application, id: NodeId) -> Option<u64> {
    let state = app.0.decisions.state.locked();
    match &state.sessions[SESSION].entries.get(&id)?.phase {
        Phase::Armed { token, .. } => Some(*token),
        _ => None,
    }
}

// Take the real armed token before yielding to the spawned timer; the dispatch below still
// runs through the binding lane, answer mutex, live journal, and adapter.
fn take_timeout(app: &Application, id: NodeId) -> DispatchClaim {
    app.claim_timeout(SESSION, id, armed_token(app, id).expect("the decision has no armed timeout")).unwrap()
}

async fn observed(feed: &mut tokio::sync::broadcast::Receiver<crate::AppEvent>, through: u64) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match feed.recv().await.unwrap() {
                crate::AppEvent::Journal { session, seq } if session == SESSION && seq >= through => break,
                crate::AppEvent::Problem { session, message } if session == SESSION => panic!("{message}"),
                _ => {}
            }
        }
    }).await.expect("the decision observer did not publish the journal revision");
}

#[tokio::test]
async fn removing_a_decision_disarms_its_timeout_without_eclipsing_a_batch_insertion() {
    use omgui_core::ElementKind;
    let test = TestSession::new();
    let mut feed = test.app.subscribe();
    let (_, writer, id) = test.start().await;
    observed(&mut feed, writer.seq()).await;
    let mut delayed = policy(answer::DENY);
    delayed.approval.as_mut().unwrap().timeout_secs = 600;
    test.app.set_unattended(delayed);
    let stale = armed_token(&test.app, id).expect("the original approval should have a timer");
    let turn = writer.with_dom(|dom| dom.get(id).unwrap().parent);
    let msg = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, "assistant")], "unrelated")).unwrap().node;
    let removed = writer.commit(Draft::remove(id)).unwrap();
    observed(&mut feed, removed.seq).await;
    assert!(test.app.claim_timeout(SESSION, id, stale).is_none());

    // The watch is empty. A removal must not eclipse an approval inserted in the same transaction.
    writer.commit_batch_if_revision(writer.seq(), [
        Draft::remove(msg),
        Draft::insert(turn, ElementKind::Decision, [
            (attr::KIND, Value::from(DecisionKind::Approval)),
            (attr::STATUS, DecisionStatus::Waiting.into()),
            (attr::TIMEOUT_MS, 0_i64.into()),
            (attr::DEFAULT, Value::List(vec![answer::DENY.into()])),
        ], "next"),
    ]).unwrap();
    let next = writer.with_dom(|dom| dom.waiting_decisions().next().unwrap().id);
    observed(&mut feed, writer.seq() + 1).await;
    assert_eq!(recorded_answer(&writer, next), [answer::DENY]);
    writer.with_dom(|dom| assert_eq!(dom.get(next).unwrap().str_attr(attr::BY), Some(TIMEOUT_BY)));
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_queued_allow_cannot_survive_a_policy_change_or_disable() {
    for replacement in [policy(answer::DENY), UnattendedSettings::default()] {
        let enabled = replacement.approval.is_some();
        let test = TestSession::new();
        let (_, writer, id) = test.start().await;
        test.app.set_unattended(policy(answer::ALLOW_ONCE));
        let mut stale = take_timeout(&test.app, id);
        test.app.set_unattended(replacement);
        assert_eq!(test.app.dispatch_answer(SESSION, &mut stale).await.unwrap_err().code, Errc::Conflict);
        drop(stale);
        assert!(recorded_answer(&writer, id).is_empty());
        if enabled {
            let mut current = take_timeout(&test.app, id);
            test.app.dispatch_answer(SESSION, &mut current).await.unwrap();
            assert_eq!(recorded_answer(&writer, id), [answer::DENY]);
        } else {
            test.app.answer(SESSION, id, reply(answer::DENY)).await.unwrap();
            assert_eq!(recorded_answer(&writer, id), [answer::DENY]);
        }
        test.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_queued_timeout_obeys_the_live_default_and_deadline() {
    for extend_deadline in [false, true] {
        let test = TestSession::new();
        let (running, writer, id) = test.start().await;
        let now = omgui_util::time::now_ms();
        writer.commit(Draft::set(id, attr::CREATED, now - 1_000)).unwrap();
        writer.commit(Draft::set(id, attr::TIMEOUT_MS, 100_i64)).unwrap();
        writer.commit(Draft::set(id, attr::DEFAULT, Value::List(vec![answer::ALLOW_ONCE.into()]))).unwrap();
        let origin = test.app.decision_origin(SESSION, Some(&running), Some(&writer)).unwrap();
        test.app.rescan_decisions(SESSION, &origin);
        let mut queued = take_timeout(&test.app, id);
        if extend_deadline {
            writer.commit(Draft::set(id, attr::TIMEOUT_MS, 600_000_i64)).unwrap();
            assert_eq!(test.app.dispatch_answer(SESSION, &mut queued).await.unwrap_err().code, Errc::Conflict);
            assert!(recorded_answer(&writer, id).is_empty());
        } else {
            writer.commit(Draft::set(id, attr::DEFAULT, Value::List(vec![answer::DENY.into()]))).unwrap();
            test.app.dispatch_answer(SESSION, &mut queued).await.unwrap();
            assert_eq!(recorded_answer(&writer, id), [answer::DENY]);
        }
        drop(queued);
        test.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_queued_allow_cannot_cross_a_new_delegated_ceiling_but_deny_can() {
    let test = TestSession::new();
    let (_, writer, id) = test.start().await;
    test.app.set_unattended(policy(answer::ALLOW_SESSION));
    let mut queued = take_timeout(&test.app, id);
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, "ask")).unwrap();
    assert_eq!(test.app.dispatch_answer(SESSION, &mut queued).await.unwrap_err().code, Errc::Conflict);
    drop(queued);
    assert!(recorded_answer(&writer, id).is_empty());
    test.app.set_unattended(policy(answer::DENY));
    let mut denial = take_timeout(&test.app, id);
    test.app.dispatch_answer(SESSION, &mut denial).await.unwrap();
    assert_eq!(recorded_answer(&writer, id), [answer::DENY]);
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_late_rescan_and_cleanup_cannot_displace_a_replacement_watch() {
    let test = TestSession::new();
    let (old, old_writer, old_id) = test.start().await;
    let origin = test.app.decision_origin(SESSION, Some(&old), Some(&old_writer)).unwrap();
    test.app.close(SESSION, true).await.unwrap();
    let (new, writer, id) = test.start().await;
    assert_eq!(id, old_id);
    test.app.rescan_decisions(SESSION, &origin);
    test.app.forget_decisions(SESSION, &origin);
    test.app.answer_bound(SESSION, &new, id, reply(answer::DENY)).await.unwrap();
    assert_eq!(recorded_answer(&writer, id), [answer::DENY]);
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelling_a_claim_blocked_before_dispatch_allows_a_new_answer() {
    let test = TestSession::new();
    let (running, writer, id) = test.start().await;
    let slot = test.app.slot(SESSION).unwrap();
    let lane = slot.lane.write().await;
    let mut queued = Box::pin(test.app.answer_bound(SESSION, &running, id, reply(answer::ALLOW_ONCE)));
    assert!(futures::poll!(&mut queued).is_pending());
    assert_eq!(test.app.answer(SESSION, id, reply(answer::DENY)).await.unwrap_err().code, Errc::Busy);
    drop(queued);
    drop(lane);
    test.app.answer(SESSION, id, reply(answer::DENY)).await.unwrap();
    assert_eq!(recorded_answer(&writer, id), [answer::DENY]);
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_direct_ask_launch_keeps_its_deny_only_ceiling_and_persists_it() {
    let test = TestSession::new();
    let (_, writer, id) = test.start_with_access(Some(AccessLevel::Ask)).await;
    test.app.set_unattended(policy(answer::ALLOW_ONCE));
    assert!(armed_token(&test.app, id).is_none(), "a directly launched Ask session must not time out to allow");
    test.app.set_unattended(policy(answer::DENY));
    let mut denial = take_timeout(&test.app, id);
    test.app.dispatch_answer(SESSION, &mut denial).await.unwrap();
    assert_eq!(recorded_answer(&writer, id), [answer::DENY]);
    test.app.close(SESSION, false).await.unwrap();
    let reopened = test.app.open_session(SESSION).unwrap();
    assert_eq!(reopened.dom.root().unwrap().str_attr(attr::DELEGATED_ACCESS), Some("ask"));
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn plan_refuses_the_live_approval_after_waiting_for_admission() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use omgui_core::{Op, SessionMode};

    for change in ["title", "body", "cancel", "retire", "settle", "normal"] {
        let test = TestSession::new();
        let app = &test.app;
        let mut feed = app.subscribe();
        let running = app.start("omp", SessionConfig {
            session_id: SESSION.into(), cwd: test.directory.path().into(), approval_mode: Some("always-ask".into()),
            mode: Some(SessionMode::Plan), ..Default::default()
        }).await.unwrap();
        let writer = app.library().live(SESSION).unwrap().writer;
        let wait = Duration::from_secs(2);
        observed(&mut feed, writer.seq()).await;
        let slot = app.slot(SESSION).unwrap();
        let lane = slot.lane.write().await;
        running.send(Prompt { text: "ask".into(), ..Default::default() }).await.unwrap();
        let (id, root) = writer.with_dom(|dom| (
            dom.waiting_decisions().find(|n| n.is_waiting_approval()).unwrap().id,
            dom.root().unwrap().id,
        ));
        tokio::time::timeout(wait, async {
            while !app.0.decisions.state.locked().sessions[SESSION].entries.get(&id).is_some_and(|e| matches!(e.phase, Phase::Claimed { .. })) {
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        let answers = Arc::new(AtomicUsize::new(0));
        let acknowledged = answers.clone();
        writer.track(
            |_, patch| matches!(&patch.op, Op::Set { name, .. } if name == attr::ANSWER).then_some(patch.node),
            move |_, _, patches| {
                for (_, node) in patches {
                    if *node == id { acknowledged.fetch_add(1, Ordering::Relaxed); }
                }
            },
        );
        match change {
            "title" => { writer.commit(Draft::set(id, attr::TITLE, "updated")).unwrap(); }
            "body" => { writer.commit(Draft::append(id, " updated")).unwrap(); }
            _ => {}
        }
        let close = (change == "cancel").then(|| app.request_close(SESSION).unwrap());
        let retiring = (change == "retire").then(|| app.retire(SESSION, &running).unwrap());
        if change == "settle" { writer.commit(Draft::set(id, attr::STATUS, DecisionStatus::Cancelled)).unwrap(); }
        if change == "normal" { writer.commit(Draft::set(root, attr::MODE, SessionMode::Normal)).unwrap(); }
        let through = writer.seq();
        let deny = matches!(change, "title" | "body" | "cancel");
        drop(lane);
        if let Some(close) = close {
            tokio::task::yield_now().await;
            assert!(recorded_answer(&writer, id).is_empty());
            drop(close);
        }
        if let Some(retiring) = retiring {
            retiring.await.unwrap();
        } else {
            // A cancelled reservation can publish the original revision before retrying the denial.
            observed(&mut feed, through + u64::from(deny)).await;
        }
        assert_eq!(answers.load(Ordering::Relaxed), usize::from(deny), "{change}");
        if deny {
            assert_eq!(recorded_answer(&writer, id), [answer::DENY]);
            assert!(writer.with_dom(|dom| dom.get(id).unwrap().str_attr(attr::BY) == Some("plan-mode")));
        }
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn abandonment_after_the_dispatch_boundary_does_not_retry() {
    let test = TestSession::new();
    let (running, writer, id) = test.start().await;
    let mut claim = test.app.claim_answer(SESSION, Some(&running), Some(&writer), id, reply(answer::ALLOW_ONCE)).unwrap();
    let origin = claim.origin.clone();
    assert_eq!(test.app.deny_for_plan(SESSION, &origin, id).await.unwrap_err().code, Errc::Busy);
    // The owner might have received this answer even though a cancelled caller never received its result.
    writer.with_dom(|dom| claim.begin_dispatch(dom, None)).unwrap();
    drop(claim);
    assert!(test.app.released_denials(SESSION, &origin).is_empty());
    test.app.set_unattended(policy(answer::DENY));
    assert!(armed_token(&test.app, id).is_none(), "an uncertain delivery must not arm another answer");
    assert_eq!(test.app.answer(SESSION, id, reply(answer::DENY)).await.unwrap_err().code, Errc::Busy);
    test.app.shutdown().await.unwrap();
}
