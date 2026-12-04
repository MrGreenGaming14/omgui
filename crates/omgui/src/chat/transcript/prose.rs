use super::math;
use super::rows::copy_button;
use super::selection::Group;
use super::Message;
use iced::alignment::Vertical;
use iced::widget::markdown::{self, Bullet, HeadingLevel, Item, Settings, Text};
use iced::widget::text::LineHeight;
use iced::widget::{checkbox, column, container, row, scrollable, space, span};
use iced::{Color, Element, Fill, Padding};
use crate::kit::style::{self as kit, Surface, Tone};
use crate::kit::theme::{LineRole, SpaceRole as Sp, TextRole as T, TokenSet, generation, line, pad_x, sp, syntax_color, tokens};
use crate::kit::widgets::label;
use std::cell::Cell;
use std::fmt::Write as _;

#[derive(Debug, Default)]
pub struct Streamed {
    content: markdown::Content,
    math: bool,
    pub fed: usize,
    pub lines: usize,
}

impl Streamed {
    pub(crate) fn new(text: &str) -> Self {
        let transformed = math::preprocess(text);
        let (math, src) = match transformed.as_deref() {
            Some(t) => (true, t),
            None => (false, text),
        };
        Self {
            content: markdown::Content::parse(&hard_breaks(src)),
            math,
            fed: text.len(),
            lines: text.bytes().filter(|&b| b == b'\n').count(),
        }
    }

    fn push(&mut self, chunk: &str) {
        self.content.push_str(&hard_breaks(chunk));
        self.fed += chunk.len();
        self.lines += chunk.bytes().filter(|b| *b == b'\n').count();
    }

    pub(crate) fn append(&mut self, text: &str, chunk: &str) {
        let incremental = !self.math && !chunk.contains('$') && self.fed + chunk.len() == text.len() && text.ends_with(chunk);
        if incremental { self.push(chunk) } else { *self = Self::new(text) }
    }

    pub(crate) fn items(&self) -> &[Item] { self.content.items() }
}

pub(crate) fn hard_breaks(text: &str) -> String {
    let mut result = String::with_capacity(text.len() + 2 * text.bytes().filter(|&b| b == b'\n').count());
    for line in text.split_inclusive('\n') {
        if let Some(content) = line.strip_suffix('\n') {
            result.push_str(content.strip_suffix('\r').unwrap_or(content));
            result.push_str("  \n");
        } else {
            result.push_str(line);
        }
    }
    result
}

fn code_text(code: &str) -> String {
    let mut result = String::with_capacity(code.len());
    for line in code.split_inclusive('\n') {
        if let Some(content) = line.strip_suffix("  \n") {
            result.push_str(content);
            result.push('\n');
        } else if line == " \n" {
            result.push('\n');
        } else {
            result.push_str(line);
        }
    }
    result
}

#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub markdown: Settings,
    pub text_color: Color,
    pub generation: u64,
}

impl Look {
    pub(crate) fn new(t: &TokenSet) -> Self {
        Self { markdown: kit::markdown(t), text_color: t.color(crate::kit::theme::ColorRole::Text), generation: generation() }
    }
}

/// Renders assistant markdown; with a `root`, file references inside it become links.
pub(crate) fn view<'a>(streamed: &'a Streamed, source: &'a str, look: Look, root: Option<&'a std::path::Path>) -> Element<'a, Message> {
    let selection = Group::default();
    let prose = Prose { selection: selection.clone(), source, code_index: Cell::new(0), text_color: look.text_color, root };
    selection.wrap(markdown::view_with(streamed.items(), look.markdown, &prose))
}

struct Prose<'a> {
    selection: Group,
    source: &'a str,
    code_index: Cell<usize>,
    text_color: Color,
    root: Option<&'a std::path::Path>,
}

fn take_code(items: impl IntoIterator<Item = Item>, index: &mut usize) -> Option<String> {
    for item in items {
        match item {
            Item::CodeBlock { code, .. } => {
                if *index == 0 { return Some(code); }
                *index -= 1;
            }
            Item::List { bullets, .. } => {
                for bullet in bullets {
                    let items = match bullet {
                        Bullet::Point { items } | Bullet::Task { items, .. } => items,
                    };
                    if let Some(code) = take_code(items, index) { return Some(code); }
                }
            }
            Item::Quote(items) => {
                if let Some(code) = take_code(items, index) { return Some(code); }
            }
            _ => {}
        }
    }
    None
}

