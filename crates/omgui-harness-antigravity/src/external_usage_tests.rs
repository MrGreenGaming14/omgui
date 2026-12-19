use super::*;

fn call() -> Call {
    Call { source: "agy", id: "conversation:1".into(), provider: "google-antigravity", model: "gemini".into(), ts: 1_700_000_000_000, input: 10, output: 2, cache_read: 3, session_id: None, session_file: None }
}

#[test]
fn a_missing_tokenmunchers_folder_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    append(dir.path(), &call()).unwrap();
    assert!(!dir.path().join("tokenmunchers").exists());
}

#[test]
fn a_call_without_tokens_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("tokenmunchers")).unwrap();
    let empty = Call { input: 0, output: 0, cache_read: 0, ..call() };
    append(dir.path(), &empty).unwrap();
    assert!(!dir.path().join("tokenmunchers").join("external-usage.jsonl").exists());
}

#[test]
fn a_file_claimed_between_open_and_write_is_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("tokenmunchers");
    std::fs::create_dir(&plugin).unwrap();
    let live = plugin.join("external-usage.jsonl");
    let claimed = plugin.join("external-usage.draining");
    let mut renamed = false;
    append_with(dir.path(), &call(), || {
        if !renamed {
            renamed = true;
            std::fs::rename(&live, &claimed).unwrap();
        }
    })
    .unwrap();
    assert!(renamed);
    let line_count = |path: &Path| std::fs::read_to_string(path).unwrap().lines().count();
    assert_eq!(line_count(&live), 1, "the retry writes to the file now at the live path");
    assert_eq!(line_count(&claimed), 1, "the first write went to the claimed file and is still read");
}

#[test]
fn lines_append_and_carry_the_optional_session() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("tokenmunchers")).unwrap();
    append(dir.path(), &call()).unwrap();
    let owned = Call { session_id: Some("session".into()), session_file: Some(PathBuf::from("sessions/one.jsonl")), ..call() };
    append(dir.path(), &owned).unwrap();
    let text = std::fs::read_to_string(dir.path().join("tokenmunchers").join("external-usage.jsonl")).unwrap();
    let lines: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], json!({ "v": 1, "source": "agy", "id": "conversation:1", "provider": "google-antigravity", "model": "gemini", "ts": 1_700_000_000_000_i64, "input_tokens": 10, "output_tokens": 2, "cache_read_tokens": 3 }));
    assert_eq!(lines[1]["session_id"], "session");
    assert_eq!(lines[1]["session_file"], "sessions/one.jsonl");
}
