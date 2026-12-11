use std::sync::Arc;
use std::time::Duration;

use omgui_app::{AppEvent, Application, PromptDelivery, PromptMode, QueuedDelivery};
use omgui_bus::NodeKey;
use omgui_contracts_harness::{Answer, DeliveryError, Prompt, SessionConfig};
use omgui_core::{DecisionKind, DecisionStatus, ElementKind, NodeId, SessionMode, TurnStatus, answer, attr};
use omgui_harness::{codex::CodexAdapter, testing::{FakeProcess, ScriptedAdapter}};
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
async fn queue_waits_through_approval_and_drains_in_fifo_order() {
    let (data, app) = application();
    let mut feed = app.subscribe();
    let id = "session";
    app.start("scripted", SessionConfig { session_id: id.into(), cwd: data.path().to_owned(), ..SessionConfig::default() }).await.unwrap();
    app.send(id, prompt("ask")).await.unwrap();
    let decision = waiting(&app, id, DecisionKind::Approval, &mut feed).await;
    let error = app.send_with_mode(id, prompt("do not bypass approval"), Some(PromptMode::Steer { turn: None })).await.unwrap_err();
    assert!(matches!(error, DeliveryError::Rejected(error) if error.code == Errc::Busy && error.msg.contains("pending decision")));

    let PromptDelivery::Queued { receipt: mut first, sequence: active } = app.send_with_mode(id, prompt("ask"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the next approval must wait for the first turn"); };
    let PromptDelivery::Queued { receipt: cancelled, sequence } = app.send_with_mode(id, prompt("ask"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the duplicate must remain independently withdrawable"); };
    let PromptDelivery::Queued { receipt: mut second, .. } = app.send_with_mode(id, prompt("follow up"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the last prompt must wait for both turns"); };
    // Withdrawal removes only the selected submission, even with identical text.
    assert!(app.withdraw_queued_message(id, sequence));
    assert_eq!(cancelled.await.unwrap().unwrap(), QueuedDelivery::Withdrawn);
    assert!(!app.withdraw_queued_message(id, sequence));
    let mut pending = Vec::new();
    app.visit_queued_prompts(id, |_, text, _| pending.push(text.to_owned()));
    assert_eq!(pending, ["ask", "follow up"]);
    assert!(matches!(first.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));
    assert!(matches!(second.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));

    app.answer(id, decision, decide(answer::ALLOW_ONCE)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), first).await.unwrap().unwrap().unwrap();
    let next = waiting(&app, id, DecisionKind::Approval, &mut feed).await;
    assert_ne!(decision, next);
    assert!(!app.withdraw_queued_message(id, active));
    assert!(matches!(second.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));

    app.answer(id, next, decide(answer::ALLOW_ONCE)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), second).await.unwrap().unwrap().unwrap();
    assert_eq!(app.snapshot(id).unwrap().iter().filter(|node| node.is_user_message())
        .map(|node| node.text.as_str()).collect::<Vec<_>>(), ["ask", "ask", "follow up"]);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn active_steer_reaches_native_tool_boundary_before_queued_followup() {
    let (data, app) = application();
    let id = "session";
    let fake = FakeProcess::install(data.path(), r#"< initialize init
> {"id":{{init}},"result":{}}
< initialized
< thread/start thread
> {"id":{{thread}},"result":{"thread":{"id":"thread"}}}
< turn/start first
> {"id":{{first}},"result":{"turn":{"id":"first"}}}
> {"method":"item/started","params":{"turnId":"first","item":{"id":"tool","type":"commandExecution","command":"true"}}}
< turn/steer unsupported
> {"id":{{unsupported}},"error":{"code":-32601,"message":"method not found"}}
< turn/steer accepted
> {"id":{{accepted}},"result":{"turnId":"first"}}
await-file finish-tool
> {"method":"item/completed","params":{"turnId":"first","item":{"id":"tool","type":"commandExecution","command":"true","exitCode":0}}}
> {"method":"item/completed","params":{"turnId":"first","item":{"id":"steer-echo","type":"userMessage","content":[{"type":"text","text":"revise course"}]}}}
> {"method":"item/completed","params":{"turnId":"first","item":{"id":"answer","type":"agentMessage","text":"Steered answer"}}}
await-file finish-turn
> {"method":"turn/completed","params":{"turn":{"id":"first","status":"completed"}}}
< turn/start second
> {"id":{{second}},"result":{"turn":{"id":"second"}}}
await-file finish-followup
> {"method":"turn/completed","params":{"turn":{"id":"second","status":"completed"}}}
"#).unwrap();
    app.register_adapter(Arc::new(CodexAdapter::new("local").with_executable(fake.executable())), &[]);
    let mut feed = app.subscribe();
    let binding = app.start("codex", SessionConfig { session_id: id.into(), cwd: data.path().to_owned(), ..SessionConfig::default() }).await.unwrap();
    app.send(id, prompt("start with a tool")).await.unwrap();
    let tool = journal_node(&app, id, &mut feed, |node| node.kind == ElementKind::Call && node.str_attr(attr::CALL_ID) == Some("tool")).await;
    let turn = app.snapshot(id).unwrap().get(tool).unwrap().parent;
    let mode = Some(PromptMode::Steer { turn: Some(turn) });
    let PromptDelivery::Queued { receipt: mut followup, .. } = app.send_with_mode(id, prompt("after this turn"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("Queue must wait for the running turn"); };

    let rejected = tokio::time::timeout(Duration::from_secs(2), app.send_with_mode(id, prompt("preserve unsupported draft"), mode))
        .await.unwrap().unwrap_err();
    assert!(matches!(rejected, DeliveryError::Rejected(error) if error.code == Errc::Unsupported));
    assert!(!app.snapshot(id).unwrap().iter().any(|node| node.text == "preserve unsupported draft"));
    assert!(matches!(tokio::time::timeout(Duration::from_secs(2), app.send_with_mode(id, prompt("revise course"), mode))
        .await.unwrap().unwrap(), PromptDelivery::Sent));
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.get(tool).unwrap().str_attr(attr::STATUS), Some("running"));
    assert!(dom.children(turn).any(|node| node.is_user_message() && node.text == "revise course"));
    assert!(matches!(followup.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));

    std::fs::write(data.path().join("finish-tool"), "").unwrap();
    journal_node(&app, id, &mut feed, |node| node.text == "Steered answer").await;
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.children(turn).filter(|node| node.is_user_message()).map(|node| node.text.as_str()).collect::<Vec<_>>(), ["start with a tool", "revise course"]);
    assert!(matches!(followup.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)));

    std::fs::write(data.path().join("finish-turn"), "").unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), followup).await.unwrap().unwrap().unwrap(), QueuedDelivery::Sent);
    let stale = app.send_with_mode(id, prompt("must not steer the follow-up"), mode).await.unwrap_err();
    assert!(matches!(stale, DeliveryError::Rejected(error) if error.code == Errc::Conflict));
    std::fs::write(data.path().join("finish-followup"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(2), binding.wait_idle()).await.unwrap().unwrap();
    assert!(matches!(app.send_with_mode(id, prompt("must not start a turn"), mode).await,
        Err(DeliveryError::Rejected(error)) if error.code == Errc::Busy));
    let frames = fake.received();
    let calls: Vec<_> = frames.iter().filter(|frame| frame["method"].as_str().is_some_and(|method| method.starts_with("turn/"))).collect();
    assert_eq!(calls.iter().map(|frame| frame["method"].as_str().unwrap()).collect::<Vec<_>>(), ["turn/start", "turn/steer", "turn/steer", "turn/start"]);
    assert_eq!(calls[2]["params"]["threadId"], "thread");
    assert_eq!(calls[2]["params"]["expectedTurnId"], "first");
    assert_eq!(calls[2]["params"]["input"][0]["text"], "revise course");
    app.shutdown().await.unwrap();
}

async fn journal_node(app: &Application, session: &str, feed: &mut tokio::sync::broadcast::Receiver<AppEvent>,
    select: impl Fn(&omgui_core::Node) -> bool) -> NodeId
{
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(node) = app.snapshot(session).unwrap().iter().find(|node| select(node)) {
                return node.id;
            }
            let _ = feed.recv().await.unwrap();
        }
    }).await.expect("the journal did not publish the expected node")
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