impl<'a> Prose<'a> {
    fn inline_text(&self, settings: Settings, text: &Text, size: iced::Pixels, line_height: LineHeight) -> Element<'a, Message> {
        let spans = text.spans(settings.style);
        let spans = match self.root {
            Some(root) => super::links::link_spans(&spans, root, settings.style.link_color),
            None => spans.to_vec(),
        };
        let is_math = |s: &iced::widget::text::Span<'_, _>| s.highlight.is_some() && s.text.starts_with(math::INLINE_SENTINEL);
        if !spans.iter().any(is_math) {
            let spans = spans.iter().cloned().map(|s| if s.highlight.is_some() { s.size(settings.code_size) } else { s }).collect();
            return self.selection.text(spans, size, line_height, settings.style.font);
        }
        let mut parts: Vec<Element<'a, Message>> = Vec::new();
        let mut run = Vec::new();
        for s in spans.iter() {
            if let Some(tex) = s.highlight.and_then(|_| s.text.strip_prefix(math::INLINE_SENTINEL)) {
                if !run.is_empty() {
                    parts.push(self.selection.text(std::mem::take(&mut run), size, line_height, settings.style.font));
                }
                parts.push(math::view_inline(tex, size.0, self.text_color));
            } else {
                let span = s.clone();
                run.push(if span.highlight.is_some() { span.size(settings.code_size) } else { span });
            }
        }
        if !run.is_empty() {
            parts.push(self.selection.text(run, size, line_height, settings.style.font));
        }
        row(parts).align_y(Vertical::Center).wrap().into()
    }
}

