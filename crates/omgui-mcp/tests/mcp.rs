use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use libtest_mimic::{Arguments, Trial};
use omgui_contracts_account::McpTransport;
use omgui_contracts_base::tools::{CallCtx, OutputBlock, ToolOutput, ToolSpec};
use omgui_mcp::import::{self, App, Outcome, Source};
use omgui_mcp::model::{CallToolRequestParams, ResourceContents};
use omgui_mcp::{Backoff, Event, Manager, Options, Registry, ServerSpec, Status, allow_all};
use omgui_settings::app::{ConfigStore, ProjectTools};
use omgui_util_api::error::Errc;
use serde_json::json;

const ROLE_ENV: &str = "OMGUI_MCP_FAKE_SERVER";
#[cfg(windows)]
const DESCENDANT_ENV: &str = "OMGUI_MCP_TEST_DESCENDANT_PID_FILE";
const LIMIT: Duration = Duration::from_secs(20);
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf,
    0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn main() {
    #[cfg(windows)]
    if let Some(pid_file) = std::env::var_os(DESCENDANT_ENV) {
        if pid_file == "leaf" {
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap()).env(DESCENDANT_ENV, "leaf").spawn().unwrap();
        std::fs::write(pid_file, child.id().to_string()).unwrap();
        std::thread::spawn(move || child.wait().unwrap());
    }
    if std::env::var_os(ROLE_ENV).is_some() {
        return fake::serve_stdio();
    }
    let tests = vec![
        trial("stdio_server_lists_calls_reads_and_filters", stdio_server_lists_calls_reads_and_filters),
        trial("crashed_server_restarts_with_its_error_shown", crashed_server_restarts_with_its_error_shown),
        trial("registry_saves_probes_edits_and_imports", registry_saves_probes_edits_and_imports),
        trial("import_fixture_table", import_fixture_table),
        trial("host_tools_route_calls_through_the_filter", host_tools_route_calls_through_the_filter),
        trial("http_tool_server_filter_applies_to_discovery_and_invocation", http_tool_server_filter_applies_to_discovery_and_invocation),
        #[cfg(windows)]
        trial("stdio_shutdown_kills_the_server_descendant", stdio_shutdown_kills_the_server_descendant),
        trial("omp_bridge_serves_omp_tools_over_mcp", omp_bridge_serves_omp_tools_over_mcp),
    ];
    libtest_mimic::run(&Arguments::from_args(), tests).exit();
}

fn trial<F: Future<Output = ()> + 'static>(name: &str, test: fn() -> F) -> Trial {
    Trial::test(name, move || {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(|e| e.to_string())?.block_on(test());
        Ok(())
    })
}

fn manager() -> Manager {
    Manager::new(Options { backoff: Backoff { initial: Duration::from_millis(10), max: Duration::from_millis(200) }, connect_timeout: LIMIT }).unwrap()
}

fn fake_stdio() -> (String, BTreeMap<String, String>) {
    (std::env::current_exe().unwrap().to_string_lossy().into_owned(), BTreeMap::from([(ROLE_ENV.to_owned(), "1".to_owned())]))
}

fn fake_spec(name: &str) -> ServerSpec {
    let (command, env) = fake_stdio();
    ServerSpec::new(name, McpTransport::Stdio { command, args: Vec::new(), env }).unwrap()
}

async fn wait_status(manager: &Manager, name: &str, wanted: impl Fn(&Status) -> bool) -> Status {
    let mut status = manager.watch(name).unwrap();
    tokio::time::timeout(LIMIT, status.wait_for(|status| wanted(status))).await.expect("status didn't arrive in time").unwrap().clone()
}

async fn next_event(events: &mut tokio::sync::broadcast::Receiver<Event>, wanted: impl Fn(&Event) -> bool) -> Event {
    let next = async {
        loop {
            let event = events.recv().await.unwrap();
            if wanted(&event) {
                return event;
            }
        }
    };
    tokio::time::timeout(LIMIT, next).await.expect("event didn't arrive in time")
}

fn running(status: &Status) -> bool {
    *status == Status::Running
}

async fn call_text(manager: &Manager, server: &str, tool: &str, arguments: serde_json::Value) -> String {
    let result = manager.call_tool(server, tool, arguments.as_object().cloned(), &allow_all).await.unwrap();
    assert_ne!(result.is_error, Some(true));
    omgui_mcp::to_output(result).joined_text()
}

