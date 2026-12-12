use super::*;
use serde_json::json;
use std::io::Write;

#[test]
fn resumed_rollout_counts_each_new_response_once_without_using_aggregates() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("tokenmunchers");
    fs::create_dir(&plugin).unwrap();
    let path = dir.path().join("rollout-fixture.jsonl");
    let mut writer = File::create(&path).unwrap();
    let row = |id, thread, turn, model| json!({"timestamp": "2026-12-11T12:00:00.120Z", "type": "token_usage_record", "payload": {
        "thread_id": thread, "turn_id": turn, "response_id": id, "model": model,
        "usage": {"input_tokens": 200, "output_tokens": 20, "reasoning_output_tokens": 8, "cached_input_tokens": 120, "cache_write_input_tokens": 15, "total_tokens": 220},
        "turn_token_usage": {"input_tokens": 400, "output_tokens": 40},
        "thread_token_usage": {"input_tokens": 900, "output_tokens": 80}
    }});
    writeln!(writer, "{}", row("resp_before_resume", "thread", "started", "gpt-5")).unwrap();
    let mut usage = Rollout::attach(Reporter::in_agent_dir(dir.path(), "codex").unwrap(),
        &json!({"thread": {"path": path}, "modelProvider": "openai"}), "thread", false).unwrap();
    writeln!(writer, "{}", row("resp_inherited", "source-thread", "started", "gpt-5")).unwrap();
    writeln!(writer, "{}", row("resp_old_turn", "thread", "old-turn", "gpt-5")).unwrap();
    writeln!(writer, "{}", json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"last_token_usage": {"input_tokens": 99}}}})).unwrap();
    let one = row("resp_tool", "thread", "started", "gpt-5").to_string();
    let two = row("resp_final", "thread", "started", "gpt-5-mini");
    let (prefix, suffix) = one.split_at(one.len() / 2);
    write!(writer, "{prefix}").unwrap();
    assert!(!usage.scan("started").unwrap());
    assert!(!plugin.join("external-usage.jsonl").exists());
    writeln!(writer, "{suffix}\n{one}\n{two}").unwrap();
    writeln!(writer, "{}", json!({"type": "event_msg", "payload": {"type": "task_complete", "turn_id": "started"}})).unwrap();
    assert!(usage.scan("started").unwrap());
    let text = fs::read_to_string(plugin.join("external-usage.jsonl")).unwrap();
    let got: Vec<Json> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(got, [("resp_tool", "gpt-5"), ("resp_final", "gpt-5-mini")].map(|(id, model)| json!({
        "v": 1, "source": "codex", "id": id, "provider": "openai", "model": model, "ts": parse_iso_ms("2026-12-11T12:00:00.120Z").unwrap(),
        "input_tokens": 65, "output_tokens": 20, "cache_read_tokens": 120, "cache_write_tokens": 15,
    })));
}
