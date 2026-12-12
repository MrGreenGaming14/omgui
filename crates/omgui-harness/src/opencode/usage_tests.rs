use super::*;
use crate::kit::usage::Reporter;
use crate::opencode::mapper::{Event, Mapper};
use omgui_contracts_harness::{Prompt, SessionConfig};
use omgui_core::{DomWriter, MemorySink};
use serde_json::json;

#[test]
fn records_only_live_step_parts_of_the_locally_sent_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("tokenmunchers");
    std::fs::create_dir(&plugin).unwrap();
    let mut reporter = Reporter::in_agent_dir(dir.path(), "opencode").unwrap();
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let mut mapper = Mapper::start(&w, &SessionConfig::default(), json!({"id": "ses_own"})).unwrap();
    let mut apply = |mapper: &mut Mapper, raw: Value| {
        let event: Event = serde_json::from_value(raw).unwrap();
        if let Some(record) = mapper.usage(&event) { reporter.record(record); }
        mapper.apply_event(&w, event).unwrap();
    };
    let message = |id, parent| json!({"type": "message.updated", "properties": {"sessionID": "ses_own", "info": {
        "id": id, "parentID": parent, "role": "assistant", "providerID": "anthropic", "modelID": "claude-sonnet-4-6",
        "tokens": {"input": 999, "output": 999}
    }}});
    let step = |sid, msg, part| json!({"type": "message.part.updated", "properties": {"sessionID": sid,
        "time": 1_800_000_000_000_i64, "part": {"type": "step-finish", "id": part, "messageID": msg, "sessionID": sid,
            "tokens": {"input": 12, "output": 8, "reasoning": 3, "cache": {"read": 50, "write": 4}}}}});
    apply(&mut mapper, message("msg_old", "msg_previous"));
    apply(&mut mapper, step("ses_own", "msg_old", "prt_replay"));
    mapper.cancel_turn(&w).unwrap();
    mapper.begin_turn(&w, "msg_prompt", &Prompt { text: "not usage metadata".into(), ..Default::default() }).unwrap();
    apply(&mut mapper, message("msg_reply", "msg_prompt"));
    apply(&mut mapper, message("msg_unbound", "msg_other_prompt"));
    apply(&mut mapper, step("ses_own", "msg_unbound", "prt_unbound"));
    apply(&mut mapper, step("ses_other", "msg_reply", "prt_other"));
    for id in ["prt_tool", "prt_tool", "prt_answer"] {
        apply(&mut mapper, step("ses_own", "msg_reply", id));
    }
    mapper.finish(&w).unwrap();
    apply(&mut mapper, step("ses_own", "msg_reply", "prt_late"));
    let text = std::fs::read_to_string(plugin.join("external-usage.jsonl")).unwrap();
    let got: Vec<Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(got, ["prt_tool", "prt_answer"].map(|id| json!({"v": 1, "source": "opencode", "id": id,
        "provider": "anthropic", "model": "claude-sonnet-4-6", "ts": 1_800_000_000_000_i64,
        "input_tokens": 12, "output_tokens": 11, "cache_read_tokens": 50, "cache_write_tokens": 4})));
}
