use std::{path::Path, sync::Arc, time::Duration};

use omgui_app::{Application, TIMEOUT_BY};
use omgui_bus::{Authorize, Event, JournalOptions, NodeKey, Policy, SessionId, Store};
use omgui_contracts_base::tools::{CallCtx, ToolOutput, ToolSpec, call};
use omgui_contracts_harness::{Answer, Prompt, SessionConfig};
use omgui_core::{DecisionKind, DecisionStatus, Dom, Draft, ElementKind, NodeId, PatchSink, Value, answer, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_remote::{AgentSocket, Audit, Endpoint, Host, REMOTE_BASH, RemoteServiceConfig};
use omgui_session::library::Library;
use omgui_settings::app::{DecisionDefault, RemoteHost, UnattendedSettings};
use omgui_util::error::{Errc, Result, fail};
use serde_json::json;

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

fn application(directory: &Path) -> (Application, Vec<ToolSpec>) {
    let store = Store::new(directory.join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly)));
    let app = Application::new(library, directory.to_owned(), "test-node".into());
    app.register_adapter(Arc::new(ScriptedAdapter::new("omp").with_question()), &[]);
    let service = app.configure_ssh(Audit::memory(), RemoteServiceConfig::from_home(directory), None);
    service.hosts().replace_all([Host {
        name: "test".into(),
        entry: RemoteHost {
            host: "test.invalid".into(), user: None, port: None, proxy_jump: None,
            allowed_paths: Vec::new(), read_only: false, commands: true, auto_approve: false,
        },
        target: Endpoint { alias: "test".into(), hostname: "test.invalid".into(), port: 22, user: "test".into(), agent: AgentSocket::Disabled },
        jumps: Vec::new(),
    }]);
    (app, omgui_remote::tools(service))
}

async fn start(app: &Application, directory: &Path, id: &str) {
    app.start("omp", SessionConfig { session_id: id.into(), cwd: directory.into(), ..Default::default() }).await.unwrap();
}

async fn ssh(tools: &[ToolSpec], session: &str) -> ToolOutput {
    call(tools, CallCtx { session_id: session.into(), ..Default::default() }, REMOTE_BASH, json!({"host": "test", "command": "pwd"})).await.unwrap()
}

#[tokio::test]
async fn unattended_ssh_denial_finishes_the_producer_not_the_harness() {
    let directory = tempfile::tempdir().unwrap();
    let (app, tools) = application(directory.path());
    app.set_unattended(UnattendedSettings {
        approval: Some(DecisionDefault { timeout_secs: 0, answer: answer::DENY.into(), reason: Some("operator timed out".into()) }),
        ..Default::default()
    });
    start(&app, directory.path(), "session").await;
    app.send("session", Prompt { text: "Which color?".into(), ..Default::default() }).await.unwrap();
    let writer = app.library().live("session").unwrap().writer;
    let harness_question = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_decision()).unwrap().id);
    let (_, mut patches) = writer.subscribe(Policy::every_patch(64));

    tokio::time::timeout(Duration::from_secs(3), async {
        let reply = ssh(&tools, "session").await;
        assert!(reply.is_error && reply.joined_text().contains("denied by the user: operator timed out"));
        loop {
            assert!(matches!(patches.recv().await, Some(Event::Patch(_))));
            if writer.with_dom(|dom| dom.iter().any(|node| node.str_attr(attr::BY) == Some(TIMEOUT_BY)
                && node.str_attr(attr::STATUS) == Some(DecisionStatus::Answered.as_str())
                && node.attr(attr::ANSWER).is_some_and(|value| value.str_items().eq([answer::DENY]))))
            {
                break;
            }
        }
    }).await.expect("the headless decision times out and resolves the SSH tool");
    assert!(app.pending_host_prompts().is_empty());

    app.answer("session", harness_question, Answer { values: vec!["Blue".into()], ..Default::default() }).await.unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_different_sessions_card_cannot_answer_a_live_ssh_prompt() {
    let directory = tempfile::tempdir().unwrap();
    let (app, tools) = application(directory.path());
    start(&app, directory.path(), "owner").await;
    start(&app, directory.path(), "other").await;
    let owner = app.library().live("owner").unwrap().writer;
    let other = app.library().live("other").unwrap().writer;
    let (_, mut patches) = owner.subscribe(Policy::every_patch(64));
    let call = tokio::spawn(async move { ssh(&tools, "owner").await });
    let (prompt, decision) = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let Some(Event::Patch(_)) = patches.recv().await else { panic!("journal subscription closed"); };
            if let Some((marker, decision)) = owner.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval())
                .map(|node| (node.str_attr(attr::REQUEST_ID).unwrap().to_owned(), node.id)))
            {
                break (marker, decision);
            }
        }
    }).await.expect("the SSH approval card appears without a frontend");
    let root = other.with_dom(|dom| dom.root().unwrap().id);
    let attrs: [(&str, Value); 4] = [
        (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::KIND, DecisionKind::Approval.into()),
        (attr::OPTIONS, vec![answer::ALLOW_ONCE.to_owned()].into()),
        (attr::REQUEST_ID, prompt.into()),
    ];
    let forged: NodeId = other.commit(Draft::insert(root, ElementKind::Decision, attrs, "Copy of an SSH approval")).unwrap().node;
    assert_eq!(forged, decision, "same node number in another session");
    let granted = app.answer("other", forged, Answer { values: vec![answer::ALLOW_ONCE.into()], ..Default::default() }).await;
    assert_eq!(granted.unwrap_err().code, Errc::Rejected);
    other.with_dom(|dom| assert_eq!(dom.get(forged).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Cancelled.as_str())));

    let [pending]: [omgui_remote::PromptView; 1] = app.pending_host_prompts().try_into().expect("the genuine SSH question is still pending");
    app.answer_host_prompt(pending.id, answer::DENY).await.unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(3), call).await.unwrap().unwrap();
    assert!(reply.is_error && reply.joined_text().contains("denied by the user"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn only_the_local_operator_may_answer_a_local_approval_card() {
    let directory = tempfile::tempdir().unwrap();
    let (app, _) = application(directory.path());
    start(&app, directory.path(), "session").await;
    app.send("session", Prompt { text: "Which color?".into(), ..Default::default() }).await.unwrap();
    let writer = app.library().live("session").unwrap().writer;
    let harness_question = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_decision()).unwrap().id);
    let confirm = tokio::spawn({
        let app = app.clone();
        async move { app.confirm_local_operation("session".into(), "Docker: restart container".into(), "api".into()).await }
    });
    let card = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(card) = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).map(|node| node.id)) { break card; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("the local approval card appears");
    assert!(app.local_operator_only("session", card));
    assert!(!app.local_operator_only("session", harness_question), "ordinary questions stay answerable remotely");
    assert!(!app.local_operator_only("other", card));
    let forged = app.answer("session", card, Answer { values: vec![answer::ALLOW_ONCE.into()], by: "peer".into(), ..Default::default() }).await;
    assert_eq!(forged.unwrap_err().code, Errc::PermissionDenied);
    app.answer("session", card, Answer { values: vec![answer::ALLOW_ONCE.into()], ..Default::default() }).await.unwrap();
    assert!(confirm.await.unwrap());
    assert!(!app.local_operator_only("session", card));
    app.shutdown().await.unwrap();
}
