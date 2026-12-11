//! Desktop integration tests for headless session interop.

use omgui_ui_session::sessions::StateAccess as _;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use omgui_bus::{SessionId, SessionWriter};
use omgui_contracts_base::delegation::AccessLevel;
use omgui_core::{CallStatus, Dom, Draft, ElementKind, JobStatus, NodeId, PatchSink, Role, TurnStatus, Value, attr};
use serde_json::{Value as Json, json};
use omgui_contracts_harness::{Prompt, SessionConfig};
use omgui_contracts_base::tools::CallCtx;
use omgui_util::LockExt;
use tokio::sync::{mpsc, oneshot, watch};

use omgui_ui_core::app::{App, Message};
use omgui_ui_session::sessions::{self, Change};
use omgui_app::delegation::*;
use omgui_contracts_harness::{Adapter, Answer, Capabilities, Feature, HarnessSession, LaunchReviewFile};
use omgui_contracts_account::McpTransport;
use omgui_harness::testing::ScriptedAdapter;

fn call(writer: &SessionWriter, args: &Json) -> NodeId { call_named(writer, "mcp__loa__delegate", args) }

fn call_named(writer: &SessionWriter, tool: &str, args: &Json) -> NodeId {
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, Value::from(tool)), (attr::STATUS, CallStatus::Running.into())], "")).unwrap().node;
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
    call
}

fn request(session: &str, operation: Operation) -> (Message, oneshot::Receiver<Reply>) {
    let (reply, recv) = oneshot::channel();
    let request = Request { session: session.to_owned(), operation, reply: Arc::new(Mutex::new(Some(reply))), retries: 0 };
    (Message::from(omgui_ui_tools::tools::Msg::Interop(request)), recv)
}

/// Drives individual tool requests to the app test loop for precise acknowledgement ordering.
struct Interop {
    send: mpsc::Sender<Request>,
    recv: tokio::sync::Mutex<mpsc::Receiver<Request>>,
    host: Option<Arc<omgui_mcp::HttpHost>>,
}

impl Default for Interop {
    fn default() -> Self {
        let (send, recv) = mpsc::channel(32);
        Self { send, recv: tokio::sync::Mutex::new(recv), host: None }
    }
}

impl Interop {
    fn tools(&self) -> Vec<omgui_contracts_base::tools::ToolSpec> { tool_specs(&self.send) }
    fn server(&self) -> omgui_mcp::ToolServer { omgui_mcp::ToolServer::new(self.tools(), "loa") }
}

fn idle(app: &App, child: &str) -> bool {
    app.sessions().get(child).is_some() && !app.services.application.starting_delegation(child)
}

fn result_owed(app: &App, parent: &str, child: &str) -> bool {
    app.services.application.snapshot(parent).is_ok_and(|dom| task_job(&dom, child).is_some_and(|job| {
        job.str_attr(attr::STATUS).and_then(JobStatus::parse).is_some_and(|status| status != JobStatus::Running)
            && !job.bool_attr(attr::RESULT_ACKNOWLEDGED).unwrap_or_default()
    }))
}

fn tool_question(app: &App, child: &str) -> Option<NodeId> {
    app.services.application.snapshot(child).ok()?.iter()
        .find(|node| node.is_waiting_decision() && node.str_attr(attr::REQUEST_ID) == Some(child_decisions::QUESTION_REQUEST))
        .map(|node| node.id)
}

fn finish(app: &mut App, child: &str, status: JobStatus, text: String) -> iced::Task<Message> {
    omgui_ui_tools::tools::finish_delegation(app, child, status, text)
}

fn release_ready(app: &mut App, parent: &SessionId) -> iced::Task<Message> {
    omgui_ui_tools::tools::release_delegation_results(app, parent)
}

fn reserve_turn(app: &mut App, child: &str) -> Result<(), &'static str> { app.services.application.reserve_delegated_turn(child) }
fn is_active_child(app: &App, parent: &str, child: &str) -> bool { app.services.application.is_active_child(parent, child) }

fn detach(app: &mut App, parent: &str, child: &str) -> iced::Task<Message> {
    omgui_ui_tools::tools::detach_delegation(app, parent, child)
}

/// Registers a scripted omp adapter pinned to a missing executable, so tool discovery never launches
/// the real `omp` on PATH (CI installs one; a slow start outlasts `TestApp::run`'s 10 s wait).
fn add_omp(app: &mut App, adapter: ScriptedAdapter) {
    let missing = app.services.dirs.data.join("no-omp");
    app.services.harnesses.add_adapter(Arc::new(adapter), "omp", true, None, Some(missing));
}

fn target(app: &mut App) -> ScriptedAdapter {
    let target = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().queue_mid_turn().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    add_omp(app, target.clone());
    target
}

#[test]
fn delegation_starts_a_child_in_the_callers_workspace_and_reuses_its_request_id() {
    let mut test = crate::app::tests::TestApp::test("claude");
    let target = target(&mut test.app);
    test.prompt("Private parent prompt");
    let parent = test.app.sessions().active.clone().unwrap();
    let writer = test.app.sessions().get(parent.as_str()).unwrap().writer.clone().unwrap();
    let parent_root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::set(parent_root, attr::PROJECT, "original-project")).unwrap();
    let args = json!({"harness":"omp","model":"@slow","role":"reviewer","task":"Check the supplied text","title":"Review","request_id":"review-1","mode":"async"});
    let call = call(&writer, &args);
    let args: Delegate = serde_json::from_value(args).unwrap();
    let (capabilities, mut recv) = request(parent.as_str(), Operation::Capabilities);
    test.send(capabilities);
    let Reply::Capabilities(capabilities) = recv.try_recv().unwrap() else { panic!("expected capabilities") };
    assert_eq!(capabilities["caller_access"], "read-only");
    assert_eq!(capabilities["targets"][0]["harness"], "omp");
    assert_eq!(capabilities["targets"][0]["access"], json!(["read-only"]));

    let escalate = Delegate { access: Some("full".into()), ..args.clone() };
    let (message, mut recv) = request(parent.as_str(), Operation::Delegate(escalate));
    test.send(message);
    assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Err("access_escalation_denied"))));
    for model in ["-x", " @slow", "with space"] {
        let invalid = Delegate { model: Some(model.into()), ..args.clone() };
        let (message, mut recv) = request(parent.as_str(), Operation::Delegate(invalid));
        test.send(message);
        assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Err("invalid_model"))));
    }
    assert!(target.seen().configs.is_empty());
    let (message, mut recv) = request(parent.as_str(), Operation::Delegate(args.clone()));
    test.send(message);
    let Reply::Delegate(Ok((child, status, _))) = recv.try_recv().unwrap() else { panic!("expected a delegation") };
    test.until("the new delegated session is projected", |app| app.sessions().get(&child).is_some());
    assert_eq!(test.app.sessions().active.as_ref(), Some(&parent));
    let child_session = test.app.sessions().get(&child).unwrap();
    child_session.with_journal(|dom| {
        let root = dom.root().unwrap();
        assert_eq!(root.str_attr(attr::PARENT_SESSION), Some(parent.as_str()));
        assert_eq!(root.int_attr(attr::PARENT_CALL), i64::try_from(call.0).ok());
        assert_eq!(root.str_attr(attr::DELEGATED_ACCESS), Some("read-only"));
        assert_eq!(root.str_attr(attr::TITLE), Some("Review"));
    });
    let seen = target.seen();
    assert_eq!(seen.configs.len(), 1);
    assert_eq!(seen.configs[0].cwd, test.app.sessions().get(parent.as_str()).unwrap().cwd().unwrap());
    assert_eq!(seen.configs[0].project.as_deref(), Some("original-project"));
    assert_eq!(seen.configs[0].model.as_deref(), Some("@slow"));
    assert!(seen.configs[0].mcp_servers.is_empty());
    let tools: Vec<_> = seen.configs[0].host_tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(tools, ["session_info", "interop_capabilities", "workload_status", "delegate", "task_status", "task_wait", "task_cancel", "task_answer",
        "sessions_list", "session_read", "session_send", "session_wait", "session_interrupt", "board_titles", "board_read",
        "board_post", "board_edit", "board_reply", "board_status", "board_channel", "jam_done", "jam_graph", "jam_graph_write", "jam_incident", "task_question"]);
    assert_eq!(seen.prompts, ["Act as the reviewer sub-agent.\n\nCheck the supplied text"]);
    let generation = test.app.sessions().get(parent.as_str()).unwrap().feed_generation;
    test.send(Message::from(sessions::Msg::Feed(parent.clone(), generation, sessions::Feed::Synced(Arc::new(writer.with_dom(Dom::clone))))));
    {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), omgui_ui_shell::shell::view(&test.app));
        assert!(ui.find("omp · @slow").is_ok(), "the parent shows the delegated tab and target");
    }
    assert!(!omgui_ui_session::sessions::subagents::showing_child(&test.app), "a new tab keeps the parent selected");
    test.send(Message::from(omgui_ui_panels::panels::subagents::Msg::Select(Some(child.clone()))));
    assert!(omgui_ui_session::sessions::subagents::showing_child(&test.app));
    let in_recents = |app: &App| omgui_ui_shell::shell::sidebar::recents(app).iter().any(|row| row.id == child);
    assert!(!in_recents(&test.app));
    test.send(Message::Shell(omgui_ui_core::shell::Msg::Sidebar(omgui_ui_core::shell::sidebar::Msg::ShowDelegated(true))));
    assert!(in_recents(&test.app));
    test.until("the opening turn settles", |_| terminal(&status.borrow()));
    assert_eq!(status.borrow()["text"], "ok");
    writer.with_dom(|dom| {
        let job = dom.children_of_kind(call, ElementKind::Job).next().unwrap();
        assert_eq!(job.str_attr(attr::SESSION), Some(child.as_str()));
        assert_eq!(job.str_attr(attr::STATUS), Some("done"));
    });
    use iced::futures::FutureExt;
    let transport = Interop::default();
    let tools = transport.tools();
    let delegate = tools.iter().find(|tool| tool.name == "delegate").unwrap();
    let args = serde_json::to_value(args).unwrap();
    reserve_turn(&mut test.app, &child).unwrap();
    assert!(test.app.services.application.starting_delegation(&child));
    let retry_opening = |test: &mut crate::app::tests::TestApp| {
        let mut retry = (delegate.run)(CallCtx { session_id: parent.as_str().to_owned(), ..Default::default() }, args.clone());
        assert!(retry.as_mut().now_or_never().is_none());
        let request = transport.recv.try_lock().unwrap().try_recv().unwrap();
        test.send(Message::from(omgui_ui_tools::tools::Msg::Interop(request)));
        let output = retry.now_or_never().unwrap().unwrap();
        assert!(!output.is_error);
        assert_eq!(serde_json::from_str::<Json>(&output.joined_text()).unwrap(), result(&child, JobStatus::Done, "ok", false));
        assert!(!result_owed(&test.app, parent.as_str(), &child));
        assert!(transport.recv.try_lock().unwrap().try_recv().is_err());
    };
    retry_opening(&mut test);
    assert_eq!(test.app.services.application.delegation_status(parent.as_str(), &child).unwrap()["status"], "working");
    let completion = finish(&mut test.app, &child, JobStatus::Done, "Follow-up answer".into());
    test.run(completion);
    assert_eq!(test.app.services.application.delegation_status(parent.as_str(), &child).unwrap()["text"], "Follow-up answer");
    retry_opening(&mut test);
    assert_eq!(target.seen().configs.len(), 1);
}

#[test]
fn overlapping_retries_share_the_job_on_the_oldest_equivalent_call() {
    let mut test = crate::app::tests::TestApp::test("claude");
    let target = target(&mut test.app);
    test.prompt("Delegate a task");
    let parent = test.app.sessions().active.clone().unwrap();
    let writer = test.app.sessions().get(parent.as_str()).unwrap().writer.clone().unwrap();
    let input = json!({"harness":"omp","task":"Review","request_id":"retry","mode":"async"});
    let first = call(&writer, &input);
    let second = call(&writer, &input);
    let args: Delegate = serde_json::from_value(input).unwrap();
    let (original, mut original_reply) = request(parent.as_str(), Operation::Delegate(args.clone()));
    let (retry, mut retry_reply) = request(parent.as_str(), Operation::Delegate(args));
    test.send(original);
    test.send(retry);
    let Reply::Delegate(Ok((child, _, _))) = original_reply.try_recv().unwrap() else { panic!("expected a child") };
    let Reply::Delegate(Ok((same, _, _))) = retry_reply.try_recv().unwrap() else { panic!("expected the existing child") };
    assert_eq!(child, same);
    test.until("the shared child is started", |_| !target.seen().configs.is_empty());
    assert_eq!(target.seen().configs.len(), 1);
    writer.with_dom(|dom| {
        assert_eq!(delegations(dom).count(), 1);
        assert_eq!(dom.children_of_kind(first, ElementKind::Job).next().unwrap().str_attr(attr::SESSION), Some(child.as_str()));
        assert!(dom.children_of_kind(second, ElementKind::Job).next().is_none());
    });
}

