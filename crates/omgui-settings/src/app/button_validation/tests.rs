use super::*;
use super::super::{Bar, ButtonAction, ProfileStore};
use serde_json::json;

fn button(id: &str) -> Button {
    Button {
        id: id.into(), label: id.into(),
        actions: vec![ButtonAction { kind: ActionKind::Notify, value: "x".into(), key: None, when: None }],
        ..Default::default()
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
fn actions_are_bounded_and_legacy_sources_are_exclusive() {
    let mut b = button("ok");
    b.actions.resize(64, b.actions[0].clone());
    assert_eq!(validate_button(&b), Ok(()));
    b.actions.push(b.actions[0].clone());
    assert!(validate_button(&b).is_err());
    b.actions.clear();
    assert!(validate_button(&b).is_err());
    b.legacy = Some("print(1)".into());
    assert_eq!(validate_button(&b), Ok(()));
    b.actions = button("ok").actions;
    assert!(validate_button(&b).is_err());
}

#[test]
fn stored_actions_match_the_wire_schema_and_reject_nested_commands() {
    for raw in [
        json!({"kind":"command", "value":" button.other"}), json!({"kind":"command", "value":""}),
        json!({"kind":"set", "value":"x"}), json!({"kind":"set", "key":" ", "value":"x"}),
        json!({"kind":"notify", "key":"x", "value":"x"}), json!({"kind":"notify", "value":"x", "when":"!busy"}),
        json!({"kind":"notify", "value":"x", "when":null}), json!({"kind":"run", "value":"x"}),
        json!({"kind":"notify", "value":"x", "extra":1}),
    ] {
        if let Ok(action) = serde_json::from_value::<ButtonAction>(raw.clone()) {
            assert!(validate_button(&Button { actions: vec![action], ..button("a") }).is_err(), "{raw}");
        }
    }
    for when in ["session", "no-session", "project", "no-project", "busy", "idle"] {
        let raw = json!({"kind":"set", "key":"color.accent", "value":"blue", "when":when});
        let action: ButtonAction = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(action).unwrap(), raw);
    }
}

#[test]
fn migration_preserves_step_semantics_and_wire_shape() {
    let (profile, warnings) = ProfileStore::decode(br#"version=1
name="Work"
[[buttons]]
id="run"
label="Run"
steps=["prompt: hi", "insert: x", "shell: ls", "open: t1", "close: t2", "focus: t3", "theme: dark", "profile: dev", "notify: n", "copy: c", "set: x = y=z", "foo: bar", "session.new", "set: k="]"#).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(serde_json::to_value(&profile.buttons[0].actions).unwrap(), json!([
        {"kind":"prompt","value":"hi"}, {"kind":"insert","value":"x"}, {"kind":"shell","value":"ls"},
        {"kind":"open","value":"t1"}, {"kind":"close","value":"t2"}, {"kind":"focus","value":"t3"},
        {"kind":"theme","value":"dark"}, {"kind":"profile","value":"dev"}, {"kind":"notify","value":"n"},
        {"kind":"copy","value":"c"}, {"kind":"set","key":"x","value":"y=z"}, {"kind":"command","value":"foo: bar"},
        {"kind":"command","value":"session.new"}, {"kind":"set","key":"k","value":""}
    ]));
}

#[test]
fn migration_rejects_ambiguous_sources_nested_buttons_and_unsafe_paths() {
    for source in ["steps=['button.other']", "steps=['set: broken']", "steps=['set: =x']", "steps=['']",
        "steps=['notify: hi']\nscript='x'", "script='x'\nfile='ok.rhai'", "file='../x'", "file='/etc/passwd'",
        "file='C:foo'", r"file='C:\evil'", r"file='\\server\share'", "file='./bad'", "file='x/../bad'"] {
        let doc = format!("version=1\nname='X'\n[[buttons]]\nid='run'\nlabel='Run'\n{source}");
        let (profile, warnings) = ProfileStore::decode(doc.as_bytes()).unwrap();
        assert!(profile.buttons.is_empty() && warnings.len() == 1, "{source}");
    }
}

#[test]
fn validate_controls_skips_bad_entries_with_reasons_and_keeps_the_rest() {
    let mut profile = Profile {
        buttons: vec![
            button("bad id"), button("dup"), button("dup"),
            Button { legacy: Some("x".into()), ..button("both") },
            Button { actions: vec![], ..button("empty") },
            Button { legacy: Some("text".into()), actions: vec![], ..button("absent") },
            button("keep"),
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
    assert!(reasons.iter().any(|r| r.contains("Button `both` skipped") && r.contains("legacy")));
    assert!(reasons.iter().any(|r| r.contains("Button `empty` skipped") && r.contains("actions")));
    assert!(reasons.contains(&"Bar `dangling` skipped: references missing button `missing`".to_owned()));
    assert!(reasons.contains(&"Bar `Bad Bar` skipped: invalid id, must match [a-z0-9-]+".to_owned()));
    assert!(reasons.contains(&"Bar `ok` skipped: duplicate id".to_owned()));
    assert_eq!(profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["dup", "absent", "keep"]);
    assert_eq!(profile.bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["ok", "ok2"]);
    assert_eq!(profile.bars[0].buttons, ["dup", "keep"]);
    assert_eq!(profile.bars[1].buttons, ["keep"]);
}
