use super::{image, links, math};
use super::selection::Group;
use super::table::{Width, Wrap};
use super::Message;
use iced::alignment::Vertical;
use iced::widget::markdown::{self, Bullet, HeadingLevel, Item, Settings, Text};
use iced::widget::text::LineHeight;
use iced::widget::{button, checkbox, column, container, row, scrollable, scrollable::{Direction, Scrollbar}, space, span};
use iced::{Color, Element, Fill, Padding};
use omgui_ui_kit::style::{self as kit, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LineRole, SpaceRole as Sp, TextRole as T, TokenSet, generation, line, pad_x, sp, syntax_color, tokens};
use omgui_ui_kit::widgets::{NativeElement, NativeTheme, typed_plain};
use pulldown_cmark::{BrokenLink, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::cell::Cell;
use std::fmt::Write as _;
use std::rc::Rc;

#[derive(Debug, Default)]
pub struct Streamed {
    content: markdown::Content,
    settled: Vec<Item>,
    settled_at: usize,
    math: bool,
    fed: usize,
}

impl Streamed {
    pub fn new(text: &str) -> Self {
        let mut streamed = Self::default();
        streamed.reparse(text, false);
        streamed
    }

    fn reparse(&mut self, text: &str, settle: bool) {
        let source = &text[self.settled_at..];
        let transformed = math::preprocess(source);
        self.math = transformed.is_some();
        let normalized = hard_breaks(transformed.as_deref().unwrap_or(source));
        let mut tail = normalized.as_str();
        // Display math can synthesize new lines and fences; don't infer raw
        // source checkpoints from that transformed tail.
        if settle && !self.math {
            let split = settled_prefix(tail);
            if split != 0 {
                let (prefix, rest) = tail.split_at(split);
                // The split is at a complete LF-terminated line. Hard breaks
                // change its byte offset, but not its line number.
                let lines = prefix.bytes().filter(|&b| b == b'\n').count();
                self.settled_at += source.match_indices('\n').nth(lines - 1).unwrap().0 + 1;
                self.settled.extend(markdown::parse(prefix));
                tail = rest;
            }
        }
        self.content = markdown::Content::parse(tail);
        self.fed = text.len();
    }

    pub fn append(&mut self, text: &str, chunk: &str) {
        if self.fed + chunk.len() != text.len() || !text.ends_with(chunk) {
            *self = Self::new(text);
            return;
        }
        // One source block can produce several Iced items around an image.
        // Replacing only the last emitted item can drop spans or duplicate images.
        let image_stream = self.settled_at != 0 || !self.content.images().is_empty();
        let split_crlf = chunk.starts_with('\n') && text[..self.fed].ends_with('\r');
        if image_stream || self.math || chunk.contains('$') || split_crlf {
            self.reparse(text, image_stream);
        } else {
            self.content.push_str(&hard_breaks(chunk));
            self.fed = text.len();
        }
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.settled.iter().chain(self.content.items())
    }
}

fn settled_prefix(source: &str) -> usize {
    // Use the same block extensions as Iced. A blank line is only a safe
    // checkpoint after a root paragraph, not inside a quote, list or fence.
    let options = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
        | Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // Reference definitions are document-wide. Keep definitions and the
    // sections that use them together, including unresolved references.
    let provisional_at = Cell::new(source.len());
    let parser = Parser::new_with_broken_link_callback(source, options, Some(|link: BrokenLink<'_>| {
        provisional_at.set(provisional_at.get().min(link.span.start));
        None
    }));
    if let Some(first) = parser.reference_definitions().iter().map(|(_, def)| def.span.start).min() {
        provisional_at.set(first);
    }
    let (mut depth, mut split) = (0, 0);
    let end_of_content = source.trim_end().len();
    for (event, range) in parser.into_offset_iter() {
        // A later closing delimiter can turn a rule or paragraph (including
        // its setext/table forms) into metadata. Keep the opener in the tail.
        if matches!(event, Event::Rule | Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Table(_)))
            && possible_metadata_opener(&source[range.start..])
        {
            provisional_at.set(provisional_at.get().min(range.start));
        }
        match event {
            Event::Start(tag) => {
                depth += 1;
                if let Tag::Link { link_type, .. } | Tag::Image { link_type, .. } = tag
                    && matches!(link_type, LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut)
                {
                    provisional_at.set(provisional_at.get().min(range.start));
                }
            }
            Event::End(tag) => {
                depth -= 1;
                if depth == 0 && tag == TagEnd::Paragraph
                    && range.end < provisional_at.get()
                    && let Some((blank, _)) = source[range.end..].split_once('\n')
                    && blank.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\r'))
                {
                    let next = range.end + blank.len() + 1;
                    if next <= provisional_at.get() && next < end_of_content {
                        split = next;
                    }
                }
            }
            _ => {}
        }
    }
    split
}

