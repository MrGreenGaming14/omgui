use super::*;

#[test]
fn decode_skips_malformed_controls_but_stays_strict_elsewhere() {
    let text = r#"version = 1
name = "X"
[[buttons]]
id = "ok"
label = "OK"
steps = ["notify: hi"]
[[buttons]]
id = "bad"
label = "Bad"
steps = "notify"
[[bars]]
id = "main"
place = "topbar"
buttons = ["ok"]
[[bars]]
id = "weird"
place = "sideways"
buttons = ["ok"]
"#;
    let (profile, warnings) = ProfileStore::decode(text.as_bytes()).unwrap();
    assert_eq!(profile.buttons.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["ok"]);
    assert_eq!(profile.bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["main"]);
    assert!(warnings.iter().any(|w| w.contains("Button #1 `bad` skipped")), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("Bar #1 `weird` skipped")), "{warnings:?}");

    let err = ProfileStore::decode(b"version = 1\nname = 7\n").unwrap_err();
    assert!(err.message.contains("name"), "{err}", err = err.message);
    let err = ProfileStore::decode(b"version = \"high\"\n").unwrap_err();
    assert!(err.message.contains("version"), "{err}", err = err.message);
    let err = ProfileStore::decode(b"version = 1\nname = \"X\"\nbuttons = \"oops\"\n").unwrap_err();
    assert!(err.message.contains("buttons"), "{err}", err = err.message);
}