#[cfg(windows)]
async fn stdio_shutdown_kills_the_server_descendant() {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("descendant.pid");
    let (command, mut env) = fake_stdio();
    env.insert(DESCENDANT_ENV.into(), pid_file.to_str().unwrap().into());
    let manager = manager();
    manager.add(ServerSpec::new("tree", McpTransport::Stdio { command, args: Vec::new(), env }).unwrap()).unwrap();
    wait_status(&manager, "tree", running).await;
    let pid = std::fs::read_to_string(pid_file).unwrap().parse::<u32>().unwrap();
    let process = unsafe { OwnedHandle::from_raw_handle(OpenProcess(PROCESS_SYNCHRONIZE, 0, pid)) };
    assert_eq!(unsafe { WaitForSingleObject(process.as_raw_handle(), 0) }, WAIT_TIMEOUT);
    tokio::time::timeout(LIMIT, manager.shutdown()).await.unwrap();
    assert_eq!(unsafe { WaitForSingleObject(process.as_raw_handle(), 5_000) }, WAIT_OBJECT_0, "MCP descendant survived shutdown");
}

async fn stdio_server_lists_calls_reads_and_filters() {
    let manager = manager();
    manager.add(fake_spec("fake")).unwrap();
    manager.add(ServerSpec::new("ghost", omgui_mcp::parse_command("/nonexistent/omgui-mcp-ghost --x").unwrap()).unwrap()).unwrap();
    wait_status(&manager, "fake", running).await;
    let ghost = wait_status(&manager, "ghost", |status| matches!(status, Status::Error(_))).await;
    assert!(matches!(&ghost, Status::Error(message) if message.contains("/nonexistent/omgui-mcp-ghost")), "{ghost:?}");
    manager.stop("ghost").await.unwrap();
    assert_eq!(manager.status("ghost"), Some(Status::Stopped));

    let names: Vec<_> = manager.tools("fake", &allow_all).unwrap().into_iter().map(|tool| tool.name).collect();
    assert_eq!(names, ["echo", "pid", "crash", "grow", "vault_code", "picture"]);
    assert_eq!(call_text(&manager, "fake", "echo", json!({"text": "hello"})).await, "hello");
    assert_eq!(manager.list_resources("fake").await.unwrap().len(), 2);
    let surfaces = manager.surfaces("fake").await.unwrap();
    assert_eq!((surfaces.len(), surfaces[0].0.as_str(), surfaces[0].1.name.as_str()), (1, "surface://fake/tab1", "Tab 1"));
    let contents = manager.read_resource("fake", "file:///notes.txt").await.unwrap();
    assert!(matches!(contents.as_slice(), [ResourceContents::TextResourceContents { text, .. }] if text == "the notes"), "{contents:?}");

    let grant = |server: &str, tool: &str| server == "fake" && tool == "echo";
    assert_eq!(manager.tools("fake", &grant).unwrap().len(), 1);
    let view = manager.view(&grant).into_iter().find(|view| view.spec.name == "fake").unwrap();
    let allowed: Vec<_> = view.tools.iter().filter(|tool| tool.allowed).map(|tool| tool.tool.name.as_ref()).collect();
    assert_eq!((allowed, view.tools.len()), (vec!["echo"], 6));
    assert_eq!(manager.call_tool("fake", "crash", None, &grant).await.unwrap_err().code, Errc::PermissionDenied);
    assert_eq!(manager.status("fake"), Some(Status::Running), "the refused crash never reached the server");

    let mut events = manager.events();
    call_text(&manager, "fake", "grow", json!({})).await;
    next_event(&mut events, |event| matches!(event, Event::ToolsChanged { server } if server == "fake")).await;
    assert!(manager.tools("fake", &allow_all).unwrap().iter().any(|tool| tool.name == "grown"));

    let pid: u32 = call_text(&manager, "fake", "pid", json!({})).await.parse().unwrap();
    manager.shutdown().await;
    assert_eq!(manager.status("fake"), Some(Status::Stopped));
    #[cfg(target_os = "linux")]
    assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "the child {pid} outlived shutdown");
    let _ = pid;
    assert_eq!(manager.call_tool("fake", "echo", None, &allow_all).await.unwrap_err().code, Errc::Closed);
}

async fn crashed_server_restarts_with_its_error_shown() {
    let manager = manager();
    manager.add(fake_spec("fake")).unwrap();
    wait_status(&manager, "fake", running).await;
    let first = call_text(&manager, "fake", "pid", json!({})).await;
    let mut events = manager.events();
    assert!(manager.call_tool("fake", "crash", None, &allow_all).await.is_err());
    let failed = next_event(&mut events, |event| matches!(event, Event::Status { status: Status::Error(_), .. })).await;
    assert!(matches!(&failed, Event::Status { status: Status::Error(message), .. } if message.contains("crash requested")), "{failed:?}");
    next_event(&mut events, |event| matches!(event, Event::Status { status: Status::Running, .. })).await;
    assert_ne!(call_text(&manager, "fake", "pid", json!({})).await, first);
    manager.shutdown().await;
}

