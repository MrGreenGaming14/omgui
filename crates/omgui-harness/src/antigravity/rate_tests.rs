use super::*;

#[test]
fn account_and_rate_triggers_match_the_wrapper() {
    for text in ["Terms of Service changed", "your account was suspended", "account is locked", "your account disabled", "Account is Disabled"] {
        assert!(account_problem(text), "{text}");
    }
    for text in ["no problem here", "the account is fine", "account enabled", "self-suspending"] {
        assert!(!account_problem(text), "{text}");
    }
    for text in [r#"{"error":{"code":429,"message":"quota"}}"#, r#""code": 429"#, "RESOURCE_EXHAUSTED", "resource has been exhausted"] {
        assert!(rate_limited(text), "{text}");
    }
    for text in [r#""code": 430"#, r#""code": 1429"#, "code 429"] {
        assert!(!rate_limited(text), "{text}");
    }
}

#[test]
fn rpc_error_messages_choose_their_shared_marker() {
    for (message, expected, absent) in [
        ("your account is locked", STOP, COOLDOWN_FILE),
        ("resource has been exhausted", COOLDOWN_FILE, STOP),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let guard = RateGuard::new(dir.path());
        guard.rpc_error(&RpcError::Command {
            command: "session/new".into(), message: message.into(), code: Some("-32001".into()), data: None,
        });
        assert!(dir.path().join(expected).is_file(), "{message}");
        assert!(!dir.path().join(absent).exists(), "{message}");
    }
}

#[test]
fn the_state_folder_is_an_absolute_env_override_or_the_omp_home() {
    let home = std::env::temp_dir().join("omp-home");
    let shared = std::env::temp_dir().join("shared-agy");
    assert_eq!(resolve_dir(None, Some(home.clone())), home.join(".omp").join(STATE_FOLDER));
    assert_eq!(resolve_dir(Some(shared.clone()), Some(home.clone())), shared);
    assert_eq!(resolve_dir(Some(PathBuf::from("relative/agy")), Some(home.clone())), home.join(".omp").join(STATE_FOLDER));
    assert_eq!(resolve_dir(None, None), PathBuf::new());
    for valid in ["/var/agy", "//server/share/agy", "C:/agy", "C:\\agy"] {
        assert!(absolute_text(valid), "{valid}");
    }
    for invalid in ["", "relative/agy", "C:agy", "agy"] {
        assert!(!absolute_text(invalid), "{invalid}");
    }
}

#[test]
fn a_marker_write_replaces_an_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let guard = RateGuard::new(dir.path());
    guard.write_marker(COOLDOWN_FILE, "1").unwrap();
    guard.write_marker(COOLDOWN_FILE, "2").unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join(COOLDOWN_FILE)).unwrap(), "2");
    assert!(std::fs::read_dir(dir.path()).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
}
