//! Claude Code stream JSON adapter and native transcript codec.
pub mod account;
mod driver;
mod mapper;
pub mod native;
pub use driver::{ClaudeAdapter, HOST_SERVER};
use loa_core::attr;
use serde_json::Value;

/// Id written to `<session harness>`.
pub const HARNESS: &str = "claude-code";

/// Usage attributes by their field in an API `usage` object.
const USAGE: [(&str, &str); 4] = [
    (attr::INPUT_TOKENS, "input_tokens"),
    (attr::OUTPUT_TOKENS, "output_tokens"),
    (attr::CACHE_READ_TOKENS, "cache_read_input_tokens"),
    (attr::CACHE_WRITE_TOKENS, "cache_creation_input_tokens"),
];

/// One line for the collapsed call row, from the tool argument that best names the call.
fn call_title(input: &Value) -> Option<String> {
    const KEYS: [&str; 9] = ["description", "command", "file_path", "notebook_path", "path", "pattern", "url", "query", "prompt"];
    let text = KEYS.iter().find_map(|key| input.get(*key)?.as_str().filter(|s| !s.trim().is_empty()))?;
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim();
    Some(first.chars().take(120).collect())
}
