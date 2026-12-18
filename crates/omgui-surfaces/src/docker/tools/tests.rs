use super::*;
use crate::docker::engine::tests::test_engine;
use omgui_contracts_base::tools::{CallCtx, call};
use omgui_util::error::Error;
use serde_json::json;
use std::sync::{Arc, Mutex};

fn owner() -> CallCtx {
    CallCtx { session_id: "local-session".to_owned(), ..CallCtx::default() }
}

#[tokio::test]
async fn disconnected_or_unscoped_calls_cannot_use_structured_tools() {
    let dir = tempfile::tempdir().unwrap();
    let tools = specs(test_engine(dir.path().join("not-a-daemon.sock")), None);
    let err = call(&tools, CallCtx::default(), "docker_list_containers", json!({})).await.unwrap_err();
    assert_eq!(err.code, Errc::PermissionDenied);

    let id = "a".repeat(64);
    for (name, args) in [
        ("docker_inspect", json!({"container": id})),
        ("docker_logs", json!({"container": id, "since": 1770000000})),
        ("docker_exec", json!({"container": id, "argv": ["echo", "hello world"]})),
        ("docker_restart_container", json!({"container": id})),
    ] {
        let err = call(&tools, owner(), name, args).await.unwrap_err();
        assert_eq!(err.code, Errc::PermissionDenied, "{name}");
    }
}

#[tokio::test]
async fn approval_is_bound_to_exact_owner_and_action_and_unroutable_targets_never_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let approval: Approve = {
        let requests = requests.clone();
        Arc::new(move |owner, _title, detail| {
            requests.lock().unwrap().push((owner, detail));
            Box::pin(async { Err(Error::new(Errc::Rejected, "The operator declined")) })
        })
    };
    let tools = specs(test_engine(dir.path().join("not-a-daemon.sock")), Some(approval));
    let id = "a".repeat(64);
    for (name, args) in [
        ("docker_restart_container", json!({"container": "../images/prune"})),
        ("docker_restart_container", json!({"container": &id[..12]})),
        ("docker_remove_container", json!({"container": id, "force": true})),
        ("docker_logs", json!({"container": id, "tail": 1001})),
        ("docker_exec", json!({"container": id, "argv": ["echo", "nul\0arg"]})),
    ] {
        assert_eq!(call(&tools, owner(), name, args).await.unwrap_err().code, Errc::InvalidArgument, "{name}");
    }
    assert!(requests.lock().unwrap().is_empty());

    let err = call(&tools, owner(), "docker_restart_container", json!({"container": id})).await.unwrap_err();
    assert_ne!(err.code, Errc::Rejected);
    assert!(requests.lock().unwrap().is_empty());

    let (mut listener, path) = crate::docker::TestListener::bind(dir.path());
    let server = tokio::spawn({
        let id = id.clone();
        async move {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
            loop {
                let stream = listener.accept().await;
                let mut input = BufReader::new(stream);
                let mut line = String::new();
                input.read_line(&mut line).await.unwrap();
                let route = line.split_whitespace().nth(1).unwrap().to_owned();
                while line != "\r\n" {
                    line.clear();
                    if input.read_line(&mut line).await.unwrap() == 0 { break; }
                }
                assert_eq!(route, format!("/v1.52/containers/{id}/json"));
                let body = json!({
                    "Id": id,
                    "Name": "/web\x1b[31m\n-app",
                    "Config": {},
                    "State": {"Status": "running", "Running": true}
                }).to_string();
                let headers = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let mut stream = input.into_inner();
                stream.write_all(headers.as_bytes()).await.unwrap();
                stream.write_all(body.as_bytes()).await.unwrap();
                stream.flush().await.unwrap();
            }
        }
    });
    let live_requests = Arc::new(Mutex::new(Vec::new()));
    let live_approval: Approve = {
        let requests = live_requests.clone();
        Arc::new(move |owner, _title, detail| {
            requests.lock().unwrap().push((owner, detail));
            Box::pin(async { Err(Error::new(Errc::Rejected, "The operator declined")) })
        })
    };
    let live_tools = specs(test_engine(path), Some(live_approval));
    assert_eq!(call(&live_tools, owner(), "docker_restart_container", json!({"container": id})).await.unwrap_err().code, Errc::Rejected);
    assert_eq!(call(&live_tools, owner(), "docker_exec", json!({"container": id, "argv": ["echo", "hi"]})).await.unwrap_err().code, Errc::Rejected);
    let recorded = live_requests.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].0, "local-session");
    assert!(recorded[0].1.contains("web[31m-app"), "{}", recorded[0].1);
    assert!(recorded[0].1.contains(&id), "{}", recorded[0].1);
    assert!(!recorded[0].1.chars().any(char::is_control), "{}", recorded[0].1);
    assert_eq!(recorded[1].0, "local-session");
    assert!(recorded[1].1.contains("web[31m-app"), "{}", recorded[1].1);
    assert!(recorded[1].1.contains(&id), "{}", recorded[1].1);
    assert!(recorded[1].1.contains("[\"echo\", \"hi\"]"), "{}", recorded[1].1);
    server.abort();
}