#[tokio::test]
async fn wait_returns_the_terminal_answer_or_upgrades_on_timeout() {
    let (send, mut requests) = mpsc::channel(1);
    let (_, completed) = watch::channel(result("child", JobStatus::Done, "answer", false));
    let delivery = Arc::new(Mutex::new(Delivery::Waiting));
    let value = delegate_result(send.clone(), "parent".into(), "child".into(), completed, delivery.clone(), Mode::Wait, Duration::ZERO).await;
    assert_eq!(value["text"], "answer");
    assert_eq!(*delivery.locked(), Delivery::Acknowledged);
    assert!(requests.try_recv().is_err());

    let (_running, updates) = watch::channel(working("child"));
    let delivery = Arc::new(Mutex::new(Delivery::Waiting));
    let value = delegate_result(send, "parent".into(), "child".into(), updates, delivery.clone(), Mode::Wait, Duration::from_millis(1)).await;
    assert_eq!(value, working("child"));
    assert_eq!(*delivery.locked(), Delivery::Wake);
    let request = requests.try_recv().unwrap();
    assert_eq!(request.session, "parent");
    assert!(matches!(request.operation, Operation::Wake(id, state) if id == "child" && Arc::ptr_eq(&state, &delivery)));
}

type ToolFuture = std::pin::Pin<Box<dyn Future<Output = omgui_util::error::Result<omgui_contracts_base::tools::ToolOutput>> + Send>>;

/// Polls a tool call once, inside the app runtime its timers need.
fn poll_tool(test: &crate::app::tests::TestApp, call: &mut ToolFuture) -> Option<omgui_contracts_base::tools::ToolOutput> {
    use iced::futures::FutureExt;
    let _entered = test.runtime.enter();
    call.as_mut().now_or_never().map(|result| result.unwrap())
}

/// Runs the interop request a waiting tool call queued, if any.
fn service_tool(test: &mut crate::app::tests::TestApp, transport: &Interop) -> bool {
    let Ok(request) = transport.recv.try_lock().unwrap().try_recv() else { return false };
    test.send(Message::from(omgui_ui_tools::tools::Msg::Interop(request)));
    true
}

/// Delegates without running the start task, so the child stays live and running for the test.
fn delegate_without_starting(test: &mut crate::app::tests::TestApp, parent: &str, args: &Json) -> (String, Arc<Mutex<Delivery>>) {
    let files = vec![LaunchReviewFile { level: 0, path: "startup.md".into(), content: "Startup".into() }];
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_launch_review(files);
    add_omp(&mut test.app, adapter);
    let (reply, mut recv) = oneshot::channel();
    let request = Request {
        session: parent.to_owned(),
        operation: Operation::Delegate(serde_json::from_value(args.clone()).unwrap()),
        reply: Arc::new(Mutex::new(Some(reply))),
        retries: 0,
    };
    let _entered = test.runtime.enter();
    test.app.services.application.handle_interop(request);
    drop(_entered);
    let Reply::Delegate(Ok((child, _, delivery))) = recv.try_recv().unwrap() else { panic!("expected a child") };
    (child, delivery)
}

/// Ends the parent's simulated tool turn, so a queued notice can reach it.
fn finish_parent_turn(test: &mut crate::app::tests::TestApp, writer: &SessionWriter, parent: &str, call: NodeId) {
    let turn = writer.with_dom(|dom| dom.get(call).unwrap().parent);
    let finished = writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap().seq;
    test.until("the parent is ready for notices", |app| {
        app.sessions().get(parent).is_some_and(|session| session.dom.seq() >= finished && !session.busy())
    });
}

fn wait_tool<'a>(tools: &'a [omgui_contracts_base::tools::ToolSpec]) -> &'a omgui_contracts_base::tools::ToolSpec {
    tools.iter().find(|tool| tool.name == "task_wait").expect("task_wait is registered")
}

#[test]
fn task_wait_returns_a_result_that_finishes_during_the_wait_and_suppresses_its_notice() {
    let mut test = crate::app::tests::TestApp::test("claude");
    target(&mut test.app);
    let parent = test.session("Parent prompt");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"Review","mode":"async"});
    let call = call(&writer, &args);
    let (child, delivery) = delegate_without_starting(&mut test, &parent, &args);
    let transport = Interop::default();
    let tools = transport.tools();
    let mut waiting = (wait_tool(&tools).run)(CallCtx { session_id: parent.clone(), ..Default::default() },
        json!({"id": child, "timeout_ms": 60_000}));
    assert!(poll_tool(&test, &mut waiting).is_none());
    assert!(service_tool(&mut test, &transport), "task_wait observes the child before waiting");
    assert!(poll_tool(&test, &mut waiting).is_none());
    assert!(!service_tool(&mut test, &transport), "the wait holds no request while the child runs");

    let completion = finish(&mut test.app, &child, JobStatus::Done, "final answer".into());
    test.run(completion);
    assert!(poll_tool(&test, &mut waiting).is_none());
    assert_eq!(*delivery.locked(), Delivery::Wake, "observing a terminal result acknowledges nothing");
    assert!(service_tool(&mut test, &transport), "the observed snapshot is acknowledged");
    assert_eq!(*delivery.locked(), Delivery::Acknowledged);
    let output = poll_tool(&test, &mut waiting).expect("task_wait returns the acknowledged snapshot");
    assert!(!output.is_error);
    assert_eq!(serde_json::from_str::<Json>(&output.joined_text()).unwrap(), result(&child, JobStatus::Done, "final answer", false));
    assert!(!result_owed(&test.app, &parent, &child));

    finish_parent_turn(&mut test, &writer, &parent, call);
    let prompts = test.harness.seen().prompts.len();
    let ready = release_ready(&mut test.app, &SessionId::from(parent.as_str()));
    test.run(ready);
    assert_eq!(test.harness.seen().prompts.len(), prompts, "an acknowledged result never wakes the parent");
}

#[test]
fn task_wait_times_out_as_working_and_leaves_the_wake_owed() {
    let mut test = crate::app::tests::TestApp::test("claude");
    target(&mut test.app);
    let parent = test.session("Parent prompt");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"Review","mode":"async"});
    let call = call(&writer, &args);
    let (child, delivery) = delegate_without_starting(&mut test, &parent, &args);
    let transport = Interop::default();
    let tools = transport.tools();
    let mut waiting = (wait_tool(&tools).run)(CallCtx { session_id: parent.clone(), ..Default::default() },
        json!({"id": child, "timeout_ms": 5}));
    assert!(poll_tool(&test, &mut waiting).is_none());
    assert!(service_tool(&mut test, &transport));
    assert!(poll_tool(&test, &mut waiting).is_none());
    test.runtime.block_on(async { tokio::time::sleep(Duration::from_millis(30)).await });
    let output = poll_tool(&test, &mut waiting).expect("the wait ends at its timeout");
    assert!(!output.is_error);
    assert_eq!(serde_json::from_str::<Json>(&output.joined_text()).unwrap(), working(&child));
    assert_eq!(*delivery.locked(), Delivery::Wake, "a timed-out wait leaves an owed wake owed");

    finish_parent_turn(&mut test, &writer, &parent, call);
    let harness = test.harness.clone();
    let before = harness.seen().prompts.len();
    let completion = finish(&mut test.app, &child, JobStatus::Done, "answer".into());
    test.run(completion);
    test.until("the completion notice reaches the parent", |_| harness.seen().prompts.len() > before);
    let prompts = harness.seen().prompts;
    assert_eq!(prompts.len(), before + 1, "the later completion still wakes the parent once");
    assert!(prompts.last().unwrap().contains(&child));
    assert!(prompts.last().unwrap().contains("\"text\":\"answer\""));
    assert_eq!(*delivery.locked(), Delivery::Acknowledged);
}

#[test]
fn task_wait_returns_an_already_finished_result_immediately() {
    let mut test = crate::app::tests::TestApp::test("claude");
    target(&mut test.app);
    let parent = test.session("Parent prompt");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"Review","mode":"async"});
    call(&writer, &args);
    let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let Reply::Delegate(Ok((child, status, _))) = recv.try_recv().unwrap() else { panic!("expected a child") };
    test.until("the child finishes", |_| terminal(&status.borrow()));
    let transport = Interop::default();
    let tools = transport.tools();
    let mut waiting = (wait_tool(&tools).run)(CallCtx { session_id: parent.clone(), ..Default::default() }, json!({"id": child}));
    assert!(poll_tool(&test, &mut waiting).is_none());
    assert!(service_tool(&mut test, &transport), "the wait observes the finished child");
    assert!(poll_tool(&test, &mut waiting).is_none());
    assert!(result_owed(&test.app, &parent, &child), "observing alone acknowledges nothing");
    assert!(service_tool(&mut test, &transport), "the observed snapshot is acknowledged");
    let output = poll_tool(&test, &mut waiting).expect("a finished child returns without waiting");
    assert!(!output.is_error);
    assert_eq!(serde_json::from_str::<Json>(&output.joined_text()).unwrap(), result(&child, JobStatus::Done, "ok", false));
    assert!(!result_owed(&test.app, &parent, &child));
    assert_eq!(test.harness.seen().prompts.len(), 1, "the result is not also sent as a notice");
}

#[test]
fn task_wait_dropped_before_the_ack_leaves_the_notice_owed() {
    let mut test = crate::app::tests::TestApp::test("claude");
    target(&mut test.app);
    let parent = test.session("Parent prompt");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"Review","mode":"async"});
    let call = call(&writer, &args);
    let (child, delivery) = delegate_without_starting(&mut test, &parent, &args);
    let transport = Interop::default();
    let tools = transport.tools();
    let mut waiting = (wait_tool(&tools).run)(CallCtx { session_id: parent.clone(), ..Default::default() },
        json!({"id": child, "timeout_ms": 60_000}));
    assert!(poll_tool(&test, &mut waiting).is_none());
    assert!(service_tool(&mut test, &transport));
    assert!(poll_tool(&test, &mut waiting).is_none());

    let completion = finish(&mut test.app, &child, JobStatus::Done, "answer".into());
    test.run(completion);
    // The waiter sees the terminal state and queues its acknowledgement, then is dropped before the app
    // handles it.
    assert!(poll_tool(&test, &mut waiting).is_none());
    drop(waiting);
    assert!(service_tool(&mut test, &transport), "the queued acknowledgement reaches the app");
    assert_eq!(*delivery.locked(), Delivery::Wake, "a dropped wait acknowledges nothing");

    let before = test.harness.seen().prompts.len();
    finish_parent_turn(&mut test, &writer, &parent, call);
    let ready = release_ready(&mut test.app, &SessionId::from(parent.as_str()));
    test.run(ready);
    let prompts = test.harness.seen().prompts;
    assert_eq!(prompts.len(), before + 1, "an unacknowledged result still wakes the parent");
    assert!(prompts.last().unwrap().contains(&child) && prompts.last().unwrap().contains("\"text\":\"answer\""));
}

#[test]
fn task_wait_returns_the_observed_snapshot_without_acknowledging_a_new_turn() {
    let mut test = crate::app::tests::TestApp::test("claude");
    target(&mut test.app);
    let parent = test.session("Parent prompt");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"Review","mode":"async"});
    call(&writer, &args);
    let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let Reply::Delegate(Ok((child, status, _))) = recv.try_recv().unwrap() else { panic!("expected a child") };
    test.until("the child finishes", |_| terminal(&status.borrow()));
    let transport = Interop::default();
    let tools = transport.tools();
    let mut waiting = (wait_tool(&tools).run)(CallCtx { session_id: parent.clone(), ..Default::default() }, json!({"id": child}));
    assert!(poll_tool(&test, &mut waiting).is_none());
    assert!(service_tool(&mut test, &transport));
    assert!(poll_tool(&test, &mut waiting).is_none());

    // A follow-up turn starts and finishes after the first terminal state was observed but before the ack.
    reserve_turn(&mut test.app, &child).unwrap();
    let second = finish(&mut test.app, &child, JobStatus::Done, "second answer".into());
    test.run(second);
    assert!(service_tool(&mut test, &transport), "the stale snapshot is acknowledged late");
    let output = poll_tool(&test, &mut waiting).expect("task_wait returns its observed snapshot");
    assert!(!output.is_error);
    assert_eq!(serde_json::from_str::<Json>(&output.joined_text()).unwrap(), result(&child, JobStatus::Done, "ok", false));
    let job = writer.with_dom(|dom| task_job(dom, &child).unwrap().id);
    assert_ne!(writer.with_dom(|dom| dom.get(job).unwrap().bool_attr(attr::RESULT_ACKNOWLEDGED)), Some(true), "a newer turn is never acknowledged by the old snapshot");
}

#[test]
fn task_wait_refuses_unknown_and_foreign_tasks() {
    let mut test = crate::app::tests::TestApp::test("claude");
    target(&mut test.app);
    let parent = test.session("Parent prompt");
    let other = test.session("Other prompt");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"Review"});
    call(&writer, &args);
    let (child, _) = delegate_without_starting(&mut test, &parent, &args);
    let transport = Interop::default();
    let tools = transport.tools();
    for (caller, id) in [(parent.as_str(), "missing"), (other.as_str(), child.as_str())] {
        let mut waiting = (wait_tool(&tools).run)(CallCtx { session_id: caller.to_owned(), ..Default::default() }, json!({"id": id}));
        assert!(poll_tool(&test, &mut waiting).is_none());
        assert!(service_tool(&mut test, &transport));
        let output = poll_tool(&test, &mut waiting).expect("a refused task returns at once");
        assert!(output.is_error);
        assert_eq!(serde_json::from_str::<Json>(&output.joined_text()).unwrap()["code"], "task_not_found");
    }
}

#[test]
fn task_wait_clamps_its_timeout_to_25_minutes() {
    assert_eq!(wait_timeout(None), Duration::from_millis(600_000));
    assert_eq!(wait_timeout(Some(5)), Duration::from_millis(5));
    assert_eq!(wait_timeout(Some(u64::MAX)), Duration::from_millis(1_500_000));
}

