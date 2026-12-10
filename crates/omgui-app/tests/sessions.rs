use std::sync::Arc;
use std::time::Duration;

use omgui_app::{AppEvent, Application, PromptDelivery, PromptMode};
use omgui_bus::NodeKey;
use omgui_contracts_harness::{Answer, DeliveryError, Prompt, SessionConfig};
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
async fn busy_delivery_rejects_unsupported_steer_and_drains_followups_fifo() {
    let (data, app) = application();
    let mut feed = app.subscribe();
    let id = "session";
    app.start("scripted", SessionConfig { session_id: id.into(), cwd: data.path().to_owned(), ..SessionConfig::default() }).await.unwrap();
    assert!(matches!(app.send_with_mode(id, prompt("ask"), Some(PromptMode::Steer)).await.unwrap(), PromptDelivery::Sent));
    let decision = waiting(&app, id, DecisionKind::Approval, &mut feed).await;

    let rejected = app.send_with_mode(id, prompt("must not send"), Some(PromptMode::Steer)).await.unwrap_err();
    assert!(matches!(rejected, DeliveryError::Rejected(error) if error.code == Errc::Unsupported));
    let PromptDelivery::Queued(mut first) = app.send_with_mode(id, prompt("ask"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the next approval must wait for the first turn"); };
    let PromptDelivery::Queued(mut second) = app.send_with_mode(id, prompt("follow up"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the last prompt must wait for both turns"); };
    assert!(matches!(first.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
    assert!(matches!(second.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));

    app.answer(id, decision, decide(answer::ALLOW_ONCE)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), first).await.unwrap().unwrap().unwrap();
    let next = waiting(&app, id, DecisionKind::Approval, &mut feed).await;
    assert_ne!(decision, next);
    assert!(matches!(second.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));

    app.answer(id, next, decide(answer::ALLOW_ONCE)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), second).await.unwrap().unwrap().unwrap();
    assert_eq!(app.snapshot(id).unwrap().iter().filter(|node| node.is_user_message())
        .map(|node| node.text.as_str()).collect::<Vec<_>>(), ["ask", "ask", "follow up"]);
    app.shutdown().await.unwrap();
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
