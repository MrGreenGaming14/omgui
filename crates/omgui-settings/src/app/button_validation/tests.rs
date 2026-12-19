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
        assert!(validate_button(&button(id, steps, script, file)).unwrap_err().contains(reason), "{id}");
    }
    assert_eq!(validate_button(&button("ok", steps, None, None)), Ok(()));
}

#[test]
fn button_validate_rejects_nonportable_script_paths() {
    assert_eq!(validate_button(&button("f", &[], None, Some("scripts/x.rhai"))), Ok(()));
    assert_eq!(validate_button(&button("f", &[], None, Some("deep/nested/x.rhai"))), Ok(()));
    for file in [
        "", "/etc/evil.rhai", "x/../evil.rhai", "../evil.rhai", "./evil.rhai",
        r"C:\evil.rhai", r"C:evil.rhai", r"\\server\share\evil.rhai",
    ] {
        let err = validate_button(&button("f", &[], None, Some(file))).unwrap_err();
        assert!(err.contains("relative path inside scripts/"), "{file:?}: {err}");
    }
}

#[test]
fn validate_controls_skips_bad_entries_with_reasons_and_keeps_the_rest() {
    let mut profile = Profile {
        buttons: vec![
            button("bad id", &["notify: x"], None, None),
            button("dup", &["notify: x"], None, None),
            button("dup", &["notify: y"], None, None),
            button("both", &["notify: x"], Some("x"), None),
            button("evil", &[], None, Some("../../evil.rhai")),
            button("absent", &[], None, Some("absent.rhai")),
            button("keep", &["notify: x"], None, None),
        ],
        bars: vec![
            bar("ok", &["dup", "keep"]),
            bar("dangling", &["dup", "missing"]),
            bar("Bad Bar", &["keep"]),
            bar("ok2", &["keep"]),
            bar("ok", &["keep"]),
        ],
        ..Default::default()
    };
    let reasons = profile.validate_controls();
    assert_eq!(reasons.len(), 7, "{reasons:?}");
    assert!(reasons.contains(&"Button `bad id` skipped: invalid id `bad id`: must match [a-z0-9-]+".to_owned()));
    assert!(reasons.contains(&"Button `dup` skipped: duplicate id".to_owned()));
    assert!(reasons.contains(&"Button `both` skipped: only one of steps, script, or file may be set".to_owned()));
    assert!(reasons.iter().any(|r| r.contains("Button `evil` skipped") && r.contains("relative path inside scripts/")));
    assert!(reasons.contains(&"Bar `dangling` skipped: references missing button `missing`".to_owned()));
    assert!(reasons.contains(&"Bar `Bad Bar` skipped: invalid id, must match [a-z0-9-]+".to_owned()));
    assert!(reasons.contains(&"Bar `ok` skipped: duplicate id".to_owned()));
    assert_eq!(profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["dup", "absent", "keep"]);
    assert_eq!(profile.bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["ok", "ok2"]);
    assert_eq!(profile.bars[0].buttons, ["dup", "keep"]);
    assert_eq!(profile.bars[1].buttons, ["keep"]);
}