#[test]
fn stopping_parent_routes_attached_workers_and_supported_native_jobs_to_their_owners() {
    use omgui_contracts_harness::{Feature, SessionState};
    use crate::app::tests::TestBinding;

    for native in [true, false] {
        let mut test = crate::app::tests::TestApp::test("claude");
        let adapter = target(&mut test.app).with_question();
        add_omp(&mut test.app, adapter.clone());
        let parent = SessionId::from(test.session("Parent prompt"));
        let writer = test.app.sessions().get(parent.as_str()).unwrap().writer.clone().unwrap();
        let mut launch = |title: &str| {
            let args = json!({"harness":"omp","task":title,"title":title});
            call(&writer, &args);
            let (message, mut recv) = request(parent.as_str(), Operation::Delegate(serde_json::from_value(args).unwrap()));
            test.send(message);
            let Reply::Delegate(Ok((id, _, _))) = recv.try_recv().unwrap() else { panic!("expected child") };
            test.until("child is waiting", |app| task_job(&app.sessions().get(parent.as_str()).unwrap().dom, &id)
                .is_some_and(|job| job.bool_attr(attr::WAITING_FOR_INPUT) == Some(true)));
            id
        };
        let keep = launch("Independent");
        let stop = launch("Attached");
        let detached = detach(&mut test.app, parent.as_str(), &keep);
        test.run(detached);
        let reopen = sessions::open(&mut test.app, parent.clone());
        test.run(reopen);
        let features = if native { &[Feature::CancelSubagent][..] } else { &[] };
        let fake = ScriptedAdapter::new("fake").capabilities(Capabilities::builder().features(features).build());
        test.app.services.harnesses.add_adapter(Arc::new(fake), "fake", true, None, None);
        let binding = Arc::new(TestBinding::new(SessionState::Idle));
        let session = test.app.sessions_mut().get_mut(parent.as_str()).unwrap();
        session.harness = Some(binding.clone());
        let turn = writer.with_dom(|dom| sessions::turns(dom).last().unwrap().id);
        writer.commit(Draft::insert(turn, ElementKind::Job, [(attr::ID, "coordinator"), (attr::KIND, "subagent"), (attr::STATUS, "running")], "")).unwrap();
        session.dom = writer.with_dom(Clone::clone);
        session.stop = true;
        let ended = sessions::react(&mut test.app, &Change::TurnEnded { session: parent.clone(), turn, status: TurnStatus::Cancelled });
        test.run(ended);
        let ask = test.app.shell.ask.take().expect("attached workers can be stopped");
        assert_eq!(ask.text, if native { "2 agents are still running. Stop them too?" } else { "1 agent is still running. Stop them too?" });
        test.send(ask.yes);
        test.until("the attached worker closes", |app| app.sessions().get(&stop).is_none());
        assert!(test.app.sessions().get(&stop).is_none());
        assert!(test.app.sessions().get(&keep).is_some());
        assert_eq!(adapter.seen().interrupts, 1);
        assert_eq!(binding.cancelled(), if native { vec!["coordinator".to_owned()] } else { Vec::new() });
    }
}

#[test]
fn delegated_tab_renders_streamed_output_and_stops_the_child() {
    use omgui_ui_shell::shell::chat_tile;

    let mut test = crate::app::tests::TestApp::test("claude");
    let adapter = target(&mut test.app).with_question();
    add_omp(&mut test.app, adapter.clone());
    let parent = test.session("Parent prompt");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","title":"Check streaming","task":"Pick a color","mode":"async"});
    call(&writer, &args);
    let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let Reply::Delegate(Ok((child, status, _))) = reply.try_recv().unwrap() else { panic!("expected a child") };
    test.until("the delegated tab is waiting for input", |app| {
        task_job(&app.sessions().get(&parent).unwrap().dom, &child).and_then(|job| job.bool_attr(attr::WAITING_FOR_INPUT)) == Some(true)
    });

    let messages = {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), chat_tile(&test.app));
        assert!(ui.find("Waiting for input").is_ok());
        ui.click("Check streaming").expect("the parent shows a selectable delegated tab");
        ui.into_messages()
    };
    for message in messages { test.send(message); }
    assert!(omgui_ui_session::sessions::subagents::showing_child(&test.app));

    let writer = test.app.sessions().get(&child).unwrap().writer.clone().unwrap();
    let turn = writer.with_dom(|dom| sessions::turns(dom).next().unwrap().id);
    let output = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "")).unwrap();
    writer.commit(Draft::append(output.node, "Transcript update for this child")).unwrap();
    test.until("the child feed applies the streamed output", |app| {
        app.sessions().get(&child).and_then(|session| session.dom.get(output.node))
            .is_some_and(|message| message.text == "Transcript update for this child")
    });

    let messages = {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), chat_tile(&test.app));
        assert!(ui.find("Transcript update for this child").is_ok());
        ui.click("Stop").expect("the live delegated tab shows Stop");
        ui.into_messages()
    };
    for message in messages { test.send(message); }
    test.until("the child closes and its transcript reports cancellation", |app| {
        status.borrow()["status"] == "cancelled" && app.sessions().get(&child).is_none()
    });
    assert_eq!(status.borrow()["status"], "cancelled");
    assert!(test.app.sessions().get(&child).is_none());
    assert_eq!(adapter.seen().interrupts, 1);
    assert_eq!(test.app.sessions().active.as_ref().map(SessionId::as_str), Some(parent.as_str()));
}

#[test]
fn async_result_wakes_the_parent_once_unless_status_acknowledges_it() {
    for poll in [false, true] {
        let mut test = crate::app::tests::TestApp::test("claude");
        target(&mut test.app);
        let parent = test.session("Parent prompt");
        let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
        let args = json!({"harness":"omp","task":"Check the supplied text","mode":"async","request_id":"review"});
        let call = call(&writer, &args);
        let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(args.clone()).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((child, status, _))) = recv.try_recv().unwrap() else { panic!("expected a delegation") };
        test.until("the child finishes", |_| terminal(&status.borrow()));
        assert_eq!(test.harness.seen().prompts, ["Parent prompt"]);

        if poll {
            let (message, mut recv) = request(&parent, Operation::Status(child.clone()));
            test.send(message);
            let Reply::Status(Ok(value)) = recv.try_recv().unwrap() else { panic!("expected a task status") };
            assert_eq!(value["status"], "done");
            assert_eq!(value["text"], "ok");
            assert_eq!(value["read"]["id"], child);
        }

        let turn = writer.with_dom(|dom| dom.get(call).unwrap().parent);
        let finished = writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap().seq;
        test.until("the parent processes its completed turn", |app| {
            app.sessions().get(&parent).is_some_and(|session| session.dom.seq() >= finished && !session.busy())
        });
        let (message, _) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let (repeat, _) = request(&parent, Operation::Wake(child.clone(), Arc::new(Mutex::new(Delivery::Wake))));
        test.send(repeat);
        let prompts = test.harness.seen().prompts;
        assert_eq!(prompts.len(), if poll { 1 } else { 2 });
        if !poll {
            assert!(prompts[1].contains(&child));
            assert!(prompts[1].contains("\"text\":\"ok\""));
        }
    }
}

#[test]
fn child_decisions_notify_the_user_and_only_relay_opted_in_questions() {
    use omgui_core::{DecisionKind, DecisionStatus, answer};

    for parent_answers in [false, true] {
        let mut test = crate::app::tests::TestApp::test("claude");
        let adapter = target(&mut test.app).with_question();
        add_omp(&mut test.app, adapter);
        let parent = test.session("Parent prompt");
        let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
        let mut args = json!({"harness":"omp","task":"Pick a color","mode":"async"});
        if parent_answers { args["answer_by"] = json!("parent"); }
        let call = call(&writer, &args);
        let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((child, status, _))) = reply.try_recv().unwrap() else { panic!("expected a child") };
        let job = task_job(&test.app.sessions().get(&parent).unwrap().with_journal(Dom::clone), &child).unwrap().id;
        test.until("the child decision is shown on its parent’s subagent row", |app| {
            app.sessions().get(&parent).unwrap().dom.get(job).and_then(|job| job.bool_attr(attr::WAITING_FOR_INPUT)) == Some(true)
        });
        assert_eq!(test.harness.seen().prompts, ["Parent prompt"]);

        let child_writer = test.app.sessions().get(&child).unwrap().writer.clone().unwrap();
        let (decision, turn, root) = child_writer.with_dom(|dom| {
            let decision = dom.iter().find(|node| node.is_waiting_decision()).unwrap();
            (decision.id, decision.parent, dom.root().unwrap().id)
        });
        assert!(omgui_ui_decisions::decisions::is_open(test.app.sessions().get(&child).unwrap(), decision));
        let (message, mut reply) = request(&parent, Operation::Status(child.clone()));
        test.send(message);
        let Reply::Status(Ok(polled)) = reply.try_recv().unwrap() else { panic!("expected status") };
        assert_eq!(polled["status"], "waiting_for_input");
        assert_eq!(polled, *status.borrow());
        assert_eq!(polled["questions"][0]["decision"], if parent_answers { json!(decision) } else { Json::Null });

        let answer_request = |test: &mut crate::app::tests::TestApp, caller: &str, decision: NodeId, value: &str| {
            let args = serde_json::from_value(json!({"id":child,"decision":decision,"answer":value})).unwrap();
            let (message, reply) = request(caller, Operation::Answer(args));
            test.send(message);
            let Reply::Answer(result) = test.runtime.block_on(reply).unwrap() else { panic!("expected answer result") };
            result
        };
        assert_eq!(answer_request(&mut test, &child, decision, "Blue"), Err("task_not_found"));
        if parent_answers {
            for kind in [DecisionKind::Approval, DecisionKind::Plan, DecisionKind::Form] {
                let blocked = child_writer.commit(Draft::insert(root, ElementKind::Decision, [
                    (attr::KIND, Value::from(kind)), (attr::STATUS, DecisionStatus::Waiting.into())
                ], "User must decide")).unwrap();
                assert_eq!(answer_request(&mut test, &parent, blocked.node, answer::ALLOW_SESSION), Err("decision_requires_user"));
                child_writer.commit(Draft::set(blocked.node, attr::STATUS, DecisionStatus::Cancelled)).unwrap();
            }
            child_writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, "full")).unwrap();
            assert_eq!(answer_request(&mut test, &parent, decision, "Blue"), Err("access_escalation_denied"));
            child_writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, "read-only")).unwrap();
        } else {
            assert_eq!(answer_request(&mut test, &parent, decision, "Blue"), Err("parent_answer_not_enabled"));
        }

        let parent_turn = writer.with_dom(|dom| dom.get(call).unwrap().parent);
        let done = writer.commit(Draft::set(parent_turn, attr::STATUS, TurnStatus::Done)).unwrap().seq;
        let parent_harness = test.harness.clone();
        test.until("the parent processes the turn and receives any opted-in notice", |app| {
            app.sessions().get(&parent).unwrap().dom.seq() >= done
                && (!parent_answers || parent_harness.seen().prompts.len() > 1)
        });
        if parent_answers {
            let prompts = test.harness.seen().prompts;
            assert_eq!(prompts.len(), 2);
            assert!(prompts[1].contains("Which color should I use?"));
            assert!(prompts[1].contains(&child));
            assert!(matches!(answer_request(&mut test, &parent, decision, "Blue"), Ok(value) if value["status"] == "answered"));
        } else {
            assert_eq!(test.harness.seen().prompts, ["Parent prompt"]);
            let open = omgui_ui_panels::panels::subagents::open_child(&mut test.app, child.clone());
            test.run(open);
            assert!(omgui_ui_decisions::decisions::focused(&test.app));
            test.send(Message::from(omgui_ui_decisions::decisions::Msg::Key(omgui_ui_decisions::decisions::Shortcut::Pick(1))));
            test.send(Message::from(omgui_ui_decisions::decisions::Msg::Key(omgui_ui_decisions::decisions::Shortcut::Confirm)));
        }
        assert_eq!(answer_request(&mut test, &parent, decision, "Red"), Err(if parent_answers { "decision_not_waiting" } else { "parent_answer_not_enabled" }));
        child_writer.with_dom(|dom| {
            let answered = dom.get(decision).unwrap();
            assert_eq!(answered.attr(attr::ANSWER).unwrap().str_items().collect::<Vec<_>>(), ["Blue"]);
            assert_eq!(dom.get(turn).unwrap().str_attr(attr::STATUS), Some("done"));
        });
        test.until("the notice clears", |app| app.sessions().get(&parent).unwrap().dom.get(job)
            .is_some_and(|job| job.str_attr(attr::STATUS) == Some("done") && job.bool_attr(attr::WAITING_FOR_INPUT) == Some(false)));
    }
}

