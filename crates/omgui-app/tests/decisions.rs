use std::sync::Arc;

use omgui_app::Application;
use omgui_app::decision::{Secs, unattended_answer};
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_harness::{Answer, Prompt, SessionConfig};
use omgui_core::{DecisionKind, DecisionStatus, Dom, Draft, ElementKind, NodeId, PatchSink, answer, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_session::decision::{Decision, TIMEOUT_BY};
use omgui_session::library::Library;
use omgui_settings::app::{DecisionDefault, UnattendedSettings};
use omgui_util::error::{Errc, Result, fail};

fn approval() -> Decision {
    Decision {
        id: NodeId(1), kind: DecisionKind::Approval, status: DecisionStatus::Waiting, title: Some("Run?".into()), body: "write files".into(), options: vec!["yes".into(), "no".into()],
        multi: false, answer: Vec::new(), by: None, reason: None, fields: None, default: Vec::new(), timeout_ms: Some(1000), created: None, tool: None, harness: Some("omp".into()),
        target: None, session_scope: None,
    }
}

fn policy(kind: DecisionKind, value: &str) -> UnattendedSettings {
    let default = Some(DecisionDefault { timeout_secs: 60, answer: value.to_owned(), reason: None });
    match kind {
        DecisionKind::Approval => UnattendedSettings { approval: default, ..Default::default() },
        DecisionKind::Question => UnattendedSettings { question: default, ..Default::default() },
        DecisionKind::Plan => UnattendedSettings { plan: default, ..Default::default() },
        DecisionKind::Form => UnattendedSettings { form: default, ..Default::default() },
    }
}

fn values(decision: &Decision, policy: &UnattendedSettings, delegated: bool) -> Option<Vec<String>> {
    unattended_answer(decision, 0, policy, delegated).map(|(_, answer)| answer.values)
}

#[test]
fn unattended_timeouts_never_grant_a_delegated_childs_approval() {
    let approval = approval();
    let configured = |value| policy(DecisionKind::Approval, value);
    assert_eq!(values(&approval, &configured(answer::ALLOW_ONCE), false), Some(vec![answer::ALLOW_ONCE.to_owned()]));
    assert_eq!(values(&approval, &configured(answer::ALLOW_ONCE), true), None, "a delegated child's approval waits for the user");
    assert_eq!(values(&approval, &configured(answer::DENY), true), Some(vec![answer::DENY.to_owned()]), "refusals still apply");
    for (default, permitted) in [(answer::ALLOW_ONCE, false), (answer::ALLOW_SESSION, false), (answer::DENY, true)] {
        let own = Decision { options: vec![answer::ALLOW_SESSION.into()], default: vec![default.into()], ..approval.clone() };
        assert_eq!(values(&own, &configured(answer::DENY), false).unwrap(), [default], "the decision's own default wins over the policy");
        assert_eq!(values(&own, &configured(answer::ALLOW_ONCE), true).is_some(), permitted);
    }
}

#[test]
fn the_decisions_own_timeout_wins_and_the_policy_times_the_rest() {
    let own = Decision { default: vec![answer::DENY.into()], timeout_ms: Some(1500), ..approval() };
    let (at, reply) = unattended_answer(&own, 10_000, &policy(DecisionKind::Approval, answer::ALLOW_ONCE), false).unwrap();
    assert_eq!((at, reply.values.as_slice(), reply.reason, reply.by.as_str()), (11_500, [answer::DENY.to_owned()].as_slice(), None, TIMEOUT_BY));

    let (at, reply) = unattended_answer(&approval(), 10_000, &policy(DecisionKind::Approval, answer::DENY), false).unwrap();
    assert_eq!(at, 70_000, "a decision without its own default waits the policy's timeout");
    assert_eq!(reply.reason.as_deref(), Some("Nobody answered within 1 min"), "a refusal tells the agent why");

    assert!(unattended_answer(&approval(), 0, &UnattendedSettings::default(), false).is_none(), "no policy and no own default waits for someone");
    let answered = Decision { status: DecisionStatus::Answered, ..own };
    assert!(unattended_answer(&answered, 0, &policy(DecisionKind::Approval, answer::DENY), false).is_none());
}

#[test]
fn policy_answers_fit_each_kind() {
    let question = Decision { kind: DecisionKind::Question, options: vec!["Keep".into(), "Drop".into()], timeout_ms: None, ..approval() };
    assert_eq!(values(&question, &policy(DecisionKind::Question, "drop"), false).unwrap(), ["Drop"], "a configured option matches case-insensitively");
    let plan = Decision { kind: DecisionKind::Plan, timeout_ms: None, ..approval() };
    assert_eq!(values(&plan, &policy(DecisionKind::Plan, answer::REJECT), false).unwrap(), [answer::REJECT]);
    assert_eq!(values(&plan, &policy(DecisionKind::Plan, answer::EDIT), false), None, "nobody can edit a plan unattended");
    let form = Decision { kind: DecisionKind::Form, fields: Some(r#"{"properties":{"n":{"type":"integer","default":2},"s":{"type":"string"}}}"#.into()), timeout_ms: None, ..approval() };
    assert_eq!(values(&plan, &policy(DecisionKind::Plan, answer::APPROVE), true), None);
    assert_eq!(values(&plan, &policy(DecisionKind::Plan, answer::REJECT), true).unwrap(), [answer::REJECT]);
    assert_eq!(values(&form, &policy(DecisionKind::Form, r#"{"s":"x"}"#), false).unwrap(), [r#"{"n":2,"s":"x"}"#], "overrides merge into the form's defaults");
}

#[test]
fn timeouts_read_as_minutes_when_whole() {
    assert_eq!([Secs(30), Secs(60), Secs(90), Secs(1800)].map(|s| s.to_string()), ["30 s", "1 min", "90 s", "30 min"]);
}

struct LocalOnly;

impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "local only")
    }
}

#[tokio::test]
async fn a_closing_binding_settles_its_waiting_decision_without_touching_another_binding() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
    let app = Application::new(library, directory.path().to_owned(), "test-node".into());
    app.register_adapter(Arc::new(ScriptedAdapter::new("omp")), &["always-ask"]);
    let start = |name: &'static str| {
        let app = app.clone();
        let cwd = directory.path().to_owned();
        async move {
            app.start("omp", SessionConfig {
                session_id: name.into(), cwd, approval_mode: Some("always-ask".into()), ..Default::default()
            }).await.unwrap();
            app.send(name, Prompt { text: "ask".into(), ..Default::default() }).await.unwrap();
            let writer = app.library().live(name).unwrap().writer;
            writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).unwrap().id)
        }
    };
    let closing = start("exiting").await;
    let live = start("staying").await;

    app.close("exiting", false).await.unwrap();

    let dom = app.snapshot("exiting").unwrap();
    let node = dom.get(closing).unwrap();
    assert_eq!(node.str_attr(attr::STATUS), Some(DecisionStatus::Cancelled.as_str()), "the dead approval is settled, not left waiting");
    assert_eq!(node.str_attr(attr::REASON), Some("omp stopped before this was answered"));
    assert!(app.binding("exiting").is_none(), "the snapshot above is of the closed journal");
    let untouched = app.snapshot("staying").unwrap();
    assert!(untouched.get(live).unwrap().is_waiting_approval(), "another live binding keeps its waiting decision");

    let reply = || Answer { values: vec![answer::ALLOW_ONCE.into()], ..Default::default() };
    assert!(app.answer("exiting", closing, reply()).await.is_err(), "a decision whose binding is gone cannot be answered");
    assert_eq!(app.snapshot("exiting").unwrap().get(closing).unwrap().str_attr(attr::STATUS),
        Some(DecisionStatus::Cancelled.as_str()), "the failed answer left it settled");
    app.answer("staying", live, reply()).await.unwrap();
    app.shutdown().await.unwrap();
}

