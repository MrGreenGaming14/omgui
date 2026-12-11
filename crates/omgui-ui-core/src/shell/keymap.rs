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
        Self::from_key(key, *physical_key, *modifiers)
    }
    fn from_key(key: &keyboard::Key, physical_key: keyboard::key::Physical, modifiers: Modifiers) -> Option<Self> {
        let k = match key {
            keyboard::Key::Named(Named::Shift | Named::Control | Named::Alt | Named::AltGraph | Named::Super | Named::Meta | Named::Hyper) | keyboard::Key::Unidentified => return None,
            keyboard::Key::Named(named) => ChordKey::Named(*named),
            keyboard::Key::Character(text) => ChordKey::Char(key.to_latin(physical_key).or_else(|| text.chars().next())?),
        };
        Some(Self::new(k, modifiers))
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

pub fn parse_key_with(s: &str, primary: Modifiers) -> Option<Key> {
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
        self.resolve_chord(Chord::from_event(event)?)
    }
    /// Looks up key parts before a widget decides whether to capture the event.
    pub fn resolve_key(&self, key: &keyboard::Key, physical_key: keyboard::key::Physical, modifiers: Modifiers) -> Option<&CommandId> {
        self.resolve_chord(Chord::from_key(key, physical_key, modifiers)?)
    }
    fn resolve_chord(&self, chord: Chord) -> Option<&CommandId> {
        self.bindings.iter().find(|(c, _)| *c == chord).map(|(_, id)| id)
    }
    pub fn chord_for(&self, command: &CommandId) -> Option<Chord> { self.bindings.iter().find(|(_, id)| id == command).map(|(chord, _)| *chord) }
    /// The live bindings in order; `resolve` and `chord_for` keep the first.
    pub fn bindings(&self) -> impl Iterator<Item = &(Chord, CommandId)> { self.bindings.iter() }
    /// Binds `id` to `chord` without deduplication or primary rewriting.
    pub fn bind_raw(&mut self, chord: Chord, id: CommandId) { self.bindings.push((chord, id)) }
}

#[cfg(test)]
mod tests;