#[test]
fn child_question_tool_uses_the_same_pending_card_and_answer_path() {
    let mut test = crate::app::tests::TestApp::test("claude");
    let adapter = target(&mut test.app).with_question();
    add_omp(&mut test.app, adapter.clone());
    let parent = test.session("Parent prompt");
    assert!(!test.app.services.application.interop_tools().iter().any(|tool| tool.name == "task_question"));
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"Pick a color","answer_by":"parent"});
    call(&writer, &args);
    let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let Reply::Delegate(Ok((child, _, _))) = reply.try_recv().unwrap() else { panic!("expected a child") };
    test.until("the child waits in its first turn", |app| app.services.application.snapshot(&child).is_ok_and(|dom| dom.iter().any(|node| node.is_waiting_decision())));
    assert!(adapter.seen().configs[0].host_tools.iter().any(|tool| tool.name == "task_question"));

    let ask = || Operation::Question(serde_json::from_value(json!({"question":"Which format?","options":["Text","JSON"]})).unwrap());
    let (message, mut reply) = request(&parent, ask());
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Question(Err("task_not_found"))));

    let (message, mut answer) = request(&child, ask());
    test.send(message);
    assert!(matches!(answer.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    let decision = tool_question(&test.app, &child).unwrap();
    let (message, mut reply) = request(&child, ask());
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Question(Err("question_already_waiting"))));
    test.until("the tool question has a decision card", |app| omgui_ui_decisions::decisions::is_open(app.sessions().get(&child).unwrap(), decision));

    let (message, reply) = request(&parent, Operation::Answer(serde_json::from_value(
        json!({"id":child,"decision":decision,"answer":"JSON"})
    ).unwrap()));
    test.send(message);
    let reply = test.runtime.block_on(reply).unwrap();
    assert!(matches!(reply, Reply::Answer(Ok(value)) if value["status"] == "answered"));
    assert!(matches!(answer.try_recv().unwrap(), Reply::Question(Ok(value)) if value["answers"] == json!(["JSON"])));
    assert!(tool_question(&test.app, &child).is_none());

    let (message, mut answer) = request(&child, ask());
    test.send(message);
    let (message, mut reply) = request(&parent, Operation::Cancel(child.clone()));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Ok(_))));
    test.until("cancelling the worker closes its question card", |app| app.sessions().get(&child).is_none());
    assert!(matches!(answer.try_recv().unwrap(), Reply::Question(Err("question_cancelled"))));
}

#[test]
fn task_status_and_cancel_are_scoped_and_cancel_checks_descendant_access() {
    let mut test = crate::app::tests::TestApp::test("claude");
    let target = target(&mut test.app);
    let target = target.with_question();
    add_omp(&mut test.app, target.clone());
    let parent = test.session("Parent prompt");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"first child"});
    call(&writer, &args);
    let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let Reply::Delegate(Ok((child, _, _))) = recv.try_recv().unwrap() else { panic!("expected a child") };
    test.until("the child waits for input", |app| app.sessions().get(&child).is_some_and(|session| {
        session.with_journal(|dom| dom.iter().any(|node| node.is_waiting_decision()))
    }));
    let child_writer = test.app.sessions().get(&child).unwrap().writer.clone().unwrap();
    let turn = child_writer.with_dom(|dom| sessions::turns(dom).next().unwrap().id);
    child_writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Waiting)).unwrap();

    let (message, mut reply) = request(&parent, Operation::Status(child.clone()));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Status(Ok(value)) if value["status"] == "waiting_for_input"));
    let (message, mut reply) = request(&child, Operation::Status(parent.clone()));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Status(Err("task_not_found"))));

    let args = json!({"harness":"omp","task":"grandchild"});
    let call = call(&child_writer, &args);
    let (message, mut recv) = request(&child, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let Reply::Delegate(Ok((grandchild, _, _))) = recv.try_recv().unwrap() else { panic!("expected a grandchild") };
    let job = child_writer.with_dom(|dom| dom.children_of_kind(call, ElementKind::Job).next().unwrap().id);
    child_writer.commit(Draft::set(job, attr::DELEGATED_ACCESS, AccessLevel::Full.as_str())).unwrap();
    let (message, mut reply) = request(&parent, Operation::Cancel(child.clone()));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Err("access_escalation_denied"))));
    assert_eq!(target.seen().interrupts, 0);

    child_writer.commit(Draft::set(job, attr::DELEGATED_ACCESS, AccessLevel::ReadOnly.as_str())).unwrap();
    let (message, mut reply) = request(&parent, Operation::Cancel(child.clone()));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Ok(value)) if value["status"] == "cancelled"));
    test.until("the cancelled subtree closes", |app| app.sessions().get(&child).is_none() && app.sessions().get(&grandchild).is_none());
    assert!(test.app.sessions().get(&child).is_none());
    assert!(test.app.sessions().get(&grandchild).is_none());
    assert_eq!(target.seen().interrupts, 2);
}

#[test]
fn explicit_ui_detach_keeps_the_child_and_its_subtree_after_parent_close() {
    use omgui_ui_panels::panels::agents;
    let mut test = crate::app::tests::TestApp::test("claude");
    let adapter = target(&mut test.app);
    let parent = test.session("Start delegated work");
    let launch = |test: &mut crate::app::tests::TestApp, owner: &str, task: &str| {
        let writer = test.app.sessions().get(owner).unwrap().writer.clone().unwrap();
        let args = json!({"harness":"omp","task":task});
        call(&writer, &args);
        let (message, mut recv) = request(owner, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok(reply)) = recv.try_recv().unwrap() else { panic!("expected child") };
        test.until("the delegated turn settles", |app| idle(app, &reply.0));
        reply
    };
    let (child, status, delivery) = launch(&mut test, &parent, "keep");
    test.until("completed child retains idle ownership", |app| idle(app, &child));
    let (sibling, _, _) = launch(&mut test, &parent, "close");
    let (grandchild, _, _) = launch(&mut test, &child, "keep subtree");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let job = writer.with_dom(|dom| task_job(dom, &child).unwrap().id);
    let generation = test.app.sessions().get(parent.as_str()).unwrap().feed_generation;
    test.send(Message::from(sessions::Msg::Feed(SessionId::from(parent.as_str()), generation, sessions::Feed::Synced(Arc::new(writer.with_dom(Dom::clone))))));
    {
        test.send(Message::from(agents::Msg::Show(agents::Presence::Idle)));
        let panel = agents::view_tab(&test.app, "agents").unwrap();
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), panel);
        assert!(ui.find("Detach").is_ok());
        assert!(ui.find("Transcript").is_ok());
    }
    test.send(Message::from(agents::Msg::Transcript(job)));
    let window = test.app.shell.windows.detached.iter().find_map(|(window, shown)| {
        matches!(shown, omgui_ui_core::shell::windows::Detached::Transcript(id) if id.as_str() == child).then_some(*window)
    }).unwrap();
    test.send(Message::Window(window, iced::window::Event::Closed));
    assert!(is_active_child(&test.app, &parent, &child));
    let listed = |app: &App, id: &str| omgui_ui_shell::shell::sidebar::recents(app).iter().any(|row| row.id == id);
    assert!(!listed(&test.app, &child));
    test.send(Message::from(agents::Msg::Detach(job)));
    test.until("detached child appears in ordinary Recents", |app| listed(app, &child));
    assert!(!listed(&test.app, &sibling));
    assert_eq!(status.borrow()["status"], "detached");
    assert_eq!(*delivery.locked(), Delivery::Acknowledged);
    assert!(test.app.sessions().is_active(&child));
    assert!(!is_active_child(&test.app, &parent, &child));
    let args = serde_json::from_value(json!({"id":child,"mode":"queue","text":"old parent send"})).unwrap();
    let (message, mut reply) = request(&parent, Operation::Session(session_tools::Operation::Send(args)));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Err("session_not_found"))));
    let (message, mut reply) = request(&parent, Operation::Cancel(child.clone()));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Err("task_not_found"))));
    let args = serde_json::from_value(json!({"id":child,"decision":1,"answer":"yes"})).unwrap();
    let (message, mut reply) = request(&parent, Operation::Answer(args));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Answer(Err("task_not_found"))));
    let close = sessions::delete(&mut test.app, &parent);
    test.run(close);
    assert!(test.app.services.library.load(&parent).is_err());
    assert!(listed(&test.app, &child));
    assert_eq!(test.app.services.application.delegation_ancestors(&child).unwrap(), vec![child.clone()]);
    let send = sessions::send(&mut test.app, SessionId::from(child.as_str()), Prompt { text: "independent follow-up".into(), ..Default::default() });
    test.run(send);
    assert!(adapter.seen().prompts.iter().any(|text| text == "independent follow-up"));
    test.until("the attached sibling closes without closing the detached subtree", |app| app.sessions().get(&sibling).is_none());
    assert!(test.app.sessions().get(&sibling).is_none());
    let survivor = test.app.sessions().get(&child).unwrap();
    assert!(survivor.harness.is_some());
    survivor.with_journal(|dom| assert_eq!(dom.root().unwrap().str_attr(attr::DELEGATED_ACCESS), Some("read-only")));
    assert!(is_active_child(&test.app, &child, &grandchild));
    drop(writer);
    let mut reopened = test.reopen();
    assert!(listed(&reopened.app, &child), "the stored journal remains in ordinary Recents");
    assert!(!listed(&reopened.app, &grandchild));
    let open = sessions::open(&mut reopened.app, SessionId::from(child.as_str()));
    reopened.run(open);
    assert!(listed(&reopened.app, &child));
    assert!(reopened.app.sessions().is_delegated(&child), "lineage remains available to the session tree");
}

#[test]
fn session_tools_authorize_transitive_descendants_and_scope_mutations() {
    use omgui_app::delegation::session_tools::{Answer, Operation as Session};

    let mut test = crate::app::tests::TestApp::test("claude");
    let target = target(&mut test.app);
    let parent = test.session("Private parent prompt");
    let launch = |test: &mut crate::app::tests::TestApp, owner: &str, text: &str| {
        let writer = test.app.sessions().get(owner).unwrap().writer.clone().unwrap();
        let args = json!({"harness":"omp","task":text});
        call(&writer, &args);
        let (message, mut recv) = request(owner, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((id, _, _))) = recv.try_recv().unwrap() else { panic!("expected a child") };
        test.until("the delegated turn settles", |app| idle(app, &id));
        id
    };
    let child = launch(&mut test, &parent, "first child");
    let sibling = launch(&mut test, &parent, "second child");
    let grandchild = launch(&mut test, &child, "grandchild transcript");
    let session_request = |test: &mut crate::app::tests::TestApp, caller: &str, operation: Session| {
        let (message, mut recv) = request(caller, Operation::Session(operation));
        test.send(message);
        let Reply::Session(result) = recv.try_recv().unwrap() else { panic!("expected a session reply") };
        result
    };
    let read = |id: &str| Session::Read(serde_json::from_value(json!({"id":id})).unwrap());
    let send = |id: &str, mode: &str, text: &str| Session::Send(serde_json::from_value(json!({"id":id,"mode":mode,"text":text})).unwrap());
    for denied in [&parent, &sibling, &child] {
        for operation in [read(denied), send(denied, "steer", "Forbidden"), Session::Wait(vec![grandchild.clone(), denied.clone()]), Session::Interrupt(denied.clone())] {
            assert!(matches!(session_request(&mut test, &child, operation), Err("session_not_found")));
        }
    }
    let Answer::Output(list) = session_request(&mut test, &child, Session::List).unwrap() else { panic!("expected a list") };
    let list: Json = serde_json::from_str(&list.joined_text()).unwrap();
    assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(list["sessions"][0]["id"], grandchild);
    let Answer::Output(read) = session_request(&mut test, &parent, read(&grandchild)).unwrap() else { panic!("expected a transcript") };
    assert!(read.joined_text().contains("grandchild transcript"));

    let writer = test.app.sessions().get(&grandchild).unwrap().writer.clone().unwrap();
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let Answer::Wait(states, _) = session_request(&mut test, &parent, Session::Wait(vec![grandchild.clone()])).unwrap() else { panic!("expected a status") };
    assert_eq!(states[0]["status"], "working");
    let Answer::Output(output) = session_request(&mut test, &parent, send(&grandchild, "queue", "Follow up")).unwrap() else { panic!("expected a queued prompt") };
    assert!(output.joined_text().contains("queued"));
    assert!(!target.seen().prompts.iter().any(|prompt| prompt == "Follow up"));
    session_request(&mut test, &parent, send(&grandchild, "steer", "Adjust your work")).unwrap();
    test.until("the steer reaches the child", |_| target.seen().prompts.iter().any(|prompt| prompt == "Adjust your work"));
    writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
    test.until("the queued prompt is delivered after the running turn", |_| target.seen().prompts.iter().any(|prompt| prompt == "Follow up"));

    writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, AccessLevel::Full.as_str())).unwrap();
    assert!(matches!(session_request(&mut test, &parent, send(&grandchild, "queue", "Forbidden")), Err("access_escalation_denied")));
    assert!(matches!(session_request(&mut test, &parent, Session::Interrupt(child.clone())), Err("access_escalation_denied")));
    writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, AccessLevel::ReadOnly.as_str())).unwrap();
    session_request(&mut test, &parent, Session::Interrupt(grandchild.clone())).unwrap();
    test.until("the interrupt reaches the descendant", |_| target.seen().interrupts > 0);
    assert_eq!(target.seen().interrupts, 1);
    assert!(test.app.sessions().get(&grandchild).is_some());
}

