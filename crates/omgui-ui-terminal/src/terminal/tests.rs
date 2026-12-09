use super::*;

#[test]
fn keys_encode_per_xterm() {
    let (none, app, no, ctrl, shift) = (TermMode::empty(), TermMode::APP_CURSOR, Modifiers::empty(), Modifiers::CTRL, Modifiers::SHIFT);
    let clip = if cfg!(target_os = "macos") { Modifiers::LOGO } else { Modifiers::CTRL | Modifiers::SHIFT };
    let (ch, named, send) = (|c: &str| Key::Character(c.into()), Key::Named, |b: &[u8]| KeyAction::Send(Bytes::copy_from_slice(b)));
    let cases = [
        (ch("c"), ctrl, None, none, send(&[0x03])),
        (ch("["), ctrl, None, none, send(&[0x1b])),
        (ch("b"), Modifiers::ALT, Some("b"), none, send(b"\x1bb")),
        (ch("é"), no, Some("é"), none, send("é".as_bytes())),
        (named(Named::Backspace), no, None, none, send(b"\x7f")),
        (named(Named::Tab), shift, None, none, send(b"\x1b[Z")),
        (named(Named::ArrowUp), no, None, app, send(b"\x1bOA")),
        (named(Named::ArrowUp), ctrl, None, app, send(b"\x1b[1;5A")),
        (named(Named::F5), shift, None, none, send(b"\x1b[15;2~")),
        (ch("C"), clip, None, none, KeyAction::Copy),
        (named(Named::PageUp), shift, None, none, KeyAction::Scroll(Scroll::PageUp)),
    ];
    for (key, m, text, mode, want) in cases { assert_eq!(format!("{:?}", key_action(&key, m, text, mode)), format!("{:?}", Some(want)), "{key:?} {m:?}") }
}

#[test]
fn pastes_are_bracketed_or_carriage_returns() {
    for (text, mode, want) in [("a\nb\r\nc", TermMode::empty(), &b"a\rb\rc"[..]), ("make\x1b\ntest", TermMode::BRACKETED_PASTE, b"\x1b[200~make\ntest\x1b[201~")] {
        assert_eq!(encode_paste(text, mode), want);
    }
}
