//! Keyboard shortcuts: chords bound to [`CommandId`]s, built from the command rows' keys.

use super::CommandId;
use iced::keyboard::{self, Modifiers, key::Named};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform { MacOs, Other }

impl Platform {
    pub const fn current() -> Self { if cfg!(target_os = "macos") { Self::MacOs } else { Self::Other } }
    /// Cmd on macOS, Ctrl elsewhere.
    pub const fn primary(self) -> Modifiers { if let Self::MacOs = self { Modifiers::LOGO } else { Modifiers::CTRL } }
}

/// The non-modifier key of a chord; characters are lowercase and latin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChordKey { Char(char), Named(Named) }

/// A default binding of a command row, with [`PRIMARY`] for the platform's primary modifier.
pub type Key = (ChordKey, Modifiers);

/// Stands for Cmd on macOS and Ctrl elsewhere in a [`Key`].
pub const PRIMARY: Modifiers = Modifiers::LOGO;

/// A key pressed with exactly these modifiers (only Ctrl, Alt, Shift and Logo count).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord { pub key: ChordKey, pub modifiers: Modifiers }

/// Modifier labels as `(modifier, word, macOS glyph)`, in display order.
const MODIFIERS: [(Modifiers, &str, &str); 4] = [(Modifiers::CTRL, "Ctrl+", "⌃"), (Modifiers::ALT, "Alt+", "⌥"), (Modifiers::SHIFT, "Shift+", "⇧"), (Modifiers::LOGO, "Super+", "⌘")];

/// Labels of named keys as `(key, word, macOS glyph)`; others use iced's name (`F5`, `Insert`).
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
    /// The chord of a key press, with non-latin characters mapped to the latin key at the same position.
    pub fn from_event(event: &keyboard::Event) -> Option<Self> {
        let keyboard::Event::KeyPressed { key, physical_key, modifiers, .. } = event else { return None };
        let k = match key {
            keyboard::Key::Named(Named::Shift | Named::Control | Named::Alt | Named::AltGraph | Named::Super | Named::Meta | Named::Hyper) | keyboard::Key::Unidentified => return None,
            keyboard::Key::Named(named) => ChordKey::Named(*named),
            keyboard::Key::Character(text) => ChordKey::Char(key.to_latin(*physical_key).or_else(|| text.chars().next())?),
        };
        Some(Self::new(k, *modifiers))
    }
    /// The hint shown next to a command: `Ctrl+K`, or `⌘K` on macOS.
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

#[derive(Debug, Clone)]
pub struct Keymap { platform: Platform, bindings: Vec<(Chord, CommandId)> }

impl Keymap {
    /// The keymap of `bindings` on `platform`.
    pub fn new(platform: Platform, bindings: impl IntoIterator<Item = (CommandId, Key)>) -> Self {
        let primary = platform.primary();
        let chord = |(key, m): Key| Chord::new(key, if m.contains(PRIMARY) { m.difference(PRIMARY) | primary } else { m });
        Self { platform, bindings: bindings.into_iter().map(|(id, key)| (chord(key), id)).collect() }
    }
    pub fn platform(&self) -> Platform { self.platform }
    /// The command a key event runs; repeats run nothing.
    pub fn resolve(&self, event: &keyboard::Event) -> Option<&CommandId> {
        if let keyboard::Event::KeyPressed { repeat: true, .. } = event { return None }
        let chord = Chord::from_event(event)?;
        self.bindings.iter().find(|(c, _)| *c == chord).map(|(_, id)| id)
    }
    /// The first chord bound to `command`.
    pub fn chord_for(&self, command: &CommandId) -> Option<Chord> { self.bindings.iter().find(|(_, id)| id == command).map(|(chord, _)| *chord) }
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
        let labels = [(hint(&mac, "palette.toggle"), "⌘K"), (hint(&linux, "palette.toggle"), "Ctrl+K"), (hint(&mac, "newline"), "⇧↩"), (Chord::named(Named::F5, Modifiers::ALT).label(Platform::Other), "Alt+F5")];
        for (got, want) in labels { assert_eq!(got, want) }
    }
}
