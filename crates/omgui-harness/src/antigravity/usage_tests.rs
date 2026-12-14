use super::*;
use serde_json::json;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/agy-1.5.25-cache.db");
const CONVERSATION: &str = "54f831b2-c638-4fd8-9257-fcbd71252257";

fn keys(bytes: &[u8]) -> Vec<(u64, u8)> {
    let mut fields = Fields::new(bytes);
    let mut found = Vec::new();
    while let Some((number, value)) = fields.next() {
        found.push((number, if matches!(value, Value::Varint(_)) { 0 } else { 2 }));
    }
    found
}

#[test]
fn varints_are_little_endian_and_bounded() {
    let mut bytes = &[0xac, 0x02][..];
    assert_eq!(varint(&mut bytes), Ok(300));
    assert!(bytes.is_empty());
    // Truncated: the continuation bit promises another byte.
    assert_eq!(varint(&mut &[0x80][..]), Err(()));
    // Ten continuation bytes are more than a u64.
    assert_eq!(varint(&mut &[0xff; 10][..]), Err(()));
    // The tenth byte may only carry the top bit.
    assert_eq!(varint(&mut &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02][..]), Err(()));
    assert_eq!(varint(&mut &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01][..]), Ok(u64::MAX));
}

#[test]
fn only_varint_and_length_delimited_fields_are_understood() {
    assert_eq!(keys(&[0x08, 0x01, 0x12, 0x01, 0x00]), [(1, 0), (2, 2)]);
    // Fixed32 (wire type 5), fixed64 (1) and a group (3) are not in the verified format.
    assert_eq!(fields_bad(&[0x0d, 0, 0, 0, 0]), true);
    assert_eq!(fields_bad(&[0x09, 0, 0, 0, 0, 0, 0, 0, 0]), true);
    assert_eq!(fields_bad(&[0x0b]), true);
    // Field number zero is invalid.
    assert_eq!(fields_bad(&[0x00]), true);
}

fn fields_bad(bytes: &[u8]) -> bool {
    let mut fields = Fields::new(bytes);
    while fields.next().is_some() {}
    fields.bad
}

#[test]
fn an_oversized_length_is_rejected_not_allocated() {
    // Field 9, length-delimited, claiming 127 bytes with only one present.
    let mut fields = Fields::new(&[0x4a, 0x7f, 0x08, 0x01]);
    assert!(fields.next().is_none());
    assert!(fields.bad);
    // A length varint that doesn't fit a usize.
    let mut fields = Fields::new(&[0x4a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]);
    assert!(fields.next().is_none());
    assert!(fields.bad);
}

#[test]
fn a_truncated_usage_message_is_rejected() {
    // Field 9 says two bytes but the varint key alone needs one more.
    assert_eq!(parse_usage(&[0x4a, 0x02, 0x08]), Err(()));
    // Field 9 is present but is a varint, not a message.
    assert_eq!(parse_usage(&[0x48, 0x01]), Err(()));
}

#[test]
fn a_known_counter_with_the_wrong_wire_type_is_unreadable() {
    // Field 2 (input) as length-delimited inside the usage message.
    assert_eq!(parse_usage(&[0x4a, 0x03, 0x12, 0x01, 0x00]), Err(()));
    // An unknown length-delimited field is still fine.
    assert_eq!(parse_usage(&[0x4a, 0x03, 0x3a, 0x01, 0x00]), Ok(Some(Tokens::default())));
}

#[test]
fn steps_without_field_nine_are_not_model_calls() {
    assert_eq!(parse_usage(&[0x18, 0x04]), Ok(None));
    assert_eq!(parse_usage(&[0x4a, 0x00]), Ok(Some(Tokens::default())));
}

#[test]
fn the_fixture_reports_exactly_its_two_model_calls() {
    let dir = tempfile::tempdir().unwrap();
    let conversations = dir.path().join("conversations");
    std::fs::create_dir_all(&conversations).unwrap();
    let db = conversations.join(format!("{CONVERSATION}.db"));
    std::fs::copy(FIXTURE, &db).unwrap();
    let found = steps(&db, -1).unwrap();
    let read: Vec<_> = found.iter().map(|step| (step.idx, step.status, step.usage.clone().unwrap().unwrap())).collect();
    assert_eq!(
        read,
        [
            (0, 3, None),
            (1, 3, Some(Tokens { input: 10653, output: 58, cache_read: 0, thinking: 56 })),
            (2, 3, None),
            (3, 3, Some(Tokens { input: 2977, output: 28, cache_read: 8604, thinking: 26 })),
        ]
    );
    assert_eq!(steps(&db, 1).unwrap().iter().map(|step| step.idx).collect::<Vec<_>>(), [2, 3]);
}

