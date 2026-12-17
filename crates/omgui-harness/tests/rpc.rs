use base64::Engine as _;
use omgui_contracts_base::tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_harness::kit::rpc::RpcError;
use omgui_harness::omp::rpc::{AssistantEvent, CancellationResult, Command, Event, Events, Incoming, PromptAck, RpcClient, SessionState, SpawnOptions, SubagentStatus, UiRequest, UiResponse};
use omgui_harness::testing::{FakeProcess, handshake_v2};
use serde_json::{Value, json};
use std::time::Duration;

fn fake(script: &str) -> (tempfile::TempDir, FakeProcess, SpawnOptions) {
    let dir = tempfile::tempdir().unwrap();
    let omp = FakeProcess::install(dir.path(), script).unwrap();
    let mut opts = SpawnOptions::new(omp.executable());
    opts.ready_timeout = Duration::from_secs(20);
    (dir, omp, opts)
}

fn reply(name: &str, command: &str, data: &str) -> String {
    format!("> {{\"type\":\"response\",\"id\":\"{{{{{name}}}}}\",\"command\":\"{command}\",\"success\":true,\"data\":{data}}}\n")
}

async fn next(events: &mut Events) -> Incoming {
    tokio::time::timeout(Duration::from_secs(20), events.recv()).await.unwrap().unwrap()
}

#[tokio::test]
async fn startup_negotiates_the_protocol_or_reports_why_it_cannot() {
    let (_dir, omp, opts) = fake(&handshake_v2());
    let (client, mut events) = RpcClient::spawn(opts).await.unwrap();
    assert_eq!(client.ready().offered_versions(), [1, 2]);
    client.shutdown(Duration::from_secs(10)).await;
    assert!(matches!(next(&mut events).await, Incoming::Exited { .. }));
    assert_eq!((omp.received()[0]["type"].as_str(), &omp.args()[..2]), (Some("negotiate_protocol"), &["--mode".to_owned(), "rpc".to_owned()][..]));

    let (_dir, omp, opts) = fake("> {\"type\":\"ready\"}\n");
    let (client, _events) = RpcClient::spawn(opts).await.unwrap();
    client.shutdown(Duration::from_secs(10)).await;
    assert!(omp.received().is_empty(), "no negotiate_protocol sent to a v1 server");

    let (_dir, _omp, opts) = fake("> {\"type\":\"ready\",\"protocolVersion\":3,\"supportedProtocolVersions\":[3,4]}\n");
    let Err(err) = RpcClient::spawn(opts).await else { panic!("a v3 server must be refused") };
    assert!(matches!(&err, RpcError::Version { offered, min: 1, max: 2 } if *offered == [3, 4]), "{err:?}");

    let (dir, _omp, opts) = fake("stderr config.yml is broken\nexit 1\n");
    let Err(err) = RpcClient::spawn(opts).await else { panic!("a failing omp must not start") };
    assert!(matches!(&err, RpcError::Exited { status: Some(s), stderr, .. } if s.code() == Some(1) && stderr.contains("config.yml is broken")), "{err:?}");
    let Err(missing) = RpcClient::spawn(SpawnOptions::new(dir.path().join("no-omp"))).await else { panic!("a missing omp must not start") };
    assert!(matches!(missing, RpcError::NotFound(_)), "{missing:?}");
}

