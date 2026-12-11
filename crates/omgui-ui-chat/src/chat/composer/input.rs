use super::Message;
use iced::keyboard::Key;
use iced::keyboard::key::Named;
use iced::widget::text_editor::{Binding, Cursor, KeyPress, Motion, Position, Status};
use omgui_contracts_harness::Attachment;
use omgui_ui_core::shell::keymap::Keymap;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub text: String,
    pub cursor: Cursor,
    pub mentions: Vec<String>,
}

impl Snapshot {
    pub fn rename_image(&mut self, old: &str, new: &str) {
        if !self.text.contains(old) { return }
        let adjust = |position: &mut Position| {
            let line = self.text.split('\n').nth(position.line).unwrap_or_default();
            // Work backwards so earlier matches still use their original byte offsets.
            for (start, _) in line.rmatch_indices(old) {
                if position.column >= start + old.len() {
                    position.column = position.column - old.len() + new.len();
                } else if position.column > start {
                    position.column = position.column.min(start + new.len() - 1);
                }
            }
        };
        adjust(&mut self.cursor.position);
        if let Some(selection) = &mut self.cursor.selection { adjust(selection); }
        self.text = self.text.replace(old, new);
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EditKind {
    Insert { whitespace: bool },
    Delete,
    Other,
}

#[derive(Debug, Default)]
pub struct History {
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    open: Option<EditKind>,
}

const UNDO_DEPTH: usize = 200;

impl History {
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        self.undo.iter().chain(&self.redo).map(|snapshot| snapshot.text.as_str())
    }

    pub fn rename_image(&mut self, old: &str, new: &str) {
        for snapshot in self.undo.iter_mut().chain(&mut self.redo) { snapshot.rename_image(old, new); }
    }

    pub fn continues(&self, kind: EditKind) -> bool {
        match (self.open, kind) {
            (Some(EditKind::Insert { whitespace: before }), EditKind::Insert { whitespace }) => !before || whitespace,
            (Some(EditKind::Delete), EditKind::Delete) => true,
            _ => false,
        }
    }

    pub fn begin(&mut self, kind: EditKind, before: Snapshot) {
        self.redo.clear();
        self.push_undo(before);
        self.open = (kind != EditKind::Other).then_some(kind);
    }

    fn push_undo(&mut self, s: Snapshot) {
        self.undo.push_back(s);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.pop_front();
        }
    }

    pub fn extend(&mut self, kind: EditKind) { self.open = Some(kind) }
    pub fn break_group(&mut self) { self.open = None }

    pub fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        self.open = None;
        let previous = self.undo.pop_back()?;
        self.redo.push(current);
        Some(previous)
    }

    pub fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        self.open = None;
        let next = self.redo.pop()?;
        self.push_undo(current);
        Some(next)
    }

    pub fn clear(&mut self) { *self = Self::default() }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PopupKind {
    Command,
    File,
    Model,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub kind: PopupKind,
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub query: String,
}

impl Trigger {
    pub fn same_anchor(&self, other: &Trigger) -> bool { (self.kind, self.line, self.start) == (other.kind, other.line, other.start) }
}

const MODEL_SLASH: &str = "/model";

