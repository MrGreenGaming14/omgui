use std::sync::Arc;
use std::time::Duration;

use omgui_app::{AppEvent, Application};
use omgui_bus::NodeKey;
use omgui_contracts_harness::{Answer, Prompt, SessionConfig};
use omgui_core::{DecisionKind, DecisionStatus, ElementKind, NodeId, SessionMode, TurnStatus, answer, attr};
use omgui_harness::testing::ScriptedAdapter;
use tempfile::TempDir;
use omgui_util::error::Errc;

fn application() -> (TempDir, Application) {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().to_owned(), NodeKey([1; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    (data, app)
}

fn decide(value: &str) -> Answer {
    Answer { values: vec![value.into()], by: "operator".into(), ..Answer::default() }
}

fn prompt(text: &str) -> Prompt { Prompt { text: text.into(), ..Prompt::default() } }

async fn waiting(app: &Application, session: &str, kind: DecisionKind, feed: &mut tokio::sync::broadcast::Receiver<AppEvent>) -> NodeId {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let AppEvent::Journal { session: id, .. } = feed.recv().await.unwrap()
                && id == session
                && let Some(node) = app.snapshot(session).unwrap().iter().find(|node| node.is_waiting_decision() && node.str_attr(attr::KIND) == Some(kind.as_str()))
            {
                return node.id;
            }
        }
    }).await.expect("the journal did not publish a waiting decision")
}

#[tokio::test]
async fn approval_survives_close_and_resume_with_the_same_history() {
    let (data, app) = application();
    let mut feed = app.subscribe();
    app.start("scripted", SessionConfig { session_id: "session".into(), cwd: data.path().to_owned(), ..SessionConfig::default() }).await.unwrap();
    app.send("session", prompt("ask")).await.unwrap();
    let decision = waiting(&app, "session", DecisionKind::Approval, &mut feed).await;
    app.answer("session", decision, decide(answer::ALLOW_ONCE)).await.unwrap();
    app.close("session", false).await.unwrap();
    // Read the closed journal after dropping runtime writer state, then reattach it.
    let closed = app.snapshot("session").unwrap();
    assert_eq!(closed.get(decision).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str()));
    assert_eq!(closed.get(decision).unwrap().str_attr(attr::BY), Some("operator"));
    app.resume("session", SessionConfig::default()).await.unwrap();
    app.send("session", prompt("continue after reconnect")).await.unwrap();
    app.shutdown().await.unwrap();
    let snapshot = app.snapshot("session").unwrap();
    assert_eq!(snapshot.iter().filter(|node| node.kind == ElementKind::Turn && node.str_attr(attr::STATUS) == Some(TurnStatus::Done.as_str())).count(), 2);
    assert!(snapshot.iter().any(|node| node.is_user_message() && node.text == "continue after reconnect"));
}

#[tokio::test]
async fn a_dropped_close_request_releases_the_journal_reservation() {
    let (data, app) = application();
    app.start("scripted", SessionConfig { session_id: "session".into(), cwd: data.path().to_owned(), ..SessionConfig::default() }).await.unwrap();
    let close = app.request_close("session").unwrap();
    assert_eq!(app.library().open("session").err().expect("the pending close reserves the journal").code, Errc::Busy);
    drop(close);

    app.open_session("session").unwrap();
    app.send("session", prompt("continue after cancelling close")).await.unwrap();
    app.close("session", false).await.unwrap();
    let saved = app.snapshot("session").unwrap();
    assert!(saved.iter().any(|node| node.is_user_message() && node.text == "continue after cancelling close"));
}

#[tokio::test]
async fn plan_approval_executes_without_a_frontend() {
    let (data, app) = application();
    let mut feed = app.subscribe();
    app.start("scripted", SessionConfig { session_id: "plan".into(), cwd: data.path().to_owned(), mode: Some(SessionMode::Plan), ..SessionConfig::default() }).await.unwrap();
    app.send("plan", prompt("write the plan")).await.unwrap();
    let decision = waiting(&app, "plan", DecisionKind::Plan, &mut feed).await;
    assert!(app.send("plan", prompt("skip the review")).await.is_err());
    app.answer("plan", decision, decide(answer::APPROVE)).await.unwrap();

    let dom = app.snapshot("plan").unwrap();
    assert_eq!(dom.root().unwrap().str_attr(attr::MODE), Some(SessionMode::Normal.as_str()));
    assert_eq!(dom.get(decision).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str()));
    assert!(dom.iter().any(|node| node.is_user_message() && node.text.contains("The user approved this plan. Carry it out now.")));
    assert!(!dom.iter().any(|node| node.text.contains("skip the review")));
    app.shutdown().await.unwrap();
}