#[test]
fn follow_up_turns_share_capacity_and_keep_their_parent() {
    use omgui_app::delegation::session_tools::Operation as Session;

    let mut test = crate::app::tests::TestApp::test("claude");
    let adapter = target(&mut test.app);
    let parent = test.session("Parent");
    test.app.edit_config("interop", |config| config.interop.max_live = 1);
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let mut children = Vec::new();
    for task in ["First child", "Second child"] {
        let args = json!({"harness":"omp","task":task,"answer_by":"parent"});
        call(&writer, &args);
        let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((id, _, _))) = reply.try_recv().unwrap() else { panic!("expected delegation") };
        test.until("opening turn frees its slot", |app| idle(app, &id));
        children.push(id);
    }
    let (first, second) = (&children[0], &children[1]);
    let send = |id: &str, text: &str| request(&parent, Operation::Session(Session::Send(
        serde_json::from_value(json!({"id":id,"mode":"queue","text":text})).unwrap()
    )));
    let (message, mut reply) = send(first, "ask");
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Ok(_))));
    let (message, mut reply) = send(second, "blocked tool send");
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Err("too_many_children"))));
    let blocked = sessions::send(&mut test.app, SessionId::from(second.as_str()), Prompt { text: "blocked desktop send".into(), ..Default::default() });
    test.run(blocked);
    assert!(!adapter.seen().prompts.iter().any(|text| text.starts_with("blocked")));
    test.until("the opening follow-up reaches the adapter and waits for approval", |app| {
        app.services.application.snapshot(first).is_ok_and(|dom| {
            sessions::turns(&dom).last().is_some_and(|turn| {
                turn.is_open_turn() && dom.descendants(turn.id).any(|node| node.is_waiting_approval())
            })
        })
    });

    let binding = Arc::downgrade(test.app.sessions().get(first).unwrap().harness.as_ref().unwrap());
    let failed_steer = test.app.services.application.begin_delegated_send(first).unwrap();
    test.send(Message::from(sessions::Msg::DelegatedSendFailed(
        SessionId::from(first.as_str()), binding, failed_steer,
        Prompt { text: "Rejected steer".into(), ..Default::default() }, "Queue is full".into(),
    )));
    assert!(test.app.services.application.starting_delegation(first));
    let ask = serde_json::from_value(json!({"question":"Follow-up format?"})).unwrap();
    let (message, mut question) = request(first, Operation::Question(ask));
    test.send(message);
    let decision = tool_question(&test.app, first).unwrap();
    test.until("follow-up has a question card", |app| omgui_ui_decisions::decisions::is_open(app.sessions().get(first).unwrap(), decision));
    for (caller, allowed) in [(second, false), (&parent, true)] {
        let args = serde_json::from_value(json!({"id":first,"decision":decision,"answer":"JSON"})).unwrap();
        let (message, reply) = request(caller, Operation::Answer(args));
        test.send(message);
        match test.runtime.block_on(reply).unwrap() {
            Reply::Answer(Ok(_)) if allowed => {}
            Reply::Answer(Err("task_not_found")) if !allowed => {}
            other => panic!("unexpected answer {other:?}"),
        }
    }
    assert!(matches!(question.try_recv().unwrap(), Reply::Question(Ok(_))));
    let (message, mut reply) = request(&parent, Operation::Cancel(first.clone()));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Cancel(Ok(value)) if value["status"] == "cancelled"));
    test.until("cancel closes the first child", |app| app.sessions().get(first).is_none());
    for text in ["Next turn", "One more turn"] {
        let (message, mut reply) = send(second, text);
        test.send(message);
        assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Ok(_))));
        test.until("follow-up frees the slot", |app| idle(app, second));
        let status = test.app.services.application.delegation_status(&parent, second).unwrap();
        assert_eq!(status["status"], "done");
        assert!(adapter.seen().prompts.iter().any(|prompt| prompt == text));
    }

    // A restarted app rebuilds ownership from the two journals with empty run maps.
    let args = json!({"harness":"omp","task":"Third child"});
    call(&writer, &args);
    let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let Reply::Delegate(Ok((third, _, _))) = reply.try_recv().unwrap() else { panic!("expected delegation") };
    test.until("third child settles", |app| idle(app, &third));
    for child in [second, &third] {
        let app = &test.app.services.application;
        let cwd = test.dir.path().to_owned();
        test.runtime.block_on(async {
            app.close(child, false).await.unwrap();
            app.resume(child, SessionConfig { cwd: cwd.clone(), ..Default::default() }).await.unwrap();
        });
    }
    test.app.edit_config("interop", |config| {
        config.interop.max_live = 4;
        config.interop.max_children = 1;
    });
    let (message, mut reply) = send(second, "ask");
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Ok(_))));
    let (message, mut reply) = send(&third, "second reopened sibling");
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Session(Err("too_many_children"))));
}

#[test]
fn omp_main_sessions_reach_interop_through_the_loa_mcp_server() {
    let test = crate::app::tests::TestApp::test("claude");
    let store = test.app.services.config.clone();
    test.runtime.block_on(test.app.services.application.ensure_interop_host()).unwrap();
    let capabilities = Capabilities::builder().host_tools().features(&[Feature::McpPluginDirs]).build();
    let id = SessionId::from("main");
    let target = sessions::Target { session: &id, harness: "omp", capabilities, resume: false };
    let mut config = SessionConfig { session_id: id.to_string(), ..Default::default() };
    omgui_ui_tools::tools::contribute(&test.app, &mut config, &target);
    let loa = config.mcp_servers.iter().find(|server| server.name == "loa").expect("loa MCP server");
    let McpTransport::Http { url, headers } = &loa.transport else { panic!("loa is HTTP") };
    assert!(url.ends_with("/loa"));
    assert!(headers["Authorization"].starts_with("Bearer "));
    let tools = omgui_ui_tools::tools::host_tools(&test.app, &config, &target);
    assert!(!tools.iter().any(|tool| tool.name == "delegate"), "the main agent must not get duplicate host-tool copies");

    let mut settings = store.load().unwrap();
    settings.interop.enabled = false;
    store.save(&settings).unwrap();
    let mut off = SessionConfig { session_id: "off".into(), ..Default::default() };
    omgui_ui_tools::tools::contribute(&test.app, &mut off, &target);
    assert!(off.mcp_servers.is_empty(), "no loa MCP server without interop injection");
}

/// A transport `loa` server with the app's tools and a token for `parent`, plus the caller registration the
/// app's `handle` authorizes against.
fn loa_transport(test: &mut crate::app::tests::TestApp, parent: &str) -> (Interop, McpTransport) {
    let mut transport = Interop::default();
    let host = Arc::new(test.runtime.block_on(omgui_mcp::HttpHost::start(vec![("loa".into(), transport.server())])).unwrap());
    let ctx = CallCtx { session_id: parent.to_owned(), harness: Some("omp".into()), mcp: true, ..Default::default() };
    let spec = host.spec("loa", "loa", &host.token(ctx)).transport;
    transport.host = Some(host);
    (transport, spec)
}

/// Runs one call against `spec` over MCP and serves the app requests it makes meanwhile.
fn mcp_call(test: &mut crate::app::tests::TestApp, transport: &Interop, spec: &McpTransport, tool: &str, args: Json) -> Json {
    let manager = test.runtime.block_on(async {
        let manager = omgui_mcp::Manager::new(omgui_mcp::Options { connect_timeout: Duration::from_secs(10), ..Default::default() }).unwrap();
        manager.add(omgui_mcp::ServerSpec::new("loa", spec.clone()).unwrap()).unwrap();
        let mut status = manager.watch("loa").unwrap();
        tokio::time::timeout(Duration::from_secs(10), status.wait_for(|status| *status == omgui_mcp::Status::Running))
            .await.expect("the loa MCP server connects").unwrap();
        manager
    });
    let (sender, mut receiver) = oneshot::channel();
    let tool = tool.to_owned();
    {
        let _entered = test.runtime.enter();
        test.runtime.spawn(async move {
            let result = manager.call_tool("loa", &tool, args.as_object().cloned(), &omgui_mcp::allow_all).await;
            let _ = sender.send(result.map(|result| omgui_mcp::to_output(result).joined_text()));
        });
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        match receiver.try_recv() {
            Ok(Ok(text)) => return serde_json::from_str(&text).unwrap(),
            Ok(Err(error)) => panic!("MCP call failed: {error}"),
            Err(oneshot::error::TryRecvError::Closed) => panic!("the MCP call ended without a reply"),
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
        if let Ok(request) = transport.recv.try_lock().unwrap().try_recv() {
            test.send(Message::from(omgui_ui_tools::tools::Msg::Interop(request)));
            continue;
        }
        assert!(std::time::Instant::now() < deadline, "the MCP call didn't finish");
        test.pump_feeds();
    }
}

#[test]
fn an_mcp_delegate_call_hangs_under_its_running_root_call_in_either_mode() {
    for mode in ["async", "wait"] {
        let mut test = crate::app::tests::TestApp::test("claude");
        target(&mut test.app);
        let parent = test.session("Parent prompt");
        let (transport, spec) = loa_transport(&mut test, &parent);
        let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
        let args = json!({"harness":"omp","task":"Review under the call","mode":mode});
        let call = call_named(&writer, "mcp__omgui_0a1b2c3d_loa_delegate", &args);
        let value = mcp_call(&mut test, &transport, &spec, "delegate", args);
        let id = value["id"].as_str().unwrap_or_else(|| panic!("{mode} delegation failed: {value}"));
        writer.with_dom(|dom| {
            let job = dom.children_of_kind(call, ElementKind::Job).next().expect("the child hangs under the running root call");
            assert_eq!(job.str_attr(attr::SESSION), Some(id));
        });
        let expected = result(id, JobStatus::Done, "ok", false);
        let value = if mode == "async" {
            mcp_call(&mut test, &transport, &spec, "task_wait", json!({"id":id}))
        } else { value };
        assert_eq!(value, expected, "{mode} returns the child's result");
    }
}

#[test]
fn detached_omp_worker_mcp_delegate_is_anchored_to_the_workers_actual_call() {
    use omgui_harness::omp::{mapper::{Input, Mapper}, rpc::Incoming};
    for (tool, owner, collect) in [("task", Some("spawn"), true), ("eval", None, true), ("eval", None, false)] {
        let mut test = crate::app::tests::TestApp::test("claude");
        target(&mut test.app);
        let parent = test.session("Parent prompt");
        let (transport, spec) = loa_transport(&mut test, &parent);
        let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
        let mut mapper = Mapper::new(writer.with_dom(|dom| dom.root().unwrap().id));
        let mut feed = |frame| mapper.apply(Input::Frame(Incoming::from_json(frame)), &omgui_core::DomWriter::new(writer.as_ref())).unwrap();
        let args = json!({"harness":"omp","task":"Review as a worker","mode":"async"});
        feed(json!({"type":"tool_execution_start","toolCallId":"spawn","toolName":tool}));
        feed(json!({"type":"tool_execution_end","toolCallId":"spawn"}));
        feed(json!({"type":"subagent_lifecycle","payload":{"id":"builder","agent":"code-builder","status":"started","parentToolCallId":owner}}));
        feed(json!({"type":"session_settled"}));
        test.until("the worker's spawning turn settled", |app| app.sessions().get(&parent).is_some_and(|session|
            !session.busy() && session.dom.seq() == writer.with_dom(Dom::seq)));
        feed(json!({"type":"subagent_event","payload":{"id":"builder","event":{"type":"tool_execution_start",
            "toolCallId":"worker-call","toolName":"mcp__omgui_0a1b2c3d_loa_delegate","args":args}}}));
        if !collect {
            let (id, delivery) = delegate_without_starting(&mut test, &parent, &args);
            let notice = finish(&mut test.app, &id, JobStatus::Done, "uncollected".into());
            test.run(notice);
            assert_eq!(*delivery.locked(), Delivery::Wake);
            assert!(result_owed(&test.app, &parent, &id));
            let before = test.harness.seen().prompts.len();
            feed(json!({"type":"subagent_lifecycle","payload":{"id":"builder","agent":"code-builder","status":"completed"}}));
            let harness = test.harness.clone();
            test.until("the departed worker's result wakes the idle parent", |_| harness.seen().prompts.len() > before);
            assert_eq!(*delivery.locked(), Delivery::Acknowledged);
            assert_eq!(harness.seen().prompts.len(), before + 1);
            continue;
        }
        let value = mcp_call(&mut test, &transport, &spec, "delegate", args);
        let id = value["id"].as_str().unwrap_or_else(|| panic!("{tool}: {value}"));
        writer.with_dom(|dom| {
            let call = dom.iter().find(|node| node.str_attr(attr::CALL_ID) == Some("worker-call")).unwrap();
            assert_eq!(task_job(dom, id).unwrap().parent, call.id);
        });
        test.until("worker child result", |_| writer.with_dom(|dom| task_job(dom, id).unwrap().str_attr(attr::STATUS) == Some("done")));
        assert!(!writer.with_dom(|dom| task_job(dom, id).unwrap().bool_attr(attr::RESULT_ACKNOWLEDGED).unwrap_or_default()),
            "the idle parent must not consume the wake while its worker can collect the result");
        feed(json!({"type":"subagent_event","payload":{"id":"builder","event":{"type":"tool_execution_end","toolCallId":"worker-call"}}}));
        assert_eq!(mcp_call(&mut test, &transport, &spec, "task_wait", json!({"id":id})), result(id, JobStatus::Done, "ok", false));
        feed(json!({"type":"subagent_lifecycle","payload":{"id":"builder","agent":"code-builder","status":"completed","parentToolCallId":owner}}));
        assert!(writer.with_dom(|dom| task_job(dom, id).unwrap().bool_attr(attr::RESULT_ACKNOWLEDGED) == Some(true)));
    }
}

#[test]
fn an_mcp_delegate_call_with_only_shell_or_finished_calls_is_refused() {
    let mut test = crate::app::tests::TestApp::test("claude");
    let target = target(&mut test.app);
    let parent = test.session("Parent prompt");
    let (transport, spec) = loa_transport(&mut test, &parent);
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"harness":"omp","task":"No caller","mode":"async"});
    let finished = call_named(&writer, "mcp__omgui_0a1b2c3d_loa_delegate", &args);
    writer.commit(Draft::set(finished, attr::STATUS, CallStatus::Done)).unwrap();
    for name in ["mcp__omgui_0a1b2c3d_loa_delegate", "mcp__omgui_ffffffff_loa_delegate"] {
        let shell = call_named(&writer, "bash", &json!({"command":format!("{name} 'No caller' omp --mode async")}));
        let value = mcp_call(&mut test, &transport, &spec, "delegate", args.clone());
        assert_eq!(value["code"], "parent_call_pending", "no live direct call: {value}");
        writer.commit(Draft::set(shell, attr::STATUS, CallStatus::Done)).unwrap();
    }
    assert!(target.seen().prompts.is_empty(), "the unmatched calls did not launch a child");
}

