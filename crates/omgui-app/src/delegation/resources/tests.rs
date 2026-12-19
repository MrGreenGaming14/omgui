use super::*;
use omgui_bus::{Authorize, JournalOptions, SessionId, Store};
use omgui_bus_api::NodeKey;
use omgui_harness_runtime::Adapter;
use omgui_harness_api::Capabilities;
use omgui_core_api::{Dom, Draft};
use omgui_harness::testing::ScriptedAdapter;
use omgui_mcp::{Manager, Options, ServerSpec, Status, allow_all, to_output, lsp::{read_frame, write_frame}};
use std::path::Path;
use tokio::{io::{AsyncReadExt, AsyncWriteExt, BufReader}, net::TcpStream, time::timeout};
use omgui_session::library::Library;

#[cfg(unix)]
mod desktop;

struct Local;
impl Authorize for Local {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "local only")
    }
}

fn host(dir: &Path) -> (Application, ScriptedAdapter) {
    let store = Store::new(dir.join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(Local)));
    let app = Application::new(library, dir.into(), "test-node".into());
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().mcp_servers().build())
        .with_delegation_access(&AccessLevel::ALL).holding();
    let target: Arc<dyn Adapter> = Arc::new(adapter.clone());
    app.register_adapter(target.clone(), &["always-ask", "yolo"]);
    app.set_delegation_target(&target, "omp", true, None);
    (app, adapter)
}

fn environment() -> Resources {
    let binary = std::env::current_exe().unwrap();
    let mut resources = Resources::new(binary.clone(), binary.clone(), Scope::Environment(None));
    resources.bridge = binary;
    resources
}

fn application(dir: &Path) -> (Application, ScriptedAdapter) {
    let (app, adapter) = host(dir);
    app.with_rust_resources(|slot| *slot = Some(environment()));
    (app, adapter)
}

async fn connect(app: &Application, adapter: &ScriptedAdapter, manager: &Manager, root: &Path, id: &str, mode: &str) {
    app.start("omp", SessionConfig {
        session_id: id.into(), cwd: root.into(), approval_mode: Some(mode.into()), ..Default::default()
    }).await.unwrap();
    let seen = adapter.seen();
    let config = seen.configs.iter().find(|c| c.session_id == id).unwrap();
    let loa = config.mcp_servers.iter().find(|s| s.name == "loa").unwrap();
    manager.add(ServerSpec::new(id, loa.transport.clone()).unwrap()).unwrap();
    let mut status = manager.watch(id).unwrap();
    tokio::time::timeout(Duration::from_secs(5), status.wait_for(|s| *s == Status::Running)).await.unwrap().unwrap();
}

async fn socket(route: &LspBroker) -> BufReader<TcpStream> {
    let mut stream = TcpStream::connect(route.endpoint).await.unwrap();
    stream.set_nodelay(true).unwrap();
    stream.write_all(&route.token.as_bytes()[..32]).await.unwrap();
    let mut proof = [0; 32];
    stream.read_exact(&mut proof).await.unwrap();
    assert_eq!(proof, route.token.as_bytes()[32..]);
    BufReader::new(stream)
}

#[tokio::test]
async fn only_the_registered_harness_can_attach_even_with_full_access() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = application(dir.path());
    let mut resources = environment();
    let mut config = SessionConfig { session_id: "one".into(), cwd: dir.path().into(), approval_mode: Some("yolo".into()), ..Default::default() };
    let mut ctx = CallCtx { session_id: "one".into(), harness: Some("omp".into()), approval_mode: Some("yolo".into()), ..Default::default() };
    let _binding = resources.register(&app, &mut config, Some(&ctx), None).unwrap();
    let mut stream = socket(config.lsp_broker.as_ref().unwrap()).await;
    ctx.harness = Some("antigravity".into());
    ctx.approval_mode = Some("auto".into());
    assert!(resources.register(&app, &mut config, Some(&ctx), None).is_none());
    config.disabled_tools.clear();
    assert_eq!(timeout(Duration::from_secs(2), stream.read(&mut [0])).await.unwrap().unwrap(), 0);
    ctx.harness = Some("omp".into());
    ctx.approval_mode = Some("yolo".into());
    config.disabled_tools.push("read".into());
    assert!(resources.register(&app, &mut config, Some(&ctx), None).is_none());
    assert!(config.disabled_tools.iter().any(|tool| tool == "lsp"));
    config.disabled_tools.clear();
    ctx.parent = Some("parent".into());
    assert!(resources.register(&app, &mut config, Some(&ctx), None).is_none());
    config.disabled_tools.clear();
    ctx.parent = None;
    config.sandbox_only = true;
    assert!(resources.register(&app, &mut config, Some(&ctx), None).is_none());
    config.disabled_tools.clear();
    config.sandbox_only = false;
    config.delegated_access = Some(AccessLevel::Full);
    ctx.approval_mode = Some("full".into());
    ctx.parent = Some("parent".into());
    config.delegation_source_cwd = Some(dir.path().into());
    assert!(resources.register(&app, &mut config, Some(&ctx), None).is_none());
}

