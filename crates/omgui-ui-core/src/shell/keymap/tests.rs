use super::*;
use iced::keyboard::Key as K;
use iced::keyboard::key::{Code, Physical};

#[test]
fn chords_resolve_per_platform_and_label_per_platform() {
    let press = |key: K, code, modifiers, repeat| keyboard::Event::KeyPressed {
        modified_key: key.clone(), key, physical_key: Physical::Code(code), location: keyboard::Location::Standard, modifiers, text: None, repeat,
    };
    let ch = |c: &str, code, m| press(K::Character(c.into()), code, m, false);
    let id = CommandId::from_static("palette.toggle");
    let bindings = || [(id.clone(), (ChordKey::Char('k'), PRIMARY)), (CommandId::from_static("newline"), (ChordKey::Named(Named::Enter), Modifiers::SHIFT))];
    let (mac, linux) = (Keymap::new(Platform::MacOs, bindings()), Keymap::new(Platform::Other, bindings()));
    let (ctrl, shift) = (Modifiers::CTRL, Modifiers::SHIFT);
    let cases: [(&Keymap, keyboard::Event, bool); 6] = [
        (&mac, ch("k", Code::KeyK, Modifiers::LOGO), true),
        (&mac, ch("k", Code::KeyK, ctrl), false),
        (&linux, ch("K", Code::KeyK, ctrl | shift), false),
        (&linux, ch("л", Code::KeyK, ctrl), true),
        (&linux, press(K::Named(Named::Control), Code::ControlLeft, ctrl, false), false),
        (&linux, press(K::Character("k".into()), Code::KeyK, ctrl, true), false),
    ];
    for (i, (map, event, hit)) in cases.into_iter().enumerate() {
        assert_eq!(map.resolve(&event), hit.then_some(&id), "case {i}");
    }
    let hint = |map: &Keymap, id: &'static str| map.chord_for(&CommandId::from_static(id)).unwrap().label(map.platform());
    let labels = [
        (hint(&mac, "palette.toggle"), "⌘K"),
        (hint(&linux, "palette.toggle"), "Ctrl+K"),
        (hint(&mac, "newline"), "⇧↩"),
        (Chord::named(Named::F5, Modifiers::ALT).label(Platform::Other), "Alt+F5"),
    ];
    for (got, want) in labels { assert_eq!(got, want) }
}

#[test]
fn parse_key_reads_modifiers_and_named_keys() {
    let parse = |s: &str| parse_key_with(s, PRIMARY);
    assert_eq!(parse("ctrl+shift+r"), Some((ChordKey::Char('r'), Modifiers::CTRL | Modifiers::SHIFT)));
    assert_eq!(parse("alt+pageup"), Some((ChordKey::Named(Named::PageUp), Modifiers::ALT)));
    assert_eq!(parse("f5"), Some((ChordKey::Named(Named::F5), Modifiers::empty())));
    assert_eq!(parse("primary+enter"), Some((ChordKey::Named(Named::Enter), PRIMARY)));
    assert_eq!(parse("cmd+k"), Some((ChordKey::Char('k'), Modifiers::LOGO)));
    assert_eq!(parse("super+space"), Some((ChordKey::Named(Named::Space), Modifiers::LOGO)));
    assert_eq!(parse("a"), Some((ChordKey::Char('a'), Modifiers::empty())));
    assert_eq!(parse(""), None);
    assert_eq!(parse("ctrl"), None);
    assert_eq!(parse("ctrl+"), None);
    assert_eq!(parse("ctrl+zz"), None);
    assert_eq!(parse("meta+r"), None);
    assert_eq!(parse("ctrl+shift"), None);
    assert_eq!(parse_key_with("primary+r", Modifiers::CTRL), Some((ChordKey::Char('r'), Modifiers::CTRL)));
    assert_eq!(parse_key_with("primary+r", Modifiers::LOGO), Some((ChordKey::Char('r'), Modifiers::LOGO)));
    assert_eq!(parse_key_with("cmd+r", Modifiers::CTRL), Some((ChordKey::Char('r'), Modifiers::LOGO)));
    let primary = Platform::current().primary();
    assert_eq!(parse_key("primary+r"), Some((ChordKey::Char('r'), primary)));
    assert_eq!(parse_key("cmd+r"), Some((ChordKey::Char('r'), Modifiers::LOGO)));
    assert_eq!(parse_key("ctrl+shift+r"), Some((ChordKey::Char('r'), Modifiers::CTRL | Modifiers::SHIFT)));
    assert_eq!(parse_key(""), None);
}