impl<'a> markdown::Viewer<'a, Message> for Prose<'a> {
    fn on_link_click(url: markdown::Uri) -> Message { Message::Link(url) }

    fn paragraph(&self, settings: Settings, text: &Text) -> Element<'a, Message> {
        self.inline_text(settings, text, settings.text_size, line(LineRole::Prose).into())
    }

    fn heading(&self, settings: Settings, level: &'a HeadingLevel, text: &'a Text, index: usize) -> Element<'a, Message> {
        let size = match level {
            HeadingLevel::H1 => settings.h1_size,
            HeadingLevel::H2 => settings.h2_size,
            HeadingLevel::H3 => settings.h3_size,
            HeadingLevel::H4 => settings.h4_size,
            HeadingLevel::H5 => settings.h5_size,
            HeadingLevel::H6 => settings.h6_size,
        };
        let heading = self.inline_text(settings, text, size, LineHeight::default());
        container(heading).padding(Padding::ZERO.top(if index == 0 { 0.0 } else { settings.text_size.0 / 2.0 })).into()
    }
    fn unordered_list(&self, settings: Settings, bullets: &'a [Bullet]) -> Element<'a, Message> {
        let line = settings.text_size.0 * crate::kit::theme::line(LineRole::Prose);
        let inner = Settings { spacing: settings.spacing * 0.5, ..settings };
        column(bullets.iter().map(|bullet| {
            let (mark, items): (Element<'a, Message>, _) = match bullet {
                Bullet::Point { items } => {
                    let dot = label("•", T::Body, Tone::Muted).size(settings.text_size * 0.75).line_height(LineHeight::Absolute(line.into()));
                    (dot.align_y(Vertical::Center).into(), items)
                }
                Bullet::Task { items, done } => (container(checkbox(*done).size(settings.text_size)).center_y(line).into(), items),
            };
            row![mark, markdown::view_with(items, inner, self)].spacing(sp(Sp::S)).into()
        })).spacing(settings.spacing * 0.25).padding(pad_x(Sp::S)).into()
    }

    fn code_block(&self, settings: Settings, language: Option<&'a str>, code: &'a str, lines: &'a [Text]) -> Element<'a, Message> {
        if language == Some("math") {
            return math::view_display(code_text(code).trim(), settings.text_size.0, self.text_color);
        }
        let plain = code_text(code);
        let plain = plain.strip_suffix('\n').unwrap_or(&plain);
        let (mut numbers, mut spans) = (String::new(), Vec::new());
        let t = tokens();
        for (index, line) in plain.split('\n').enumerate() {
            if index > 0 { numbers.push('\n'); spans.push(span("\n")); }
            write!(numbers, "{}", index + 1).unwrap();
            let mut rest = line;
            if let Some(styled) = lines.get(index) {
                for token in styled.spans(settings.style).iter() {
                    let len = rest.len().min(token.text.len());
                    if len == 0 || rest.as_bytes()[..len] != token.text.as_bytes()[..len] { break; }
                    let mut token = token.clone();
                    token.text.to_mut().truncate(len);
                    if let Some(font) = &mut token.font { font.family = settings.style.code_block_font.family; }
                    token.color = token.color.map(|color| syntax_color(color, &t));
                    rest = &rest[len..];
                    spans.push(token);
                }
            }
            if !rest.is_empty() { spans.push(span(rest.to_owned())); }
        }
        let numbers = label(numbers, T::Mono, Tone::Muted).size(settings.code_size).align_x(iced::Right);
        let content = self.selection.text(spans, settings.code_size, LineHeight::default(), settings.style.code_block_font);
        let rail = sp(Sp::Xs);
        let bar = scrollable::Scrollbar::default().width(rail).scroller_width(rail).spacing(rail);
        let body = row![numbers, scrollable(content).direction(scrollable::Direction::Horizontal(bar)).style(kit::scrollbar_iced)].spacing(sp(Sp::M)).padding(kit::surface_padding(Surface::Well, sp(Sp::M)));
        let index = self.code_index.get();
        self.code_index.set(index + 1);
        let source = self.source;
        let copy = copy_button("Copy code block", move || {
            let mut index = index;
            take_code(markdown::parse(source), &mut index).unwrap_or_else(|| code_text(code))
        });
        let header = row![label(language.unwrap_or("text"), T::Caption, Tone::Muted), space::horizontal(), copy].align_y(Vertical::Center).padding(pad_x(Sp::S));
        container(column![header, body]).width(Fill).style(kit::container(Surface::Well)).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::{Event, Point, Size, keyboard, mouse};

    #[test]
    fn code_selection_and_copy_exclude_line_numbers() {
        let raw = "fn main() {\n    let café = \"🦀 Unicode and trailing spaces remain intact while this long string makes the code block scroll horizontally beside its fixed gutter\";  \n\n    println!(\"{café}\");\n}\n";
        let look = Look::new(&crate::kit::theme::builtin_tokens(crate::kit::theme::Variant::Dark));
        for (language, source, raw) in [
            ("rust", format!("```rust\n{raw}"), raw),
            ("rust", format!("```rust\n{raw}```"), raw),
            ("unknown", format!("```unknown\n{raw}```"), raw),
            ("", format!("```\n{raw}```"), raw),
            ("go", "- x\n  ```go\n  func main() {\n\té()\n  }\n  ```".into(), "func main() {\n  é()\n}\n"),
        ] {
            let mut streamed = Streamed::default();
            for (index, ch) in source.char_indices() { streamed.push(&source[index..index + ch.len_utf8()]); }
            for target in ["gutter", "code", "last line"] {
                let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), Size::new(640.0, 480.0), view(&streamed, &source, look, None));
                ui.find(if language.is_empty() { "text" } else { language }).unwrap();
                let bounds = ui.find(|candidate: iced_test::selector::Candidate<'_>| match candidate {
                    iced_test::selector::Candidate::Text { bounds, content, .. }
                        if content.starts_with(if target == "gutter" { "1\n2\n3" } else { "f" }) => Some(bounds),
                    _ => None,
                }).unwrap();
                let y = if target == "last line" { bounds.y + bounds.height - 1.0 } else { bounds.y + 1.0 };
                ui.point_at(Point::new(bounds.x + 1.0, y));
                ui.simulate([Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
                let end = if target == "last line" { Point::new(bounds.x + 20.0, y) } else { Point::new(bounds.x + bounds.width - 1.0, bounds.y + bounds.height - 1.0) };
                ui.point_at(end);
                ui.simulate([
                    Event::Mouse(mouse::Event::CursorMoved { position: end }),
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                    Event::Keyboard(keyboard::Event::KeyPressed {
                        key: keyboard::Key::Character("c".into()), modified_key: keyboard::Key::Character("c".into()),
                        physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
                        location: keyboard::Location::Standard, modifiers: keyboard::Modifiers::COMMAND, repeat: false, text: None,
                    }),
                ]);
                ui.click("Copy code block").unwrap();
                let copied: Vec<_> = ui.into_messages().filter_map(|message| if let Message::Copy(text) = message { Some(text) } else { None }).collect();
                let expected = match target { "gutter" => vec![raw], "last line" => vec!["}", raw], _ => vec![raw.strip_suffix('\n').unwrap(), raw] };
                assert_eq!(copied, expected, "language={language:?}, target={target}, source={source:?}");
            }
        }
    }
}