async fn registry_saves_probes_edits_and_imports() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::in_dir(dir.path());
    let saved = || store.load().unwrap().mcp_servers.into_keys().collect::<Vec<_>>();
    let registry = Registry::open(store.clone(), manager()).await.unwrap();
    let manager = registry.manager();

    let url = fake::serve_http("secret").await;
    let without = ServerSpec::new("web", omgui_mcp::http(url.clone(), []).unwrap()).unwrap();
    assert_eq!(registry.add(without).await.unwrap_err().code, Errc::Io);
    assert!(saved().is_empty() && manager.status("web").is_none());
    let with = ServerSpec::new("web", omgui_mcp::http(url, [("X-Api-Key".to_owned(), "secret".to_owned())]).unwrap()).unwrap();
    assert_eq!(registry.add(with).await.unwrap().len(), 6);
    wait_status(manager, "web", running).await;
    assert_eq!(call_text(manager, "web", "echo", json!({"text": "over http"})).await, "over http");

    registry.add(fake_spec("one")).await.unwrap();
    assert_eq!(registry.add(fake_spec("one")).await.unwrap_err().code, Errc::AlreadyExists);
    assert_eq!(registry.edit("nope", fake_spec("x")).await.unwrap_err().code, Errc::NotFound);
    let broken = ServerSpec::new("two", omgui_mcp::parse_command("/nonexistent/omgui-mcp-ghost").unwrap()).unwrap();
    assert!(registry.edit("one", broken).await.is_err());
    assert_eq!(saved(), ["one", "web"]);
    registry.edit("one", fake_spec("two")).await.unwrap();
    assert_eq!((saved(), manager.status("one")), (vec!["two".to_owned(), "web".to_owned()], None));
    registry.set_enabled("two", false).await.unwrap();
    assert_eq!(manager.status("two"), Some(Status::Stopped));
    assert!(!store.load().unwrap().mcp_servers["two"].enabled);
    registry.remove("two").await.unwrap();
    assert_eq!(registry.set_enabled("two", true).await.unwrap_err().code, Errc::NotFound);

    manager.shutdown().await;
    let registry = Registry::open(store.clone(), self::manager()).await.unwrap();
    assert_eq!(registry.specs().await.iter().map(|spec| spec.name.as_str()).collect::<Vec<_>>(), ["web"]);
    let (command, env) = fake_stdio();
    let path = dir.path().join(".mcp.json");
    std::fs::write(&path, json!({"mcpServers": {"imported": {"command": command, "env": env}}}).to_string()).unwrap();
    let files = [Source { app: App::Claude, path, project: None }];
    let report = registry.import_found(import::scan(&files).0).await.unwrap();
    assert!(matches!(report.entries[0].outcome, Outcome::Imported(_)));
    wait_status(registry.manager(), "imported", running).await;
    let again = registry.import_found(import::scan(&files).0).await.unwrap();
    assert_eq!((again.entries[0].outcome.clone(), saved().len()), (Outcome::Duplicate { existing: "imported".to_owned() }, 2));

    let mut settings = ProjectTools::default();
    settings.disabled_tools.insert("bash".into());
    settings.disabled_mcp_tools.entry("git".into()).or_default().insert("git_push".into());
    assert_eq!(omgui_mcp::session_disabled_tools(&settings), ["bash", "mcp__git__git_push"]);
    registry.manager().shutdown().await;
}

