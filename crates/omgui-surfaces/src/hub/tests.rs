use super::*;
use crate::docs::Fonts;
use std::time::Duration;

fn hub(dir: &Path) -> Arc<SurfaceHub> {
    let mut config = HubConfig::discover(dir);
    (config.fonts, config.browser) = (Fonts::none(), None);
    SurfaceHub::new(config)
}

#[tokio::test(flavor = "multi_thread")]
async fn retirement_waits_for_admitted_opens_and_refuses_later_ones() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let admitted = hub.admit(Some("gone")).unwrap();
    let mut retiring = tokio::spawn({
        let hub = Arc::clone(&hub);
        async move { hub.retire_owner("gone").await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut retiring).await.is_err(),
        "retirement waits for the open it admitted",
    );
    drop(admitted);
    tokio::time::timeout(Duration::from_secs(5), &mut retiring).await.expect("retirement finishes").unwrap();
    assert!(hub.admit(Some("gone")).is_err(), "a deleted session opens nothing more");
    assert!(hub.admit(Some("other")).is_ok(), "other sessions keep opening");
    assert!(hub.admit(None).is_ok(), "shared opens stay admitted");
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_admission_waits_then_refuses_every_open() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let admitted = hub.admit(None).unwrap();
    let mut closing = tokio::spawn({
        let hub = Arc::clone(&hub);
        async move { hub.close_admission().await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut closing).await.is_err(),
        "closing waits for the open it admitted",
    );
    drop(admitted);
    tokio::time::timeout(Duration::from_secs(5), &mut closing).await.expect("closing finishes").unwrap();
    assert!(hub.admit(None).is_err(), "nothing opens after shutdown");
    assert!(hub.admit(Some("a")).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vnc_endpoint_is_reserved_while_its_handshake_pends() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let slot = hub.vm_slot("localhost:5900");
    let held = Arc::clone(&slot).lock_owned().await;
    let same = hub.vm_slot("localhost:5900");
    assert!(Arc::ptr_eq(&slot, &same), "the same endpoint shares one reservation");
    assert!(same.try_lock().is_err(), "a pending handshake keeps the endpoint reserved");
    let other = hub.vm_slot("localhost:5901");
    assert!(other.try_lock().is_ok(), "another endpoint is free");
    drop(held);
    assert!(same.try_lock().is_ok(), "registration releases the endpoint");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retired_owner_cannot_open_a_document() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("picture.png");
    std::fs::write(&image, crate::pixels::RgbaImage::filled(2, 2, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
    let hub = hub(dir.path());
    hub.retire_owner("gone").await;
    assert!(hub.open_document(&image, Some("gone".into())).await.is_err(), "a late open never resurrects a deleted owner");
    assert!(hub.open_document(&image, Some("kept".into())).await.is_ok());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn docker_mcp_authorizes_inventory_logs_and_restart_over_loopback() {
    use omgui_contracts_account::McpTransport;
    use omgui_mcp::{Manager, ServerSpec, Status, allow_all, to_output};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test-engine.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let id = "a".repeat(64);
    let restarts = Arc::new(AtomicUsize::new(0));
    let server = tokio::spawn({
        let id = id.clone();
        let restarts = restarts.clone();
        async move {
            while let Ok((socket, _)) = listener.accept().await {
                let mut socket = BufReader::new(socket);
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                let method = line.split_whitespace().next().unwrap().to_owned();
                let route = line.split_whitespace().nth(1).unwrap().trim_start_matches("/v1.52").to_owned();
                while line != "\r\n" {
                    line.clear();
                    if socket.read_line(&mut line).await.unwrap() == 0 { break; }
                }
                let mut mime = "application/json";
                let body = if route == "/containers/json?all=1&limit=200" {
                    json!([{"Id":id,"Names":["/fixture"],"Image":"example","State":"running","Status":"Up"}]).to_string()
                } else if route == format!("/containers/{id}/json") {
                    json!({"Id":id}).to_string()
                } else if route == format!("/containers/{id}/logs?stdout=1&stderr=1&tail=3&follow=0&since=123") {
                    mime = "application/vnd.docker.raw-stream";
                    "disposable log\n".into()
                } else {
                    assert_eq!((method.as_str(), route.as_str()), ("POST", format!("/containers/{id}/restart").as_str()));
                    restarts.fetch_add(1, Ordering::Relaxed);
                    String::new()
                };
                socket.get_mut().write_all(format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n{body}", body.len()
                ).as_bytes()).await.unwrap();
            }
        }
    });
    let hub = hub(dir.path());
    hub.docker.use_test_socket(path);
    let allow_restart = Arc::new(AtomicBool::new(false));
    let approval: docker::Approve = {
        let allow_restart = allow_restart.clone();
        Arc::new(move |owner, title, _| {
            let allowed = owner == "local" && (title == "Docker: read container logs" || allow_restart.load(Ordering::Acquire));
            Box::pin(async move { if allowed { Ok(()) } else { Err(docker::not_approved()) } })
        })
    };
    let authorize: docker::Authorize = Arc::new(|owner, tool| Box::pin(async move {
        if owner == "local" && tool != "docker_list_images" { Ok(()) } else { Err(docker::not_approved()) }
    }));
    let endpoint = McpEndpoint::start_docker(hub.clone(), approval, authorize).await.unwrap().unwrap();
    assert!(endpoint.specs(None).is_empty());
    let McpTransport::Http { url, headers } = endpoint.specs(Some("local")).pop().unwrap().transport else { panic!("Docker is not using its HTTP MCP endpoint") };
    let manager = Manager::new(omgui_mcp::Options::default()).unwrap();
    let transport = omgui_mcp::http(url, headers).unwrap();
    manager.add(ServerSpec::new(docker::MCP_NAME, transport).unwrap()).unwrap();
    let mut status = manager.watch(docker::MCP_NAME).unwrap();
    tokio::time::timeout(Duration::from_secs(10), status.wait_for(|s| matches!(s, Status::Running))).await.unwrap().unwrap();
    let call = |tool, args: serde_json::Value| manager.call_tool(docker::MCP_NAME, tool, args.as_object().cloned(), &allow_all);
    assert!(to_output(call("docker_list_containers", json!({})).await.unwrap()).joined_text().contains("/fixture"));
    assert!(call("docker_list_images", json!({})).await.is_err(), "policy denial must not reach the Engine");
    let logs = call("docker_logs", json!({"container":id,"tail":3,"since":123})).await.unwrap();
    assert!(to_output(logs).joined_text().contains("disposable log"));
    let args = json!({"container":id});
    let denied = call("docker_restart_container", args.clone()).await;
    assert!(denied.map_or(true, |out| to_output(out).is_error));
    assert_eq!(restarts.load(Ordering::Relaxed), 0);
    allow_restart.store(true, Ordering::Release);
    assert!(!to_output(call("docker_restart_container", args).await.unwrap()).is_error);
    assert_eq!(restarts.load(Ordering::Relaxed), 1);
    endpoint.forget("local");
    assert!(call("docker_list_containers", json!({})).await.is_err(), "retired bearer is refused");
    manager.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn byte_backed_documents_are_distinct_pathless_and_never_reloaded_from_disk() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let picture = crate::pixels::RgbaImage::filled(3, 2, [9, 8, 7, 255]).to_png().unwrap();
    let (a, b) = (
        hub.open_document_bytes("sub/../shot.png", picture.clone(), Some("s1".into())).await.unwrap(),
        hub.open_document_bytes("shot.png", picture.clone(), Some("s1".into())).await.unwrap(),
    );
    assert_ne!(a.info.uri, b.info.uri, "equal bytes are still separate surfaces");
    assert_eq!((a.origin.clone(), a.owner.as_deref(), a.info.name.as_str()), (Origin::Document, Some("s1"), "shot.png"));
    assert_eq!((a.info.width, a.info.height), (3, 2));
    assert_eq!(a.surface.document().await.unwrap().data.as_ref(), picture.as_slice());
    let info = hub.document(&a.info.uri).unwrap().data(crate::docs::DataQuery::Info).await.unwrap();
    assert!(info.get("path").is_none(), "{info}");
    std::fs::write(dir.path().join("shot.png"), crate::pixels::RgbaImage::filled(9, 9, [0; 4]).to_png().unwrap()).unwrap();
    hub.reload(&a.info.uri).await.unwrap();
    assert_eq!(hub.opened(&a.info.uri).unwrap().surface.info().width, 3);
    assert!(hub.list().await.iter().filter(|l| l.open && l.info.uri == a.info.uri).count() == 1);
    hub.close(&a.info.uri).await.unwrap();
    assert!(hub.document(&a.info.uri).is_err() && hub.document(&b.info.uri).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn byte_backed_documents_refuse_unknown_bytes_names_and_retired_owners() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let err = hub.open_document_bytes("notes.txt", b"plain".to_vec(), None).await.unwrap_err();
    assert_eq!(err.code, Errc::Unsupported);
    assert_eq!(hub.open_document_bytes("..", Vec::new(), None).await.unwrap_err().code, Errc::InvalidArgument);
    assert!(hub.open_surfaces().is_empty());
    let picture = crate::pixels::RgbaImage::filled(1, 1, [0; 4]).to_png().unwrap();
    hub.retire_owner("gone").await;
    assert!(hub.open_document_bytes("a.png", picture, Some("gone".into())).await.is_err());
}
