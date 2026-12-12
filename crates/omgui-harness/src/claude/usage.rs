use super::HARNESS;
use crate::kit::usage::{Record, Reporter, Tokens, munch_route};
use omgui_contracts_harness::SessionConfig;
use omgui_core::NodeId;
use omgui_util::time::now_ms;
use serde_json::Value;

pub(super) struct Usage {
    reporter: Reporter,
    pending: Option<Pending>,
}

struct Pending {
    turn: NodeId,
    id: String,
    model: String,
    input: u64,
    output: Option<u64>,
    cache_read: u64,
    cache_write: u64,
}

impl Usage {
    pub fn detect(config: &SessionConfig) -> Option<Self> {
        let enabled = config.tokenmunchers_usage && !munch_route(&config.env, "ANTHROPIC_BASE_URL");
        Some(Self { reporter: Reporter::detect(enabled, HARNESS)?, pending: None })
    }

    pub fn stream(&mut self, turn: Option<NodeId>, msg: &Value) {
        if msg["isReplay"] == true || !msg["parent_tool_use_id"].is_null() { return }
        let frame = &msg["event"];
        match frame["type"].as_str() {
            Some("message_start") => self.pending = turn.and_then(|turn| Pending::start(turn, &frame["message"])),
            Some("message_delta") => {
                if let Some(pending) = self.pending.as_mut().filter(|p| Some(p.turn) == turn) {
                    pending.update(&frame["usage"]);
                }
            }
            Some("message_stop") => {
                let Some(Pending { id, model, input, output: Some(output), cache_read, cache_write, .. }) =
                    self.pending.take().filter(|p| Some(p.turn) == turn) else { return };
                self.reporter.record(Record { id: &id, provider: "anthropic", model: &model, ts: now_ms(),
                    tokens: Tokens { input, output, cache_read, cache_write } });
            }
            _ => {}
        }
    }
}

impl Pending {
    fn start(turn: NodeId, msg: &Value) -> Option<Self> {
        let usage = &msg["usage"];
        Some(Self { turn, id: msg["id"].as_str()?.to_owned(), model: msg["model"].as_str()?.to_owned(),
            input: usage["input_tokens"].as_u64()?, output: None,
            cache_read: optional_count(&usage["cache_read_input_tokens"])?,
            cache_write: optional_count(&usage["cache_creation_input_tokens"])? })
    }

    fn update(&mut self, usage: &Value) {
        // Messages API deltas are cumulative, not additive. Claude's assistant
        // frames use a placeholder output count and its result covers many calls.
        if let Some(n) = usage["input_tokens"].as_u64() { self.input = n; }
        if let Some(n) = usage["output_tokens"].as_u64() { self.output = Some(n); }
        if let Some(n) = usage["cache_read_input_tokens"].as_u64() { self.cache_read = n; }
        if let Some(n) = usage["cache_creation_input_tokens"].as_u64() { self.cache_write = n; }
    }
}

fn optional_count(count: &Value) -> Option<u64> {
    if count.is_null() { Some(0) } else { count.as_u64() }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