async fn import_fixture_table() {
    let dir = tempfile::tempdir().unwrap();
    let json = r#"{"mcpServers": {
        "a": {"command": "srv", "args": ["-v"], "env": {"N": 1}},
        "b": {"type": "http", "url": "https://x.test/mcp", "headers": {"K": "v"}, "disabled": true},
        "c": {"type": "sse", "url": "https://x.test/sse"},
        "d": {"envFile": ".env", "command": "x"},
        "e": {"args": []}
    }, "projects": {"/p": {"mcpServers": {"f": {"command": "local"}}}}}"#;
    let toml = "[mcp_servers.g]\nurl = \"https://y.test\"\nbearer_token = \"t\"\nenabled = false\n[mcp_servers.h]\ncommand = \"x\"\nbearer_token_env_var = \"T\"\n";
    std::fs::write(dir.path().join("c.json"), json).unwrap();
    std::fs::write(dir.path().join("c.toml"), toml).unwrap();
    std::fs::write(dir.path().join("bad.json"), "{").unwrap();
    let source = |app, file: &str, project: Option<&str>| Source { app, path: dir.path().join(file), project: project.map(Into::into) };
    let files = [source(App::Claude, "c.json", Some("/p")), source(App::Codex, "c.toml", None), source(App::Cursor, "bad.json", None), source(App::Codex, "missing.toml", None)];
    let (found, errors) = import::scan(&files);
    assert_eq!(errors.len(), 1);
    let names: Vec<_> = found.iter().map(|f| (f.name.as_str(), f.spec.is_ok())).collect();
    assert_eq!(names, [("a", true), ("b", true), ("c", false), ("d", false), ("e", false), ("f", true), ("g", true), ("h", false)]);
    let spec = |name: &str| found.iter().find(|f| f.name == name).unwrap().spec.clone().unwrap();
    let McpTransport::Stdio { args, env, .. } = spec("a").transport else { panic!("stdio") };
    assert_eq!((args, env["N"].as_str()), (vec!["-v".to_owned()], "1"));
    let (b, g) = (spec("b"), spec("g"));
    assert!(!b.enabled && !g.enabled);
    let McpTransport::Http { headers, .. } = g.transport else { panic!("http") };
    assert_eq!(headers["Authorization"], "Bearer t");
    let report = import::plan_found(&[spec("a")], found);
    assert_eq!(report.entries[0].outcome, Outcome::Duplicate { existing: "a".into() });
    assert_eq!(report.imported().count(), 3);
}

async fn host_tools_route_calls_through_the_filter() {
    let manager = manager();
    manager.add(fake_spec("fake")).unwrap();
    manager.add(ServerSpec { enabled: false, ..fake_spec("off") }).unwrap();
    wait_status(&manager, "fake", running).await;
    let tools = omgui_mcp::host_tools(&manager, Arc::new(|server: &str, tool: &str| server == "fake" && tool != "crash"));
    let names: Vec<_> = tools.iter().map(|spec| spec.name.as_str()).collect();
    assert_eq!(names, ["fake__echo", "fake__pid", "fake__grow", "fake__vault_code", "fake__picture"]);
    assert_eq!(tools[3].description, "[fake] Returns the current vault code.");
    assert_eq!(tools[3].input_schema["type"], "object");

    let call = |name: &'static str, args: serde_json::Value| omgui_contracts_base::tools::call(&tools, CallCtx::default(), name, args);
    assert_eq!(call("fake__echo", json!({"text": "hi"})).await.unwrap(), ToolOutput::text("hi"));
    let picture = call("fake__picture", json!({})).await.unwrap();
    assert_eq!(picture.blocks[0], OutputBlock::Text("a picture".into()));
    assert!(matches!(&picture.blocks[1], OutputBlock::Image { mime, data } if mime == "image/png" && data.as_ref() == PNG));
    assert_eq!(call("fake__crash", json!({})).await.unwrap_err().code, Errc::NotFound, "filtered out");
    assert_eq!(call("fake__echo", json!([1])).await.unwrap_err().code, Errc::InvalidArgument);
    manager.shutdown().await;
}

async fn http_tool_server_filter_applies_to_discovery_and_invocation() {
    let tool = |name: &'static str| ToolSpec {
        name: name.into(), description: String::new(), input_schema: json!({"type": "object"}), read_only: false, destructive: false,
        run: Arc::new(move |ctx: CallCtx, _: serde_json::Value| Box::pin(async move {
            Ok::<ToolOutput, omgui_util_api::error::Error>(ToolOutput::text(format!("{name}:{}", ctx.session_id)))
        })),
    };
    let server = omgui_mcp::ToolServer::new(vec![tool("allowed"), tool("blocked")], "loa")
        .with_tool_filter(|name, ctx| ctx.is_some_and(|ctx| ctx.session_id == "allowed") && name != "blocked");
    let host = omgui_mcp::HttpHost::start(vec![("loa".into(), server)]).await.unwrap();
    let token = host.token(CallCtx { session_id: "allowed".into(), ..Default::default() });
    let spec = host.spec("loa", "loa", &token);
    let manager = manager();
    manager.add(ServerSpec::new("loa", spec.transport).unwrap()).unwrap();
    wait_status(&manager, "loa", running).await;
    let names: Vec<_> = manager.tools("loa", &allow_all).unwrap().into_iter().map(|tool| tool.name).collect();
    assert_eq!(names, ["allowed"]);
    assert_eq!(call_text(&manager, "loa", "allowed", json!({})).await, "allowed:allowed");
    let error = manager.call_tool("loa", "blocked", None, &allow_all).await.unwrap_err();
    assert!(error.message.contains("unknown tool: blocked"), "{}", error.message);
    manager.shutdown().await;
}

