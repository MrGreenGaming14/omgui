pub mod account;
mod activity;
mod attachments;
mod driver;
mod mapper;
pub mod native;
pub use driver::{ClaudeAdapter, HOST_SERVER};
use omgui_core::attr;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub const HARNESS: &str = "claude-code";
pub const EXECUTABLE: &str = "claude";
pub const MCP_AUTH_NOTICE_ATTR: &str = "x-claude-mcp-auth";

const USAGE: [(&str, &str); 4] = [
    (attr::INPUT_TOKENS, "input_tokens"),
    (attr::OUTPUT_TOKENS, "output_tokens"),
    (attr::CACHE_READ_TOKENS, "cache_read_input_tokens"),
    (attr::CACHE_WRITE_TOKENS, "cache_creation_input_tokens"),
];

fn servers_with_status(servers: &Value, status: &str) -> BTreeSet<String> {
    servers.as_array().into_iter().flatten()
        .filter(|row| row["status"] == status)
        .filter_map(|row| row["name"].as_str().filter(|name| !name.is_empty()).map(str::to_owned))
        .collect()
}

fn call_title(input: &Value) -> Option<String> {
    const KEYS: [&str; 9] = ["description", "command", "file_path", "notebook_path", "path", "pattern", "url", "query", "prompt"];
    let text = KEYS.iter().find_map(|key| input.get(*key)?.as_str().filter(|s| !s.trim().is_empty()))?;
    Some(omgui_util::text::first_line(text, 120))
}

pub(crate) fn home(user_home: &Path) -> PathBuf {
    crate::kit::native::tool_home("CLAUDE_CONFIG_DIR", user_home, ".claude")
}
