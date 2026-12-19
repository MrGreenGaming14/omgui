use super::*;

#[test]
fn antigravity_unknown_or_missing_modes_have_no_authority() {
    let modes = [None, Some("unknown"), Some("yolo"), Some("plan"), Some("default"), Some("accept-edits"), Some("auto")];
    use AccessLevel::*;
    assert_eq!(modes.map(|mode| mode_access("antigravity", mode)), [ReadOnly, ReadOnly, ReadOnly, ReadOnly, Ask, Edits, Full]);
    assert_eq!(mode_access("acp", Some("auto")), ReadOnly);
}

#[test]
fn native_modes_have_harness_specific_ceilings() {
    use AccessLevel::*;
    let claude = ["plan", "default", "dontAsk", "acceptEdits", "auto", "bypassPermissions", "unknown"];
    assert_eq!(claude.map(|mode| mode_access("claude-code", Some(mode))), [ReadOnly, Ask, Ask, Edits, Edits, Full, ReadOnly]);
    let codex = ["read-only", "ask", "auto", "full", "unknown"];
    assert_eq!(codex.map(|mode| mode_access("codex", Some(mode))), [ReadOnly, Ask, Edits, Full, ReadOnly]);
    assert_eq!(mode_access("claude-code", None), ReadOnly);
    assert_eq!(mode_access("codex", None), ReadOnly);
}