fn possible_metadata_opener(source: &str) -> bool {
    let Some(delimiter) = source.get(..3).filter(|prefix| matches!(*prefix, "---" | "+++")) else {
        return false;
    };
    let Some((trailing, body)) = source[3..].split_once('\n') else {
        return false;
    };
    if !trailing.trim_ascii().is_empty() {
        return false;
    }
    // The parser requires a nonblank first line that isn't already a closer.
    let first = body.split(['\r', '\n']).next().unwrap();
    let closer = first.trim_end_matches(' ');
    !first.trim_ascii().is_empty() && closer != delimiter && !(delimiter == "---" && closer == "...")
}

pub fn hard_breaks(text: &str) -> String {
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
    pub fn new(t: &TokenSet) -> Self {
        Self { markdown: kit::markdown(t), text_color: t.color(omgui_ui_kit::theme::ColorRole::Text), generation: generation() }
    }
}

/// Renders assistant markdown; with a `root`, file references inside it become links.
pub fn view<'a>(streamed: &'a Streamed, source: &'a str, look: Look, root: Option<&'a std::path::Path>) -> Element<'a, Message> {
    let selection = Group::default();
    let prose = Prose { selection: selection.clone(), source, code_index: Cell::new(0), text_color: look.text_color, root, cell_cap: None };
    selection.wrap(NativeTheme::wrap(markdown::view_with(streamed.items(), look.markdown, &prose)))
}