fn reported(dir: &Path, parent: Option<UsageParent>) -> Recorder {
    let conversations = dir.join("conversations");
    std::fs::create_dir_all(&conversations).unwrap();
    std::fs::create_dir_all(dir.join("agent").join("tokenmunchers")).unwrap();
    std::fs::copy(FIXTURE, conversations.join(format!("{CONVERSATION}.db"))).unwrap();
    let mut recorder = Recorder::at(conversations, dir.join("usage-cursor.json"), Some(dir.join("agent")), parent);
    recorder.set_version(Some("1.5.25"));
    recorder
}

fn lines(dir: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(dir.join("agent").join("tokenmunchers").join("external-usage.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_delegated_session_reads_its_private_app_data() {
    let private = PathBuf::from("private");
    let parent = UsageParent { session_id: "omp-session".into(), session_file: None };
    let config = SessionConfig {
        delegated_access: Some(omgui_contracts_base::delegation::AccessLevel::Ask),
        private_dir: Some(private.clone()),
        usage_parent: Some(parent.clone()),
        ..SessionConfig::default()
    };
    let recorder = Recorder::for_config(&config).unwrap();
    assert_eq!(recorder.conversations, private.join("gemini").join("omgui-delegated").join("conversations"));
    assert_eq!(recorder.cursor, private.join("usage-cursor.json"));
    assert_eq!(recorder.parent, Some(parent));
}

#[test]
fn a_turn_reports_each_new_model_call_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    recorder.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
    recorder.flush();
    let written = lines(dir.path());
    assert_eq!(written.len(), 2);
    assert_eq!(written[0]["id"], format!("{CONVERSATION}:1"));
    assert_eq!(written[0]["v"], 1);
    assert_eq!(written[0]["source"], "agy");
    assert_eq!(written[0]["provider"], "google-antigravity");
    assert_eq!(written[0]["model"], "gemini-3.1-pro");
    assert_eq!((&written[0]["input_tokens"], &written[0]["output_tokens"], &written[0]["cache_read_tokens"]), (&json!(10653), &json!(58), &json!(0)));
    assert!(written[0]["ts"].as_i64().is_some_and(|ts| ts > 1_500_000_000_000), "{written:?}");
    assert_eq!(written[1]["id"], format!("{CONVERSATION}:3"));
    assert_eq!((&written[1]["input_tokens"], &written[1]["output_tokens"], &written[1]["cache_read_tokens"]), (&json!(2977), &json!(28), &json!(8604)));
    assert!(written.iter().all(|line| line.get("session_id").is_none() && line.get("session_file").is_none()), "a non-delegated session has no parent");

    recorder.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
    recorder.flush();
    assert_eq!(lines(dir.path()).len(), 2, "a second turn must not report the same steps again");
}

#[test]
fn a_restarted_app_does_not_report_earlier_calls_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = reported(dir.path(), None);
    first.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
    first.flush();
    assert_eq!(lines(dir.path()).len(), 2);
    let cursor: HashMap<String, i64> = serde_json::from_slice(&std::fs::read(dir.path().join("usage-cursor.json")).unwrap()).unwrap();
    assert_eq!(cursor.get(CONVERSATION).copied(), Some(3));
    drop(first);

    let mut restarted = reported(dir.path(), None);
    restarted.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
    restarted.flush();
    assert_eq!(lines(dir.path()).len(), 2, "the persisted cursor keeps earlier calls from being reported again");
}

