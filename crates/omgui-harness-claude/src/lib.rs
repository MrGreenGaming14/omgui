mod platform;
use std::sync::Arc;
pub mod account;
mod activity;
mod attachments;
mod apps;
mod driver;
mod mapper;
mod permission;
mod task_output;
mod workflow;
pub mod native;
mod resume;
mod target;
mod version;
pub use driver::{ClaudeAdapter, HOST_SERVER};
use omgui_core_api::attr;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const FORK_OWNER_ATTR: &str = "x-omgui-host-claude-fork-owner";
pub const HARNESS: &str = "claude-code";
pub const PERMISSION_MODES: &[&str] = &["default", "plan", "dontAsk", "acceptEdits", "bypassPermissions", "auto"];
pub const EXECUTABLE: &str = "claude";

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
    omgui_harness::kit::native::tool_home("CLAUDE_CONFIG_DIR", user_home, ".claude")
}

pub const BACKEND: omgui_contracts_harness::registry::Harness = omgui_contracts_harness::registry::Harness {
    id: HARNESS,
    label: "Claude Code",
    icon: "harness.claude",
    program: "claude (from PATH)",
    executable: EXECUTABLE,
    traits: omgui_contracts_account::HarnessTraits { approval_modes: PERMISSION_MODES, ..omgui_contracts_harness::registry::PLAIN },
    build: |_, exe| Arc::new(ClaudeAdapter::with_executable(exe.unwrap_or_else(|| EXECUTABLE.into()))),
    account: |exe| {
        let settings = home(&omgui_util::fs::home().unwrap_or_default()).join("settings.json");
        Some(Arc::new(account::ClaudeCode::new(exe.unwrap_or_else(|| EXECUTABLE.into()), settings)))
    },
};