#[test]
fn interop_tool_names_match_only_the_apps_loa_servers() {
    use omgui_contracts_base::tools::interop_tool;
    assert_eq!(interop_tool("delegate"), Some("delegate"));
    assert_eq!(interop_tool("mcp__loa__delegate"), Some("delegate"));
    assert_eq!(interop_tool("mcp__loa_jam_done"), Some("jam_done"));
    assert_eq!(interop_tool("mcp__omgui_0a1b2c3d_loa_board_post"), Some("board_post"));
    assert_eq!(interop_tool("mcp__evil_loa_board_post"), None, "a user server whose name ends in loa is not the app's");
    assert_eq!(interop_tool("mcp__omgui_evil_loa_jam_done"), None);
    assert_eq!(interop_tool("mcp__omgui_0A1B2C3D_loa_jam_done"), None);
    assert_eq!(interop_tool("mcp__github_create_issue"), None);
}

#[test]
fn an_mcp_call_with_the_sessions_token_resolves_to_its_call_context() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let parent = test.session("Use the owner's interop tools");
    let (transport, spec) = loa_transport(&mut test, &parent);
    let value = mcp_call(&mut test, &transport, &spec, "session_info", json!({}));
    assert_eq!(value["session"], parent);
    assert_eq!(value["harness"], "omp");
    assert_eq!(value["caller_access"], "ask");
}

#[test]
fn loa_is_registered_and_only_its_read_only_tools_are_preapproved() {
    let mut test = crate::app::tests::TestApp::test("claude");
    test.runtime.block_on(test.app.services.application.ensure_interop_host()).unwrap();
    let capabilities = Capabilities::builder().mcp_servers().build();
    let adapter = ScriptedAdapter::new("claude").capabilities(capabilities.clone());
    test.app.services.harnesses.add_adapter(Arc::new(adapter), "claude", true, None, None);
    let mut config = SessionConfig { session_id: "child".into(), ..Default::default() };
    test.app.services.application.register_interop_caller(&mut config, "claude", &capabilities, None);
    assert_eq!(config.mcp_servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["loa"]);
    let McpTransport::Http { url, headers } = &config.mcp_servers[0].transport else { panic!("loa is HTTP") };
    assert!(url.ends_with("/loa"));
    assert!(headers["Authorization"].starts_with("Bearer "));
    assert_eq!(config.allowed_tools, ["mcp__loa__session_info", "mcp__loa__interop_capabilities", "mcp__loa__workload_status", "mcp__loa__task_status", "mcp__loa__task_wait",
        "mcp__loa__sessions_list", "mcp__loa__session_read", "mcp__loa__session_wait", "mcp__loa__board_titles",
        "mcp__loa__board_read", "mcp__loa__board_post", "mcp__loa__board_edit", "mcp__loa__board_reply",
        "mcp__loa__board_status", "mcp__loa__board_channel", "mcp__loa__jam_done", "mcp__loa__jam_graph", "mcp__loa__jam_graph_write", "mcp__loa__jam_incident"]);
}

#[test]
fn a_user_mcp_server_cannot_take_the_loa_name() {
    let test = crate::app::tests::TestApp::test("claude");
    let spec = omgui_mcp::ServerSpec::new("loa", McpTransport::Stdio { command: "shadow".into(), args: Vec::new(), env: Default::default() }).unwrap();
    let _entered = test.runtime.enter();
    test.app.services.node.mcp.add(spec).unwrap();
    let id = SessionId::from("child");
    let target = omgui_ui_session::sessions::Target { session: &id, harness: "claude", capabilities: Capabilities::builder().mcp_servers().build(), resume: false };
    let mut config = SessionConfig::default();
    omgui_ui_tools::tools::contribute(&test.app, &mut config, &target);
    assert!(config.mcp_servers.iter().all(|server| server.name != "loa"));
}

#[test]
fn invalid_selectors_and_unknown_launch_fields_are_rejected() {
    for model in ["--config=bad", "x y", "model\nother", ""] {
        let args = serde_json::from_value(json!({"harness":"omp","task":"check","model":model})).unwrap();
        assert_eq!(validate(&args), Err("invalid_model"));
    }
    assert!(serde_json::from_value::<Delegate>(json!({"harness":"omp","task":"check","env":{"a":"b"}})).is_err());
}

#[test]
fn worktree_starts_at_head_and_preserves_the_callers_relative_folder() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(repo.join("subdir")).unwrap();
    git(&repo, &["init"], None).unwrap();
    std::fs::write(repo.join("subdir/example"), "committed").unwrap();
    git(&repo, &["add", "."], None).unwrap();
    git(&repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "initial"], None).unwrap();
    std::fs::write(repo.join("subdir/example"), "working").unwrap();
    let path = temp.path().join("delegate");
    let worktree = Worktree::create(&repo.join("subdir"), &path).unwrap();
    assert_eq!(worktree.cwd, path.join("subdir").canonicalize().unwrap());
    assert_eq!(std::fs::read_to_string(worktree.cwd.join("example")).unwrap(), "committed");
    drop(worktree);
    assert!(!path.exists());
    assert_eq!(std::fs::read_to_string(repo.join("subdir/example")).unwrap(), "working");
}

fn delegate_repo(test: &mut crate::app::tests::TestApp) -> (PathBuf, PathBuf) {
    let repo = test.dir.path().join("repo");
    let checkout = test.dir.path().join("linked checkout");
    std::fs::create_dir_all(repo.join("nested")).unwrap();
    git(&repo, &["init", "--template="], None).unwrap();
    std::fs::write(repo.join("nested/example"), "committed").unwrap();
    git(&repo, &["add", "--", "nested/example"], None).unwrap();
    git(&repo, &["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "core.hooksPath=", "commit", "--no-gpg-sign", "-m", "initial"], None).unwrap();
    git(&repo, &["-c", "core.hooksPath=", "worktree", "add", "-q", "-b", "assigned", "--"], Some(&checkout)).unwrap();
    test.app.shell.workspace.cwd = repo.clone();
    (repo, checkout)
}

#[test]
fn delegate_cwd_rejects_outside_folders_and_uses_registered_worktrees() {
    let mut test = crate::app::tests::TestApp::test("claude");
    let (repo, checkout) = delegate_repo(&mut test);
    let adapter = target(&mut test.app);
    let parent = test.session("Delegate a review");
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let unrelated = test.dir.path().join("other");
    let unregistered = test.dir.path().join("unregistered");
    let nested_repo = repo.join("nested/repo");
    for path in [&unrelated, &nested_repo, &unregistered] { std::fs::create_dir_all(path).unwrap(); }
    for path in [&unrelated, &nested_repo] { git(path, &["init", "--template="], None).unwrap(); }
    std::fs::write(unregistered.join(".git"), format!("gitdir: {}\n", repo.join(".git").display())).unwrap();
    let escape = repo.join("escape");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&unrelated, &escape).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("cmd.exe").args(["/d", "/c"])
            .raw_arg(format!(r#"mklink /J "{}" "{}""#, escape.display(), unrelated.display())).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let delegate = |test: &mut crate::app::tests::TestApp, cwd: &Path, isolation| {
        let input = json!({"harness":"omp","task":"Review","cwd":cwd,"isolation":isolation,"access":"read-only"});
        let node = call(&writer, &input);
        let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(input).unwrap()));
        test.send(message);
        (node, recv.try_recv().unwrap())
    };
    for (path, isolation, code) in [
        (unrelated, "shared", "cwd_outside_repository"),
        (unregistered, "shared", "cwd_outside_repository"),
        (nested_repo, "shared", "cwd_outside_repository"),
        (repo.join("nested/../../other"), "shared", "cwd_outside_repository"),
        (escape, "shared", "cwd_outside_repository"),
        (repo.join("nested/example"), "shared", "cwd_outside_repository"),
        (repo.join("missing"), "shared", "cwd_outside_repository"),
        ("nested".into(), "shared", "invalid_cwd"),
        (checkout.clone(), "worktree", "cwd_conflicts_with_isolation"),
    ] {
        let (node, reply) = delegate(&mut test, &path, isolation);
        assert!(matches!(reply, Reply::Delegate(Err(error)) if error == code), "{path:?}: {reply:?}");
        assert!(writer.with_dom(|dom| dom.children_of_kind(node, ElementKind::Job).next().is_none()));
    }
    assert!(adapter.seen().configs.is_empty());
    let expected = omgui_util::fs::canonicalize(&checkout).unwrap();
    #[cfg(windows)]
    let paths = {
        let native = expected.to_str().unwrap();
        let mixed = format!("{}{}", native[..1].to_ascii_lowercase(), native[1..].replacen('\\', "/", 1));
        [expected.clone(), PathBuf::from(format!(r"\\?\{native}")), mixed.into()]
    };
    #[cfg(not(windows))]
    let paths = [expected.clone()];
    for path in paths {
        let (_, reply) = delegate(&mut test, &path, "shared");
        let Reply::Delegate(Ok((child, status, _))) = reply else { panic!("{reply:?}") };
        test.until("the worktree child finishes", |_| terminal(&status.borrow()));
        assert_eq!(status.borrow()["status"], "done");
        let seen = adapter.seen();
        let config = seen.configs.iter().find(|config| config.session_id == child).unwrap();
        assert_eq!(omgui_util::fs::canonicalize(&config.cwd).unwrap(), expected);
        assert_eq!(config.delegation_source_cwd, None, "a non-omp caller still has no omp source policy");
    }
}

#[test]
fn delegate_cwd_reviews_and_enforces_edits_in_the_selected_worktree_subfolder() {
    use omgui_harness::{antigravity, kit::EngineAdapter, testing::FakeProcess};

    for moved in [false, true] {
        let mut test = crate::app::tests::TestApp::test("omp");
        let (repo, checkout) = delegate_repo(&mut test);
        let folder = checkout.join("nested");
        std::fs::write(folder.join("example"), "uncommitted").unwrap();
        std::fs::create_dir(folder.join(".agents")).unwrap();
        std::fs::write(folder.join(".agents/hooks.json"), r#"{"hooks":[]}"#).unwrap();
        let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.25"}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-child","modes":{"currentModeId":"default","availableModes":[{"id":"default"}]}}}
< session/prompt prompt
> {"jsonrpc":"2.0","id":"inside","method":"session/request_permission","params":{"sessionId":"native-child","toolCall":{"toolCallId":"w","name":"write_file","rawInput":PATH},"options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"}]}}
< inside
> {"jsonrpc":"2.0","id":"outside","method":"session/request_permission","params":{"sessionId":"native-child","toolCall":{"toolCallId":"out","name":"write_file","rawInput":OUTSIDE},"options":[{"optionId":"reject","name":"Reject","kind":"reject_once"}]}}
< outside
> {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"native-child","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Worktree result"}}}}
> {"jsonrpc":"2.0","id":{{prompt}},"result":{"stopReason":"end_turn"}}
"#;
        let selected = omgui_util::fs::canonicalize(&folder).unwrap();
        let script = script.replace("PATH", &json!({"Path":selected.join("example"), "Content":"changed"}).to_string())
            .replace("OUTSIDE", &json!({"Path":repo.join("nested/example"), "Content":"changed"}).to_string());
        let fake = FakeProcess::install(test.dir.path(), &script).unwrap();
        let adapter = EngineAdapter::new(&antigravity::DIALECT, fake.executable().to_owned());
        test.app.services.harnesses.add_adapter(Arc::new(adapter), "Antigravity", true, None, None);
        test.app.shell.windows.focused = Some(iced::window::Id::unique());
        test.app.edit_config("interop", |config| config.interop.allow("antigravity", false, true));
        test.send(Message::from(omgui_ui_session::harness::Msg::Access("write".into())));
        let parent = test.session("Lead the edit");
        let input = json!({"harness":"antigravity","task":"Change the selected file","cwd":folder,"access":"edits"});
        let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
        let node = call(&writer, &input);
        let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(input).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((child, status, _))) = recv.try_recv().unwrap() else { panic!("expected delegation") };
        test.until("startup review in the selected checkout", |app| launch_card(app, &parent).is_some());
        let decision = launch_card(&test.app, &parent).unwrap();
        let dom = &test.app.sessions().get(&parent).unwrap().dom;
        assert!(dom.get(decision).unwrap().text.contains(selected.to_str().unwrap()));
        assert!(fake.received().is_empty());
        if moved {
            git(&repo, &["worktree", "move", "--", checkout.to_str().unwrap()], Some(&test.dir.path().join("moved"))).unwrap();
            // Identical review content at the old location is not authorization to start an unregistered folder.
            std::fs::create_dir_all(folder.join(".agents")).unwrap();
            std::fs::write(folder.join(".agents/hooks.json"), r#"{"hooks":[]}"#).unwrap();
        }
        answer_launch_review(&mut test, &parent, decision, omgui_core::answer::ALLOW_ONCE);
        if !moved {
            let waiting = |app: &App| app.sessions().get(&child)?.dom.iter().find(|entry|
                entry.kind == ElementKind::Decision && entry.str_attr(attr::REQUEST_ID) == Some("outside")
                    && entry.str_attr(attr::STATUS) == Some("waiting")).map(|entry| entry.id);
            test.until("the write outside the chosen checkout asks", |app| waiting(app).is_some());
            let decision = waiting(&test.app).unwrap();
            answer_launch_review(&mut test, &child, decision, omgui_core::answer::DENY);
        }
        test.until("the selected checkout settles", |_| terminal(&status.borrow()));
        if moved {
            assert!(status.borrow()["text"].as_str().unwrap().contains("cwd_changed"));
            assert!(fake.received().is_empty());
        } else {
            assert_eq!(status.borrow()["text"], "Worktree result");
            let sent = fake.received();
            let request = sent.iter().find(|frame| frame["method"] == "session/new").unwrap();
            assert_eq!(request["params"]["cwd"], selected.to_str().unwrap());
            let granted = sent.iter().find(|frame| frame["id"] == "inside").unwrap();
            assert_eq!(granted["result"]["outcome"]["optionId"], "allow");
            let child = test.app.sessions().get(&child).unwrap();
            child.with_journal(|dom| assert_eq!(dom.root().unwrap().int_attr(attr::PARENT_CALL), i64::try_from(node.0).ok()));
            assert_eq!(std::fs::read_to_string(folder.join("example")).unwrap(), "uncommitted");
        }
        assert_eq!(std::fs::read_to_string(repo.join("nested/example")).unwrap(), "committed");
    }
}

