use super::{Item, ItemKind, Message};
use iced::advanced::widget::{Operation, Tree, operation as widget_operation, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, renderer};
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::widget::{self, TextInput, container, operation, row, text};
use iced::{Element, Event, Fill, Length, Rectangle, Renderer, Size, Task, Theme, mouse};
use omgui_core::{Dom, NodeId};
use omgui_ui_kit::icons::{Icon, tinted};
use omgui_ui_kit::style::{self as kit, Surface, Tone};
use omgui_ui_kit::theme::{SpaceRole as Sp, TextRole as T, pad_y, sp};
use omgui_ui_kit::widgets::{icon_button, input_bare, label};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub enum FindMessage {
    Open,
    QueryChanged(String),
    Next,
    Previous,
    Close,
}

/// A half-open UTF-8 byte range in the source body of `key`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Occurrence {
    pub key: NodeId,
    pub start: usize,
    pub end: usize,
}

pub(super) struct Find {
    pub open: bool,
    input_id: widget::Id,
    query: String,
    needle: String,
    matches: Vec<Occurrence>,
    current: Option<usize>,
}

impl Default for Find {
    fn default() -> Self {
        Self { open: false, input_id: widget::Id::unique(), query: String::new(), needle: String::new(), matches: Vec::new(), current: None }
    }
}

impl Find {
    pub fn focus(&self) -> Task<Message> { operation::focus(self.input_id.clone()) }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.needle.clear();
        self.clear_matches();
    }

    pub fn query(&mut self, query: String, items: &[Item], dom: &Dom) {
        self.needle = fold_for_search(&query);
        self.query = query;
        self.clear_matches();
        if self.searching() {
            self.matches.extend(matching_occurrences(items, dom, &self.needle));
            self.select(0);
        }
    }

    pub fn searching(&self) -> bool { !self.needle.is_empty() }
    pub fn selected(&self) -> Option<NodeId> { self.selected_occurrence().map(|occurrence| occurrence.key) }
    pub fn selected_occurrence(&self) -> Option<Occurrence> { self.current.map(|i| self.matches[i]) }

    // Preserve both the body span and a fallback ordinal across a full reload.
    pub fn clear_matches(&mut self) -> Option<(usize, Occurrence)> {
        let selection = self.current.zip(self.selected_occurrence());
        self.matches.clear();
        self.current = None;
        selection
    }

    pub fn reselect(&mut self, selection: Option<(usize, Occurrence)>) {
        if let Some((ordinal, occurrence)) = selection {
            self.select(self.matches.iter().position(|&matched| matched == occurrence).unwrap_or(ordinal));
        }
    }

    fn select(&mut self, ordinal: usize) {
        self.current = self.matches.len().checked_sub(1).map(|last| ordinal.min(last));
    }

    pub fn step(&mut self, forward: bool) {
        if let Some(i) = self.current {
            let n = self.matches.len();
            self.current = Some(if forward { (i + 1) % n } else { i.checked_sub(1).unwrap_or(n - 1) });
        }
    }

    /// Update only the affected span. `pos` still describes the old row order,
    /// and `replacement` is already ordered as it will appear in the transcript.
    pub fn replace_rows(&mut self, range: Range<usize>, replacement: &[Item], pos: &HashMap<NodeId, usize>, dom: &Dom) {
        if !self.searching() { return }
        let start = self.matches.partition_point(|occurrence| pos[&occurrence.key] < range.start);
        let end = start + self.matches[start..].partition_point(|occurrence| pos[&occurrence.key] < range.end);
        let count = self.matches.len() - (end - start);
        if start == end && replacement.is_empty() { return }
        let selected = self.selected_occurrence();
        let mut ordinal_in_replacement = None;
        drop(self.matches.splice(start..end, matching_occurrences(replacement, dom, &self.needle).enumerate().map(|(i, occurrence)| {
            if Some(occurrence) == selected { ordinal_in_replacement = Some(start + i); }
            occurrence
        })));
        let ordinal = match self.current {
            Some(i) if i < start => i,
            Some(i) if i >= end => i - (end - start) + (self.matches.len() - count),
            Some(i) => ordinal_in_replacement.unwrap_or(i),
            None => 0,
        };
        self.select(ordinal);
    }

    fn status(&self) -> String {
        match self.current {
            Some(i) => format!("{} of {}", i + 1, self.matches.len()),
            None if self.searching() => "No matches".into(),
            None => String::new(),
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let input = input_bare("Find in transcript", &self.query, T::Body, pad_y(Sp::S))
            .id(self.input_id.clone()).width(Fill).on_input(|query| Message::Find(FindMessage::QueryChanged(query)));
        let has_match = self.current.is_some();
        let bar = row![
            tinted(Icon::Search, T::Body, Tone::Muted),
            Element::new(Keys(input)),
            label(self.status(), T::Caption, Tone::Muted).wrapping(text::Wrapping::None),
            icon_button(Icon::ChevronUp, "Previous match", has_match.then_some(Message::Find(FindMessage::Previous))),
            icon_button(Icon::ChevronDown, "Next match", has_match.then_some(Message::Find(FindMessage::Next))),
            icon_button(Icon::X, "Close transcript search", Some(Message::Find(FindMessage::Close))),
        ].spacing(sp(Sp::S)).align_y(iced::Center);
        container(bar).width(Fill).padding([sp(Sp::Xs), sp(Sp::M)]).style(kit::container(Surface::Raised)).into()
    }
}