#[test]
fn an_unfinished_row_is_reported_once_it_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    let db = dir.path().join("conversations").join(format!("{CONVERSATION}.db"));
    std::fs::remove_file(&db).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB)").unwrap();
    // idx 0 finished, idx 1 still running with the same counters as step 1 of the fixture.
    connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (1, 3, x'4a080805100718034801')", []).unwrap();
    connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (2, 1, x'4a080805100718034801')", []).unwrap();
    drop(connection);

    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    assert_eq!(lines(dir.path()).len(), 1, "an unfinished step must not be reported");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute("UPDATE steps SET status = 3 WHERE idx = 2", []).unwrap();
    drop(connection);
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    let written = lines(dir.path());
    assert_eq!(written.iter().map(|line| line["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), [format!("{CONVERSATION}:1"), format!("{CONVERSATION}:2")]);
}

#[test]
fn a_delegated_session_attributes_its_usage_to_the_parent() {
    let dir = tempfile::tempdir().unwrap();
    let parent = UsageParent { session_id: "omp-session".into(), session_file: Some(PathBuf::from("sessions/omp.jsonl")) };
    let mut recorder = reported(dir.path(), Some(parent));
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    let written = lines(dir.path());
    assert_eq!(written.len(), 2);
    assert_eq!(written[0]["model"], "antigravity");
    assert_eq!(written[0]["session_id"], "omp-session");
    assert_eq!(written[0]["session_file"], "sessions/omp.jsonl");
}

#[test]
fn an_unverified_version_reports_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    for version in [None, Some("1.6.0"), Some("1.6.0-rc.1"), Some("1.6.0+build.7"), Some("agy_acp_server_1.6.1+build"), Some("2.0.0"),
                    Some("1.5.24"), Some("1.5.25-beta"), Some("1.5.25+build."), Some("1.5.025"), Some("unknown1.5.25"),
                    Some("not a version"), Some("")] {
        recorder.set_version(version);
        recorder.turn_end(Some(CONVERSATION), None);
        recorder.flush();
        assert!(lines(dir.path()).is_empty(), "{version:?} must report nothing");
    }
}

#[test]
fn every_verified_patch_reads_the_fixture_identically() {
    // A decoder pinned to exactly 1.5.25 would report nothing for the patches the range covers.
    let calls = |dir: &Path| {
        lines(dir).into_iter().map(|line| (line["id"].clone(), line["input_tokens"].clone(), line["output_tokens"].clone(), line["cache_read_tokens"].clone())).collect::<Vec<_>>()
    };
    let mut expected: Option<Vec<_>> = None;
    for version in ["1.5.25", "1.5.26", "1.5.30", "1.5.99"] {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = reported(dir.path(), None);
        recorder.set_version(Some(version));
        recorder.turn_end(Some(CONVERSATION), Some("gemini-3.1-pro"));
        recorder.flush();
        assert_eq!(lines(dir.path()).len(), 2, "{version} must report both fixture calls");
        match &expected {
            None => expected = Some(calls(dir.path())),
            Some(expected) => assert_eq!(&calls(dir.path()), expected, "{version} must decode like 1.5.25"),
        }
    }
}

#[test]
fn a_database_that_isnt_agy_format_reports_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    std::fs::write(dir.path().join("conversations").join(format!("{CONVERSATION}.db")), "not a database").unwrap();
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    assert!(lines(dir.path()).is_empty());

    // A database of the right shape but with an unreadable step reports nothing for any step.
    let db = dir.path().join("conversations").join(format!("{CONVERSATION}.db"));
    std::fs::remove_file(&db).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB)", []).unwrap();
    connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (0, 3, x'4a01')", []).unwrap();
    connection.execute("INSERT INTO steps (idx, status, metadata) VALUES (1, 3, NULL)", []).unwrap();
    drop(connection);
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    assert!(lines(dir.path()).is_empty());
}

#[test]
fn a_missing_tokenmunchers_folder_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    std::fs::remove_dir(dir.path().join("agent").join("tokenmunchers")).unwrap();
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    assert!(!dir.path().join("agent").join("tokenmunchers").exists());
    assert!(recorder.worker.is_none(), "no worker is started when there is nowhere to report to");
}

#[test]
fn a_missing_conversation_database_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let mut recorder = reported(dir.path(), None);
    std::fs::remove_file(dir.path().join("conversations").join(format!("{CONVERSATION}.db"))).unwrap();
    recorder.turn_end(Some(CONVERSATION), None);
    recorder.flush();
    assert!(lines(dir.path()).is_empty());
    recorder.turn_end(None, None);
    recorder.flush();
    assert!(lines(dir.path()).is_empty());
}

