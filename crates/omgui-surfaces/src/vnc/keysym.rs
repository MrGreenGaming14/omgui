pub(crate) const SHIFT_L: u32 = 0xffe1;
pub(crate) const CONTROL_L: u32 = 0xffe3;
pub(crate) const ALT_L: u32 = 0xffe9;
pub(crate) const SUPER_L: u32 = 0xffeb;
pub(crate) const RETURN: u32 = 0xff0d;
pub(crate) const TAB: u32 = 0xff09;
pub(crate) const BACKSPACE: u32 = 0xff08;

#[rustfmt::skip]
const NAMED: &[(&str, u32)] = &[
    ("Backspace", BACKSPACE), ("Tab", TAB), ("Clear", 0xff0b), ("Enter", RETURN), ("Pause", 0xff13),
    ("ScrollLock", 0xff14), ("Escape", 0xff1b), ("Home", 0xff50), ("ArrowLeft", 0xff51), ("ArrowUp", 0xff52),
    ("ArrowRight", 0xff53), ("ArrowDown", 0xff54), ("PageUp", 0xff55), ("PageDown", 0xff56), ("End", 0xff57),
    ("Select", 0xff60), ("PrintScreen", 0xff61), ("Execute", 0xff62), ("Insert", 0xff63), ("Undo", 0xff65),
    ("Redo", 0xff66), ("ContextMenu", 0xff67), ("Find", 0xff68), ("Cancel", 0xff69), ("Help", 0xff6a),
    ("NumLock", 0xff7f), ("CapsLock", 0xffe5), ("AltGraph", 0xfe03), ("Delete", 0xffff),
];

const MODIFIERS: &[(&str, u32, u32)] = &[
    ("Shift", SHIFT_L, 0xffe2),
    ("Control", CONTROL_L, 0xffe4),
    ("Alt", ALT_L, 0xffea),
    ("Meta", SUPER_L, 0xffec),
];

#[rustfmt::skip]
const KEYPAD: &[(&str, u32)] = &[
    ("Enter", 0xff8d), ("*", 0xffaa), ("+", 0xffab), (",", 0xffac), ("-", 0xffad), (".", 0xffae), ("/", 0xffaf), ("=", 0xffbd),
];

const F1: u32 = 0xffbe;

pub(crate) fn keysym(key: &str, code: &str) -> Option<u32> {
    if code.starts_with("Numpad") {
        if let Some(&(_, sym)) = KEYPAD.iter().find(|(k, _)| *k == key) {
            return Some(sym);
        }
        if let [digit @ b'0'..=b'9'] = key.as_bytes() {
            return Some(0xffb0 + u32::from(digit - b'0'));
        }
    }
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return char_keysym(c);
    }
    if let Some(&(_, sym)) = NAMED.iter().find(|(k, _)| *k == key) {
        return Some(sym);
    }
    if let Some(&(_, left, right)) = MODIFIERS.iter().find(|(k, _, _)| *k == key) {
        return Some(if code.ends_with("Right") { right } else { left });
    }
    let n: u32 = key.strip_prefix('F')?.parse().ok()?;
    (1..=35).contains(&n).then(|| F1 + n - 1)
}

pub(crate) fn char_keysym(c: char) -> Option<u32> {
    let cp = u32::from(c);
    match c {
        '\n' | '\r' => Some(RETURN),
        '\t' => Some(TAB),
        '\u{8}' => Some(BACKSPACE),
        ' '..='~' | '\u{a0}'..='\u{ff}' => Some(cp),
        _ if c.is_control() => None,
        _ => Some(0x0100_0000 + cp),
    }
}

pub(crate) fn is_modifier(key: &str) -> bool {
    MODIFIERS.iter().any(|(k, _, _)| *k == key)
}

#[cfg(test)]
mod tests;