#[tokio::test]
async fn a_resumed_fork_owns_a_new_route_and_a_project_move_revokes_it() {
    use omgui_core_api::{PatchSink, attr};
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path());
    let id = "fork";
    let config = SessionConfig { session_id: id.into(), cwd: dir.path().into(), approval_mode: Some("yolo".into()), ..Default::default() };
    let binding = app.start("omp", config.clone()).await.unwrap();
    let first = adapter.seen().configs[0].lsp_broker.clone().unwrap();
    let mut stream = socket(&first).await;
    let writer = app.library().live(id).unwrap().writer.clone();
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::set(root, attr::PARENT_SESSION, "parent")).unwrap();
    writer.commit(Draft::set(root, attr::FORKED_AT, 1_i64)).unwrap();
    app.retire(id, &binding).unwrap().await.unwrap();
    assert_eq!(timeout(Duration::from_secs(2), stream.read(&mut [0])).await.unwrap().unwrap(), 0);
    app.resume(id, config).await.unwrap();
    let next = adapter.seen().configs[1].lsp_broker.clone().unwrap();
    assert!(first.token != next.token);
    let client = app.try_orchestration(|runtime|
        runtime.state.interop.resources.as_ref().unwrap().clients[id].upgrade().unwrap().client.clone()
    ).unwrap();
    client.authorize().unwrap();
    writer.commit(Draft::set(root, attr::PROJECT, "other")).unwrap();
    assert_eq!(client.authorize().unwrap_err().code, Errc::PermissionDenied);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn plan_transitions_never_restore_a_previous_full_access_route() {
    use omgui_harness_api::workspace::Selection;
    use omgui_core_api::SessionMode;
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path());
    let id = "planning";
    app.start("omp", SessionConfig {
        session_id: id.into(), cwd: dir.path().into(), approval_mode: Some("yolo".into()), ..Default::default()
    }).await.unwrap();
    let first = adapter.seen().configs[0].lsp_broker.clone().unwrap();
    let mut peer = socket(&first).await;
    assert_eq!(app.set_mode(id, SessionMode::Plan).await.unwrap_err().code, Errc::PermissionDenied);
    app.set_session_control(id, Selection::Permission("always-ask".into())).await.unwrap();
    assert_eq!(timeout(Duration::from_secs(2), peer.read(&mut [0])).await.unwrap().unwrap(), 0);
    app.resume(id, SessionConfig::default()).await.unwrap();
    app.set_mode(id, SessionMode::Plan).await.unwrap();
    app.set_mode(id, SessionMode::Normal).await.unwrap();
    let seen = adapter.seen();
    assert!(seen.configs[2].app_plan && !seen.configs[3].app_plan);
    assert!(seen.configs[1..].iter().all(|config| config.lsp_broker.is_none()));
    app.set_session_control(id, Selection::Permission("yolo".into())).await.unwrap();
    app.resume(id, SessionConfig::default()).await.unwrap();
    let seen = adapter.seen();
    let next = seen.configs.last().unwrap().lsp_broker.as_ref().unwrap();
    assert!(first.token != next.token);
    let _peer = socket(next).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn authenticated_full_session_only_and_revocation_closes_live_transport() {
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path());
    app.ensure_interop_host().await.unwrap();
    let manager = Manager::new(Options::default()).unwrap();
    connect(&app, &adapter, &manager, dir.path(), "full", "yolo").await;
    connect(&app, &adapter, &manager, dir.path(), "ask", "always-ask").await;
    let seen = adapter.seen();
    let route = seen.configs.iter().find(|c| c.session_id == "full").unwrap().lsp_broker.as_ref().unwrap();
    assert!(seen.configs.iter().find(|c| c.session_id == "ask").unwrap().lsp_broker.is_none());
    let duplicate = app.start("omp", SessionConfig {
        session_id: "full".into(), cwd: dir.path().into(), approval_mode: Some("always-ask".into()), ..Default::default()
    }).await;
    assert_eq!(duplicate.err().unwrap().code, Errc::AlreadyExists);
    let mut invalid = TcpStream::connect(route.endpoint).await.unwrap();
    invalid.write_all(&[0; 32]).await.unwrap();
    assert_eq!(timeout(Duration::from_secs(2), invalid.read(&mut [0])).await.unwrap().unwrap(), 0);
    let mut peer = socket(route).await;
    let mut foreign = socket(route).await;
    let init = json!({"jsonrpc":"2.0","method":"initialize","id":4,"params":{"rootUri":"file:///","capabilities":{}}});
    write_frame(&mut foreign, &init).await.unwrap();
    let reply = read_frame(&mut foreign).await.unwrap();
    assert_eq!(reply["id"], 4);
    assert_eq!(reply["error"]["code"], -32002);
    let status = to_output(manager.call_tool("full", "workload_status", None, &allow_all).await.unwrap());
    assert_eq!(serde_json::from_str::<Value>(&status.joined_text()).unwrap()["resources"]["rust_analyzer"]["allocated"], 0);
    app.forget_interop_caller("full");
    assert_eq!(timeout(Duration::from_secs(2), peer.read(&mut [0])).await.unwrap().unwrap(), 0);
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn failed_mux_never_starts_a_private_analyzer() {
    #[cfg(target_os = "linux")]
    if omgui_workload::pressure_status().enforce {
        let name = std::any::type_name_of_val(&failed_mux_never_starts_a_private_analyzer);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name.split_once("::").unwrap().1, "--nocapture"])
            .env("OMGUI_PRESSURE_MODE", "shadow")
            .status().unwrap();
        assert!(status.success());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let omp = root.join("omp");
    let server = root.join("rust-analyzer");
    omgui_exec::exec::write_executable(&omp, "#!/bin/sh\nexit 1\n").unwrap();
    omgui_exec::exec::write_executable(&server, "#!/bin/sh\ntouch bypass\n").unwrap();
    let resources = Resources::new(omp, server, Scope::Environment(None));
    let key = key(&resources.service, root);
    let err = resources.service.acquire(key, || Ok(())).await.err().unwrap();
    assert_eq!(err.code, Errc::Closed, "{}", err.message);
    assert!(!root.join("bypass").exists());
    assert_eq!(resources.status()["rust_analyzer"]["allocated"], 0);
}

