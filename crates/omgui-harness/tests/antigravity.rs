use omgui_contracts::harness::{AccessLevel, SessionConfig, SignInState};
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
    for version in ["1.5.0", "v1.5.0", "agy_acp_server_1.5.0", " 1.5.0-beta.1 "] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script.replace("VERSION", version)).unwrap();
        let error = start_error(dir.path(), &fake).await;
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.msg.contains("1.5.1 or newer"));
        let sent = fake.received();
        let methods: Vec<_> = sent.iter().filter_map(|frame| frame["method"].as_str()).collect();
        assert_eq!(methods, ["initialize"]);
        assert_eq!(sent[0]["params"]["clientInfo"]["name"], "omgui");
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
    for (response, expected_signed_in) in [
        (r#""error":{"code":-32000,"message":"Authentication required"}"#, false),
        (r#""result":{"sessions":[]}"#, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script.replace("RESPONSE", response)).unwrap();
        let account = (registry::find(HARNESS).unwrap().account)(Some(fake.executable().to_owned())).unwrap();
        let state = account.sign_in_state().await;
        if expected_signed_in {
            assert!(matches!(state, SignInState::SignedIn { .. }), "{state:?}");
        } else {
            assert_eq!(state, SignInState::SignedOut);
        }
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
