#[test]
fn antigravity_unknown_or_missing_modes_have_no_authority() {
    let modes = [None, Some("unknown"), Some("yolo"), Some("plan"), Some("default"), Some("accept-edits"), Some("auto")];
    use AccessLevel::*;
    assert_eq!(modes.map(|mode| mode_access("antigravity", mode)), [ReadOnly, ReadOnly, ReadOnly, ReadOnly, Ask, Edits, Full]);
    assert_eq!(mode_access("acp", Some("auto")), ReadOnly);
}