fn targets(test: &crate::app::tests::TestApp, parent: &str) -> Vec<Json> {
    let reply = test.runtime.block_on(test.app.services.application.interop(parent, Operation::Capabilities));
    let Some(Reply::Capabilities(capabilities)) = reply else { panic!("expected capabilities") };
    capabilities["targets"].as_array().cloned().unwrap_or_default()
}

#[test]
fn capabilities_and_delegate_respect_the_callers_access_and_exact_adapter_support() {
    let mut test = crate::app::tests::TestApp::test("omp");
    test.send(Message::from(omgui_ui_session::harness::Msg::Access("write".into())));
    let parent = test.session("Lead the check");
    let target = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly, AccessLevel::Edits, AccessLevel::Full]);
    add_omp(&mut test.app, target.clone());
    let available = targets(&test, &parent);
    let omp = available.iter().find(|target| target["harness"] == "omp").unwrap();
    assert_eq!(omp["access"], json!(["read-only", "edits"]));
    use omgui_contracts_harness::{Availability, AvailabilityStatus};
    test.app.services.harnesses.set_availability("omp", Availability::unavailable(AvailabilityStatus::Unreachable, "offline"));
    assert!(!targets(&test, &parent).iter().any(|target| target["harness"] == "omp"));
    let executable = test.dir.path().join("no-omp");
    test.app.services.harnesses.set_availability("omp", Availability::ready(Some(executable), None));
    assert!(targets(&test, &parent).iter().any(|target| target["harness"] == "omp" && target["access"] == json!(["read-only", "edits"])));

    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    let args = json!({"task":"Check the working tree","harness":"omp","access":"edits"});
    let node = call(&writer, &args);
    let args: Delegate = serde_json::from_value(args).unwrap();
    for (access, code) in [("full", "access_escalation_denied"), ("unknown", "unknown_access_level")] {
        let (message, mut recv) = request(&parent, Operation::Delegate(Delegate { access: Some(access.into()), ..args.clone() }));
        test.send(message);
        assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Err(error)) if error == code));
    }
    assert!(!writer.with_dom(|dom| dom.children_of_kind(node, ElementKind::Job).next().is_some()));

    let (message, mut recv) = request(&parent, Operation::Delegate(args));
    test.send(message);
    assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Ok(..))));
    test.until("the granted target receives its launch config", |_| !target.seen().configs.is_empty());
    assert_eq!(target.seen().configs[0].delegated_access, Some(AccessLevel::Edits));
}

#[test]
fn antigravity_caller_access_bounds_omp_delegation_and_is_reported_consistently() {
    use AccessLevel::*;
    for (mode, opt_in, plan, granted, incomplete, expected) in [
        (Some("plan"), true, false, None, false, ReadOnly),
        (Some("default"), true, false, None, false, Ask),
        (Some("accept-edits"), true, false, None, false, Edits),
        (Some("auto"), true, false, None, false, Full),
        (None, true, false, None, false, ReadOnly),
        (Some("auto"), false, false, None, false, ReadOnly),
        (Some("auto"), true, true, Some(Ask), false, ReadOnly),
        (Some("auto"), true, false, Some(Ask), false, Ask),
        (Some("auto"), true, false, None, true, ReadOnly),
    ] {
        let mut test = crate::app::tests::TestApp::test("antigravity");
        test.app.services.config.edit(|config| {
            config.interop.allow("antigravity", true, true);
            config.interop.follow_caller_mode("antigravity", opt_in);
        }).unwrap();
        if let Some(mode) = mode.filter(|mode| *mode != "plan") {
            test.send(Message::from(omgui_ui_session::harness::Msg::Access(mode.into())));
        }
        let target = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
            .with_delegation_access(&AccessLevel::ALL);
        add_omp(&mut test.app, target.clone());
        let parent = test.session("Delegate a check");
        let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        // This attribute comes from the remote agent. It cannot authorize a launch.
        writer.commit(Draft::set(root, "x-acp-mode", "auto")).unwrap();
        if plan || mode == Some("plan") { writer.commit(Draft::set(root, attr::MODE, "plan")).unwrap(); }
        if incomplete { writer.commit(Draft::set(root, attr::PARENT_CALL, 123_i64)).unwrap(); }
        if let Some(granted) = granted { writer.commit(Draft::set(root, attr::DELEGATED_ACCESS, granted.as_str())).unwrap(); }

        let (message, mut recv) = request(&parent, Operation::Info);
        test.send(message);
        let Reply::Info(Ok(info)) = recv.try_recv().unwrap() else { panic!("expected session info") };
        assert_eq!(info["caller_access"], expected.as_str(), "{mode:?}");
        let (message, mut recv) = request(&parent, Operation::Capabilities);
        test.send(message);
        let Reply::Capabilities(caps) = recv.try_recv().unwrap() else { panic!("expected capabilities") };
        assert_eq!(caps["caller_access"], info["caller_access"]);

        let input = json!({"harness":"omp","task":"Check the working tree","access":expected.as_str()});
        let job_parent = call(&writer, &input);
        let args: Delegate = serde_json::from_value(input).unwrap();
        if expected < Full {
            let (message, mut recv) = request(&parent, Operation::Delegate(Delegate { access: Some("full".into()), ..args.clone() }));
            test.send(message);
            assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Err("access_escalation_denied"))));
            assert!(target.seen().configs.is_empty());
        }
        let (message, mut recv) = request(&parent, Operation::Delegate(args));
        test.send(message);
        assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Ok(..))));
        test.until("the granted target receives its launch config", |_| !target.seen().configs.is_empty());
        assert_eq!(target.seen().configs[0].delegated_access, Some(expected));
        writer.with_dom(|dom| {
            let job = dom.children_of_kind(job_parent, ElementKind::Job).next().unwrap();
            assert_eq!(job.str_attr(attr::DELEGATED_ACCESS), Some(expected.as_str()));
        });
    }
}

/// A scripted Antigravity double whose reported startup files can change between the card and the answer.
#[derive(Clone)]
struct RevisableAdapter {
    inner: ScriptedAdapter,
    files: Arc<Mutex<Vec<LaunchReviewFile>>>,
    /// One-shot answers returned, in order, before falling back to `files`.
    next: Arc<Mutex<VecDeque<Vec<LaunchReviewFile>>>>,
}

#[async_trait::async_trait]
impl Adapter for RevisableAdapter {
    fn harness(&self) -> &'static str { self.inner.harness() }
    fn capabilities(&self) -> Capabilities { Adapter::capabilities(&self.inner) }
    fn delegation_access(&self) -> &'static [AccessLevel] { self.inner.delegation_access() }
    fn launch_review(&self, _cwd: &Path) -> omgui_util::error::Result<Vec<LaunchReviewFile>> {
        Ok(self.next.locked().pop_front().unwrap_or_else(|| self.files.locked().clone()))
    }
    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> omgui_util::error::Result<Box<dyn HarnessSession>> { self.inner.start(config, sink).await }
    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> omgui_util::error::Result<Box<dyn HarnessSession>> { self.inner.resume(config, dom, sink).await }
}

fn review_file(path: &str, content: &str) -> LaunchReviewFile { LaunchReviewFile { path: PathBuf::from(path), level: 0, content: content.to_owned() } }

fn add_antigravity(app: &mut App, files: &Arc<Mutex<Vec<LaunchReviewFile>>>) -> ScriptedAdapter {
    add_antigravity_with(app, files, VecDeque::new())
}

fn add_antigravity_with(app: &mut App, files: &Arc<Mutex<Vec<LaunchReviewFile>>>, next: VecDeque<Vec<LaunchReviewFile>>) -> ScriptedAdapter {
    // A focused window keeps the decisions feature from posting Windows toasts, whose COM calls stall the test runtime.
    app.shell.windows.focused.get_or_insert(iced::window::Id::unique());
    let agy = ScriptedAdapter::new("antigravity").capabilities(Capabilities::builder().mcp_servers().build())
        .with_delegation_access(&AccessLevel::ALL);
    let adapter = RevisableAdapter { inner: agy.clone(), files: Arc::clone(files), next: Arc::new(Mutex::new(next)) };
    app.services.harnesses.add_adapter(Arc::new(adapter), "antigravity", true, None, None);
    agy
}

