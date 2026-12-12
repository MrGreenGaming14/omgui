use super::*;
use omgui_core::PatchSink;
use omgui_settings::app::ApprovalPreference;
use omgui_util::exec::write_executable;
use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::{PermissionsExt, symlink}};

const SERVER: &str = "#!/bin/sh\nexit 1\n";

fn setup(dir: &Path) -> (Application, ScriptedAdapter, PathBuf, String) {
    let (app, adapter) = host(dir);
    // Model an ordinary desktop launch, independent of the test process's env.
    app.with_rust_resources(|slot| *slot = None);
    let executable = dir.join("rust-analyzer");
    write_executable(&executable, SERVER).unwrap();
    let digest = Sha256::digest(SERVER.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    app.config().edit(|config| {
        config.harness.executables.insert("omp".into(), std::env::current_exe().unwrap());
        config.harness.approval_modes.insert("omp".into(), ApprovalPreference { mode: "yolo".into(), selection: "test".into() });
    }).unwrap();
    (app, adapter, executable, digest)
}

fn enable_bridge(app: &Application) -> Arc<LanguageServers> {
    app.with_rust_resources(|slot| {
        let resources = slot.as_mut().unwrap();
        resources.bridge = std::env::current_exe().unwrap();
        resources.service.clone()
    })
}

async fn session(app: &Application, adapter: &ScriptedAdapter, path: &Path, id: &str) -> SessionConfig {
    app.start("omp", SessionConfig { session_id: id.into(), cwd: path.into(), ..Default::default() }).await.unwrap();
    adapter.seen().configs.into_iter().find(|config| config.session_id == id).unwrap()
}

fn client(app: &Application, id: &str) -> Arc<Client> {
    app.with_rust_resources(|slot| slot.as_ref().unwrap().clients[id].upgrade().unwrap().client.clone())
}

fn params(root: &Path) -> Value {
    json!({"rootUri":format!("file://{}", root.display()), "capabilities":{}, "initializationOptions":{}})
}

#[tokio::test]
async fn desktop_trust_is_local_persistent_and_bound_to_the_exact_executable() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().canonicalize().unwrap();
    let (app, adapter, exe, digest) = setup(&data);
    let root = data.join("reviewed");
    let alias = data.join("alias");
    fs::create_dir(&root).unwrap();
    symlink(&root, &alias).unwrap();
    assert_eq!(app.rust_sharing_status()["state"], "off");
    let normal = session(&app, &adapter, &root, "before").await;
    assert!(normal.lsp_broker.is_none() && !normal.disabled_tools.iter().any(|name| name == "lsp"));
    assert!(app.trust_rust_analyzer(&alias, &exe, &digest).is_err());
    assert!(app.trust_rust_analyzer(&root, &exe, &"0".repeat(64)).is_err());
    let rustup = data.join("rustup");
    fs::hard_link(&exe, &rustup).unwrap();
    assert!(app.trust_rust_analyzer(&root, &exe, &digest).unwrap_err().msg.contains("proxy"));
    fs::remove_file(rustup).unwrap();
    let link_dir = data.join("linked");
    fs::create_dir(&link_dir).unwrap();
    let link = link_dir.join("rust-analyzer");
    symlink(&exe, &link).unwrap();
    assert!(app.trust_rust_analyzer(&root, &link, &digest).is_err());
    app.trust_rust_analyzer(&root, &exe, &digest).unwrap();
    assert_eq!(fs::metadata(data.join("rust-sharing.json")).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(Application::saved_rust_sharing_status(&data)["workspaces"], json!([root]));
    app.with_rust_resources(|slot| slot.as_mut().unwrap().bridge = data.join("missing"));
    assert!(app.rust_sharing_status()["reason"].as_str().unwrap().contains("omgui-bridge"));
    let unavailable = session(&app, &adapter, &root, "missing-bridge").await;
    assert!(unavailable.lsp_broker.is_none() && unavailable.disabled_tools.iter().any(|name| name == "lsp"));
    let service = enable_bridge(&app);
    let eligible = session(&app, &adapter, &alias, "routed").await;
    let mut peer = socket(eligible.lsp_broker.as_ref().unwrap()).await;
    let routed = client(&app, "routed");
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    assert_eq!(service.key(&routed, params(&nested)).err().unwrap().code, Errc::PermissionDenied);
    let index = service.key(&routed, params(&root)).unwrap();
    // The launch key, file length and timestamp can all be unchanged. A new
    // process must still be refused before anything invokes the mux.
    let modified = exe.metadata().unwrap().modified().unwrap();
    fs::write(&exe, SERVER.replace('1', "2")).unwrap();
    fs::File::options().write(true).open(&exe).unwrap().set_modified(modified).unwrap();
    let err = service.acquire(index, || panic!("modified analyzer reached admission")).await.err().unwrap();
    assert_eq!(err.code, Errc::PermissionDenied);
    assert_eq!(app.rust_sharing_status()["state"], "unavailable");
    app.revoke_rust_analyzer(&root).unwrap();
    assert_eq!(timeout(Duration::from_secs(2), peer.read(&mut [0])).await.unwrap().unwrap(), 0);
    assert_eq!(routed.authorize().unwrap_err().code, Errc::PermissionDenied);
    assert_eq!(app.rust_sharing_status()["state"], "off");
    assert!(!data.join("rust-sharing.json").exists());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn trusted_jam_has_its_own_authority_and_shares_only_the_leads_index() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().canonicalize().unwrap();
    let (app, adapter, exe, digest) = setup(&data);
    let root = data.join("lead-checkout");
    let other = data.join("other-checkout");
    let admin = root.join(".git/worktrees/other");
    fs::create_dir_all(&admin).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(other.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
    fs::write(admin.join("commondir"), "../..\n").unwrap();
    app.trust_rust_analyzer(&root, &exe, &digest).unwrap();
    let service = enable_bridge(&app);
    let lead = session(&app, &adapter, &root, "lead").await.lsp_broker.unwrap();
    app.orchestration_boards().unwrap().create("lead", "lead", "full").unwrap();
    let graph = "[[node]]\nid = 'worker'\nprompt = 'Inspect references.'\noutcomes = ['ok']\naccess = 'full'\nexecution = 'session'\n";
    let run = app.apply_jam_graph("lead", None, graph, false, None).unwrap();
    let worker = timeout(Duration::from_secs(5), async {
        loop {
            let member = app.jam_run("lead", &run).unwrap().nodes.into_iter().find_map(|node| node.session);
            if let Some(id) = member && app.binding(&id).is_some() { break id; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    let seen = adapter.seen();
    let child = seen.configs.iter().find(|config| config.session_id == worker).unwrap();
    assert_eq!(child.delegated_access, Some(AccessLevel::Full));
    let route = child.lsp_broker.as_ref().unwrap();
    assert!(route.token != lead.token && route.endpoint != lead.endpoint);
    let parent = client(&app, "lead");
    let child = client(&app, &worker);
    let index = service.key(&parent, params(&root)).unwrap();
    assert!(service.key(&child, params(&root)).unwrap() == index);
    let untrusted = session(&app, &adapter, &other, "untrusted").await;
    assert!(untrusted.lsp_broker.is_none() && untrusted.disabled_tools.iter().any(|name| name == "lsp"));
    assert!(app.rust_sharing_status()["reason"].as_str().unwrap().contains("checkout"));
    app.trust_rust_analyzer(&other, &exe, &digest).unwrap();
    let other_route = session(&app, &adapter, &other, "other").await.lsp_broker.unwrap();
    let mut peer = socket(&other_route).await;
    let separate = service.key(&client(&app, "other"), params(&other)).unwrap();
    assert!(index != separate);
    let refused = service.acquire(separate, || check_budget(true, None)).await.err().unwrap();
    assert_eq!(refused.code, Errc::Busy);
    let status = app.rust_sharing_status();
    assert_eq!(status["servers"], 0);
    assert!(status["reason"].as_str().unwrap().contains("Memory pressure"));
    app.revoke_rust_analyzer(&other).unwrap();
    assert_eq!(timeout(Duration::from_secs(2), peer.read(&mut [0])).await.unwrap().unwrap(), 0);
    parent.authorize().unwrap();
    child.authorize().unwrap();
    let writer = app.library().live(&worker).unwrap().writer;
    let node = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::set(node, attr::DELEGATED_ACCESS, "read-only")).unwrap();
    assert_eq!(child.authorize().unwrap_err().code, Errc::PermissionDenied);
    parent.authorize().unwrap();
    app.shutdown().await.unwrap();
}
