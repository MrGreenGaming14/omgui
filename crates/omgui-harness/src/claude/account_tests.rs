use super::*;

#[test]
fn auth_status_maps_to_sign_in_state() {
    let signed_in = |method| SignInState::SignedIn { method, account: None };
    let cases = [
        (Some(0), r#"{"authMethod":"claude.ai","email":"me@example.org"}"#, SignInState::SignedIn { method: SignInMethod::Subscription, account: Some("me@example.org".into()) }),
        (Some(0), r#"{"loggedIn": true, "authMethod": "claude.ai", "somethingNew": {"x": 1}}"#, signed_in(SignInMethod::Subscription)),
        (Some(0), r#"{"authMethod": "api_key_helper"}"#, signed_in(SignInMethod::ApiKeyHelper)),
        (Some(0), r#"{"authMethod": "future_method"}"#, signed_in(SignInMethod::Other("future_method".into()))),
        (Some(0), r#"{"loggedIn": false, "authMethod": "none"}"#, SignInState::SignedOut),
        (Some(1), "", SignInState::SignedOut),
    ];
    for (code, stdout, want) in cases {
        assert_eq!(parse_auth_status(code, stdout), want, "{stdout}");
    }
    for (code, stdout) in [(Some(0), "Logged in as someone"), (Some(2), "{}"), (None, "")] {
        assert!(matches!(parse_auth_status(code, stdout), SignInState::Unknown { .. }), "{code:?} {stdout}");
    }
}

#[test]
fn model_settings_edit_only_their_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, "{\n  \"env\": {\n    \"A\": \"1\"\n  },\n  \"model\": \"sonnet\"\n}\n").unwrap();
    let claude = ClaudeCode::new("claude", &path);
    assert_eq!(claude.read_model().unwrap(), ModelSettings { model: Some("sonnet".into()), effort: None });
    claude.write_model(&ModelSettings { model: Some("opus".into()), effort: Some("xhigh".into()) }).unwrap();
    let written = "{\n  \"env\": {\n    \"A\": \"1\"\n  },\n  \"model\": \"opus\",\n  \"effortLevel\": \"xhigh\"\n}\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
    for bad in [ModelSettings { model: Some("opus 4".into()), effort: None }, ModelSettings { model: None, effort: Some("max".into()) }] {
        assert_eq!(claude.write_model(&bad).unwrap_err().code, Errc::InvalidArgument);
    }
    claude.write_model(&ModelSettings { model: Some("default".into()), effort: None }).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\n  \"env\": {\n    \"A\": \"1\"\n  }\n}\n");
}
