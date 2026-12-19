use omgui_app::native;
use omgui_harness::testing::round_trip;
use std::path::Path;

#[test]
fn native_sessions_are_found_and_recognized() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let cases: &[(&str, &str, Option<&str>)] = &[
        (".omp/agent/sessions/-Projects-a/2026_x.jsonl", "{\"type\":\"title\",\"title\":\"Sorter\"}\n{\"type\":\"session\",\"version\":3}\n", Some(native::OMP)),
        (".claude/projects/-home-a/u.jsonl", "{\"type\":\"user\",\"sessionId\":\"u\"}\n", Some(native::CLAUDE)),
        (".codex/sessions/2026/11/19/rollout-1.jsonl", "{\"type\":\"session_meta\"}\n", Some(native::CODEX)),
        (".codex/sessions/2026/11/19/other.txt", "x", None),
        ("elsewhere/export.json", "{\"info\":{\"id\":\"ses_1\"},\"messages\":[]}", Some(native::OPENCODE)),
        ("elsewhere/omp.jsonl", "{\"type\":\"session\",\"version\":3}\n", Some(native::OMP)),
        ("elsewhere/rollout-9.jsonl", "{}\n", Some(native::CODEX)),
        ("elsewhere/notes.jsonl", "{\"a\":1}\n", None),
    ];
    for (path, text, _) in cases {
        std::fs::create_dir_all(h.join(path).parent().unwrap()).unwrap();
        std::fs::write(h.join(path), text).unwrap();
    }
    for (path, _, harness) in cases {
        assert_eq!(native::harness_of(&h.join(path)), *harness, "{path}");
    }
    let found = native::discover(h);
    let mut kinds: Vec<_> = found.iter().map(|s| (s.harness, s.project.as_deref(), s.title.as_deref())).collect();
    kinds.sort();
    assert_eq!(kinds, [("claude-code", Some("-home-a"), None), ("codex", None, None), ("omp", Some("-Projects-a"), Some("Sorter"))]);
}

#[test]
fn native_sessions_round_trip() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../omgui-harness/fixtures");
    round_trip::<omgui_harness_claude::native::ClaudeNative>(&fixtures.join("claude/native/11111111-2222-4333-8444-555555555555.jsonl"));
    round_trip::<omgui_harness_codex::rollout::CodexNative>(&fixtures.join("codex/rollout-basic.jsonl"));
    round_trip::<omgui_harness_opencode::OpenCodeNative>(&fixtures.join("opencode/native.json"));
}

#[test]
fn projected_opencode_fork_exports_the_shared_conversation() {
    use omgui_core::{DomEdit, MemorySink};
    use omgui_core_api::{Draft, ElementKind, attr};
    use omgui_codec::native::NativeCodec;
    use omgui_harness_opencode::OpenCodeNative;
    use serde_json::Value as Json;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../omgui-harness/fixtures/opencode/native.json");
    let sink = MemorySink::new();
    OpenCodeNative::import(&fixture, &sink).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let store = omgui_bus::Store::new(temp.path(), omgui_bus::JournalOptions::default()).unwrap();
    let mut dom = omgui_p2p::project_test_fork(sink.dom(), &store).unwrap();
    let turn = dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap().id;
    dom.commit(Draft::insert(turn, ElementKind::Ext, [(attr::HARNESS, "other"), (attr::TYPE, "message")], "other extension"), 200).unwrap();
    let path = temp.path().join("export.json");
    OpenCodeNative::export(&dom, &path).unwrap();
    let file: Json = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let messages = file["messages"].as_array().unwrap();
    let roles: Vec<_> = messages.iter().map(|m| m["info"]["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
    let parts: Vec<_> = messages.iter().flat_map(|m| m["parts"].as_array().unwrap()).collect();
    assert_eq!(parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>(), ["hi", "thinking", "done", "more"]);
    assert!(parts.iter().any(|p| p.pointer("/state/output").and_then(Json::as_str) == Some("ok")));
    assert!(parts.iter().all(|p| matches!(p["type"].as_str(), Some("text" | "reasoning" | "tool"))));
    assert!(parts.iter().all(|p| p["id"].as_str().is_some_and(|id| id.starts_with("prt_"))));
}
