#![cfg(unix)]

use super::{desktop, jam_action, jam_library, launch, response, with_workspace};
use omgui_jam::run::{NodeState, RunStatus, RunStore};
use serde_json::json;
use std::{fs, path::Path, process::Command, time::Duration};

async fn until<T>(mut ready: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if let Some(value) = ready() { return value; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap()
}

#[tokio::test]
async fn jam_persists_reviewed_program_output_and_cancels_a_live_program() {
    with_workspace(async |dir| {
        desktop(dir).await;
        let session = launch(dir).await;
        let lease = crate::runtime::Lease::acquire(dir.into()).await.unwrap();
        let app = lease.application().unwrap();
        let call = |action: &str, mut payload: serde_json::Value| {
            payload["session"] = json!(&session);
            app.extension_action("jam", "jam".into(), action.into(), payload, true)
        };
        call("open", json!({})).unwrap();
        let source = r#"
[[node]]
id = 'check'
run = '''printf '%s\n' '{"outcome":"pass","summary":"checked"}' '''
outcomes = ['pass', 'fail']

[[node]]
id = 'next'
run = '''echo "$$" > running.pid; exec sleep 30'''
outcomes = ['pass']

[[edge]]
from = 'check'
on = 'pass'
to = 'next'
"#;
        let run = call("jamLibrary", json!({"request":{"kind":"apply","source":source}})).unwrap();
        let token = |path: &str| {
            let read = call("reviews", json!({})).unwrap();
            let read: serde_json::Value = serde_json::from_str(read.as_str().unwrap()).unwrap();
            read["programs"].as_array()?.iter().find(|node| node["path"] == path)?["token"].as_str().map(str::to_owned)
        };
        let approve = |path: &str, token: &str| call("jamReview", json!({"action":{
            "kind":"review", "run":run, "path":path, "token":token, "allow":true
        }}));
        let first = until(|| token("check")).await;
        assert!(approve("check", "outdated review").is_err());
        assert_eq!(token("check").as_ref(), Some(&first));
        approve("check", &first).unwrap();
        let next = until(|| token("next")).await;
        let runs = RunStore::open(app.data_dir().join("extensions/jam/runs")).unwrap();
        let record = || runs.load(&session, run.as_str().unwrap()).unwrap();
        let result = record();
        assert_eq!(result.nodes[0].outcome.as_deref(), Some("pass"));
        assert_eq!(result.nodes[0].summary.as_deref(), Some("checked"));
        approve("next", &next).unwrap();
        let pid = until(|| fs::read_to_string(Path::new(dir).join("running.pid")).ok().filter(|text| text.ends_with('\n'))).await;
        call("action", json!({"action":{"kind":"cancel", "run":run}})).unwrap();
        assert_eq!(record().status, RunStatus::Cancelled);
        until(|| {
            let state = Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().unwrap();
            (!state.status.success() || String::from_utf8_lossy(&state.stdout).trim_start().starts_with('Z')).then_some(())
        }).await;
    }).await;
}

#[tokio::test]
async fn cancel_kills_a_running_program() {
    with_workspace(async |dir| {
        let app = desktop(dir).await;
        let id = launch(dir).await;
        crate::runtime::Lease::acquire(dir.into()).await.unwrap().load_application().await.unwrap()
            .extension_action("jam", "jam".into(), "open".into(), json!({"session":id}), false).unwrap();
        let library = async |request: serde_json::Value| {
            response(jam_library(dir.into(), id.clone(), request.to_string()).await)
        };
        library(json!({"kind":"permissions", "mode":"full"})).await;
        let source = r#"
[[node]]
id = 'gate'
run = '''sleep 30 & printf '%s %s\n' "$$" "$!" > pids; wait'''
outcomes = ['pass', 'fail']
"#;
        let run = library(json!({"kind":"apply", "source":source})).await;
        let pid_file = Path::new(dir).join("pids");
        let pids = until(|| fs::read_to_string(&pid_file).ok().filter(|text| text.ends_with('\n'))).await;
        let (parent, child) = pids.trim().split_once(' ').unwrap();
        let alive = |pid: &str| {
            let state = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
            state.status.success() && !String::from_utf8_lossy(&state.stdout).trim_start().starts_with('Z')
        };
        assert!(alive(parent) && alive(child));
        jam_action(dir.into(), id.clone(), json!({"kind":"cancel", "run":run}).to_string()).await.unwrap();
        until(|| (!alive(parent) && !alive(child)).then_some(())).await;
        let runs = RunStore::open(app.data_dir().join("extensions/jam/runs")).unwrap();
        let record = runs.load(&id, run.as_str().unwrap()).unwrap();
        assert_eq!(record.status, RunStatus::Cancelled);
        assert_eq!(record.nodes[0].state, NodeState::Cancelled);
    }).await;
}