struct Prose<'a> {
    selection: Group,
    source: &'a str,
    code_index: Cell<usize>,
    text_color: Color,
    root: Option<&'a std::path::Path>,
    cell_cap: Option<Rc<Cell<f32>>>,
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
    fn inline_text(&self, settings: Settings, text: &Text, size: iced::Pixels, line_height: LineHeight) -> NativeElement<'a, Message> {
        let spans = text.spans(settings.style);
        let spans = match self.root {
            Some(root) => links::link_spans(&spans, root, settings.style.link_color),
            None => spans.to_vec(),
        };
        self.render_spans(settings, spans, size, line_height)
    }

    fn render_spans(&self, settings: Settings, spans: Vec<iced::widget::text::Span<'static, markdown::Uri>>, size: iced::Pixels, line_height: LineHeight) -> NativeElement<'a, Message> {
        let is_math = |s: &iced::widget::text::Span<'_, _>| s.highlight.is_some() && s.text.starts_with(math::INLINE_SENTINEL);
        let table_cell = self.cell_cap.is_some();
        if !spans.iter().any(is_math) {
            let spans = spans.into_iter().map(|s| if s.highlight.is_some() { s.size(settings.code_size) } else { s }).collect();
            return self.selection.text(spans, size, line_height, settings.style.font, table_cell);
        }
        let mut parts = Vec::<NativeElement<'a, Message>>::new();
        let mut run = Vec::new();
        for s in spans {
            if let Some(tex) = s.highlight.and_then(|_| s.text.strip_prefix(math::INLINE_SENTINEL)) {
                if !run.is_empty() {
                    parts.push(self.selection.text(std::mem::take(&mut run), size, line_height, settings.style.font, table_cell));
                }
                parts.push(math::view_inline(tex, size.0, self.text_color));
            } else {
                run.push(if s.highlight.is_some() { s.size(settings.code_size) } else { s });
            }
        }
        if !run.is_empty() {
            parts.push(self.selection.text(run, size, line_height, settings.style.font, table_cell));
        }
        row(parts).align_y(Vertical::Center).wrap().into()
    }

    fn fit_cell(&self, element: NativeElement<'a, Message>) -> NativeElement<'a, Message> {
        match &self.cell_cap {
            Some(cap) => NativeElement::new(Wrap { element, cap: Rc::clone(cap), width: Width::Cell }),
            None => element,
        }
    }
}

impl<'a> markdown::Viewer<'a, Message, NativeTheme> for Prose<'a> {
    fn on_link_click(url: markdown::Uri) -> Message { Message::Link(url) }

    fn paragraph(&self, settings: Settings, text: &Text) -> NativeElement<'a, Message> {
        self.fit_cell(self.inline_text(settings, text, settings.text_size, line(LineRole::Prose).into()))
    }

    fn image(&self, settings: Settings, url: &'a markdown::Uri, _: &'a str, alt: &Text) -> NativeElement<'a, Message> {
        let spans = alt.spans(settings.style);
        let mut body = column![].spacing(sp(Sp::Xs));
        if !spans.is_empty() {
            body = body.push(self.render_spans(settings, spans.to_vec(), settings.text_size, line(LineRole::Prose).into()));
        }
        if let Some(root) = self.root && let Some(path) = links::image_path(url) {
            let name = links::image_name(&path);
            body = if links::image_file(root, &path).is_some() {
                body.push(image::open(url, format!("Open {name}")))
            } else {
                body.push(typed_plain(format!("Image unavailable: {name}"), T::Caption).class(Some(Tone::Muted))
                    .wrapping(iced::widget::text::Wrapping::WordOrGlyph))
            };
        }
        self.fit_cell(container(body).padding(settings.spacing.0).class(Some(Surface::Well)).into())
    }

    fn heading(&self, settings: Settings, level: &'a HeadingLevel, text: &'a Text, index: usize) -> NativeElement<'a, Message> {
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

    fn table(&self, settings: Settings, columns: &'a [markdown::Column], rows: &'a [markdown::Row]) -> NativeElement<'a, Message> {
        let cap = Rc::new(Cell::new(f32::INFINITY));
        let cells = Prose { selection: self.selection.clone(), source: self.source, code_index: Cell::new(0), text_color: self.text_color, root: self.root, cell_cap: Some(Rc::clone(&cap)) };
        let element = markdown::table(&cells, settings, columns, rows);
        NativeElement::new(Wrap {
            element,
            cap,
            width: Width::Table { columns: columns.len().max(1), padding: settings.spacing.0 * 2.0, minimum: settings.text_size.0 * 6.0 },
        })
    }
    fn unordered_list(&self, settings: Settings, bullets: &'a [Bullet]) -> NativeElement<'a, Message> {
        let line = settings.text_size.0 * line(LineRole::Prose);
        let inner = Settings { spacing: settings.spacing * 0.5, ..settings };
        column(bullets.iter().map(|bullet| {
            let (mark, items): (NativeElement<'a, Message>, _) = match bullet {
                Bullet::Point { items } => {
                    let dot = typed_plain("•", T::Body).class(Some(Tone::Muted)).size(settings.text_size * 0.75).line_height(LineHeight::Absolute(line.into()));
                    (dot.align_y(Vertical::Center).into(), items)
                }
                Bullet::Task { items, done } => (container(checkbox(*done).size(settings.text_size)).center_y(line).into(), items),
            };
            row![mark, markdown::view_with(items, inner, self)].spacing(sp(Sp::S)).into()
        })).spacing(settings.spacing * 0.25).padding(pad_x(Sp::S)).into()
    }

    fn code_block(&self, settings: Settings, language: Option<&'a str>, code: &'a str, lines: &'a [Text]) -> NativeElement<'a, Message> {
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
        let line_height = LineHeight::Relative(t.line(LineRole::Code));
        let numbers = typed_plain(numbers, T::Mono).class(Some(Tone::Muted)).size(settings.code_size).line_height(line_height).align_x(iced::Right);
        let content = self.selection.text(spans, settings.code_size, line_height, settings.style.code_block_font, false);
        let rail = sp(Sp::Xs);
        let bar = Scrollbar::default().width(rail).scroller_width(rail).spacing(rail);
        let body = row![numbers, scrollable(content).direction(Direction::Horizontal(bar))].spacing(sp(Sp::M)).padding(kit::surface_padding(Surface::Well, sp(Sp::M)));
        let index = self.code_index.get();
        self.code_index.set(index + 1);
        let source = self.source;
        let copy = button(typed_plain("Copy code block", T::Caption)).class(ButtonKind::Ghost)
            .padding(kit::button_padding(ButtonKind::Ghost, [sp(Sp::Xs), sp(Sp::S)]))
            .on_press_with(move || {
                let mut index = index;
                Message::Copy(take_code(markdown::parse(source), &mut index).unwrap_or_else(|| code_text(code)))
            });
        let language = typed_plain(language.unwrap_or("text"), T::Caption).class(Some(Tone::Muted));
        let header = row![language, space::horizontal(), copy].align_y(Vertical::Center).padding(pad_x(Sp::S));
        container(column![header, body]).width(Fill).class(Some(Surface::Well)).into()
    }
}

#[cfg(test)]
mod tests;
