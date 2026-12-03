use omgui_contracts::harness::{AccessLevel, AvailabilityStatus, SessionConfig, SignInMethod, SignInState};
use omgui_harness::antigravity::HARNESS;
use omgui_harness::registry;
use omgui_harness::testing::{FakeProcess, WatchSink};
use omgui_util::error::{Errc, Error};
use std::path::Path;
use std::sync::Arc;

async fn start_error(dir: &Path, fake: &FakeProcess) -> Error {
    let harness = registry::find(HARNESS).unwrap();
    let adapter = (harness.build)(&Default::default(), Some(fake.executable().to_owned()));
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.to_owned(), ..Default::default() };
    let result = adapter.start(config, Arc::new(WatchSink::default())).await;
    assert_eq!(fake.args(), ["acp"]);
    result.err().expect("Antigravity should refuse to start")
}

#[tokio::test]
async fn rejects_old_agy_before_creating_a_session() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"VERSION"}}}
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script.replace("VERSION", "1.5.0")).unwrap();
    let error = start_error(dir.path(), &fake).await;
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.msg.contains("1.5.1 or newer"));
    let sent = fake.received();
    let methods: Vec<_> = sent.iter().filter_map(|frame| frame["method"].as_str()).collect();
    assert_eq!(methods, ["initialize"]);
    assert_eq!(sent[0]["params"]["clientInfo"]["name"], "omgui");
    let (old, new) = (AvailabilityStatus::Incompatible, AvailabilityStatus::Ready);
    for (version, status) in [("v1.5.0", old), ("agy_acp_server_1.5.0", old), (" 1.5.0-beta.1 ", old), ("1.5.1", new), ("1.10.0", new)] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script.replace("VERSION", version)).unwrap();
        let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
        let availability = adapter.availability().await;
        assert_eq!((availability.status, availability.version), (status, None), "{version}");
        assert_eq!(fake.args(), ["acp"]);
    }
}

#[tokio::test]
async fn a_session_auth_error_points_to_sign_in() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.1"}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"error":{"code":-32000,"message":"Authentication required"}}
"#;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    let error = start_error(dir.path(), &fake).await;
    assert_eq!(error.code, Errc::Rejected);
    assert!(error.msg.contains("Models → Sign in"));
    assert!(error.msg.contains("agy acp --login"));
}

#[tokio::test]
async fn account_status_comes_from_session_list() {
    let script = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentCapabilities":{}}}
< session/list list
> {"jsonrpc":"2.0","id":{{list}},RESPONSE}
"#;
    let unknown = "cannot check Antigravity sign-in: the harness rejected `request`: Method not found";
    for (response, expected) in [
        (r#""error":{"code":-32000,"message":"Authentication required"}"#, SignInState::SignedOut),
        (r#""result":{"sessions":[]}"#, SignInState::SignedIn { method: SignInMethod::Other("unknown".into()), account: None }),
        (r#""error":{"code":-32601,"message":"Method not found"}"#, SignInState::Unknown { reason: unknown.into() }),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script.replace("RESPONSE", response)).unwrap();
        let account = (registry::find(HARNESS).unwrap().account)(Some(fake.executable().to_owned())).unwrap();
        assert_eq!(account.sign_in_state().await, expected);
        assert_eq!(fake.args(), ["acp"]);
        assert_eq!(fake.received()[1]["params"], serde_json::json!({}));
    }
}

const DELEGATED: &str = r#"< initialize init
> {"jsonrpc":"2.0","id":{{init}},"result":{"protocolVersion":1,"agentInfo":{"version":"1.5.22"},"agentCapabilities":{}}}
< session/new new
> {"jsonrpc":"2.0","id":{{new}},"result":{"sessionId":"native-1","modes":{"currentModeId":"auto","availableModes":MODES}}}
< session/set_mode mode
> {"jsonrpc":"2.0","id":{{mode}},"result":{}}
"#;

async fn delegated_start(modes: &str, access: AccessLevel) -> (tempfile::TempDir, FakeProcess, Result<(), Error>) {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &DELEGATED.replace("MODES", modes)).unwrap();
    let adapter = (registry::find(HARNESS).unwrap().build)(&Default::default(), Some(fake.executable().to_owned()));
    assert_eq!(adapter.delegation_access(), [AccessLevel::Ask], "Antigravity children are offered at the Ask ceiling only");
    let config = SessionConfig { session_id: "child-1".into(), cwd: dir.path().to_owned(), delegated_access: Some(access), ..Default::default() };
    let result = match adapter.start(config, Arc::new(WatchSink::default())).await {
        Ok(session) => session.shutdown().await,
        Err(error) => Err(error),
    };
    (dir, fake, result)
}

#[tokio::test]
async fn delegated_children_switch_to_the_ask_first_mode() {
    let (_dir, fake, result) = delegated_start(r#"[{"id":"auto","name":"Auto"},{"id":"default","name":"Ask"}]"#, AccessLevel::Ask).await;
    result.unwrap();
    let sent = fake.received();
    let mode = sent.iter().find(|frame| frame["method"] == "session/set_mode").expect("the child leaves agy's auto mode");
    assert_eq!(mode["params"], serde_json::json!({"sessionId": "native-1", "modeId": "default"}));
}

#[tokio::test]
async fn delegated_children_refuse_access_agy_cannot_enforce() {
    for (modes, access) in [(r#"[{"id":"auto","name":"Auto"}]"#, AccessLevel::Ask), (r#"[{"id":"default","name":"Ask"}]"#, AccessLevel::Edits)] {
        let (_dir, fake, result) = delegated_start(modes, access).await;
        let error = result.expect_err("no Ask-enforceable child");
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.msg.contains("target_access_unsupported"), "{access:?}: {}", error.msg);
        assert!(!fake.received().iter().any(|frame| frame["method"] == "session/prompt"));
    }
}