fn app_in(directory: &tempfile::TempDir) -> (Application, std::path::PathBuf) {
    let store = Store::new(directory.path().join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
    let app = Application::new(library, directory.path().to_owned(), "test-node".into());
    app.register_adapter(Arc::new(ScriptedAdapter::new("omp")), &["always-ask"]);
    (app, directory.path().to_owned())
}

async fn waiting_approval(app: &Application, name: &str) -> NodeId {
    app.send(name, Prompt { text: "ask".into(), ..Default::default() }).await.unwrap();
    let writer = app.library().live(name).unwrap().writer;
    writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).unwrap().id)
}

fn config(name: &str, cwd: std::path::PathBuf) -> SessionConfig {
    SessionConfig { session_id: name.into(), cwd, approval_mode: Some("always-ask".into()), ..Default::default() }
}

#[tokio::test]
async fn a_replacement_binding_keeps_its_own_waiting_decision() {
    let directory = tempfile::tempdir().unwrap();
    let (app, cwd) = app_in(&directory);
    let name = "replaced";
    let running = app.start("omp", config(name, cwd.clone())).await.unwrap();
    let original = waiting_approval(&app, name).await;

    // Retire without awaiting it here: the replacement launch must wait for the settlement inside
    // the retirement, so it can neither start first nor have its own decision cancelled.
    let retirement = app.retire(name, &running).unwrap();
    let replacement = app.resume(name, config(name, cwd)).await.unwrap();
    let replacement_decision = waiting_approval(&app, name).await;
    retirement.await.unwrap();
    assert_ne!(original, replacement_decision);

    let dom = app.snapshot(name).unwrap();
    let settled = dom.get(original).unwrap();
    assert_eq!(settled.str_attr(attr::STATUS), Some(DecisionStatus::Cancelled.as_str()));
    assert_eq!(settled.str_attr(attr::REASON), Some("omp stopped before this was answered"));
    let kept = dom.get(replacement_decision).unwrap();
    assert!(kept.is_waiting_approval(), "the replacement's decision is not the retired binding's");
    assert_eq!(kept.str_attr(attr::REASON), None);
    assert!(Arc::ptr_eq(&app.binding(name).unwrap(), &replacement));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn retiring_does_not_overwrite_an_answer_in_flight() {
    let directory = tempfile::tempdir().unwrap();
    let (app, cwd) = app_in(&directory);
    let reply = || Answer { values: vec![answer::ALLOW_ONCE.into()], by: "owner".into(), ..Default::default() };

    // An answer already delivered is not a waiting decision, so the retirement must leave it alone.
    let answered = "answered";
    let running = app.start("omp", config(answered, cwd.clone())).await.unwrap();
    let decision = waiting_approval(&app, answered).await;
    app.answer(answered, decision, reply()).await.unwrap();
    app.retire(answered, &running).unwrap().await.unwrap();
    let dom = app.snapshot(answered).unwrap();
    let node = dom.get(decision).unwrap();
    assert_eq!(node.str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str()));
    assert_eq!(node.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), [answer::ALLOW_ONCE]);
    assert_eq!(node.str_attr(attr::REASON), None, "a cancellation reason never replaces the answer's");

    // An answer racing the retirement either lands whole or not at all; it is never left answered
    // with a cancellation reason.
    let raced = "raced";
    let running = app.start("omp", config(raced, cwd)).await.unwrap();
    let decision = waiting_approval(&app, raced).await;
    let (answered, retirement) = tokio::join!(app.answer(raced, decision, reply()), app.retire(raced, &running).unwrap());
    retirement.unwrap();
    let dom = app.snapshot(raced).unwrap();
    let node = dom.get(decision).unwrap();
    match node.str_attr(attr::STATUS) {
        Some(status) if status == DecisionStatus::Answered.as_str() => assert_eq!(node.str_attr(attr::REASON), None),
        status => {
            assert_eq!(status, Some(DecisionStatus::Cancelled.as_str()), "a failed answer leaves it settled");
            assert!(answered.is_err());
        }
    }
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_a_binding_leaves_orchestration_decisions_alone() {
    let directory = tempfile::tempdir().unwrap();
    let (app, cwd) = app_in(&directory);
    let name = "mixed";
    app.start("omp", config(name, cwd)).await.unwrap();
    let writer = app.library().live(name).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let card = |request: &str| {
        let attrs: [(&str, omgui_core::Value); 3] = [
            (attr::KIND, DecisionKind::Question.into()),
            (attr::STATUS, DecisionStatus::Waiting.into()),
            (attr::REQUEST_ID, request.into()),
        ];
        writer.commit(Draft::insert(root, ElementKind::Decision, attrs, "body")).unwrap().node
    };
    let incident = card("jam-incident:run:1");
    let delegated = card("loa-question");
    let host = card("remote:7");
    let rpc = card("rpc-approval");

    app.close(name, false).await.unwrap();

    let dom = app.snapshot(name).unwrap();
    for (decision, label) in [(incident, "a Jam incident"), (delegated, "a delegated question"), (host, "a host prompt")] {
        assert!(dom.get(decision).unwrap().is_waiting_decision(), "{label} belongs to another owner");
    }
    let settled = dom.get(rpc).unwrap();
    assert_eq!(settled.str_attr(attr::STATUS), Some(DecisionStatus::Cancelled.as_str()));
    assert_eq!(settled.str_attr(attr::REASON), Some("omp stopped before this was answered"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_queued_answer_and_its_cleanup_cannot_move_to_a_recreated_session() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
    let app = Application::new(library, directory.path().to_owned(), "test-node".into());
    app.register_adapter(Arc::new(ScriptedAdapter::new("omp")), &["always-ask"]);
    let name = "recreated";
    let start = || async {
        let running = app.start("omp", SessionConfig {
            session_id: name.into(), cwd: directory.path().into(), approval_mode: Some("always-ask".into()), ..Default::default()
        }).await.unwrap();
        app.send(name, Prompt { text: "ask".into(), ..Default::default() }).await.unwrap();
        let writer = app.library().live(name).unwrap().writer;
        let decision = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).unwrap().id);
        (running, writer, decision)
    };
    let reply = |value: &str| Answer { values: vec![value.into()], ..Default::default() };
    let (old, old_writer, original) = start().await;
    let stale = app.answer_bound(name, &old, original, reply(answer::ALLOW_ONCE));
    app.close(name, true).await.unwrap();
    let (_, writer, replacement) = start().await;
    assert_eq!(original, replacement, "the replacement contains the same decision ID");
    let current = app.answer_in(name, &writer, replacement, reply(answer::DENY));

    assert_eq!(stale.await.unwrap_err().code, Errc::Conflict);
    assert_eq!(app.answer_in(name, &old_writer, replacement, reply(answer::ALLOW_ONCE)).await.unwrap_err().code, Errc::Closed);
    assert_eq!(app.answer(name, replacement, reply(answer::ALLOW_ONCE)).await.unwrap_err().code, Errc::Busy);
    current.await.unwrap();
    writer.with_dom(|dom| {
        let decision = dom.get(replacement).unwrap();
        assert_eq!(decision.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), [answer::DENY]);
    });
    app.shutdown().await.unwrap();
}
