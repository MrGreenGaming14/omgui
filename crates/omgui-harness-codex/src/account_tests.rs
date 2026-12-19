use super::*;
use omgui_backend::account_support::fake_program;

#[tokio::test]
async fn login_status_and_model_edits_use_the_codex_cli_and_config() {
    let dir = tempfile::tempdir().unwrap();
    let program = fake_program(dir.path(), "codex", "if [ \"$1 $2\" = 'login status' ]; then echo 'Logged in using ChatGPT'; exit 0; fi\nexit 64");
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "# keep this\nmodel = 'old' # user's note\nmodel_reasoning_effort = 'medium'\n[projects.'/work']\ntrust_level = 'trusted'\n").unwrap();
    let codex = Codex::new(program, &path);
    assert_eq!(codex.sign_in_state().await, SignInState::SignedIn { method: SignInMethod::Subscription, account: None });
    assert_eq!(sign_in_state(Some(1), ""), SignInState::SignedOut);
    let settings = ModelSettings { model: Some("gpt-5.4".into()), effort: Some("high".into()) };
    codex.write_model(&settings).unwrap();
    assert_eq!(codex.read_model().unwrap(), settings);
    let contents = std::fs::read_to_string(&path).unwrap();
    assert!(["# keep this", "[projects.'/work']", "# user's note"].iter().all(|kept| contents.contains(kept)), "{contents}");
    assert_eq!(codex.write_model(&ModelSettings { model: None, effort: Some("max".into()) }).unwrap_err().code, Errc::InvalidArgument);
}
