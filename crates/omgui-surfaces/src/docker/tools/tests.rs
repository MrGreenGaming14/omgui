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
    // Even if a gate regresses, the isolated nonexistent socket can never talk
    // to the host's daemon.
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
    assert_eq!(err.code, Errc::Rejected);
    assert_eq!(*requests.lock().unwrap(), [("local-session".to_owned(), format!("restart local container {id}."))]);
}
