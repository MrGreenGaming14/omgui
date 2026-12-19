use super::*;
use omgui_account_api::{LoginControl, LoginUpdate, ModelSettings};
use omgui_account_api::ports::{HarnessAccount, OmpProviderAccount};
use omgui_account_api::rpc::{LoginProvider, LogoutAccount, OmpRpc};
use omgui_harness::testing::{FakeProcess, handshake_v2, reply};
use std::sync::Mutex;

#[derive(Default)]
struct Opener(Mutex<Vec<String>>);

impl UrlOpener for Opener {
    fn open_url(&self, url: &str) -> omgui_util_api::error::Result<()> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn the_service_logs_in_lists_models_logs_out_and_dismisses_stray_dialogs() {
    let mut script = handshake_v2();
    script.push_str("< login login\n");
    script.push_str("> {\"type\":\"extension_ui_request\",\"id\":\"u1\",\"method\":\"open_url\",\"url\":\"https://auth.example/authorize\",\"launchUrl\":\"http://127.0.0.1:9/l\"}\n");
    script.push_str("> {\"type\":\"extension_ui_request\",\"id\":\"u2\",\"method\":\"input\",\"title\":\"Paste the callback URL\"}\n< extension_ui_response\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{login}}\",\"command\":\"login\",\"success\":true}\n");
    script.push_str("< get_available_models gm\n> {\"type\":\"extension_ui_request\",\"id\":\"d1\",\"method\":\"confirm\",\"title\":\"Trust?\"}\n< extension_ui_response\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{gm}}\",\"command\":\"get_available_models\",\"success\":true,\"data\":{\"models\":[{\"id\":\"m1\",\"name\":\"M One\",\"provider\":\"gw\"}]}}\n");
    let accounts = r#"{"accounts":[{"credentialId":7,"provider":"anthropic","label":"me@example.com","detail":"Claude Max","type":"oauth","active":true}]}"#;
    script.push_str(&reply("get_logout_accounts", accounts));
    script.push_str(&reply("logout", r#"{"remainingSource":"ANTHROPIC_API_KEY"}"#));
    script.push_str(&reply("logout", "{}"));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let launch = OmpLaunch { executable: fake.executable().to_owned().into(), ..OmpLaunch::default() };
    let service = Arc::new(OmpService::new(launch.clone()));
    let opener = Arc::new(Opener::default());
    let account = OmpAccount { rpc: service.clone(), opener: opener.clone(), launch, config: &DefaultModel };
    let provider = LoginProvider { id: "anthropic".into(), name: "Anthropic".into(), available: true, authenticated: false };
    let (control_tx, control_rx) = tokio::sync::mpsc::channel(16);
    let (state_tx, mut state_rx) = tokio::sync::mpsc::channel(16);
    let answer = async {
        let mut updates = Vec::new();
        while let Some(update) = state_rx.recv().await {
            if matches!(update, LoginUpdate::Prompt { .. }) {
                control_tx.send(LoginControl::SubmitInput("http://127.0.0.1:9/cb?code=1".into())).await.unwrap();
            }
            updates.push(update);
        }
        updates
    };
    let (_, updates) = tokio::join!(account.login_provider(provider).unwrap().run(control_rx, state_tx), answer);
    assert_eq!(updates.last(), Some(&LoginUpdate::Succeeded { account: None }));
    assert_eq!(*opener.0.lock().unwrap(), ["https://auth.example/authorize"]);
    assert_eq!(service.get_available_models().await.unwrap()[0].id, "m1");
    let account = |credential_id, label: &str| LogoutAccount { credential_id, provider: "anthropic".into(), label: label.into(), detail: "Claude Max".into(), kind: "oauth".into(), active: true };
    assert_eq!(service.get_logout_accounts("anthropic").await.unwrap(), [account(7, "me@example.com")]);
    assert_eq!(service.logout("anthropic", 7).await.unwrap().as_deref(), Some("ANTHROPIC_API_KEY"));
    assert_eq!(service.logout("anthropic", 9).await.unwrap(), None);
    let sent = fake.received();
    assert!(sent.iter().any(|f| f["type"] == "extension_ui_response" && f["id"] == "u2" && f["value"] == "http://127.0.0.1:9/cb?code=1"));
    assert!(sent.iter().any(|f| f["type"] == "extension_ui_response" && f["id"] == "d1" && f["cancelled"] == true));
    assert!(sent.iter().any(|f| f["type"] == "logout" && f["credentialId"] == 9));
}

#[test]
fn the_account_edits_the_default_role_without_losing_other_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "exit 64\n").unwrap();
    let config = dir.path().join("config.yml");
    std::fs::write(&config, "# keep\nmodelRoles:\n  default: old/model:low,other/model\n").unwrap();
    let launch = OmpLaunch { executable: fake.executable().to_owned().into(), cwd: None, env: vec![("PI_CODING_AGENT_DIR".into(), dir.path().as_os_str().into())] };
    let account = OmpAccount { rpc: Arc::new(OmpService::new(launch.clone())), opener: Arc::new(Opener::default()), launch, config: &DefaultModel };
    assert_eq!(account.read_model().unwrap(), ModelSettings { model: Some("old/model".into()), effort: Some("low".into()) });
    let after = ModelSettings { model: Some("new/model".into()), effort: Some("high".into()) };
    account.write_model(&after).unwrap();
    assert_eq!(account.read_model().unwrap(), after);
    let text = std::fs::read_to_string(config).unwrap();
    assert!(text.contains("# keep") && text.contains("new/model:high,other/model"));
}
