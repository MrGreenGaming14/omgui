use super::*;
use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
use omgui_contracts_harness::Capabilities;
use omgui_core::{Dom, Draft};
use omgui_harness::testing::ScriptedAdapter;
use omgui_mcp::{Manager, Options, ServerSpec, Status, allow_all, to_output};
use omgui_session::library::Library;

struct Local;
impl Authorize for Local {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
        fail(Errc::PermissionDenied, "local only")
    }
}

fn application(dir: &Path, executable: PathBuf) -> (Application, ScriptedAdapter) {
    let store = Store::new(dir.join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, NodeKey([1; 32]), Arc::new(Local)));
    let app = Application::new(library, dir.into(), "test-node".into());
    let omp = omgui_util::exec::which("omp").unwrap_or_else(|| dir.join("no-omp"));
    app.with_orchestration(|runtime| {
        runtime.state.interop.resources = Some(Resources::new(Box::new(OmpLspMux::new(omp, executable))));
    });
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().mcp_servers().build());
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask", "yolo"]);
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

#[tokio::test]
async fn outlines_reject_other_files_and_symlink_escapes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let root = omgui_util::fs::canonicalize(&root).unwrap();
    std::fs::write(root.join("ok.rs"), "fn main() {}").unwrap();
    std::fs::write(root.join("secret"), "private").unwrap();
    std::fs::write(dir.path().join("outside.rs"), "struct Outside;").unwrap();
    assert_eq!(source_file(&root, Path::new("./ok.rs")).await.unwrap(), root.join("ok.rs"));
    for file in [root.join("ok.rs"), PathBuf::from("../outside.rs"), PathBuf::from("secret")] {
        assert_eq!(source_file(&root, &file).await.unwrap_err().code, Errc::InvalidArgument);
    }
    #[cfg(unix)]
    for (target, link) in [("../outside.rs", "escape.rs"), ("secret", "alias.rs")] {
        std::os::unix::fs::symlink(target, root.join(link)).unwrap();
        assert_eq!(source_file(&root, Path::new(link)).await.unwrap_err().code, Errc::InvalidArgument);
    }
}

#[test]
fn only_the_registered_harness_can_attach_even_with_full_access() {
    let dir = tempfile::tempdir().unwrap();
    let mut resources = Resources::new(Box::new(OmpLspMux::new(dir.path().join("omp"), dir.path().join("ra"))));
    let mut config = SessionConfig { cwd: dir.path().into(), ..Default::default() };
    let mut ctx = CallCtx { session_id: "one".into(), harness: Some("omp".into()), approval_mode: Some("yolo".into()), ..Default::default() };
    resources.register(&config, &ctx);
    let previous = resources.clients["one"].clone();
    ctx.harness = Some("antigravity".into());
    ctx.approval_mode = Some("auto".into());
    resources.register(&config, &ctx);
    assert!(previous.cancel.is_cancelled());
    assert!(!resources.allows("one"));
    ctx.harness = Some("omp".into());
    ctx.approval_mode = Some("yolo".into());
    config.disabled_tools.push("lsp".into());
    resources.register(&config, &ctx);
    assert!(!resources.allows("one"));
    config.disabled_tools.clear();
    ctx.parent = Some("parent".into());
    resources.register(&config, &ctx);
    assert!(!resources.allows("one"));
}

