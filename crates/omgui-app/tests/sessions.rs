use std::sync::Arc;
use std::time::Duration;

use omgui_app::Application;
use omgui_harness_api::workspace::{AppEvent, PromptMode, QueuedDelivery};
use omgui_session::workspace::PromptDelivery;
use omgui_bus_api::NodeKey;
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_harness_api::{Answer, Availability, Capabilities, DeliveryError, Feature, ModelSwitch, Prompt};
use omgui_core_api::{DecisionStatus, Dom, ElementKind, PatchSink, SessionMode, TurnStatus, Value, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use omgui_harness_codex::CodexAdapter;
use omgui_harness::testing::{FakeProcess, ScriptedAdapter};
use omgui_util_api::error::{Errc, Result};
use tempfile::TempDir;

#[tokio::test]
async fn omp_and_omp2_share_concurrent_version_probes() {
    use omgui_harness_omp::{OmpAdapter, OmpAdapterConfig};
    let dir = tempfile::tempdir().unwrap();
    let script = r#"< set_dom_subscription sub
> {"type":"response","id":{{sub}},"success":true}
< get_state st
> {"type":"response","id":{{st}},"success":true,"data":{"sessionId":"native-7"}}
"#;
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    std::fs::write(dir.path().join("help"), r#"
  --no-tools    Allow only the built-in tools named in --tools; load no MCP,
                LSP, extensions, custom tools or memory
  --approval-mode=<value>    Override tools.approvalMode for this session (always-ask|always-ask-cached|write|yolo)
  --no-extensions    Disable extension discovery
"#).unwrap();
    std::fs::write(dir.path().join("version"), "19.5.0\n").unwrap();
    let count = dir.path().join("version-count");
    std::fs::write(&count, "").unwrap();
    let harness = fake.executable().display();
    #[cfg(windows)]
    let wrapper = dir.path().join("wrap.cmd");
    #[cfg(not(windows))]
    let wrapper = dir.path().join("wrap");
    #[cfg(windows)]
    std::fs::write(&wrapper, format!("@echo off\r\nif \"%~1\"==\"--version\" echo x>>\"{}\"\r\n\"{}\" %*\r\n", count.display(), harness)).unwrap();
    #[cfg(not(windows))]
    omgui_exec::exec::write_executable(&wrapper, format!("#!/bin/sh\ncase \"$1\" in --version) printf x >> \"{}\" ;; esac\nexec \"{}\" \"$@\"\n", count.display(), harness)).unwrap();
    let omp = OmpAdapter::new(OmpAdapterConfig { executable: wrapper.clone(), ..OmpAdapterConfig::new("owner", dir.path().join("state")) });
    let omp2 = omgui_engine::EngineAdapter::new(&omgui_harness_omp2::DIALECT, wrapper);
    let (omp_ready, omp2_ready) = futures::join!(omp.availability(), omp2.availability());
    assert!(omp_ready.is_ready(), "{omp_ready:?}");
    assert!(omp2_ready.is_ready(), "{omp2_ready:?}");
    let probes = std::fs::read(count).unwrap().iter().filter(|&&byte| byte == b'x').count();
    assert_eq!(probes, 1, "OMP and OMP² share one concurrent version probe");
}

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
                && let Some(node) = app.snapshot(session).unwrap().iter().find(|node| node.is_waiting_decision() && node.str_attr(attr::KIND) == Some(kind.into()))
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
    assert!(matches!(error, DeliveryError::Rejected(error) if error.code == Errc::Busy && error.message.contains("pending decision")));

    let PromptDelivery::Queued { receipt: mut first, sequence: active } = app.send_with_mode(id, prompt("ask"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the next approval must wait for the first turn"); };
    let PromptDelivery::Queued { receipt: cancelled, sequence } = app.send_with_mode(id, prompt("ask"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the duplicate must remain independently withdrawable"); };
    let PromptDelivery::Queued { receipt: mut second, .. } = app.send_with_mode(id, prompt("follow up"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the last prompt must wait for both turns"); };
    assert!(app.withdraw_queued_message(id, sequence));
    assert_eq!(cancelled.await.unwrap().unwrap(), QueuedDelivery::Withdrawn);
    assert!(!app.withdraw_queued_message(id, sequence));
    let mut pending = Vec::new();
    app.visit_queued_prompts(id, |_, prompt| pending.push(prompt.text.clone()));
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
    select: impl Fn(&omgui_core_api::Node) -> bool) -> NodeId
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
async fn a_direct_binding_publishes_before_registration_and_wakes_its_queue_afterwards() {
    let (data, app) = application();
    let id = "external";
    let writer = app.library().create(id).unwrap().writer;
    let adapter = ScriptedAdapter::new("external");
    let config = SessionConfig { session_id: id.into(), cwd: data.path().into(), ..Default::default() };
    let running = adapter.start(config, writer.clone()).await.unwrap();
    let mut feed = app.subscribe();
    let seed = writer.seq();
    app.bind(id, Arc::from(running)).unwrap();
    let close = app.request_close(id).unwrap();
    tokio::task::yield_now().await;
    assert!(app.binding(id).is_none());
    drop(close);
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(omgui_core_api::Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap();
    assert_eq!(feed.recv().await.unwrap(), AppEvent::Bound { session: id.into() });
    for seq in [seed, turn.seq] {
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), feed.recv()).await.unwrap().unwrap(),
            AppEvent::Journal { session: id.into(), seq });
    }
    let refused = app.send_with_mode(id, prompt("too early"), Some(PromptMode::Queue)).await.unwrap_err();
    assert!(matches!(refused, DeliveryError::Rejected(error) if error.code == Errc::Unsupported));
    app.register_adapter(Arc::new(adapter.clone()), &[]);
    let PromptDelivery::Queued { receipt, .. } = app.send_with_mode(id, prompt("after"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the open journal turn must hold the prompt") };
    tokio::task::yield_now().await;
    writer.commit(omgui_core_api::Draft::set(turn.node, attr::STATUS, TurnStatus::Done)).unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), receipt).await.unwrap().unwrap().unwrap(), QueuedDelivery::Sent);
    assert_eq!(adapter.seen().prompts, ["after"]);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_retired_observer_cannot_publish_over_a_replacement_on_the_same_writer() {
    use omgui_core_api::Draft;
    let (data, app) = application();
    let id = "rebound";
    let config = SessionConfig { session_id: id.into(), cwd: data.path().into(), ..Default::default() };
    let first = app.start("scripted", config.clone()).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    tokio::task::yield_now().await;
    let close = app.request_close(id).unwrap();
    writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
    tokio::task::yield_now().await;
    let retiring = app.retire(id, &first).unwrap();
    drop(close);
    let seed = writer.commit(Draft::set(root, attr::MODEL, "new")).unwrap().seq;
    let next = ScriptedAdapter::new("scripted").resume(config, &writer.with_dom(Dom::clone), writer.clone()).await.unwrap();
    let mut feed = app.subscribe();
    app.bind(id, Arc::from(next)).unwrap();
    assert_eq!(feed.recv().await.unwrap(), AppEvent::Bound { session: id.into() });
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), feed.recv()).await.unwrap().unwrap(),
        AppEvent::Journal { session: id.into(), seq: seed });
    let removed = writer.commit(Draft::remove(turn)).unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(2), feed.recv()).await.unwrap().unwrap(),
        AppEvent::Journal { session: id.into(), seq: removed.seq });
    retiring.await.unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn deferred_retirement_settles_only_its_own_requests_on_a_shared_writer() {
    let (data, app) = application();
    let id = "direct-replacement";
    let config = SessionConfig { session_id: id.into(), cwd: data.path().into(), ..Default::default() };
    let first = app.start("scripted", config.clone()).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    app.send(id, prompt("ask")).await.unwrap();
    let old = writer.with_dom(|dom| dom.iter().find(|node| node.is_waiting_approval()).unwrap().id);
    let retiring = app.retire(id, &first).unwrap();
    let next = ScriptedAdapter::new("scripted").resume(config, &writer.with_dom(Dom::clone), writer.clone()).await.unwrap();
    next.send(prompt("ask")).await.unwrap();
    app.bind(id, Arc::from(next)).unwrap();
    assert_eq!(first.send(prompt("ask")).await.unwrap_err().code, Errc::Closed);
    let new = writer.with_dom(|dom| dom.iter().find(|node| node.id != old && node.is_waiting_approval()).unwrap().id);
    assert_eq!(app.answer(id, old, decide(answer::ALLOW_ONCE)).await.unwrap_err().code, Errc::Conflict);
    retiring.await.unwrap();
    writer.with_dom(|dom| {
        assert_eq!(dom.get(old).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Cancelled.as_str()));
        assert!(dom.get(new).unwrap().is_waiting_approval());
        assert_eq!(dom.get(new).unwrap().str_attr(attr::REASON), None);
    });
    app.answer(id, new, decide(answer::DENY)).await.unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn retiring_a_busy_binding_rejects_queued_input_before_rebinding() {
    let (data, app) = application();
    let id = "retiring";
    let config = SessionConfig { session_id: id.into(), cwd: data.path().into(), ..Default::default() };
    let running = app.start("scripted", config.clone()).await.unwrap();
    app.send(id, prompt("ask")).await.unwrap();
    let PromptDelivery::Queued { receipt, .. } = app.send_with_mode(id, prompt("old queue"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("a waiting turn must not accept the queued message") };
    tokio::task::yield_now().await;
    let retiring = app.retire(id, &running).unwrap();
    app.resume(id, config).await.unwrap();
    retiring.await.unwrap();
    assert!(matches!(receipt.await.unwrap(), Err(DeliveryError::Rejected(error)) if error.code == Errc::Closed));
    assert!(!app.snapshot(id).unwrap().iter().any(|node| node.text == "old queue"));
    app.shutdown().await.unwrap();
}

struct ReserveOnPlan {
    inner: Box<dyn HarnessSession>,
    sink: Arc<dyn PatchSink>,
    reserve: Arc<dyn Fn() + Send + Sync>,
}

#[async_trait::async_trait]
impl HarnessSession for ReserveOnPlan {
    fn harness(&self) -> &'static str { self.inner.harness() }
    fn plan_only(&self) -> bool { self.inner.plan_only() }
    fn state(&self) -> omgui_harness_api::SessionState { self.inner.state() }
    async fn wait_idle(&self) -> Result<()> { self.inner.wait_idle().await }
    async fn shutdown(&self) -> Result<()> { self.inner.shutdown().await }
    async fn interrupt(&self) -> Result<()> { self.inner.interrupt().await }
    async fn send(&self, prompt: Prompt) -> Result<()> { self.inner.send(prompt).await }
    fn effective_approval_mode(&self) -> Option<String> {
        if !self.plan_only() { (self.reserve)(); }
        self.inner.effective_approval_mode()
    }
    async fn answer(&self, decision: NodeId, answer: Answer) -> Result<()> {
        assert_eq!(answer.values, [answer::DENY]);
        if answer.by == "operator" { tokio::task::yield_now().await; }
        (self.reserve)();
        omgui_core_api::writer::DomWriter::new(&*self.sink).answer(decision, answer.values, &answer.by, answer.reason.as_deref())?;
        Ok(())
    }
}

async fn start_with_close(app: &Application, adapter: ScriptedAdapter, config: SessionConfig)
    -> (Arc<dyn HarnessSession>, tokio::sync::oneshot::Receiver<omgui_app::CloseSession>)
{
    struct Start(ScriptedAdapter, Arc<dyn Fn() + Send + Sync>);
    #[async_trait::async_trait]
    impl Adapter for Start {
        fn harness(&self) -> &'static str { self.0.harness() }
        fn capabilities(&self) -> Capabilities { Adapter::capabilities(&self.0) }
        async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            let inner = self.0.start(config, sink.clone()).await?;
            Ok(Box::new(ReserveOnPlan { inner, sink, reserve: self.1.clone() }))
        }
        async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
            self.0.resume(config, dom, sink).await
        }
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let pending = std::sync::Mutex::new(Some((app.clone(), config.session_id.clone(), tx)));
    let reserve = move || {
        if let Some((app, id, tx)) = pending.lock().unwrap().take() {
            assert!(tx.send(app.request_close(&id).unwrap()).is_ok());
        }
    };
    app.register_adapter(Arc::new(Start(adapter.clone(), Arc::new(reserve))), &["always-ask"]);
    let running = app.start(adapter.harness(), config).await.unwrap();
    app.register_adapter(Arc::new(adapter), &["always-ask"]);
    (running, rx)
}

#[tokio::test]
async fn binding_reviews_the_first_completed_plan_at_the_cut_or_in_order_after_it() {
    use omgui_core_api::{Draft, Role};
    use TurnStatus::{Done, Running};
    for (initial, preexisting, filler, second) in [
        (Running, true, 0, false),
        (Running, false, 0, true),
        (Done, false, 0, false),
        (Done, false, 0, true),
        (Done, false, 4096, true),
        (Done, true, 0, true),
        (Done, true, 4095, true),
        (Done, true, 4096, true),
    ] {
        let (data, app) = application();
        if preexisting && second {
            app.config().edit(|config| config.set_session_hook("scripted", omgui_settings::app::SessionHook::Advisor, true)).unwrap();
            app.configure_session_services(data.path().into(), Arc::new(|_| {
                (Arc::new(|_, _| Box::pin(async { Ok("reviewed".into()) })), None)
            }));
        }
        let id = "seed";
        let config = SessionConfig { app_plan: true, ..plan_config(&data, id, Some(SessionMode::Plan)) };
        let writer = app.library().create(id).unwrap().writer;
        let running = ScriptedAdapter::new("scripted").start(config, writer.clone()).await.unwrap();
        let dom = writer.with_dom(Dom::clone);
        omgui_session::plan::begin(&dom, writer.as_ref()).unwrap();
        let root = dom.root().unwrap().id;
        let complete = |text, status| {
            let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
            writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap();
            if status == Running { writer.commit(Draft::set(turn, attr::STATUS, Done)).unwrap(); }
            turn
        };
        if preexisting { complete("first", initial); }
        let mut feed = app.subscribe();
        app.bind(id, Arc::from(running)).unwrap();
        if initial == Running {
            let close = app.request_close(id).unwrap();
            tokio::task::yield_now().await;
            drop(close);
        }
        if filler > 0 {
            let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Cancelled)], "")).unwrap().node;
            for _ in 0..filler { writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
        }
        if !preexisting { complete("first", initial); }
        let competing = second.then(|| complete("second", Running));
        let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
        assert_eq!(app.snapshot(id).unwrap().get(review).unwrap().text, "first");
        if preexisting && let Some(turn) = competing {
            journal_node(&app, id, &mut feed, |n| n.parent == turn && n.str_attr(attr::BY) == Some("advisor")).await;
            let dom = app.snapshot(id).unwrap();
            assert_eq!(dom.iter().filter(|n| n.str_attr(attr::BY) == Some("advisor")).count(), 1);
            assert_eq!(dom.iter().filter(|n| n.is_waiting_decision()).map(|n| n.id).collect::<Vec<_>>(), [review]);
        }
        approve_plan(&app, id, review).await;
        assert!(app.snapshot(id).unwrap().iter().any(|n| n.is_user_message() && n.text.ends_with("\n\nfirst")));
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn the_same_live_writer_keeps_completion_order_without_a_binding() {
    use omgui_core_api::{Draft, Role};
    use TurnStatus::{Cancelled, Done, Running};
    for schedule in ["bound", "late", "rebound", "restored"] {
        for (reverse, second) in [(false, Done), (true, Done), (false, Cancelled)] {
            for fillers in [0, 4096] {
                let (data, app) = application();
                let id = "ordered";
                let config = SessionConfig { app_plan: true, ..plan_config(&data, id, Some(SessionMode::Plan)) };
                let writer = app.library().create(id).unwrap().writer;
                let adapter = ScriptedAdapter::new("scripted");
                let running: Arc<dyn HarnessSession> = Arc::from(adapter.start(config.clone(), writer.clone()).await.unwrap());
                let dom = writer.with_dom(Dom::clone);
                omgui_session::plan::begin(&dom, writer.as_ref()).unwrap();
                let root = dom.root().unwrap().id;
                let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
                let filler = turn(Cancelled);
                let [a, b] = ["A", "B"].map(|text| {
                    let node = turn(Running);
                    writer.commit(Draft::insert(node, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap();
                    if text == "A" {
                        let failed = writer.commit_batch_if_revision(writer.seq(), [
                            Draft::set(node, attr::STATUS, Done), Draft::remove(NodeId(u64::MAX)),
                        ]);
                        assert_eq!(failed.unwrap_err().code, Errc::NotFound);
                    }
                    node
                });
                let mut feed = app.subscribe();
                if matches!(schedule, "bound" | "rebound") { app.bind(id, running.clone()).unwrap(); }
                for _ in 0..fillers { writer.commit(Draft::set(filler, attr::STATUS, Cancelled)).unwrap(); }
                let mut statuses = [Draft::set(a, attr::STATUS, Done), Draft::set(b, attr::STATUS, second)];
                if reverse { statuses.reverse(); }
                writer.commit_batch_if_revision(writer.seq(), statuses).unwrap();
                match schedule {
                    "late" => app.bind(id, running).unwrap(),
                    "rebound" => {
                        app.retire(id, &running).unwrap().await.unwrap();
                        app.resume(id, config).await.unwrap();
                    }
                    "restored" => {
                        running.shutdown().await.unwrap();
                        assert!(app.library().close(id).unwrap());
                        app.resume(id, config).await.unwrap();
                    }
                    _ => {}
                }
                assert_eq!(Arc::ptr_eq(&app.library().live(id).unwrap().writer, &writer), schedule != "restored");
                let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
                let expected = if reverse || schedule == "restored" && second == Done { "B" } else { "A" };
                let dom = app.snapshot(id).unwrap();
                assert_eq!(dom.iter().filter(|n| n.is_waiting_decision()).map(|n| n.text.as_str()).collect::<Vec<_>>(),
                    [expected], "{schedule} {reverse} {second:?} {fillers}");
                approve_plan(&app, id, review).await;
                let sent = app.snapshot(id).unwrap();
                let mut prompts = sent.iter().filter(|n| n.is_user_message());
                assert!(prompts.next().unwrap().text.ends_with(&format!("\n\n{expected}")));
                assert!(prompts.next().is_none());
                app.shutdown().await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn a_done_turn_waits_for_plan_text_across_polls_and_lag() {
    use omgui_core_api::{Draft, Role};
    use omgui_settings::app::SessionHook;
    for (statuses, rebind, compete, remove) in [
        (true, false, false, false),
        (false, false, false, false),
        (true, true, true, false),
        (false, false, false, true),
    ] {
        let (data, app) = application();
        app.config().edit(|config| config.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
        app.configure_session_services(data.path().into(), Arc::new(|_| {
            (Arc::new(|_, _| Box::pin(async { Ok("unexpected".into()) })), None)
        }));
        let id = "split";
        let config = plan_config(&data, id, Some(SessionMode::Plan));
        let mut feed = app.subscribe();
        let running = app.start("scripted", config.clone()).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap();
        let filler = turn(TurnStatus::Cancelled).node;
        let noise = writer.commit(Draft::insert(filler, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "")).unwrap().node;
        let first = turn(TurnStatus::Done);
        let second = remove.then(|| turn(TurnStatus::Done));
        let through = second.as_ref().unwrap_or(&first).seq;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
        }).await.unwrap();
        if rebind {
            app.retire(id, &running).unwrap().await.unwrap();
            app.resume(id, config).await.unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { .. }) {}
            }).await.unwrap();
        }
        let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap();
        if let Some(second) = second { writer.commit(Draft::remove(second.node)).unwrap(); }
        message(first.node, "A");
        for _ in 0..4096 {
            writer.commit(if statuses { Draft::set(filler, attr::STATUS, TurnStatus::Cancelled) } else { Draft::append(noise, "x") }).unwrap();
        }
        if remove {
            let through = writer.seq();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
            }).await.unwrap();
            assert_eq!(open_plan_steps(&app, id), 0);
            message(turn(TurnStatus::Done).node, "C");
        }
        if compete { message(turn(TurnStatus::Done).node, "B"); }
        let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
        let dom = app.snapshot(id).unwrap();
        assert_eq!(dom.iter().filter(|n| n.is_waiting_decision()).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["A"]);
        assert!(!dom.iter().any(|n| n.str_attr(attr::BY) == Some("advisor")));
        approve_plan(&app, id, review).await;
        assert_eq!(app.snapshot(id).unwrap().iter().filter(|n| n.is_user_message() && n.text.ends_with("\n\nA")).count(), 1);
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn first_ready_message_wins_even_when_an_older_done_turn_gets_text_later() {
    use omgui_core_api::{Draft, MessageKind, Role};
    for (overflow, initial) in [(false, TurnStatus::Done), (true, TurnStatus::Running)] {
        let (data, app) = application();
        let id = "ready";
        let mut feed = app.subscribe();
        app.start("scripted", plan_config(&data, id, Some(SessionMode::Plan))).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let message = |parent, role, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, role)], text)).unwrap().node;
        let noise = message(turn(TurnStatus::Cancelled), Role::Assistant, "");
        let older = turn(initial);
        let first = turn(TurnStatus::Done);
        let text = message(first, Role::Assistant, " ");
        let hidden = message(older, Role::User, "later");
        writer.commit(Draft::set(hidden, attr::KIND, MessageKind::Thinking)).unwrap();
        if initial == TurnStatus::Running { writer.commit(Draft::set(older, attr::STATUS, TurnStatus::Done)).unwrap(); }
        tokio::time::timeout(Duration::from_secs(3), async {
            for _ in 0..100 {
                let through = writer.commit(Draft::append(noise, "x")).unwrap().seq;
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
            }
        }).await.unwrap();
        assert_eq!(open_plan_steps(&app, id), 1);
        if overflow {
            let filler = turn(TurnStatus::Cancelled);
            for _ in 0..4096 { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
            let removed = turn(TurnStatus::Done);
            message(removed, Role::Assistant, "gone");
            writer.commit(Draft::remove(removed)).unwrap();
        }
        writer.commit(Draft::set(older, attr::STATUS, TurnStatus::Done)).unwrap();
        writer.commit(Draft::set(hidden, attr::ROLE, Role::Assistant)).unwrap();
        writer.commit(Draft::append(text, "A")).unwrap();
        writer.commit(Draft::clear(hidden, attr::KIND)).unwrap();
        writer.commit(Draft::set_text(hidden, "B")).unwrap();
        let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
        assert_eq!(app.snapshot(id).unwrap().get(review).unwrap().text, "A");
        approve_plan(&app, id, review).await;
        assert_eq!(app.snapshot(id).unwrap().iter().filter(|n| n.is_user_message() && n.text.ends_with("\n\nA")).count(), 1);
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn removing_the_trigger_message_keeps_the_ready_turn_in_order() {
    use omgui_core_api::{Draft, Role};
    use TurnStatus::{Cancelled, Done, Running};
    for before in [0, 4095, 4096] {
        let (data, app) = application();
        let id = "survivor";
        let mut feed = app.subscribe();
        app.start("scripted", plan_config(&data, id, Some(SessionMode::Plan))).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { .. }) {}
        }).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        let filler = turn(Cancelled);
        for _ in 0..before { writer.commit(Draft::set(filler, attr::STATUS, Cancelled)).unwrap(); }
        let b = turn(Running);
        message(b, "B");
        let a = turn(Done);
        let trigger = message(a, " ");
        writer.commit(Draft::append(trigger, "A1")).unwrap();
        writer.commit(Draft::set(b, attr::STATUS, Done)).unwrap();
        message(a, "A2");
        writer.commit(Draft::remove(trigger)).unwrap();
        if before == 4095 { writer.commit(Draft::set(filler, attr::STATUS, Cancelled)).unwrap(); }
        let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
        assert_eq!(app.snapshot(id).unwrap().get(review).unwrap().text, "A2");
        approve_plan(&app, id, review).await;
        assert_eq!(app.snapshot(id).unwrap().iter().filter(|n| n.is_user_message() && n.text.ends_with("\n\nA2")).count(), 1);
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn plan_readiness_follows_each_patch_of_an_atomic_batch() {
    use omgui_core_api::{Draft, Role};
    use TurnStatus::{Done, Running};
    for batch in [false, true] {
        for append in [false, true] {
            let (data, app) = application();
            let id = "batch";
            let mut feed = app.subscribe();
            app.start("scripted", plan_config(&data, id, Some(SessionMode::Plan))).await.unwrap();
            let writer = app.library().live(id).unwrap().writer;
            let root = writer.with_dom(|dom| dom.root().unwrap().id);
            let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
            let message = |parent, text| Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text);
            let (drafts, expected) = if append {
                let m = writer.commit(message(turn(Done), "")).unwrap().node;
                (vec![Draft::append(m, "x"), Draft::append(m, "y")], "xy")
            } else {
                let (a, b) = (turn(Running), turn(Running));
                (vec![message(a, "A"), message(b, "B"), Draft::set(b, attr::STATUS, Done), Draft::set(a, attr::STATUS, Done)], "B")
            };
            let through = writer.seq();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
            }).await.unwrap();
            if batch {
                writer.commit_batch_if_revision(through, drafts).unwrap();
            } else {
                for draft in drafts { writer.commit(draft).unwrap(); }
            }
            let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
            assert_eq!(app.snapshot(id).unwrap().get(review).unwrap().text, expected);
            app.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn binding_before_or_after_a_legacy_step_preserves_the_first_eligible_plan() {
    use omgui_core_api::{Draft, Role};
    for late in [false, true] {
        for fillers in [0, 4096] {
            for change in ["unchanged", "failed", "finished", "removed", "edited", "reopened", "atomic reopen", "survivor"] {
                let (data, app) = application();
                let id = "legacy";
                let config = SessionConfig { app_plan: true, ..plan_config(&data, id, Some(SessionMode::Plan)) };
                let writer = app.library().create(id).unwrap().writer;
                let running: Arc<dyn HarnessSession> = Arc::from(ScriptedAdapter::new("scripted").start(config, writer.clone()).await.unwrap());
                let dom = writer.with_dom(Dom::clone);
                let root = dom.root().unwrap().id;
                let history = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "")).unwrap().node;
                let old = writer.commit(Draft::insert(history, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "old")).unwrap().node;
                let step = omgui_session::plan::begin(&dom, writer.as_ref()).unwrap();
                let legacy_step = || writer.commit(Draft::insert(root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Revise the plan")).unwrap().node;
                let turn = |text| {
                    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
                    writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap();
                    turn
                };
                let filler = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Cancelled)], "")).unwrap().node;
                let mut feed = app.subscribe();
                let bind_early = || {
                    if !late {
                        app.bind(id, running.clone()).unwrap();
                        writer.commit(Draft::set_text(old, "updated history")).unwrap();
                    }
                };
                let reopen = matches!(change, "reopened" | "atomic reopen");
                if reopen {
                    writer.commit(Draft::set(step, attr::STATE, "done")).unwrap();
                } else if change == "survivor" {
                    legacy_step();
                } else {
                    bind_early();
                    if change == "edited" { writer.commit(Draft::set_text(step, "Updated plan step")).unwrap(); }
                }
                let b = turn("B");
                if change == "survivor" {
                    bind_early();
                    writer.commit(Draft::remove(step)).unwrap();
                }
                let legacy = legacy_step();
                let c = (change != "survivor").then(|| turn("C"));
                if reopen {
                    bind_early();
                    if change == "reopened" { writer.commit(Draft::set(step, attr::STATE, "in_progress")).unwrap(); }
                }
                if late { app.bind(id, running).unwrap(); }
                tokio::time::timeout(Duration::from_secs(2), async {
                    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == writer.seq()) {}
                }).await.unwrap();
                for _ in 0..fillers { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
                let mut edits = vec![Draft::set(b, attr::STATUS, TurnStatus::Done)];
                match change {
                    "failed" => {
                        let result = writer.commit_batch_if_revision(writer.seq(), [Draft::remove(legacy), Draft::remove(legacy)]);
                        assert_eq!(result.unwrap_err().code, Errc::NotFound);
                    }
                    "finished" => edits.push(Draft::set(legacy, attr::STATE, "done")),
                    "atomic reopen" => {
                        edits.push(Draft::set(step, attr::STATE, "in_progress"));
                        edits.push(Draft::remove(legacy));
                    }
                    "unchanged" => {}
                    _ => edits.push(Draft::remove(legacy)),
                }
                if let Some(c) = c { edits.push(Draft::set(c, attr::STATUS, TurnStatus::Done)); }
                writer.commit_batch_if_revision(writer.seq(), edits).unwrap();
                let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
                let expected = if matches!(change, "unchanged" | "failed") { "C" } else { "B" };
                let dom = app.snapshot(id).unwrap();
                assert_eq!(dom.iter().filter(|n| n.is_waiting_decision()).map(|n| n.text.as_str()).collect::<Vec<_>>(),
                    [expected], "{late} {fillers} {change}");
                approve_plan(&app, id, review).await;
                let sent = app.snapshot(id).unwrap();
                let prompts = sent.iter().filter(|n| n.is_user_message()).map(|n| n.text.as_str()).collect::<Vec<_>>();
                assert_eq!(prompts.len(), 1);
                assert!(prompts[0].ends_with(&format!("\n\n{expected}")));
                app.shutdown().await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn plan_retries_a_refusal_only_after_the_competing_claim_releases() {
    use omgui_core_api::{Draft, Role};
    for (close, burst) in [(false, 4097), (true, 4097), (true, 0)] {
        let (data, app) = application();
        let id = "claimed";
        let mut feed = app.subscribe();
        let (_, denied) = start_with_close(&app, ScriptedAdapter::new("scripted"), plan_config(&data, id, Some(SessionMode::Plan))).await;
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let wait = Duration::from_secs(2);
        tokio::time::timeout(wait, async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { .. }) {}
        }).await.unwrap();
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Cancelled)], "")).unwrap().node;
        let msg = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "")).unwrap().node;
        let attrs = [(attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Waiting.into()),
            (attr::OPTIONS, Value::List(vec![answer::DENY.into()])), (attr::REQUEST_ID, "blocked".into())];
        let approval = writer.commit(Draft::insert(turn, ElementKind::Decision, attrs, "blocked")).unwrap();
        let manual = app.answer(id, approval.node, decide(if close { answer::DENY } else { answer::ALLOW_ONCE }));
        tokio::time::timeout(wait, async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == approval.seq) {}
        }).await.unwrap();
        let reservation = close.then(|| app.request_close(id).unwrap());
        assert_eq!(manual.await.unwrap_err().code, if close { Errc::Closed } else { Errc::PermissionDenied });
        if burst == 0 {
            tokio::task::yield_now().await;
            assert!(writer.with_dom(|dom| dom.get(approval.node).unwrap().is_waiting_approval()));
        }
        drop(reservation);
        for _ in 0..burst { writer.commit(Draft::append(msg, "x")).unwrap(); }
        let (_, mut writes) = writer.subscribe(omgui_bus::Policy::every_patch(16));
        drop(tokio::time::timeout(wait, denied).await.unwrap().unwrap());
        let through = writer.seq();
        tokio::time::timeout(wait, async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
        }).await.unwrap();
        let answers = std::iter::from_fn(|| writes.try_recv()).filter(|event| {
            matches!(event, omgui_bus::Event::Patch(p) if p.node == approval.node && matches!(&p.op, omgui_core_api::Op::Set { name, .. } if name == attr::ANSWER))
        });
        assert_eq!(answers.count(), 1);
        writer.with_dom(|dom| {
            let node = dom.get(approval.node).unwrap();
            assert_eq!(node.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), [answer::DENY]);
            assert_eq!(node.str_attr(attr::BY), Some("plan-mode"));
        });
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_paused_denial_preserves_the_next_ready_position_of_an_unsubmitted_turn() {
    use omgui_core_api::{Draft, Role};
    use TurnStatus::{Cancelled, Done};
    for before in [0, 4095, 4096] {
        let (data, app) = application();
        let id = "retry";
        let mut feed = app.subscribe();
        let (_, close) = start_with_close(&app, ScriptedAdapter::new("scripted"), plan_config(&data, id, Some(SessionMode::Plan))).await;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { .. }) {}
        }).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let message = |text| writer.commit(Draft::insert(turn(Done), ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        let filler = turn(Cancelled);
        for _ in 0..before { writer.commit(Draft::set(filler, attr::STATUS, Cancelled)).unwrap(); }
        let m = message("A1");
        let attrs = [(attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Waiting.into()),
            (attr::OPTIONS, Value::List(vec![answer::DENY.into()])), (attr::REQUEST_ID, "deny".into())];
        writer.commit(Draft::insert(filler, ElementKind::Decision, attrs, "blocked")).unwrap();
        writer.commit(Draft::set_text(m, "A2")).unwrap();
        message("B");
        writer.commit(Draft::set_text(m, "")).unwrap();
        if before == 4095 { writer.commit(Draft::set(filler, attr::STATUS, Cancelled)).unwrap(); }
        let close = tokio::time::timeout(Duration::from_secs(2), close).await.unwrap().unwrap();
        writer.commit(Draft::set_text(m, "A3")).unwrap();
        drop(close);
        let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
        assert_eq!(app.snapshot(id).unwrap().get(review).unwrap().text, "A3");
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_plan_retry_after_advisor_selection_precedes_the_next_ready_turn() {
    use omgui_core_api::{Draft, Role};
    use omgui_settings::app::SessionHook;
    use TurnStatus::{Cancelled, Done, Running};
    let schedules = [(false, true), (true, true), (true, false)];
    for (before, (close, advisor)) in [0, 4095, 4096].into_iter().flat_map(|n| schedules.map(|s| (n, s))) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (data, app) = application();
        app.config().edit(|config| config.set_session_hook("scripted", SessionHook::Advisor, advisor)).unwrap();
        let id = "advisor-retry";
        let mut feed = app.subscribe();
        let config = plan_config(&data, id, Some(SessionMode::Plan));
        let reservation = if close {
            Some(start_with_close(&app, ScriptedAdapter::new("scripted"), config).await.1)
        } else {
            app.start("scripted", config).await.unwrap();
            None
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { .. }) {}
        }).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        let filler = turn(Cancelled);
        let mut answer = close.then(|| {
            let attrs = [(attr::KIND, Value::from(DecisionKind::Question)), (attr::STATUS, DecisionStatus::Waiting.into()),
                (attr::OPTIONS, Value::List(vec![answer::DENY.into()])), (attr::REQUEST_ID, "manual".into())];
            let question = writer.commit(Draft::insert(filler, ElementKind::Decision, attrs, "manual")).unwrap();
            Box::pin(app.answer(id, question.node, decide(answer::DENY)))
        });
        if let Some(answer) = &mut answer {
            let through = writer.seq();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
            }).await.unwrap();
            assert!(futures::poll!(answer).is_pending());
        }
        for _ in 0..before { writer.commit(Draft::set(filler, attr::STATUS, Cancelled)).unwrap(); }
        let a = turn(Running);
        let m = message(a, "A1");
        let restore = writer.clone();
        let selections = Arc::new(AtomicUsize::new(0));
        let count = selections.clone();
        app.configure_session_services(data.path().into(), Arc::new(move |_| {
            if count.fetch_add(1, Ordering::Relaxed) == 0 { restore.commit(Draft::set_text(m, "A3")).unwrap(); }
            (Arc::new(|_, _| Box::pin(async { Ok("reviewed".into()) })), None)
        }));
        writer.commit(Draft::set(a, attr::STATUS, Done)).unwrap();
        if advisor { writer.commit(Draft::set_text(m, "A2")).unwrap(); }
        message(turn(Done), "B");
        if advisor { writer.commit(Draft::set_text(m, "")).unwrap(); }
        if let (Some(answer), Some(reservation)) = (answer, reservation) {
            tokio::task::yield_now().await;
            answer.await.unwrap();
            let close = reservation.await.unwrap();
            tokio::task::yield_now().await;
            assert_eq!(selections.load(Ordering::Relaxed), 0);
            assert!(!writer.with_dom(|dom| dom.iter().any(|n| n.is_waiting_decision())));
            drop(close);
        }
        let review = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
        let expected = if advisor { "A3" } else { "A1" };
        assert_eq!(app.snapshot(id).unwrap().get(review).unwrap().text, expected);
        assert_eq!(selections.load(Ordering::Relaxed), usize::from(advisor));
        approve_plan(&app, id, review).await;
        let suffix = format!("\n\n{expected}");
        assert_eq!(app.snapshot(id).unwrap().iter().filter(|n| n.is_user_message() && n.text.ends_with(&suffix)).count(), 1);
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn edits_to_a_reviewed_turn_cannot_consume_the_revision_step() {
    use omgui_core_api::{Draft, Role};
    let (data, app) = application();
    let id = "revise";
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted").with_question()), &["always-ask"]);
    let mut feed = app.subscribe();
    app.start("scripted", plan_config(&data, id, Some(SessionMode::Plan))).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
    let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
    let filler = turn(TurnStatus::Cancelled);
    let noise = message(filler, "");
    let a = message(turn(TurnStatus::Done), "A");
    let card = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
    let mut pending = card;
    for rejected in [false, true] {
        if rejected {
            app.answer(id, card, decide(answer::REJECT)).await.unwrap();
            pending = waiting(&app, id, DecisionKind::Question, &mut feed).await;
        }
        for before in [0, 4096] {
            for fragmented in [false, true] {
                for _ in 0..before { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
                for i in 0..256 {
                    writer.commit(Draft::set_text(a, if i % 2 == 0 { "x" } else { "y" })).unwrap();
                    if fragmented { writer.commit(Draft::append(noise, "x")).unwrap(); }
                }
                let through = writer.seq();
                tokio::time::timeout(Duration::from_secs(2), async {
                    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
                }).await.unwrap();
                let dom = app.snapshot(id).unwrap();
                assert_eq!(dom.get(card).unwrap().text, "A");
                assert_eq!(dom.iter().filter(|n| n.is_waiting_decision()).map(|n| n.id).collect::<Vec<_>>(), [pending]);
            }
        }
    }
    let b = writer.with_dom(|dom| dom.get(pending).unwrap().parent);
    app.answer(id, pending, decide("Red")).await.unwrap();
    message(b, "B");
    let revised = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
    assert_eq!(app.snapshot(id).unwrap().get(revised).unwrap().text, "B");
    approve_plan(&app, id, revised).await;
    assert_eq!(app.snapshot(id).unwrap().iter().filter(|n| n.is_user_message() && n.text.ends_with("\n\nB")).count(), 1);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn rebinding_with_a_waiting_plan_does_not_review_an_older_turn_again() {
    use omgui_core_api::{Draft, Role};
    for fillers in [0, 4096] {
        let (data, app, _) = plan_application();
        let id = "rebind-review";
        let mut feed = app.subscribe();
        app.start("omp", plan_config(&data, id, None)).await.unwrap();
        app.set_mode(id, SessionMode::Plan).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        let b = message(turn(TurnStatus::Done), "B");
        let first = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
        writer.commit(Draft::set(first, attr::STATUS, DecisionStatus::Answered)).unwrap();
        let step = writer.commit(Draft::insert(root, ElementKind::Todo,
            [(attr::STATE, Value::from("in_progress")), (attr::ORIGIN, Value::from("plan"))], "Revise the plan")).unwrap().node;
        let c = message(turn(TurnStatus::Done), "C");
        let current = waiting(&app, id, DecisionKind::Plan, &mut feed).await;
        assert_eq!(app.snapshot(id).unwrap().get(current).unwrap().text, "C");
        let cancelled = turn(TurnStatus::Cancelled);
        app.retire(id, &app.binding(id).unwrap()).unwrap().await.unwrap();
        app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
        for _ in 0..fillers { writer.commit(Draft::set(cancelled, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
        writer.commit(Draft::set_text(b, "B2")).unwrap();
        let through = writer.seq();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
        }).await.unwrap();
        let dom = app.snapshot(id).unwrap();
        assert!(dom.get(step).is_some());
        assert!(dom.get(c).is_some());
        assert_eq!(dom.iter().filter(|node| node.is_waiting_decision() && node.str_attr(attr::KIND) == Some(DecisionKind::Plan.into()))
            .map(|node| node.id).collect::<Vec<_>>(), [current]);
        writer.commit(Draft::remove(current)).unwrap();
        let dom = app.snapshot(id).unwrap();
        let cutoff = omgui_session::plan::ReviewWindow::new(&dom);
        assert_eq!(cutoff.last_card(), current);
        assert!(!cutoff.includes(dom.get(b).unwrap().parent));
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn cancelled_close_during_last_prefix_denial_preserves_the_only_done_in_replay() {
    use omgui_core_api::{Draft, Role};
    use omgui_settings::app::SessionHook;
    let (data, app) = application();
    app.config().edit(|config| config.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
    app.configure_session_services(data.path().into(), Arc::new(|_| {
        (Arc::new(|_, _| Box::pin(async { Ok("reviewed".into()) })), None)
    }));
    let id = "denial";
    let mut feed = app.subscribe();
    let (_, close) = start_with_close(&app, ScriptedAdapter::new("scripted"), plan_config(&data, id, Some(SessionMode::Plan))).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { .. }) {}
    }).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = || writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let filler = turn();
    for _ in 0..4095 { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Running)).unwrap(); }
    let attrs = [(attr::KIND, Value::from(DecisionKind::Approval)), (attr::STATUS, DecisionStatus::Waiting.into()),
        (attr::OPTIONS, Value::List(vec![answer::DENY.into()])), (attr::REQUEST_ID, "deny".into())];
    let approval = writer.commit(Draft::insert(filler, ElementKind::Decision, attrs, "blocked")).unwrap().node;
    let done = turn();
    writer.commit(Draft::insert(done, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "only plan")).unwrap();
    writer.commit(Draft::set(done, attr::STATUS, TurnStatus::Done)).unwrap();
    let close = tokio::time::timeout(Duration::from_secs(2), close).await.unwrap().unwrap();
    assert!(app.library().live(id).is_none());
    assert!(writer.with_dom(|dom| !dom.get(approval).unwrap().is_waiting_decision()));
    drop(close);
    journal_node(&app, id, &mut feed, |n| n.parent == done && n.str_attr(attr::BY) == Some("advisor")).await;
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|n| n.str_attr(attr::BY) == Some("advisor")).count(), 1);
    assert_eq!(dom.iter().filter(|n| n.is_waiting_decision()).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["only plan"]);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn stalled_observation_keeps_the_first_plan_and_advisor_reviews_across_the_control_limit() {
    use omgui_core_api::{Draft, Role};
    use omgui_settings::app::SessionHook;
    let (data, app) = application();
    app.config().edit(|config| config.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
    app.configure_session_services(data.path().into(), Arc::new(|_| {
        (Arc::new(|_, text| Box::pin(async move {
            Ok(if text.contains("before overflow") { "before".into() } else { "after".into() })
        })), None)
    }));
    let id = "reviews";
    let mut feed = app.subscribe();
    app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan), ..Default::default()
    }).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { .. }) {}
    }).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = || writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let complete = |text| {
        let node = turn();
        writer.commit(Draft::insert(node, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap();
        writer.commit(Draft::set(node, attr::STATUS, TurnStatus::Done)).unwrap();
        node
    };
    let before = complete("before overflow");
    let filler = turn();
    for _ in 0..4096 { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Running)).unwrap(); }
    writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap();
    let after = complete("after overflow");
    let close = app.request_close(id).unwrap();
    tokio::task::yield_now().await;
    drop(close);
    for (turn, note) in [(before, "before"), (after, "after")] {
        journal_node(&app, id, &mut feed, |n| n.parent == turn && n.str_attr(attr::BY) == Some("advisor") && n.text == note).await;
    }
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|n| n.str_attr(attr::BY) == Some("advisor")).count(), 2);
    assert_eq!(dom.iter().filter(|n| n.is_waiting_decision()).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["before overflow"]);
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
    approve_plan(&app, "plan", decision).await;

    let dom = app.snapshot("plan").unwrap();
    assert_eq!(dom.root().unwrap().str_attr(attr::MODE), Some(SessionMode::Normal.as_str()));
    assert_eq!(dom.get(decision).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Answered.as_str()));
    assert!(dom.iter().any(|node| node.is_user_message() && node.text.contains("The user approved this plan. Carry it out now.")));
    assert!(!dom.iter().any(|node| node.text.contains("skip the review")));
    app.shutdown().await.unwrap();
}