pub fn detect(index: usize, line: &str, column: usize) -> Option<Trigger> {
    let column = column.min(line.len());
    let before = line.get(..column)?;
    let start = before.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
    let end = line[column..].find(char::is_whitespace).map_or(line.len(), |i| column + i);
    let word = line[start..].chars().next();
    if index == 0 && start == 0 && word == Some('/') {
        return Some(Trigger { kind: PopupKind::Command, line: index, start, end, query: before.get(1..)?.to_owned() });
    }
    if index == 0
        && column > start
        && let Some(rest) = line.strip_prefix(MODEL_SLASH)
        && let Some(space) = rest.chars().next().filter(|c| c.is_whitespace())
        && column >= MODEL_SLASH.len() + space.len_utf8()
    {
        return Some(Trigger { kind: PopupKind::Model, line: index, start, end, query: before.get(start..)?.to_owned() });
    }
    if word == Some('@') {
        return Some(Trigger { kind: PopupKind::File, line: index, start, end, query: before.get(start + 1..)?.to_owned() });
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Popup {
    pub trigger: Trigger,
    pub matches: Vec<(String, String)>,
    pub selected: usize,
}

impl Popup {
    pub fn step(&mut self, by: isize) {
        let n = self.matches.len() as isize;
        if n > 0 {
            self.selected = (self.selected as isize + by).rem_euclid(n) as usize;
        }
    }
}

pub fn resolve(text: &str, is_known: impl Fn(&str) -> bool) -> Vec<Attachment> {
    let mut out: Vec<Attachment> = Vec::new();
    for line in text.lines() {
        for range in super::highlight::mentions(line) {
            let token = &line[range.start + 1..range.end];
            let rest = &line[range.start + 1..];
            let word = &rest[..rest.find(char::is_whitespace).unwrap_or(rest.len())];
            let paths = match token.strip_prefix('"') {
                Some(quoted) => vec![&quoted[..quoted.len() - 1]],
                None if word.len() == token.len() => vec![token],
                None => vec![word, token],
            };
            for path in paths {
                if is_known(path) && !out.iter().any(|a| a.path.as_os_str() == path) {
                    out.push(Attachment { path: PathBuf::from(path), mime: omgui_util::text::mime_of(Path::new(path)).map(str::to_owned) });
                }
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedMessage {
    pub id: u64,
    pub text: String,
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Default)]
pub struct Queue {
    pub items: VecDeque<QueuedMessage>,
    next_id: u64,
}

impl Queue {
    pub fn push(&mut self, text: String, files: Vec<PathBuf>) {
        self.items.push_back(QueuedMessage { id: self.next_id, text, files });
        self.next_id += 1;
    }

    pub fn push_front(&mut self, text: String, files: Vec<PathBuf>) {
        self.items.push_front(QueuedMessage { id: self.next_id, text, files });
        self.next_id += 1;
    }

    pub fn edit(&mut self, id: u64, text: Option<String>) {
        let Some(at) = self.items.iter().position(|m| m.id == id) else { return };
        match text {
            Some(text) => self.items[at].text = text,
            None => drop(self.items.remove(at)),
        }
    }

    pub fn pop_sendable(&mut self) -> Option<QueuedMessage> { std::iter::from_fn(|| self.items.pop_front()).find(|m| !m.text.trim().is_empty()) }
}

#[derive(Copy, Clone, Debug, Default)]
pub struct KeyContext {
    pub popup_open: bool,
    pub composing: bool,
    pub busy: bool,
    pub scoped: bool,
    pub selection: bool,
    pub ghost: bool,
    /// The empty composer offers a predicted prompt.
    pub prediction: bool,
    /// The draft is one of several predicted prompts, and Tab swaps in the next.
    pub alternative: bool,
}

pub(super) fn bind(
    press: KeyPress, ctx: KeyContext, keymap: &Keymap, own: impl Fn(Message) -> omgui_ui_core::app::Message,
) -> Option<Binding<omgui_ui_core::app::Message>> {
    if !matches!(press.status, Status::Focused { .. }) {
        return None;
    }
    let named = match press.key.as_ref() {
        Key::Named(named) => Some(named),
        _ => None,
    };
    if ctx.composing && matches!(named, Some(Named::Enter | Named::Escape | Named::Tab | Named::ArrowUp | Named::ArrowDown)) {
        return None;
    }
    let m = press.modifiers;
    if m.command() {
        match press.key.to_latin(press.physical_key) {
            Some('l') if ctx.scoped && !m.shift() && !m.alt() => return Some(Binding::Custom(own(Message::Focus))),
            Some('z') if m.shift() => return Some(Binding::Custom(own(Message::Redo))),
            Some('z') => return Some(Binding::Custom(own(Message::Undo))),
            Some('y') => return Some(Binding::Custom(own(Message::Redo))),
            Some('v') => return Some(Binding::Sequence(vec![Binding::Paste, Binding::Custom(own(Message::PasteImage))])),
            Some('c' | 'x' | 'a') => {}
            Some(_) if !(cfg!(windows) && m.alt()) => return None,
            _ => {}
        }
    }
    let message = match named {
        Some(Named::Enter) if m.shift() => return Some(Binding::Enter),
        Some(Named::Enter) if ctx.popup_open => Message::PopupAccept(None),
        Some(Named::Enter) => Message::Submit,
        Some(Named::Tab) if ctx.popup_open && !m.shift() => Message::PopupAccept(None),
        Some(Named::Tab) if ctx.ghost && m.is_empty() => Message::GhostAccept,
        Some(Named::Tab | Named::ArrowRight) if ctx.prediction && m.is_empty() => Message::GhostAccept,
        Some(Named::Tab) if ctx.alternative && m.is_empty() => Message::GhostAccept,
        Some(Named::ArrowUp) if ctx.popup_open => Message::PopupStep(-1),
        Some(Named::ArrowDown) if ctx.popup_open => Message::PopupStep(1),
        Some(Named::Escape) if ctx.popup_open => Message::PopupClose,
        Some(Named::Escape) if ctx.ghost || ctx.prediction => Message::GhostDismiss,
        Some(Named::Escape) if (ctx.busy || ctx.scoped) && m.is_empty() => Message::Interrupt,
        Some(Named::Backspace | Named::Delete) if ctx.selection && (m.jump() || m.macos_command()) => {
            return Some(if named == Some(Named::Backspace) { Binding::Backspace } else { Binding::Delete });
        }
        Some(Named::Backspace) if m.macos_command() => return Some(Binding::Sequence(vec![Binding::Select(Motion::Home), Binding::Backspace])),
        Some(Named::Backspace) if m.jump() => return Some(Binding::Sequence(vec![Binding::Select(Motion::WordLeft), Binding::Backspace])),
        Some(Named::Delete) if m.jump() => return Some(Binding::Sequence(vec![Binding::Select(Motion::WordRight), Binding::Delete])),
        _ => {
            // These workspace shortcuts take precedence over the default editor
            // binding, but still go through the shell's ignored-key routing.
            if !m.is_empty() && keymap.resolve_key(&press.key, press.physical_key, m).is_some_and(|id| {
                matches!(id.as_str(), "panel.agents" | "project.tab.next" | "project.tab.previous")
            }) {
                return None;
            }
            return Binding::from_key_press(press);
        }
    };
    Some(Binding::Custom(own(message)))
}
