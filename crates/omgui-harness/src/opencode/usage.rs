use crate::kit::usage::{Record, Tokens};
use serde_json::Value;

pub(super) fn step<'a>(part: &'a Value, ts: i64, provider: &'a str, model: &'a str) -> Option<Record<'a>> {
    // OpenCode emits one step-finish part per completed model step. Its HTTP
    // event exposes a stable native part ID, not the provider's response ID.
    let tokens = &part["tokens"];
    Some(Record {
        id: part["id"].as_str()?, provider, model, ts,
        tokens: Tokens {
            input: tokens["input"].as_u64()?,
            // Session.getUsage already excludes cache from input and reasoning
            // from output; reasoning belongs in TokenMunchers' output counter.
            output: tokens["output"].as_u64()?.checked_add(tokens["reasoning"].as_u64()?)?,
            cache_read: tokens["cache"]["read"].as_u64()?,
            cache_write: tokens["cache"]["write"].as_u64()?,
        },
    })
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
