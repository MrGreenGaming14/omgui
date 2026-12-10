use super::*;

#[test]
fn keysym_table() {
    let cases: &[(&str, &str, Option<u32>)] = &[
        ("a", "KeyA", Some(0x61)), ("A", "KeyA", Some(0x41)), ("!", "Digit1", Some(0x21)), (" ", "Space", Some(0x20)),
        ("~", "Backquote", Some(0x7e)), ("é", "KeyE", Some(0xe9)), ("€", "KeyE", Some(0x0100_20ac)), ("ж", "KeyX", Some(0x0100_0436)),
        ("Shift", "ShiftLeft", Some(0xffe1)), ("Shift", "ShiftRight", Some(0xffe2)), ("Control", "ControlRight", Some(0xffe4)),
        ("Alt", "AltLeft", Some(0xffe9)), ("Meta", "MetaRight", Some(0xffec)), ("Shift", "", Some(0xffe1)),
        ("CapsLock", "CapsLock", Some(0xffe5)), ("AltGraph", "AltRight", Some(0xfe03)),
        ("Backspace", "", Some(0xff08)), ("Tab", "", Some(0xff09)), ("Enter", "", Some(0xff0d)), ("Escape", "", Some(0xff1b)),
        ("Delete", "", Some(0xffff)), ("Insert", "", Some(0xff63)), ("Home", "", Some(0xff50)), ("End", "", Some(0xff57)),
        ("PageUp", "", Some(0xff55)), ("PageDown", "", Some(0xff56)), ("ArrowLeft", "", Some(0xff51)), ("ArrowDown", "", Some(0xff54)),
        ("PrintScreen", "", Some(0xff61)), ("ContextMenu", "", Some(0xff67)),
        ("F1", "F1", Some(0xffbe)), ("F12", "F12", Some(0xffc9)), ("F35", "F35", Some(0xffe0)), ("F36", "F36", None), ("F0", "F0", None), ("Fn", "Fn", None),
        ("7", "Numpad7", Some(0xffb7)), ("Enter", "NumpadEnter", Some(0xff8d)), ("+", "NumpadAdd", Some(0xffab)), (".", "NumpadDecimal", Some(0xffae)),
        ("Home", "Numpad7", Some(0xff50)),
        ("Unidentified", "", None), ("Dead", "Quote", None), ("", "", None),
    ];
    for &(key, code, sym) in cases {
        assert_eq!(keysym(key, code), sym, "{key} {code}");
    }
    assert_eq!([char_keysym('\n'), char_keysym('\t'), char_keysym('\u{7}')], [Some(0xff0d), Some(0xff09), None]);
}