#[tokio::test]
async fn requests_match_by_id_fail_with_codes_and_reassemble_chunks() {
    let body = r#"{"type":"response","id":"c5","command":"get_state","success":true,"data":{"sessionId":"big"}}"#;
    let (a, b) = body.as_bytes().split_at(30);
    let chunk = |i: u32, data: &[u8]| {
        let data = base64::engine::general_purpose::STANDARD.encode(data);
        json!({"type":"rpc_chunk","chunkId":"k1","index":i,"count":2,"byteLength":body.len(),"data":data}).to_string()
    };
    let script = format!(
        "{}< get_state a\n< get_available_models b\n{}{}< fork f\n\
         > {{\"type\":\"response\",\"id\":\"{{{{f}}}}\",\"command\":\"fork\",\"success\":false,\"error\":\"busy\",\"code\":\"session_busy\"}}\n\
         < get_state\n> {}\n> {}\n< prompt p\n> {{\"type\":\"response\",\"id\":\"{{{{p}}}}\",\"command\":\"prompt\",\"success\":true}}\n",
        handshake_v2(),
        reply("b", "get_available_models", r#"{"models":[{"id":"m1","provider":"p"}]}"#),
        reply("a", "get_state", r#"{"sessionId":"s-1","isStreaming":false,"thinkingLevel":"high"}"#),
        chunk(0, a),
        chunk(1, b),
    );
    let (_dir, omp, opts) = fake(&script);
    let (client, _events) = RpcClient::spawn(opts).await.unwrap();
    let (state, models) = tokio::join!(client.request::<SessionState>(Command::GetState), async {
        tokio::task::yield_now().await;
        client.request::<Value>(Command::GetAvailableModels).await
    });
    assert_eq!((state.unwrap().extra["thinkingLevel"].as_str(), models.unwrap()["models"][0]["id"].as_str()), (Some("high"), Some("m1")));
    let err = client.request::<CancellationResult>(Command::Fork { entry_id: None }).await.unwrap_err();
    assert_eq!((err.code(), err.to_string().contains("busy")), (Some("session_busy"), true));
    assert_eq!(client.request::<SessionState>(Command::GetState).await.unwrap().session_id, "big");
    let id = client.reserve_id();
    assert_ne!(client.reserve_id(), id, "ids are never reused");
    let prompt = Command::Prompt { message: "hi".into(), images: Vec::new(), streaming_behavior: Some("followUp") };
    let ack: PromptAck = client.request_as(id.clone(), prompt).await.unwrap();
    assert_eq!(ack.agent_invoked, None);
    client.shutdown(Duration::from_secs(10)).await;
    let prompt = omp.received().into_iter().find(|frame| frame["type"] == "prompt").unwrap();
    assert_eq!((&prompt["id"], &prompt["streamingBehavior"]), (&json!(id), &json!("followUp")));
}

#[tokio::test]
async fn request_as_correlates_prompt_prefixed_custom_ids() {
    let script = format!("> {{\"type\":\"ready\"}}\n< get_state state\n{}", reply("state", "get_state", r#"{"sessionId":"custom-session"}"#));
    let (_dir, _omp, opts) = fake(&script);
    let (client, _events) = RpcClient::spawn(opts).await.unwrap();
    let state = tokio::time::timeout(
        Duration::from_secs(3),
        client.request_as::<SessionState>("prompt-custom".into(), Command::GetState),
    ).await.expect("the registered request should receive its prefixed response").unwrap();
    assert_eq!(state.session_id, "custom-session");
}

#[tokio::test]
async fn events_ui_requests_and_host_tools_flow_in_order_until_exit() {
    let script = format!(
        "{}> {{\"type\":\"agent_start\"}}\n\
         > {{\"type\":\"message_update\",\"messageId\":\"m1\",\"message\":{{\"role\":\"assistant\"}},\"assistantMessageEvent\":{{\"type\":\"text_delta\",\"contentIndex\":0,\"delta\":\"Hi\"}}}}\n\
         > {{\"type\":\"future_event\",\"x\":1}}\n\
         > {{\"type\":\"subagent_lifecycle\",\"payload\":{{\"id\":\"s\",\"agent\":\"a\",\"status\":\"started\"}}}}\n\
         > {{\"type\":\"extension_ui_request\",\"id\":\"w\",\"method\":\"setWidget\"}}\n\
         > {{\"type\":\"extension_ui_request\",\"id\":\"ui1\",\"method\":\"confirm\",\"title\":\"Go?\",\"message\":\"Continue?\"}}\n\
         < extension_ui_response\n\
         > {{\"type\":\"host_tool_call\",\"id\":\"h1\",\"toolCallId\":\"tc1\",\"toolName\":\"project_search\",\"arguments\":{{\"q\":\"tiles\"}}}}\n\
         < host_tool_result\n\
         > {{\"type\":\"host_tool_call\",\"id\":\"h2\",\"toolName\":\"missing\"}}\n\
         < host_tool_result\nstderr out of memory\nexit 9\n",
        handshake_v2(),
    );
    let (_dir, omp, mut opts) = fake(&script);
    let search = |ctx: CallCtx, args: Value| async move { Ok::<_, omgui_util_api::error::Error>(ToolOutput::text(format!("{}:{}", ctx.session_id, args["q"].as_str().unwrap_or_default()))) };
    opts.host_tools = vec![ToolSpec::typed("project_search", "Search the project", search)];
    opts.ctx = CallCtx { session_id: "s1".into(), ..Default::default() };
    let (client, mut events) = RpcClient::spawn(opts).await.unwrap();
    assert_eq!(next(&mut events).await, Incoming::Event(Event::AgentStart));
    let Incoming::Event(Event::MessageUpdate { role, event: AssistantEvent::TextDelta { delta, .. }, message_id }) = next(&mut events).await else { panic!() };
    assert_eq!((role.as_str(), delta.as_str(), message_id.as_deref()), ("assistant", "Hi", Some("m1")));
    let Incoming::Event(Event::Unknown(raw)) = next(&mut events).await else { panic!() };
    assert_eq!((&raw["type"], &raw["x"]), (&json!("future_event"), &json!(1)));
    let Incoming::Event(Event::SubagentLifecycle(life)) = next(&mut events).await else { panic!() };
    assert_eq!((life.id.as_str(), life.status), ("s", SubagentStatus::Started));
    assert!(matches!(next(&mut events).await, Incoming::Event(Event::Unknown(raw)) if raw["method"] == "setWidget"));
    let Incoming::Ui(UiRequest::Confirm { id, .. }) = next(&mut events).await else { panic!() };
    client.respond_ui(&UiResponse::Confirmed { id, confirmed: true }).unwrap();
    let Incoming::Exited { status, stderr } = next(&mut events).await else { panic!() };
    assert_eq!((status.and_then(|s| s.code()), stderr.contains("out of memory")), (Some(9), true));
    assert!(client.has_exited() && matches!(client.request::<Value>(Command::Abort).await, Err(RpcError::Exited { .. })));
    let sent = omp.received();
    assert_eq!(sent[1], json!({"type":"extension_ui_response","id":"ui1","confirmed":true}));
    assert_eq!(sent[2], json!({"type":"host_tool_result","id":"h1","result":{"content":[{"type":"text","text":"s1:tiles"}]}}));
    assert_eq!((&sent[3]["id"], &sent[3]["isError"]), (&json!("h2"), &json!(true)));
}