#[tokio::test]
async fn mcp_cannot_grant_itself_access_or_choose_a_different_root() {
    let dir = tempfile::tempdir().unwrap();
    let (app, adapter) = application(dir.path(), dir.path().join("not-started"));
    app.ensure_interop_host().await.unwrap();
    let manager = Manager::new(Options::default()).unwrap();
    connect(&app, &adapter, &manager, dir.path(), "full", "yolo").await;
    connect(&app, &adapter, &manager, dir.path(), "ask", "always-ask").await;
    let seen = adapter.seen();
    assert!(seen.configs.iter().find(|c| c.session_id == "full").unwrap().brokered_rust_symbols);
    assert!(!seen.configs.iter().find(|c| c.session_id == "ask").unwrap().brokered_rust_symbols);
    let has_tool = |name| manager.tools(name, &allow_all).unwrap().iter().any(|t| t.name == TOOL);
    assert!(has_tool("full"));
    assert!(!has_tool("ask"));
    let args = json!({"file":"../outside.rs"});
    assert!(manager.call_tool("ask", TOOL, args.as_object().cloned(), &allow_all).await.is_err());
    let rejected = to_output(manager.call_tool("full", TOOL, args.as_object().cloned(), &allow_all).await.unwrap());
    assert!(rejected.is_error && rejected.joined_text().contains("relative .rs"));
    let status = to_output(manager.call_tool("full", "workload_status", None, &allow_all).await.unwrap());
    assert_eq!(serde_json::from_str::<Value>(&status.joined_text()).unwrap()["resources"]["rust_analyzer"]["allocated"], 0);
    app.forget_interop_caller("full");
    assert!(manager.call_tool("full", TOOL, args.as_object().cloned(), &allow_all).await.is_err());
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn failed_mux_never_starts_a_private_analyzer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let omp = root.join("omp");
    let server = root.join("rust-analyzer");
    omgui_util::exec::write_executable(&omp, "#!/bin/sh\nexit 1\n").unwrap();
    omgui_util::exec::write_executable(&server, "#!/bin/sh\ntouch bypass\n").unwrap();
    std::fs::write(root.join("lib.rs"), "struct S;").unwrap();
    let resources = Resources::new(Box::new(OmpLspMux::new(omp, server)));
    let err = resources.rust.symbols(root, Path::new("lib.rs")).await.unwrap_err();
    assert_eq!(err.code, Errc::Closed);
    assert!(!root.join("bypass").exists());
    assert_eq!(resources.status()["rust_analyzer"]["allocated"], 0);
}

#[tokio::test]
#[ignore = "requires OMP with daemon LSP v1 and rust-analyzer on PATH"]
async fn two_mcp_sessions_share_a_real_analyzer_and_see_saved_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.rs"), "pub struct First;").unwrap();
    std::fs::write(root.join("b.rs"), "pub struct Second;").unwrap();
    #[cfg(unix)]
    let executable = {
        let wrapper = root.join("count-starts");
        omgui_util::exec::write_executable(&wrapper, "#!/bin/sh\necho $$ >> starts\nexec rust-analyzer\n").unwrap();
        wrapper
    };
    #[cfg(not(unix))]
    let executable = omgui_util::exec::which("rust-analyzer").unwrap();
    let (app, adapter) = application(dir.path(), executable);
    app.ensure_interop_host().await.unwrap();
    let manager = Manager::new(Options::default()).unwrap();
    for id in ["a", "b"] { connect(&app, &adapter, &manager, &root, id, "yolo").await; }
    let outline = async |id: &str, file: &str| {
        let args = json!({"file":file});
        let output = to_output(manager.call_tool(id, TOOL, args.as_object().cloned(), &allow_all).await.unwrap());
        assert!(!output.is_error, "{}", output.joined_text());
        serde_json::from_str::<Value>(&output.joined_text()).unwrap()[0]["name"].clone()
    };
    let (a, b) = tokio::join!(outline("a", "a.rs"), outline("b", "b.rs"));
    assert_eq!(a, "First");
    assert_eq!(b, "Second");
    let status = || app.try_orchestration(|runtime| runtime.state.interop.resources.as_ref().unwrap().status()).unwrap();
    assert_eq!(status()["rust_analyzer"]["allocated"], 1);
    app.close("a", false).await.unwrap();
    std::fs::write(root.join("a.rs"), "pub struct Updated;").unwrap();
    assert_eq!(outline("b", "a.rs").await, "Updated");
    #[cfg(unix)]
    let _pid = {
        let starts = std::fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1, "each session launched its own server");
        starts.trim().parse::<u32>().unwrap()
    };
    app.shutdown().await.unwrap();
    assert_eq!(status()["rust_analyzer"]["allocated"], 0);
    #[cfg(target_os = "linux")]
    tokio::time::timeout(Duration::from_secs(7), async {
        while Path::new(&format!("/proc/{_pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.expect("analyzer still running after app shutdown");
}
