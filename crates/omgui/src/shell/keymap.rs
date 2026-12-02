use crate::shell::palette::CommandId;
use iced::keyboard::{self, Modifiers, key::Named};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform { MacOs, Other }

impl Platform {
    pub const fn current() -> Self { if cfg!(target_os = "macos") { Self::MacOs } else { Self::Other } }
    pub const fn primary(self) -> Modifiers { if let Self::MacOs = self { Modifiers::LOGO } else { Modifiers::CTRL } }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChordKey { Char(char), Named(Named) }

pub type Key = (ChordKey, Modifiers);

pub const PRIMARY: Modifiers = Modifiers::LOGO;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord { pub key: ChordKey, pub modifiers: Modifiers }

const MODIFIERS: [(Modifiers, &str, &str); 4] = [(Modifiers::CTRL, "Ctrl+", "⌃"), (Modifiers::ALT, "Alt+", "⌥"), (Modifiers::SHIFT, "Shift+", "⇧"), (Modifiers::LOGO, "Super+", "⌘")];

const NAMED: [(Named, &str, &str); 14] = [
    (Named::Escape, "Esc", "⎋"), (Named::Enter, "Enter", "↩"), (Named::Tab, "Tab", "⇥"), (Named::Space, "Space", "Space"), (Named::Backspace, "Backspace", "⌫"),
    (Named::Delete, "Delete", "⌦"), (Named::ArrowUp, "Up", "↑"), (Named::ArrowDown, "Down", "↓"), (Named::ArrowLeft, "Left", "←"), (Named::ArrowRight, "Right", "→"),
    (Named::PageUp, "PageUp", "⇞"), (Named::PageDown, "PageDown", "⇟"), (Named::Home, "Home", "↖"), (Named::End, "End", "↘"),
];

impl Chord {
    pub fn new(key: ChordKey, modifiers: Modifiers) -> Self {
        let key = match key {
            ChordKey::Char(c) => ChordKey::Char(match (c.to_lowercase().next(), c.to_lowercase().nth(1)) { (Some(l), None) => l, _ => c }),
            named => named,
        };
        Self { key, modifiers: modifiers.intersection(Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT | Modifiers::LOGO) }
    }
    pub fn char(c: char, modifiers: Modifiers) -> Self { Self::new(ChordKey::Char(c), modifiers) }
    pub fn named(key: Named, modifiers: Modifiers) -> Self { Self::new(ChordKey::Named(key), modifiers) }
    pub fn from_event(event: &keyboard::Event) -> Option<Self> {
        let keyboard::Event::KeyPressed { key, physical_key, modifiers, .. } = event else { return None };
        let k = match key {
            keyboard::Key::Named(Named::Shift | Named::Control | Named::Alt | Named::AltGraph | Named::Super | Named::Meta | Named::Hyper) | keyboard::Key::Unidentified => return None,
            keyboard::Key::Named(named) => ChordKey::Named(*named),
            keyboard::Key::Character(text) => ChordKey::Char(key.to_latin(*physical_key).or_else(|| text.chars().next())?),
        };
        Some(Self::new(k, *modifiers))
    }
    pub fn label(&self, platform: Platform) -> String {
        let pick = |word: &'static str, glyph: &'static str| if platform == Platform::MacOs { glyph } else { word };
        let mut out: String = MODIFIERS.iter().filter(|(m, ..)| self.modifiers.contains(*m)).map(|&(_, w, g)| pick(w, g)).collect();
        match self.key {
            ChordKey::Char(c) => out.extend(c.to_uppercase()),
            ChordKey::Named(named) => match NAMED.iter().find(|(n, ..)| *n == named) {
                Some(&(_, w, g)) => out.push_str(pick(w, g)),
                None => out.push_str(&format!("{named:?}")),
            },
        }
        out
    }
}

pub(crate) fn parse_key_with(s: &str, primary: Modifiers) -> Option<Key> {
    let mut parts = s.split('+').map(str::trim);
    let key = parts.next_back()?;
    let mut modifiers = Modifiers::empty();
    for part in parts {
        modifiers |= match part.to_ascii_lowercase().as_str() {
            "ctrl" => Modifiers::CTRL,
            "shift" => Modifiers::SHIFT,
            "alt" => Modifiers::ALT,
            "cmd" | "super" | "logo" => Modifiers::LOGO,
            "primary" => primary,
            _ => return None,
        };
    }
    Some((parse_key_part(key)?, modifiers))
}
/// Parses a shortcut like `ctrl+shift+r` for the current platform, so `primary`
/// (or `cmd`/`super`/`logo`) resolves to the platform's primary modifier.
pub fn parse_key(s: &str) -> Option<Key> {
    parse_key_with(s, Platform::current().primary())
}

fn parse_key_part(s: &str) -> Option<ChordKey> {
    let named = match s.to_ascii_lowercase().as_str() {
        "enter" => Named::Enter,
        "tab" => Named::Tab,
        "space" => Named::Space,
        "escape" => Named::Escape,
        "backspace" => Named::Backspace,
        "delete" => Named::Delete,
        "up" => Named::ArrowUp,
        "down" => Named::ArrowDown,
        "left" => Named::ArrowLeft,
        "right" => Named::ArrowRight,
        "home" => Named::Home,
        "end" => Named::End,
        "pageup" => Named::PageUp,
        "pagedown" => Named::PageDown,
        "f1" => Named::F1,
        "f2" => Named::F2,
        "f3" => Named::F3,
        "f4" => Named::F4,
        "f5" => Named::F5,
        "f6" => Named::F6,
        "f7" => Named::F7,
        "f8" => Named::F8,
        "f9" => Named::F9,
        "f10" => Named::F10,
        "f11" => Named::F11,
        "f12" => Named::F12,
        _ => return s.chars().next().filter(|_| s.chars().count() == 1).map(ChordKey::Char),
    };
    Some(ChordKey::Named(named))
}

#[derive(Debug, Clone)]
pub struct Keymap { platform: Platform, bindings: Vec<(Chord, CommandId)> }

impl Keymap {
    pub fn new(platform: Platform, bindings: impl IntoIterator<Item = (CommandId, Key)>) -> Self {
        let primary = platform.primary();
        let chord = |(key, m): Key| Chord::new(key, if m.contains(PRIMARY) { m.difference(PRIMARY) | primary } else { m });
        Self { platform, bindings: bindings.into_iter().map(|(id, key)| (chord(key), id)).collect() }
    }
    pub fn platform(&self) -> Platform { self.platform }
    pub fn resolve(&self, event: &keyboard::Event) -> Option<&CommandId> {
        if let keyboard::Event::KeyPressed { repeat: true, .. } = event { return None }
        let chord = Chord::from_event(event)?;
        self.bindings.iter().find(|(c, _)| *c == chord).map(|(_, id)| id)
    }
    pub fn chord_for(&self, command: &CommandId) -> Option<Chord> { self.bindings.iter().find(|(_, id)| id == command).map(|(chord, _)| *chord) }
    /// The live bindings in order; `resolve` and `chord_for` keep the first.
    pub fn bindings(&self) -> impl Iterator<Item = &(Chord, CommandId)> { self.bindings.iter() }
    /// Binds `id` to `chord` without deduplication or primary rewriting.
    pub fn bind_raw(&mut self, chord: Chord, id: CommandId) { self.bindings.push((chord, id)) }
}

#[cfg(test)]
mod tests {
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
    }
    #[test]
    fn parse_key_delegates_to_current_platform_primary() {
        let primary = Platform::current().primary();
        assert_eq!(parse_key("primary+r"), Some((ChordKey::Char('r'), primary)));
        assert_eq!(parse_key("cmd+r"), Some((ChordKey::Char('r'), Modifiers::LOGO)));
        assert_eq!(parse_key("ctrl+shift+r"), Some((ChordKey::Char('r'), Modifiers::CTRL | Modifiers::SHIFT)));
        assert_eq!(parse_key(""), None);
    }
}
