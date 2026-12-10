use super::*;

#[test]
fn tool_lookup_uses_claudes_utf16_server_prefix() {
    let remote = json!({"name":"lab🧪tools","status":"connected","tools":[{"name":"open"}]});
    let servers = [remote.clone()];
    let qualified = "mcp__lab__tools__open";
    assert_eq!(find_tool(&servers, qualified).unwrap().0, "lab🧪tools");
    assert!(find_tool(&servers, "mcp__lab_tools__open").is_none());
    assert!(find_tool(&[remote, json!({"name":"lab__tools"})], qualified).is_none());
    assert_eq!(prefix("claude.ai lab🧪tools"), "mcp__claude_ai_lab_tools__");
}
