use super::*;
use serde_json::json;

#[test]
fn completed_streams_use_exact_cumulative_counters_and_provider_ids() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("tokenmunchers");
    std::fs::create_dir(&plugin).unwrap();
    let mut usage = Usage { reporter: Reporter::in_agent_dir(dir.path(), HARNESS).unwrap(), pending: None };
    let start = |id| json!({"type": "message_start", "message": {
        "id": id, "model": "claude-sonnet-4-6", "usage": {"input_tokens": 33, "output_tokens": 1,
            "cache_read_input_tokens": 120, "cache_creation_input_tokens": 8}}});
    let delta = |output| json!({"type": "message_delta", "usage": {"output_tokens": output}});
    let stop = json!({"type": "message_stop"});
    let mut stream = |turn, replay, event| usage.stream(turn, &json!({
        "type": "stream_event", "isReplay": replay, "parent_tool_use_id": null, "event": event,
    }));
    let turn = Some(NodeId(1));
    stream(None, false, start("msg_startup"));
    stream(None, false, delta(2));
    stream(None, false, stop.clone());
    stream(turn, true, start("msg_replayed"));
    stream(turn, true, delta(12));
    stream(turn, true, stop.clone());
    stream(turn, false, start("msg_incomplete"));
    stream(turn, false, delta(3));
    stream(turn, false, start("msg_no_final_usage"));
    stream(turn, false, stop.clone());
    for (id, output) in [("msg_tool", 9), ("msg_answer", 11), ("msg_tool", 9)] {
        stream(turn, false, start(id));
        stream(turn, false, delta(2));
        stream(turn, false, delta(output));
        stream(turn, false, stop.clone());
    }
    let text = std::fs::read_to_string(plugin.join("external-usage.jsonl")).unwrap();
    let mut lines = text.lines().map(|line| serde_json::from_str::<Value>(line).unwrap());
    for (id, output) in [("msg_tool", 9), ("msg_answer", 11)] {
        let mut line = lines.next().unwrap();
        assert!(line.as_object_mut().unwrap().remove("ts").unwrap().as_i64().unwrap() > 0);
        assert_eq!(line, json!({"v": 1, "source": "claude-code", "id": id, "provider": "anthropic",
            "model": "claude-sonnet-4-6", "input_tokens": 33, "output_tokens": output,
            "cache_read_tokens": 120, "cache_write_tokens": 8}));
    }
    assert_eq!(lines.next(), None);
}