async fn approve_plan(app: &Application, session: &str, review: NodeId) {
    tokio::time::timeout(Duration::from_secs(5), app.answer(session, review, decide(answer::APPROVE)))
        .await.expect("plan approval must not block on retiring the old binding").unwrap();
}

fn plan_application() -> (TempDir, Application, ScriptedAdapter) {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().to_owned(), NodeKey([2; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    (data, app, adapter)
}

fn plan_config(data: &TempDir, id: &str, mode: Option<SessionMode>) -> SessionConfig {
    SessionConfig {
        session_id: id.into(), cwd: data.path().to_owned(), approval_mode: Some("always-ask".into()), mode,
        ..SessionConfig::default()
    }
}

fn open_plan_steps(app: &Application, id: &str) -> usize {
    app.snapshot(id).unwrap().iter().filter(|node| {
        node.kind == ElementKind::Todo
            && node.str_attr(attr::ORIGIN) == Some("plan")
            && node.str_attr(attr::STATE) == Some("in_progress")
    }).count()
}

#[tokio::test]
async fn omp_interop_probes_before_start_and_resume() {
    let caps = Capabilities::builder().host_tools().build();
    let with_plugins = Capabilities::builder().host_tools().features(&[Feature::McpPluginDirs]).build();
    let fresh = || ScriptedAdapter::new("omp").capabilities(caps.clone()).capabilities_after_probe(with_plugins.clone());
    let data = tempfile::tempdir().unwrap();

    let adapter = fresh();
    let app = Application::open_local(data.path().to_owned(), NodeKey([4; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    app.start("omp", plan_config(&data, "interop", None)).await.unwrap();
    let cold = adapter.seen().configs[0].clone();
    assert!(cold.mcp_servers.iter().any(|server| server.name == "loa"), "a cold start must detect plugin support before interop");
    assert!(cold.host_tools.is_empty(), "omp reaches interop through the loa plugin, not root host tools");
    app.shutdown().await.unwrap();
    drop(app);

    let resume = fresh();
    let app = Application::open_local(data.path().to_owned(), NodeKey([4; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(resume.clone()), &["always-ask"]);
    app.resume("interop", SessionConfig::default()).await.unwrap();
    let cold = resume.seen().configs[0].clone();
    assert!(cold.mcp_servers.iter().any(|server| server.name == "loa"), "a cold resume must detect plugin support before interop");
    assert!(cold.host_tools.is_empty());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn omp_plan_rebinds_after_session_grant_and_restores_normal() {
    let (data, app, adapter) = plan_application();
    let mut feed = app.subscribe();
    app.start("omp", plan_config(&data, "plan", None)).await.unwrap();
    app.send("plan", prompt("ask")).await.unwrap();
    let approval = waiting(&app, "plan", DecisionKind::Approval, &mut feed).await;
    app.answer("plan", approval, decide(answer::ALLOW_SESSION)).await.unwrap();
    assert_eq!(adapter.seen().configs.len(), 1);

    app.set_mode("plan", SessionMode::Plan).await.unwrap();
    let configs = adapter.seen().configs;
    assert_eq!(configs.len(), 2, "entering Plan relaunches the harness");
    assert!(configs[1].app_plan, "Plan mode launches with the verified read-only restriction");
    assert!(configs[1].host_tools.is_empty() && configs[1].mcp_servers.is_empty(), "a restricted launch gets no interop");
    assert_eq!(app.snapshot("plan").unwrap().root().unwrap().str_attr(attr::MODE), Some("plan"));

    app.send("plan", prompt("write the plan")).await.unwrap();
    let review = waiting(&app, "plan", DecisionKind::Plan, &mut feed).await;
    approve_plan(&app, "plan", review).await;
    let configs = adapter.seen().configs;
    assert_eq!(configs.len(), 3, "approving restores an ordinary process before execution");
    assert!(!configs[2].app_plan);
    assert!(configs[2].host_tools.iter().any(|tool| tool.name == "delegate"), "ordinary interop is restored");
    let dom = app.snapshot("plan").unwrap();
    assert_eq!(dom.root().unwrap().str_attr(attr::MODE), Some("normal"));
    assert!(dom.iter().any(|node| node.is_user_message() && node.text.contains("The user approved this plan")));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn plan_notice_cannot_be_suppressed_by_send_or_steer() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().to_owned(), NodeKey([5; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build()).holding();
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    app.start("omp", plan_config(&data, "notice", Some(SessionMode::Plan))).await.unwrap();
    assert!(adapter.seen().configs[0].app_plan);
    let quoted = format!("Investigate without edits.\n\n{}", omgui_session::plan::PLAN_STEP);
    let shell = app.send_prepared("notice", prompt(""), Some(("echo test".into(), false))).await.unwrap_err();
    assert_eq!(shell.code, Errc::PermissionDenied);
    use omgui_session::rewind::{self, Recovery};
    let live = app.library().live("notice").unwrap();
    rewind::stage_draft(&live, "echo test").unwrap();
    let Some(Recovery::Completed { operation, .. }) = rewind::recover(&live).unwrap() else { panic!("missing draft") };
    let delivery = rewind::submit_draft(&live, operation, "echo test").unwrap();
    let shell = omgui_harness_api::RecoveredInput::Shell { command: "echo test".into(), exclude: false };
    let blocked = app.deliver_recovered("notice", operation, delivery, shell).await.unwrap_err();
    assert_eq!(blocked.code, Errc::PermissionDenied);
    assert_eq!(rewind::recover(&live).unwrap(), Some(Recovery::Completed { operation, draft: "echo test".into() }));
    app.send("notice", prompt(&quoted)).await.unwrap();
    let sent = adapter.seen().prompts.clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].matches(omgui_session::plan::PLAN_STEP).count(), 2, "quoted text must not replace the app's instruction");
    let turn = app.snapshot("notice").unwrap().iter().find(|node| node.kind == ElementKind::Turn).unwrap().id;
    app.send_with_mode("notice", prompt(&quoted), Some(PromptMode::Steer { turn: Some(turn) })).await.unwrap();
    let steered = adapter.seen().steers.clone();
    assert_eq!(steered.len(), 1);
    assert_eq!(steered[0].matches(omgui_session::plan::PLAN_STEP).count(), 2, "steering appends the instruction too");
    app.shutdown().await.unwrap();
}

struct FailingPlanResume(ScriptedAdapter);

#[async_trait::async_trait]
impl Adapter for FailingPlanResume {
    fn harness(&self) -> &'static str { self.0.harness() }
    fn capabilities(&self) -> Capabilities { Adapter::capabilities(&self.0) }
    fn delegation_access(&self) -> &'static [AccessLevel] { Adapter::delegation_access(&self.0) }
    async fn availability(&self) -> Availability { self.0.availability().await }
    async fn ensure_capabilities(&self) { self.0.ensure_capabilities().await }
    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        self.0.start(config, sink).await
    }
    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        if config.app_plan { return Err(omgui_util_api::error::err(Errc::Unsupported, "no verified read-only roster")); }
        self.0.resume(config, dom, sink).await
    }
}

#[tokio::test]
async fn failed_plan_transition_never_admits_writable_prompt() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().to_owned(), NodeKey([6; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    app.register_adapter(Arc::new(FailingPlanResume(adapter)), &["always-ask"]);
    app.start("omp", plan_config(&data, "fail", None)).await.unwrap();
    let error = app.set_mode("fail", SessionMode::Plan).await.unwrap_err();
    assert_eq!(error.code, Errc::Unsupported);
    assert!(app.binding("fail").is_none(), "a failed transition leaves no writable binding");
    assert_eq!(app.snapshot("fail").unwrap().root().unwrap().str_attr(attr::MODE), Some("normal"),
        "Plan is never published without a verified process");
    assert!(app.send("fail", prompt("write anyway")).await.is_err());
    assert!(!app.snapshot("fail").unwrap().iter().any(|node| node.is_user_message() && node.text == "write anyway"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn resume_rearms_cancelled_plan_review_once() {
    let data = tempfile::tempdir().unwrap();
    let first = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    let app = Application::open_local(data.path().to_owned(), NodeKey([7; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(first), &["always-ask"]);
    let mut feed = app.subscribe();
    app.start("omp", plan_config(&data, "rearm", Some(SessionMode::Plan))).await.unwrap();
    app.send("rearm", prompt("plan it")).await.unwrap();
    let review = waiting(&app, "rearm", DecisionKind::Plan, &mut feed).await;
    app.shutdown().await.unwrap();
    drop(app);

    let second = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    let app = Application::open_local(data.path().to_owned(), NodeKey([7; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(second), &["always-ask"]);
    let mut feed = app.subscribe();
    app.resume("rearm", SessionConfig::default()).await.unwrap();
    let dom = app.snapshot("rearm").unwrap();
    assert_eq!(dom.get(review).unwrap().str_attr(attr::STATUS), Some(DecisionStatus::Cancelled.as_str()),
        "the review raised by the retired process is cancelled");
    assert_eq!(open_plan_steps(&app, "rearm"), 1, "resume re-arms exactly one plan step");

    app.close("rearm", false).await.unwrap();
    app.resume("rearm", SessionConfig::default()).await.unwrap();
    assert_eq!(open_plan_steps(&app, "rearm"), 1, "a second resume doesn't grow another step");

    app.send("rearm", prompt("plan again")).await.unwrap();
    let again = waiting(&app, "rearm", DecisionKind::Plan, &mut feed).await;
    assert_ne!(again, review, "the next planning turn raises a fresh review");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn plan_relaunch_preserves_effective_launch_inputs() {
    use omgui_tools_api::{CallCtx, ToolOutput};
    let (data, app, adapter) = plan_application();
    let mut feed = app.subscribe();
    let executable = data.path().join("managed-omp");
    let contributed = omgui_tools::typed("project_read", "A contributed tool", |_: CallCtx, _: serde_json::Value| async move {
        Ok(ToolOutput::text(""))
    });
    let config = SessionConfig {
        session_id: "keep".into(), cwd: data.path().to_owned(), approval_mode: Some("always-ask".into()),
        executable: Some(executable.clone()), disabled_tools: vec!["read".into()], host_tools: vec![contributed],
        ..SessionConfig::default()
    };
    let (original, mut close) = start_with_close(&app, adapter.clone(), config).await;
    assert_eq!(app.set_mode("keep", SessionMode::Plan).await.unwrap_err().code, Errc::Closed);
    drop(close.try_recv().unwrap());
    assert!(Arc::ptr_eq(&original, &app.binding("keep").unwrap()));

    app.set_mode("keep", SessionMode::Plan).await.unwrap();
    let plan = adapter.seen().configs.last().cloned().unwrap();
    assert_eq!(plan.executable.as_deref(), Some(executable.as_path()), "the managed executable survives entering Plan");
    assert_eq!(plan.disabled_tools, ["read"], "disabled tools survive entering Plan");
    assert!(plan.app_plan && plan.host_tools.is_empty() && plan.mcp_servers.is_empty(), "a restricted launch strips contributions");

    app.send("keep", prompt("write the plan")).await.unwrap();
    let review = waiting(&app, "keep", DecisionKind::Plan, &mut feed).await;
    approve_plan(&app, "keep", review).await;
    let normal = adapter.seen().configs.last().cloned().unwrap();
    assert!(!normal.app_plan);
    assert_eq!(normal.executable.as_deref(), Some(executable.as_path()), "the managed executable survives the return to Normal");
    assert_eq!(normal.disabled_tools, ["read"], "disabled tools survive the return to Normal");
    assert!(normal.host_tools.iter().any(|tool| tool.name == "project_read"), "caller-contributed tools survive the relaunch");
    assert!(normal.host_tools.iter().any(|tool| tool.name == "delegate"), "interop is restored on approval");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn writable_binding_on_plan_journal_is_rejected_including_queue_drain() {
    let (data, app, _adapter) = plan_application();
    let mut feed = app.subscribe();
    app.start("omp", plan_config(&data, "guard", None)).await.unwrap();
    app.send("guard", prompt("ask")).await.unwrap();
    let approval = waiting(&app, "guard", DecisionKind::Approval, &mut feed).await;
    let PromptDelivery::Queued { receipt, .. } = app.send_with_mode("guard", prompt("queued"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("the waiting approval must make the queue hold the next prompt") };
    let live = app.library().live("guard").unwrap();
    let root = live.writer.with_dom(Dom::clone).root().unwrap().id;
    live.writer.commit(omgui_core_api::Draft::set(root, attr::MODE, SessionMode::Plan)).unwrap();
    assert!(app.send("guard", prompt("write anyway")).await.is_err(), "a direct send is rejected");
    omgui_session::rewind::stage_draft(&live, "recovered").unwrap();
    let blocked = app.send_recovered("guard", prompt("recovered")).await.unwrap_err();
    assert_eq!(blocked.code, Errc::Conflict);
    assert!(blocked.message.contains("isn't enforced"));
    app.answer("guard", approval, decide(answer::DENY)).await.unwrap();
    let delivered = tokio::time::timeout(Duration::from_secs(2), receipt).await.expect("the queue drain settles")
        .expect("the queue drain reports its receipt");
    let Err(rejection) = delivered else { panic!("the queued prompt must be rejected") };
    assert!(matches!(&rejection, DeliveryError::Rejected(error) if error.message.contains("isn't enforced")),
        "the queue drain is rejected too: {rejection:?}");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn plan_approval_is_refused_while_running_or_reviewing() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().to_owned(), NodeKey([8; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build()).holding();
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    let mut feed = app.subscribe();
    app.start("omp", plan_config(&data, "busy", Some(SessionMode::Plan))).await.unwrap();
    app.send("busy", prompt("working")).await.unwrap();
    let PromptDelivery::Queued { receipt: _held, .. } = app.send_with_mode("busy", prompt("queued"), Some(PromptMode::Queue)).await.unwrap()
        else { panic!("a running turn must hold the queued prompt") };
    let live = app.library().live("busy").unwrap();
    let root = live.writer.with_dom(Dom::clone).root().unwrap().id;
    let review = live.writer.commit(omgui_core_api::Draft::insert(root, ElementKind::Decision, [
        (attr::KIND, Value::from("plan")), (attr::STATUS, Value::from("waiting")),
    ], "1. Do it")).unwrap().node;
    tokio::time::timeout(Duration::from_secs(2), feed.recv()).await.expect("the review is published").expect("the feed is open");
    let error = app.answer("busy", review, decide(answer::APPROVE)).await.unwrap_err();
    assert_eq!(error.code, Errc::Busy, "{}", error.message);
    assert_eq!(app.snapshot("busy").unwrap().get(review).unwrap().str_attr(attr::STATUS), Some("waiting"),
        "a refused approval leaves the review answerable");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn plan_relaunch_refreshes_live_model_and_effort() {
    use omgui_harness_api::workspace::Selection;
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().to_owned(), NodeKey([9; 32]), "local".into()).unwrap();
    let capabilities = Capabilities::builder().host_tools().model_switch(ModelSwitch::PerCall).build();
    let adapter = ScriptedAdapter::new("omp").capabilities(capabilities)
        .models(&[("example/small", &[]), ("example/large", &[])]);
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    let config = SessionConfig {
        session_id: "live".into(), cwd: data.path().to_owned(), approval_mode: Some("always-ask".into()),
        model: Some("example/small".into()), ..SessionConfig::default()
    };
    app.start("omp", config).await.unwrap();
    app.set_session_control("live", Selection::Model("example/large".into())).await.unwrap();
    let live = app.library().live("live").unwrap();
    let root = live.writer.with_dom(Dom::clone).root().unwrap().id;
    live.writer.commit(omgui_core_api::Draft::set(root, attr::EFFORT, "high")).unwrap();

    app.set_mode("live", SessionMode::Plan).await.unwrap();
    let plan = adapter.seen().configs.last().cloned().unwrap();
    assert_eq!(plan.model.as_deref(), Some("example/large"), "the live model survives entering Plan");
    assert_eq!(plan.effort.as_deref(), Some("high"), "the live effort survives entering Plan");

    let mut feed = app.subscribe();
    app.send("live", prompt("write the plan")).await.unwrap();
    let review = waiting(&app, "live", DecisionKind::Plan, &mut feed).await;
    approve_plan(&app, "live", review).await;
    let normal = adapter.seen().configs.last().cloned().unwrap();
    assert_eq!(normal.model.as_deref(), Some("example/large"), "the live model survives the return to Normal");
    assert_eq!(normal.effort.as_deref(), Some("high"), "the live effort survives the return to Normal");
    app.shutdown().await.unwrap();
}
