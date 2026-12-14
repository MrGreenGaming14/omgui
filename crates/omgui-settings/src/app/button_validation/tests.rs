use std::path::PathBuf;

use super::*;
use super::super::Bar;

fn button(id: &str, steps: &[&str], script: Option<&str>, file: Option<&str>) -> Button {
    Button {
        id: id.into(), label: id.into(), icon: None, tooltip: None,
        keys: None, icon_only: false,
        steps: steps.iter().map(|s| s.to_string()).collect(),
        script: script.map(str::to_owned),
        file: file.map(PathBuf::from),
    }
}

fn bar(id: &str, buttons: &[&str]) -> Bar {
    Bar { id: id.into(), place: super::super::Place::Topbar, buttons: buttons.iter().map(|s| s.to_string()).collect() }
}

#[test]
fn valid_control_id_accepts_lowercase_digits_and_dashes_only() {
    for id in ["a", "abc", "a-b0", "0", "-", "a-b-c123"] {
        assert!(valid_control_id(id), "{id:?}");
    }
    for id in ["", "A", "a b", "a_b", "a.b", "ü", "a\nb"] {
        assert!(!valid_control_id(id), "{id:?}");
    }
}

#[test]
fn button_validate_requires_a_valid_id_and_exactly_one_action() {
    let steps: &[&str] = &["notify: x"];
    for (id, steps, script, file, reason) in [
        ("Bad Id", steps, None, None, "invalid id"),
        ("none", &[], None, None, "exactly one"),
        ("both", steps, Some("  "), Some("x.rhai"), "only one"),
        ("steps-script", steps, Some("x"), None, "only one"),
        ("script-file", &[], Some("x"), Some("x.rhai"), "only one"),
        ("blank-script", &[], Some("   "), None, "exactly one"),
    ] {
        assert!(button(id, steps, script, file).validate().unwrap_err().contains(reason), "{id}");
    }
    assert_eq!(button("ok", steps, None, None).validate(), Ok(()));
}

#[test]
fn button_validate_rejects_nonportable_script_paths() {
    assert_eq!(button("f", &[], None, Some("scripts/x.rhai")).validate(), Ok(()));
    assert_eq!(button("f", &[], None, Some("deep/nested/x.rhai")).validate(), Ok(()));
    for file in [
        "", "/etc/evil.rhai", "x/../evil.rhai", "../evil.rhai", "./evil.rhai",
        // Windows drive/UNC forms must be rejected on every OS.
        r"C:\evil.rhai", r"C:evil.rhai", r"\\server\share\evil.rhai",
    ] {
        let err = button("f", &[], None, Some(file)).validate().unwrap_err();
        assert!(err.contains("relative path inside scripts/"), "{file:?}: {err}");
    }
}

#[test]
fn validate_controls_skips_bad_entries_with_reasons_and_keeps_the_rest() {
    let mut profile = Profile::default();
    profile.buttons = vec![
        button("bad id", &["notify: x"], None, None),
        button("dup", &["notify: x"], None, None),
        button("dup", &["notify: y"], None, None),
        button("absent", &[], None, Some("absent.rhai")), // compile fails, still valid
        button("keep", &["notify: x"], None, None),
    ];
    profile.bars = vec![
        bar("ok", &["dup", "keep"]),
        bar("dangling", &["dup", "missing"]),
        bar("Bad Bar", &["keep"]),
        bar("ok2", &["keep"]),
        bar("ok", &["keep"]),
    ];
    let reasons = profile.validate_controls();
    assert_eq!(reasons.len(), 5, "{reasons:?}");
    for reason in [
        "Button `bad id` skipped: invalid id",
        "Button `dup` skipped: duplicate id",
        "Bar `dangling` skipped: references missing button `missing`",
        "Bar `Bad Bar` skipped: invalid id",
        "Bar `ok` skipped: duplicate id",
    ] {
        assert!(reasons.iter().any(|r| r.starts_with(reason)), "{reason}: {reasons:?}");
    }
    assert_eq!(profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["dup", "absent", "keep"]);
    assert_eq!(profile.buttons[0].steps, ["notify: x"], "first duplicate wins");
    assert_eq!(profile.bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["ok", "ok2"]);
    assert_eq!(profile.bars[0].buttons, ["dup", "keep"]);
    assert_eq!(profile.bars[1].buttons, ["keep"]);
}