#[cfg(unix)]
fn key(service: &LanguageServers, root: &Path) -> Arc<Key> {
    let root = root.canonicalize().unwrap();
    let init = json!({"rootUri":format!("file://{}",root.display()),"capabilities":{},"initializationOptions":{}});
    let launch = service.mux.launch(&root, &BTreeMap::new(), init).unwrap();
    Arc::new(Key { project: None, launch })
}

#[test]
fn pressure_and_task_headroom_block_cold_starts() {
    assert!(check_budget(false, None).is_ok());
    let tasks = omgui_workload::TaskBudget { current: 1020, limit: 1024 };
    assert_eq!(check_budget(false, Some(tasks)).unwrap_err().code, Errc::Busy);
    assert_eq!(check_budget(true, None).unwrap_err().code, Errc::Busy);
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires OMP with daemon LSP v1 and rust-analyzer on PATH"]
async fn one_restart_after_crash_and_no_cold_launch_on_hold() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let executable = root.join("count-starts");
    let starts = || std::fs::read_to_string(root.join("starts")).unwrap_or_default();
    omgui_exec::exec::write_executable(&executable, "#!/bin/sh\necho $$ >> starts\nexec rust-analyzer\n").unwrap();
    std::fs::write(root.join("Cargo.toml"), "[package]\nname = 'restart'\nversion = '0.1.0'\nedition = '2021'\n").unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn test() {}").unwrap();
    let resources = Resources::new(omgui_exec::program::which("omp").unwrap(), executable, Scope::Environment(None));
    let service = &resources.service;
    let key = key(service, root);
    let hold = || check_budget(true, None);
    let connect = || service.acquire(key.clone(), || Ok(()));
    assert_eq!(service.acquire(key.clone(), hold).await.err().unwrap().code, Errc::Busy);
    assert!(starts().is_empty());
    let first = connect().await.unwrap();
    let other = service.acquire(key.clone(), hold).await.unwrap();
    assert!(std::ptr::eq(&*first, &*other));
    let pid: u32 = starts().trim().parse().unwrap();
    assert!(std::process::Command::new("kill").args(["-KILL", &pid.to_string()]).status().unwrap().success());
    timeout(Duration::from_secs(8), async {
        while first.healthy() { tokio::time::sleep(Duration::from_millis(20)).await; }
    }).await.expect("server crash not detected");
    drop((first, other));
    let (left, right) = tokio::try_join!(connect(), connect()).unwrap();
    assert!(std::ptr::eq(&*left, &*right) && left.healthy());
    let pids = starts();
    assert_eq!(pids.lines().count(), 2, "unexpected private or duplicate launch");
    drop((left, right));
    service.pool.shutdown();
    timeout(Duration::from_secs(8), async {
        while pids.lines().any(|pid| Path::new(&format!("/proc/{pid}")).exists()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.expect("analyzer still running after shutdown");
}
