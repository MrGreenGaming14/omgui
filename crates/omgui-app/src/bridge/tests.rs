use std::path::Path;
use omgui_contracts_account::McpTransport;
use super::*;
use std::time::Duration;

#[tokio::test]
#[ignore = "requires OMGUI_TEST_OMP pointing to the pinned OMP executable"]
async fn real_omp_rpc_smoke() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = OmpBridgeConfig::new(dir.path(), dir.path().join("state"));
    config.program = std::env::var_os("OMGUI_TEST_OMP").expect("set OMGUI_TEST_OMP").into();
    config.tools = vec!["read".into()];

    let executor = tokio::time::timeout(Duration::from_secs(90), OmpExecutor::start(&config))
        .await.expect("timed out starting OMP or fetching its tools").unwrap();
    let session = executor.session.lock().await;
    let status = session.rpc.shutdown(Duration::from_secs(10)).await.expect("missing OMP exit status");
    assert!(status.success(), "OMP did not shut down cleanly: {status}");
    assert!(session.rpc.ready().offered_versions().contains(&2), "expected RPC v2: {:?}", session.rpc.ready());

    let tools = executor.tools();
    let read = tools.iter().find(|tool| tool.name == "read").expect("OMP read tool");
    assert_eq!(read.input_schema["properties"]["path"]["type"], "string", "{}", read.input_schema);
}

#[test]
fn args_round_trip_and_frames_parse() {
    let mut config = OmpBridgeConfig::new("/work", "/state");
    (config.program, config.tools, config.config_overlays) = ("/opt/omp".into(), vec!["read".into(), "edit".into()], vec!["/c.yml".into()]);
    let McpTransport::Stdio { command, args, .. } = config.session_spec(Path::new("/usr/bin/omgui-bridge"), &["omp-bridge"]).transport else { panic!("stdio") };
    assert_eq!((command.as_str(), args[0].as_str()), ("/usr/bin/omgui-bridge", "omp-bridge"));
    let parsed = OmpBridgeConfig::parse(args.into_iter().skip(1)).unwrap();
    assert_eq!((parsed.cwd, parsed.state_dir, parsed.program), (config.cwd, config.state_dir, config.program));
    assert_eq!((parsed.tools, parsed.config_overlays), (config.tools, config.config_overlays));
    for bad in [&["--cwd"][..], &["--bogus", "x"]] {
        assert_eq!(OmpBridgeConfig::parse(bad.iter().map(|a| (*a).to_owned())).unwrap_err().code, Errc::InvalidArgument);
    }
    let dumped = vec![json!({"name": "read", "description": "Read files", "parameters": {"type": "object"}}), json!({"name": "lsp"})];
    assert!(select_tools(dumped.clone(), &["lsp".to_owned()]).is_err() && select_tools(dumped, &["x".to_owned()]).is_err());
    let result = json!({"content": [{"type": "text", "text": "stale tag"}, {"type": "image", "data": "aGk=", "mimeType": "image/png"}]});
    let out = tool_output(Some(&result), true);
    assert!(out.is_error);
    assert_eq!(out.blocks, [OutputBlock::Text("stale tag".into()), OutputBlock::Image { mime: "image/png".into(), data: "hi".into() }]);
}

#[tokio::test]
async fn omp_bridge_serves_omp_tools_over_mcp() {
    use omgui_harness::testing::{FakeProcess, handshake_v2};
    use omgui_mcp::model::CallToolRequestParams;
    use rmcp::ServiceExt;

    let read = json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]});
    let edit = json!({"type": "object", "properties": {"input": {"type": "string"}}});
    let dumped = json!([{"name": "read", "description": "Reads", "parameters": read}, {"name": "edit", "description": "Edits", "parameters": edit}]);
    let state = json!({"type": "response", "id": "{{s}}", "command": "get_state", "success": true, "data": {"sessionId": "b", "dumpTools": dumped}});
    let call = |n: u32, text: &str, is_error: bool| {
        let end = json!({"type": "tool_execution_end", "toolCallId": format!("omgui-omp-bridge-call-{n}"), "toolName": "read",
            "result": {"content": [{"type": "text", "text": text}]}, "isError": is_error});
        let ack = json!({"type": "response", "id": format!("{{{{p{n}}}}}"), "command": "prompt", "success": true});
        let done = json!({"type": "prompt_result", "id": format!("{{{{p{n}}}}}"), "agentInvoked": true, "status": "completed"});
        format!("< prompt p{n}\n> {ack}\n> {end}\n> {done}\n")
    };
    let script = format!("{}< get_state s\n> {state}\n{}{}", handshake_v2(), call(1, "file text", false), call(2, "no such file", true));
    let dir = tempfile::tempdir().unwrap();
    let omp = FakeProcess::install(dir.path(), &script).unwrap();
    let mut config = OmpBridgeConfig::new(dir.path(), dir.path().join("state"));
    (config.program, config.tools) = (omp.executable().to_owned(), vec!["read".into(), "edit".into()]);
    let executor = OmpExecutor::start(&config).await.unwrap();

    let (server, client) = tokio::io::duplex(1 << 16);
    let (reader, writer) = tokio::io::split(server);
    tokio::spawn(omgui_mcp::ToolServer::new(executor.tools(), "omp").serve(reader, writer));
    let client = ().serve(tokio::io::split(client)).await.unwrap();
    let tools = client.list_all_tools().await.unwrap();
    let listed: Vec<_> = tools.iter().map(|tool| (tool.name.as_ref(), serde_json::Value::Object((*tool.input_schema).clone()))).collect();
    assert_eq!(listed, [("read", read), ("edit", edit)]);
    let destructive: Vec<_> = tools.iter().map(|tool| tool.annotations.as_ref().and_then(|a| a.destructive_hint)).collect();
    assert_eq!(destructive, [None, Some(true)], "no hints sent for read, so MCP's defaults apply");

    let text = |result: &omgui_mcp::model::CallToolResult| (omgui_mcp::to_output(result.clone()).joined_text(), result.is_error);
    let ok = client.call_tool(CallToolRequestParams::new("read").with_arguments(json!({"path": "a.rs"}).as_object().cloned().unwrap())).await.unwrap();
    assert_eq!(text(&ok), ("file text".to_owned(), Some(false)));
    let failed = client.call_tool(CallToolRequestParams::new("read")).await.unwrap();
    assert_eq!(text(&failed), ("no such file".to_owned(), Some(true)));
    assert!(client.call_tool(CallToolRequestParams::new("bash")).await.is_err(), "unknown tool refused");
    assert_eq!(omp.received().into_iter().filter(|frame| frame["type"] == "prompt").count(), 2, "the refused call never reached omp");
    client.cancel().await.unwrap();
}