#[test]
fn live_usage_parses_supplied_fixture_and_clamping() {
    let fixture = r#"{"status":"SUCCESS","response":"tsv text","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","description":"Models within this group: Gemini 4 Hydrogen","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","description":"...","window":"weekly","remaining_fraction":0.7143301367759705,"reset_time":"2026-12-15T13:56:07Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","description":"...","window":"5h","remaining_fraction":0.9484438896179199,"reset_time":"2026-12-11T05:45:25Z"}]}]}}}"#;

    let parsed = parse_live(fixture).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].label, "Gemini Models · 7d");
    assert_eq!(parsed[0].window, "7d");
    assert!((parsed[0].fraction - (1.0 - 0.7143301367759705) as f32).abs() < 1e-6);
    assert_eq!(parsed[0].resets_at, Some(1_797_342_967_000));
    assert_eq!(parsed[1].label, "Gemini Models · 5h");
    assert_eq!(parsed[1].window, "5h");
    assert!((parsed[1].fraction - (1.0 - 0.9484438896179199) as f32).abs() < 1e-6);
    assert_eq!(parsed[1].resets_at, Some(1_796_967_925_000));

    let clamped = json!({
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {
                        "buckets": [
                            {"window": "5h", "remaining_fraction": -0.25, "reset_time": "not-rfc3339"},
                            {"window": "weekly", "remaining_fraction": 1.5}
                        ]
                    },
                    {
                        "name": "alice@example.org",
                        "buckets": [
                            {"window": "5h", "remaining_fraction": 0.0, "reset_time": "2026-01-02T05:04:05+02:00"}
                        ]
                    }
                ]
            }
        }
    })
    .to_string();
    assert_eq!(
        parse_live(&clamped).unwrap(),
        vec![
            QuotaLimit { label: "5h".into(), window: "5h", fraction: 1.0, resets_at: None },
            QuotaLimit { label: "7d".into(), window: "7d", fraction: 0.0, resets_at: None },
            QuotaLimit { label: "5h".into(), window: "5h", fraction: 1.0, resets_at: Some(1_767_323_045_000) },
        ]
    );
}

#[test]
fn live_usage_rejects_malformed_and_unknown_inputs() {
    let malformed = [
        "",
        "   ",
        "not json",
        "null",
        "[]",
        "{}",
        r#"{"reports":[{"provider":"anthropic","limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0.5}}]}]}"#,
        r#"{"groups":[{"buckets":[{"window":"5h","remaining_fraction":0.5}]}]}"#,
        r#"{"status":"ERROR","command":{"name":"usage","data":{"groups":[{"buckets":[{"window":"5h","remaining_fraction":0.5}]}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"plugin","data":{"groups":[{"buckets":[{"window":"5h","remaining_fraction":0.5}]}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":"bad"}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":"bad"}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"window":"monthly","remaining_fraction":0.5},{"window":"1d","remaining_fraction":0.2}]}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"window":"5h","remainingFraction":0.5,"resetTime":"2026-12-11T05:45:25Z"}]}]}}}"#,
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"window":"5h"},{"window":"5h","remaining_fraction":"0.5"},{"window":"5h","remaining_fraction":null},{"window":"weekly","remaining_fraction":true}]}]}}}"#,
    ];
    for input in malformed {
        assert!(parse_live(input).is_none_or(|limits| limits.is_empty()), "expected no limits for {input}");
    }
}

#[tokio::test]
async fn live_usage_async_reader_runs_agy_usage_json_with_bounded_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let payload = json!({
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": [{"name": "Gemini Models", "buckets": [{"window": "5h", "remaining_fraction": 0.4, "reset_time": "2026-01-02T03:04:05Z"}]}]
            }
        }
    })
    .to_string();
    let ok_agy = crate::account_support::fake_program(
        dir.path(),
        "agy-ok",
        &format!(
            "[ \"$AGY_CLI_DISABLE_AUTO_UPDATE\" = true ] || exit 5\n\
             [ \"$1\" = usage ] && [ \"$2\" = --json ] && [ \"$#\" -eq 2 ] || exit 6\n\
             printf '%s\\n' '{payload}'"
        ),
    );
    let parsed = fetch_live(&ok_agy).await.unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].window, "5h");
    assert!((parsed[0].fraction - 0.6).abs() < 1e-6);
    assert_eq!(parsed[0].resets_at, Some(1_767_323_045_000));

    for payload in ["not-json", r#"{"command":{"data":{"groups":[{"buckets":"invalid"}]}}}"#] {
        let malformed = crate::account_support::fake_program(dir.path(), "agy-bad-json", &format!("printf '%s\\n' '{payload}'"));
        assert!(matches!(fetch_live(&malformed).await, Err(LiveUsageError::Read(_))));
    }
    let empty = crate::account_support::fake_program(dir.path(), "agy-empty", r#"printf '%s\n' '{"command":{"data":{"groups":[]}}}'"#);
    assert!(fetch_live(&empty).await.unwrap().is_empty());

    let failing = crate::account_support::fake_program(dir.path(), "agy-fail", "echo private-account >&2; exit 2");
    let error = fetch_live(&failing).await.unwrap_err();
    assert!(matches!(error, LiveUsageError::Read(_)));
    assert!(!error.to_string().contains("private-account"));

    let slow = crate::account_support::fake_program(dir.path(), "agy-slow", "sleep 2");
    assert!(matches!(fetch_live_with_timeout(&slow, Duration::from_millis(50)).await, Err(LiveUsageError::Timeout)));
}
