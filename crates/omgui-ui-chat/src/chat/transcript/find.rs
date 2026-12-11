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

pub(super) struct Find {
    pub open: bool,
    input_id: widget::Id,
    query: String,
    needle: String,
    matches: Vec<NodeId>,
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
        self.needle = query.to_lowercase();
        self.query = query;
        self.clear_matches();
        if self.searching() {
            self.matches.extend(matching_rows(items, dom, &self.needle));
            self.select(0);
        }
    }

    pub fn searching(&self) -> bool { !self.needle.is_empty() }
    pub fn selected(&self) -> Option<NodeId> { self.current.map(|i| self.matches[i]) }

    // Preserve both the stable key and a fallback ordinal across a full reload.
    pub fn clear_matches(&mut self) -> Option<(usize, NodeId)> {
        let selection = self.current.zip(self.selected());
        self.matches.clear();
        self.current = None;
        selection
    }

    pub fn reselect(&mut self, selection: Option<(usize, NodeId)>) {
        if let Some((ordinal, key)) = selection {
            self.select(self.matches.iter().position(|&id| id == key).unwrap_or(ordinal));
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
        let start = self.matches.partition_point(|key| pos[key] < range.start);
        let end = start + self.matches[start..].partition_point(|key| pos[key] < range.end);
        let count = self.matches.len() - (end - start);
        if start == end && replacement.is_empty() { return }
        let selected = self.selected();
        let mut ordinal_in_replacement = None;
        drop(self.matches.splice(start..end, matching_rows(replacement, dom, &self.needle).enumerate().map(|(i, key)| {
            if Some(key) == selected { ordinal_in_replacement = Some(start + i); }
            key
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

fn matching_rows<'a>(items: &'a [Item], dom: &'a Dom, needle: &'a str) -> impl Iterator<Item = NodeId> + 'a {
    items.iter()
        .filter(|item| matches!(item.kind, ItemKind::User | ItemKind::Assistant | ItemKind::System))
        .filter_map(|item| dom.get(item.key))
        .filter(move |node| {
            let body = &node.text;
            if body.is_ascii() && needle.is_ascii() {
                body.as_bytes().windows(needle.len()).any(|word| word.eq_ignore_ascii_case(needle.as_bytes()))
            } else {
                body.to_lowercase().contains(needle)
            }
        })
        .map(|node| node.id)
}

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