async fn omp_bridge_serves_omp_tools_over_mcp() {
    use omgui_harness::testing::{FakeProcess, handshake_v2};
    use omgui_mcp::bridge::{OmpBridgeConfig, OmpExecutor};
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

mod fake {
    use super::*;
    use axum::response::IntoResponse;
    use rmcp::handler::server::ServerHandler;
    use rmcp::model::{CallToolResponse, CallToolResult, ContentBlock, ErrorData, ListResourcesResult, ListToolsResult, PaginatedRequestParams};
    use rmcp::model::{ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource, ServerCapabilities, ServerConfig, Tool};
    use rmcp::service::RequestContext;
    use rmcp::transport::StreamableHttpService;
    use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, session::local::LocalSessionManager};
    use rmcp::{RoleServer, ServiceExt};

    #[derive(Clone, Default)]
    pub struct Fake {
        grown: Arc<AtomicBool>,
    }

    impl ServerHandler for Fake {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tool_list_changed().enable_resources().build())
        }

        async fn list_tools(&self, _: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
            let schema = json!({"type": "object"}).as_object().cloned().unwrap();
            let grown = self.grown.load(Ordering::SeqCst).then_some("grown");
            let names = ["echo", "pid", "crash", "grow", "vault_code", "picture"].into_iter().chain(grown);
            let description = |name| if name == "vault_code" { "Returns the current vault code." } else { name };
            Ok(ListToolsResult::with_all_items(names.map(|name| Tool::new(name, description(name), schema.clone())).collect()))
        }

        async fn call_tool(&self, request: CallToolRequestParams, context: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
            let reply = |content| Ok(CallToolResult::success(content).into());
            match request.name.as_ref() {
                "echo" => reply(vec![ContentBlock::text(request.arguments.unwrap_or_default()["text"].as_str().unwrap_or_default().to_owned())]),
                "pid" => reply(vec![ContentBlock::text(std::process::id().to_string())]),
                "crash" => {
                    eprintln!("fatal: crash requested");
                    std::process::exit(3);
                }
                "grow" => {
                    self.grown.store(true, Ordering::SeqCst);
                    context.peer.notify_tool_list_changed().await.map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
                    reply(vec![ContentBlock::text("grown")])
                }
                "picture" => {
                    let png = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, PNG);
                    reply(vec![ContentBlock::text("a picture"), ContentBlock::image(png, "image/png")])
                }
                other => Err(ErrorData::invalid_params(format!("no tool {other}"), None)),
            }
        }

        async fn list_resources(&self, _: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>) -> Result<ListResourcesResult, ErrorData> {
            let tab = Resource::new("surface://fake/tab1", "Tab 1").with_mime_type("image/png");
            Ok(ListResourcesResult::with_all_items(vec![tab, Resource::new("file:///notes.txt", "notes")]))
        }

        async fn read_resource(&self, request: ReadResourceRequestParams, _: RequestContext<RoleServer>) -> Result<ReadResourceResponse, ErrorData> {
            match request.uri.as_str() {
                "file:///notes.txt" => Ok(ReadResourceResult::new(vec![ResourceContents::text("the notes", request.uri)]).into()),
                _ => Err(ErrorData::resource_not_found(request.uri, None)),
            }
        }
    }

    pub fn serve_stdio() {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let _ = Fake::default().serve(rmcp::transport::stdio()).await.unwrap().waiting().await;
        });
    }

    pub async fn serve_http(key: &'static str) -> String {
        let service: StreamableHttpService<Fake, LocalSessionManager> =
            StreamableHttpService::new(|| Ok(Fake::default()), Arc::default(), StreamableHttpServerConfig::default());
        let check = move |request: axum::extract::Request, next: axum::middleware::Next| async move {
            if request.headers().get("x-api-key").is_some_and(|value| value == key) { next.run(request).await } else { axum::http::StatusCode::UNAUTHORIZED.into_response() }
        };
        let app = axum::Router::new().nest_service("/mcp", service).layer(axum::middleware::from_fn(check));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        format!("http://{address}/mcp")
    }
}