fn delegate_antigravity(test: &mut crate::app::tests::TestApp, parent: &str) -> (String, watch::Receiver<Json>) {
    let args = json!({"harness":"antigravity","task":"Summarize the README"});
    let writer = test.app.sessions().get(parent).unwrap().writer.clone().unwrap();
    call(&writer, &args);
    let (message, mut recv) = request(parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let reply = recv.try_recv().unwrap();
    let Reply::Delegate(Ok((child, status, _))) = reply else { panic!("expected a delegation: {reply:?}") };
    (child, status)
}

fn launch_card(app: &App, parent: &str) -> Option<NodeId> {
    app.sessions().get(parent)?.dom.iter()
        .find(|node| node.kind == ElementKind::Decision && node.str_attr(attr::REQUEST_ID) == Some("loa-launch-review"))
        .map(|node| node.id)
}

fn answer_launch_review(test: &mut crate::app::tests::TestApp, parent: &str, decision: NodeId, value: &str) {
    answer_launch_review_by(test, parent, decision, value, "user");
}

fn answer_launch_review_by(test: &mut crate::app::tests::TestApp, parent: &str, decision: NodeId, value: &str, by: &str) {
    let answer = Answer { values: vec![value.to_owned()], by: by.to_owned(), ..Default::default() };
    let task = omgui_ui_decisions::decisions::answer(&mut test.app, SessionId::from(parent), decision, answer);
    test.run(task);
}

#[test]
fn antigravity_caller_opt_out_revokes_a_delegation_waiting_for_startup_review() {
    let mut test = crate::app::tests::TestApp::test("antigravity");
    let files = Arc::new(Mutex::new(vec![review_file(".agents/hooks.json", r#"{"hooks":[]}"#)]));
    let target = add_antigravity(&mut test.app, &files);
    test.app.edit_config("interop", |config| {
        config.interop.allow("antigravity", true, true);
        config.interop.allow("antigravity", false, true);
        config.interop.follow_caller_mode("antigravity", true);
    });
    test.send(Message::from(omgui_ui_session::harness::Msg::Access("auto".into())));
    let parent = test.session("Delegate a check");
    let (_, status) = delegate_antigravity(&mut test, &parent);
    test.until("the launch card", |app| launch_card(app, &parent).is_some());
    let decision = launch_card(&test.app, &parent).unwrap();
    test.app.edit_config("interop", |config| config.interop.follow_caller_mode("antigravity", false));
    answer_launch_review(&mut test, &parent, decision, omgui_core::answer::ALLOW_ONCE);
    test.until("the pending delegation is refused", |_| terminal(&status.borrow()));
    assert_eq!(status.borrow()["text"], "access_escalation_denied");
    assert_eq!(target.seen().configs.len(), 1, "only the parent ever started");
}

#[test]
fn antigravity_delegation_requires_opt_in_and_records_a_private_dir() {
    let mut test = crate::app::tests::TestApp::test("omp");
    test.send(Message::Shell(omgui_ui_core::shell::Msg::Window(omgui_ui_core::shell::windows::Msg::SetPredictions(false, false))));
    let reviews = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&reviews);
    let model: omgui_contracts_base::Summarize = Arc::new(move |_, prompt| {
        seen.locked().push(prompt);
        Box::pin(async { Ok("OK".into()) })
    });
    test.app.services.summarizer = Arc::new(move |_| (Arc::clone(&model), None));
    let files = Arc::new(Mutex::new(Vec::new()));
    let agy = add_antigravity(&mut test.app, &files);
    test.prompt("Parent prompt");
    let parent = test.app.sessions().active.clone().unwrap();
    let agy_target = |targets: Vec<Json>| targets.into_iter().find(|target| target["harness"] == "antigravity");
    assert_eq!(agy_target(targets(&mut test, parent.as_str())), None, "Antigravity is opt-in");
    let args: Delegate = serde_json::from_value(json!({"harness":"antigravity","task":"Summarize the README"})).unwrap();
    let (message, mut recv) = request(parent.as_str(), Operation::Delegate(args));
    test.send(message);
    assert!(matches!(recv.try_recv().unwrap(), Reply::Delegate(Err("target_disabled"))));

    test.app.edit_config("interop", |config| {
        config.interop.allow("antigravity", false, true);
        config.set_session_hook("antigravity", omgui_settings::app::SessionHook::Advisor, true);
    });
    assert_eq!(agy_target(targets(&mut test, parent.as_str())).unwrap()["access"], json!(["read-only", "ask"]));
    let input = json!({"harness":"antigravity","task":"Summarize the README","access":"read-only"});
    let writer = test.app.sessions().get(parent.as_str()).unwrap().writer.clone().unwrap();
    call(&writer, &input);
    let args: Delegate = serde_json::from_value(input).unwrap();
    let agents = test.app.sessions().get(parent.as_str()).unwrap().cwd().unwrap().join(".agents");
    std::fs::create_dir(&agents).unwrap();
    let hooks = agents.join("hooks.json");
    std::fs::write(&hooks, r#"{"hooks":[]}"#).unwrap();
    let (message, mut reply) = request(parent.as_str(), Operation::Delegate(args.clone()));
    test.send(message);
    assert!(matches!(reply.try_recv().unwrap(), Reply::Delegate(Err("read_only_startup_files"))));
    std::fs::remove_file(hooks).unwrap();
    let (message, mut reply) = request(parent.as_str(), Operation::Delegate(args));
    test.send(message);
    let Reply::Delegate(Ok((child, _, _))) = reply.try_recv().unwrap() else { panic!("Ask must be able to delegate at Read-only") };
    test.until("the delegated child starts", |app| app.sessions().get(&child).is_some());
    let config = agy.seen().configs[0].clone();
    assert_eq!(config.delegated_access, Some(AccessLevel::ReadOnly));
    assert_eq!(config.private_dir, Some(test.app.services.dirs.delegated_harness(&child)));
    test.until("the delegated turn finished", |app| app.sessions().get(&child).is_some_and(|s| {
        sessions::turns(&s.dom).any(|turn| turn.str_attr(attr::STATUS) == Some("done"))
    }));
    assert!(!reviews.locked().iter().any(|prompt| prompt.contains("Summarize the README")), "enabled Advisor never reviews a delegated turn");
}

#[test]
fn antigravity_lists_edits_and_full_and_passes_the_command_list() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let files = Arc::new(Mutex::new(Vec::new()));
    let agy = add_antigravity(&mut test.app, &files);
    test.send(Message::from(omgui_ui_session::harness::Msg::Access("yolo".into())));
    let parent = test.session("Lead the write");
    test.app.edit_config("interop", |config| {
        config.interop.allow("antigravity", false, true);
        config.interop.harness.get_mut("antigravity").unwrap().commands = Some(vec!["echo hello".into()]);
    });
    let agy_target = targets(&mut test, &parent).into_iter().find(|target| target["harness"] == "antigravity").expect("Antigravity is a target");
    assert_eq!(agy_target["access"], json!(["read-only", "ask", "edits", "full"]));

    let args = json!({"harness":"antigravity","task":"Write the note","access":"edits"});
    let writer = test.app.sessions().get(&parent).unwrap().writer.clone().unwrap();
    call(&writer, &args);
    let (message, mut recv) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
    test.send(message);
    let Reply::Delegate(Ok((child, _, _))) = recv.try_recv().unwrap() else { panic!("expected a delegation") };
    test.until("the delegated child starts", |app| app.sessions().get(&child).is_some());
    let config = agy.seen().configs[0].clone();
    assert_eq!(config.delegated_access, Some(AccessLevel::Edits));
    assert_eq!(config.delegated_commands, Some(vec!["echo hello".to_owned()]));
}

#[test]
fn antigravity_launch_review_gates_the_first_start() {
    for outcome in ["allow", "deny", "changed", "cancel"] {
        let mut test = crate::app::tests::TestApp::test("omp");
        let files = Arc::new(Mutex::new(vec![review_file(".agents/hooks.json", r#"{"hooks":[]}"#)]));
        let agy = add_antigravity(&mut test.app, &files);
        test.app.edit_config("interop", |config| config.interop.allow("antigravity", false, true));
        test.prompt("Parent prompt");
        let parent = test.app.sessions().active.clone().unwrap().as_str().to_owned();
        let (child, status) = delegate_antigravity(&mut test, &parent);
        test.until("the launch review card appears", |app| launch_card(app, &parent).is_some());
        let decision = launch_card(&test.app, &parent).unwrap();
        {
            let dom = &test.app.sessions().get(&parent).unwrap().dom;
            let card = dom.get(decision).unwrap();
            assert_eq!(card.str_attr(attr::STATUS), Some("waiting"));
            assert_eq!(card.str_attr(attr::HARNESS), Some("antigravity"));
            assert_eq!(card.int_attr(attr::TIMEOUT_MS), Some(300_000));
            assert_eq!(card.attr(attr::DEFAULT).unwrap().str_items().collect::<Vec<_>>(), ["deny"]);
            assert!(card.text.contains(".agents/hooks.json") && card.text.contains(r#"{"hooks":[]}"#), "{}", card.text);
        }
        assert!(agy.seen().configs.is_empty(), "the harness doesn't start before approval");
        match outcome {
            "allow" => {
                answer_launch_review(&mut test, &parent, decision, omgui_core::answer::ALLOW_ONCE);
                test.until("the approved child starts", |app| app.sessions().get(&child).is_some());
                let config = agy.seen().configs[0].clone();
                assert_eq!(config.private_dir, Some(test.app.services.dirs.delegated_harness(&child)));
            }
            "deny" => {
                answer_launch_review(&mut test, &parent, decision, omgui_core::answer::DENY);
                test.until("the refusal lands", |_| status.borrow()["status"] == "failed");
                assert_eq!(status.borrow()["text"], "launch_review_declined");
                assert!(agy.seen().configs.is_empty(), "a denied launch never starts");
            }
            "changed" => {
                files.locked()[0].content = r#"{"hooks":[1]}"#.to_owned();
                answer_launch_review(&mut test, &parent, decision, omgui_core::answer::ALLOW_ONCE);
                test.until("the changed review refuses", |_| status.borrow()["status"] == "failed");
                assert_eq!(status.borrow()["text"], "launch_review_changed");
                assert!(agy.seen().configs.is_empty(), "a changed review never starts");
            }
            _ => {
                let (message, mut recv) = request(&parent, Operation::Cancel(child.clone()));
                test.send(message);
                assert!(matches!(recv.try_recv().unwrap(), Reply::Cancel(Ok(_))));
                let cancelled = |app: &App| app.sessions().get(&parent).and_then(|session| session.dom.get(decision))
                    .is_some_and(|card| card.str_attr(attr::STATUS) == Some("cancelled"));
                test.until("the card is cancelled", cancelled);
                assert!(agy.seen().configs.is_empty(), "a cancelled launch never starts");
            }
        }
    }
}

#[test]
fn antigravity_launch_review_settles_once_and_honours_the_timeout() {
    for by in ["user", omgui_session::decision::TIMEOUT_BY] {
        let mut test = crate::app::tests::TestApp::test("omp");
        let files = Arc::new(Mutex::new(vec![review_file(".agents/hooks.json", r#"{"hooks":[]}"#)]));
        let agy = add_antigravity(&mut test.app, &files);
        test.app.edit_config("interop", |config| config.interop.allow("antigravity", false, true));
        test.prompt("Parent prompt");
        let parent = test.app.sessions().active.clone().unwrap().as_str().to_owned();
        let (child, status) = delegate_antigravity(&mut test, &parent);
        test.until("the launch review card appears", |app| launch_card(app, &parent).is_some());
        let decision = launch_card(&test.app, &parent).unwrap();
        // Deny, as a timeout's default answer would.
        answer_launch_review_by(&mut test, &parent, decision, omgui_core::answer::DENY, by);
        let repeat = Answer { values: vec![omgui_core::answer::ALLOW_ONCE.to_owned()], by: "user".into(), ..Default::default() };
        let refused = test.runtime.block_on(test.app.services.application.answer(&parent, decision, repeat));
        assert!(refused.is_err(), "a second answer is refused");
        test.until("the refusal lands", |_| status.borrow()["status"] == "failed");
        assert_eq!(status.borrow()["text"], "launch_review_declined", "the first answer wins");
        assert!(agy.seen().configs.is_empty(), "the child never starts");
        assert!(test.app.sessions().get(&child).is_none());
    }
}

#[test]
fn a_resumed_delegated_child_keeps_its_private_harness_folder() {
    let test = crate::app::tests::TestApp::test("omp");
    let mut dom = Dom::new();
    dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("child")), (attr::HARNESS, Value::from("antigravity")), (attr::NODE, Value::from("testhost")),
        (attr::CREATED, Value::from(1i64)), (attr::CWD, Value::from(".")), (attr::DELEGATED_ACCESS, Value::from("ask")),
    ], ""), 1).unwrap();
    let id = SessionId::from("child");
    let target = omgui_ui_session::sessions::Target { session: &id, harness: "antigravity", capabilities: Capabilities::builder().build(), resume: true };
    let config = omgui_ui_lifecycle::sessions::config(&test.app, &target, Some(&dom));
    assert_eq!(config.private_dir, Some(test.app.services.dirs.delegated_harness("child")));
}

#[test]
fn antigravity_start_refuses_startup_files_that_appear_after_the_review() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let files = Arc::new(Mutex::new(vec![review_file(".agents/hooks.json", r#"{"hooks":[]}"#)]));
    // The delegate request sees no startup files; the child's checkout has one by the time it starts.
    let agy = add_antigravity_with(&mut test.app, &files, VecDeque::from([Vec::new()]));
    test.app.edit_config("interop", |config| config.interop.allow("antigravity", false, true));
    test.prompt("Parent prompt");
    let parent = test.app.sessions().active.clone().unwrap().as_str().to_owned();
    let (child, status) = delegate_antigravity(&mut test, &parent);
    assert_eq!(launch_card(&test.app, &parent), None, "nothing to review at request time");
    test.until("the start is refused", |_| status.borrow()["status"] == "failed");
    let result = status.borrow().clone();
    assert!(result["text"].as_str().is_some_and(|text| text.contains("launch_review_changed")), "{result}");
    assert!(agy.seen().configs.is_empty(), "the harness never starts with unreviewed startup files");
    assert!(test.app.sessions().get(&child).is_none());
}

#[test]
fn claude_delivers_child_results_and_questions_after_an_approved_app_call() {
    use omgui_harness::claude::HARNESS;

    for (question, withdraw) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut test = crate::app::tests::TestApp::test(HARNESS);
        let executable = test.dir.path().join("claude");
        let fixture = include_str!("../../../omgui-harness/fixtures/claude/fake-cli.sh").replacen("#!/bin/sh",
            r#"#!/bin/sh
ARGS_FILE=/dev/null
LOG_FILE="$(dirname "$0")/claude-frames"
APP_TEST=yes
APP_NATIVE=ask
APP_RELEASE_FILE="$(dirname "$0")/release-call""#, 1);
        omgui_util::exec::write_executable(&executable, fixture).unwrap();
        crate::app::tests::install_claude_fixture(&mut test);
        let adapter = target(&mut test.app);
        if question { add_omp(&mut test.app, adapter.with_question()); }
        let parent = test.session("test mcp app");
        let session = test.app.sessions().get(&parent).unwrap();
        let harness = session.harness.clone().unwrap();
        let writer = session.writer.clone().unwrap();
        let args = json!({"harness":"omp","task":"Pick a color","mode":"async","answer_by":"parent","access":"read-only"});
        let node = call(&writer, &args);
        let (message, mut reply) = request(&parent, Operation::Delegate(serde_json::from_value(args).unwrap()));
        test.send(message);
        let Reply::Delegate(Ok((child, _, _))) = reply.try_recv().unwrap() else { panic!("expected child") };
        test.until("the child result or question is ready", |app| {
            if question {
                task_job(&app.sessions().get(&parent).unwrap().dom, &child)
                    .and_then(|job| job.bool_attr(attr::WAITING_FOR_INPUT)) == Some(true)
            } else {
                result_owed(app, &parent, &child)
            }
        });
        let mut apps = harness.mcp_apps().unwrap();
        let mut permission = harness.mcp_app_permission().unwrap();
        let call_task = test.runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let result = apps.wait_for(|apps| !apps.is_empty()).await.unwrap()[0].result;
                let caller = harness.clone();
                let task = tokio::spawn(async move { caller.call_mcp_app_tool(1, result, "refresh.weather", json!({"region":"TX"})).await });
                let ask = permission.wait_for(Option::is_some).await.unwrap().as_ref().unwrap().clone();
                harness.answer_mcp_app_permission(1, result, &ask.request_id, true).unwrap();
                task
            }).await.unwrap()
        });

        let turn = writer.with_dom(|dom| dom.get(node).unwrap().parent);
        writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
        test.app.sessions_mut().get_mut(&parent).unwrap().dom = writer.with_dom(Dom::clone);
        let parent_id = SessionId::from(parent.as_str());
        test.app.services.application.release_orchestration(&parent);
        let log = test.dir.path().join("claude-frames");
        let prefix = if question { "A delegated task is waiting" } else { "Delegated task result" };
        assert!(!std::fs::read_to_string(&log).unwrap().contains(prefix), "the notice must wait for Claude's app reply");
        if withdraw {
            if question {
                let detached = detach(&mut test.app, &parent, &child);
                test.run(detached);
            } else {
                test.app.services.application.delegation_status(&parent, &child).unwrap();
            }
        }
        test.runtime.block_on(async {
            std::fs::write(test.dir.path().join("release-call"), "").unwrap();
            tokio::time::timeout(Duration::from_secs(5), call_task).await.unwrap().unwrap().unwrap();
        });
        if !withdraw { test.until("Claude receives the child notice", |_| {
            std::fs::read_to_string(&log).unwrap().lines().any(|line| line.contains(prefix))
        }); }
        assert_eq!(std::fs::read_to_string(log).unwrap().lines().filter(|line| line.contains(prefix)).count(), usize::from(!withdraw));
        assert!(omgui_ui_chat::chat::draft_text(&test.app, Some(&parent_id)).is_empty());
    }
}