fn matching_occurrences<'a>(items: &'a [Item], dom: &'a Dom, needle: &'a str) -> impl Iterator<Item = Occurrence> + 'a {
    items.iter()
        .filter(|item| matches!(item.kind, ItemKind::User | ItemKind::Assistant | ItemKind::System))
        .filter_map(|item| dom.get(item.key))
        .flat_map(move |node| matching_ranges(&node.text, needle).map(move |Range { start, end }| Occurrence { key: node.id, start, end }))
}

fn matching_ranges<'a>(body: &'a str, needle: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
    let folded = (!body.is_ascii()).then(|| fold_for_search(body));
    let ascii = folded.is_none() && needle.is_ascii();
    let mut source = body.char_indices();
    let mut offset = 0;
    std::iter::from_fn(move || {
        if ascii {
            let start = offset + body.as_bytes()[offset..].windows(needle.len())
                .position(|word| word.eq_ignore_ascii_case(needle.as_bytes()))?;
            offset = start + needle.len();
            return Some(start..offset);
        }

        let folded = folded.as_deref()?;
        let start = offset + folded[offset..].find(needle)?;
        let end = start + needle.len();
        // Project to whole source characters using the same fold as the search.
        let source_start = source.by_ref().find_map(|(index, ch)| {
            offset += folded_width(ch);
            (offset > start).then_some(index)
        })?;
        while offset < end {
            offset += folded_width(source.next()?.1);
        }
        // Resume after the whole source span even if it ended in an expansion.
        Some(source_start..source.offset())
    })
}

fn fold_for_search(text: &str) -> String { text.chars().flat_map(fold_char).collect() }

fn fold_char(ch: char) -> std::char::ToLowercase {
    // Lowercase each character independently, treating both sigmas alike.
    (if ch == 'ς' { 'σ' } else { ch }).to_lowercase()
}

fn folded_width(ch: char) -> usize { fold_char(ch).map(char::len_utf8).sum() }

pub(super) fn selected_row(theme: &Theme) -> container::Style {
    container::Style { border: iced::Border { color: Tone::Accent.color(theme), width: 1.0, radius: 4.0.into() }, ..Default::default() }
}

/// Intercept find keys before the focused text field or the application's
/// global shortcuts see them. Other fields still handle their own keys.
struct Keys<'a>(TextInput<'a, Message>);

impl Widget<Message, Theme, Renderer> for Keys<'_> {
    fn tag(&self) -> tree::Tag { self.0.tag() }
    fn state(&self) -> tree::State { self.0.state() }
    fn size(&self) -> Size<Length> { Widget::size(&self.0) }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        Widget::layout(&mut self.0, tree, renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.0.operate(tree, layout, renderer, operation);
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        if let Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(key), modifiers, repeat, .. }) = event {
            let action = match (*key, *modifiers) {
                (Named::Escape, Modifiers::NONE | Modifiers::SHIFT) => Some(FindMessage::Close),
                (Named::Enter, Modifiers::NONE) => Some(FindMessage::Next),
                (Named::Enter, Modifiers::SHIFT) => Some(FindMessage::Previous),
                _ => None,
            };
            if let Some(action) = action {
                let mut focused = widget_operation::focusable::find_focused();
                self.0.operate(tree, layout, renderer, &mut widget_operation::black_box(&mut focused));
                if matches!(focused.finish(), widget_operation::Outcome::Some(_)) {
                    if !*repeat || action != FindMessage::Close { shell.publish(Message::Find(action)); }
                    shell.capture_event();
                    return;
                }
            }
        }
        self.0.update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.0.mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        Widget::draw(&self.0, tree, renderer, theme, style, layout, cursor, viewport);
    }
}

#[cfg(test)]
mod tests {
    use super::{fold_for_search, matching_ranges};

    #[test]
    fn finds_repeated_non_overlapping_ascii_occurrences() {
        assert_eq!(matching_ranges("aAaAa aAaA", "aa").collect::<Vec<_>>(), [0..2, 2..4, 6..8, 8..10]);
    }

    #[test]
    fn projects_unicode_occurrences_to_non_overlapping_source_ranges() {
        assert_eq!(matching_ranges("aİİ", "i").collect::<Vec<_>>(), [1..3, 3..5]);
        assert_eq!(matching_ranges("İİİ", "\u{307}i").collect::<Vec<_>>(), [0..4]);
        assert_eq!(matching_ranges("ΟΣ οσ", &fold_for_search("ος")).collect::<Vec<_>>(), [0..4, 5..9]);
    }
}
