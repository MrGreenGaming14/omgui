use super::math;
use super::mermaid::{MAX_SOURCE_BYTES, TOO_LARGE};
use super::selection::Group;
use super::table::{Width, Wrap};
use super::{DIAGRAM_VIEWPORT_HEIGHT, DiagramMessage, Message, Preview, PreviewStatus};
use iced::alignment::Vertical;
use iced::widget::markdown::{self, Bullet, HeadingLevel, Item, Settings, Text};
use iced::widget::text::LineHeight;
use iced::widget::{button, checkbox, column, container, row, scrollable, scrollable::{Direction, Scrollbar}, space, span, svg};
use iced::{Color, Element, Fill, Padding};
use omgui_core::NodeId;
use omgui_ui_kit::style::{self as kit, ButtonKind, Surface, Tone};
use omgui_ui_kit::theme::{LineRole, SpaceRole as Sp, TextRole as T, TokenSet, generation, line, pad_x, sp, syntax_color, tokens};
use omgui_ui_kit::widgets::{NativeElement, NativeTheme, typed_plain};
use pulldown_cmark::{CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};
use std::cell::Cell;
use std::fmt::Write as _;
use std::rc::Rc;

#[derive(Debug, Default)]
pub struct Streamed {
    content: markdown::Content,
    math: bool,
    fed: usize,
}

impl Streamed {
    pub fn new(text: &str) -> Self {
        let transformed = math::preprocess(text);
        let (math, src) = match transformed.as_deref() {
            Some(t) => (true, t),
            None => (false, text),
        };
        Self {
            content: markdown::Content::parse(&hard_breaks(src)),
            math,
            fed: text.len(),
        }
    }

    fn push(&mut self, chunk: &str) {
        self.content.push_str(&hard_breaks(chunk));
        self.fed += chunk.len();
    }

    pub fn append(&mut self, text: &str, chunk: &str) {
        let incremental = !self.math && !chunk.contains('$') && self.fed + chunk.len() == text.len() && text.ends_with(chunk);
        if incremental { self.push(chunk) } else { *self = Self::new(text) }
    }

    pub fn items(&self) -> &[Item] { self.content.items() }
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
pub(super) fn view<'a>(streamed: &'a Streamed, source: &'a str, look: Look, root: Option<&'a std::path::Path>, node: NodeId, preview: Option<&'a Preview>) -> Element<'a, Message> {
    let selection = Group::default();
    let prose = Prose { selection: selection.clone(), source, code_index: Cell::new(0), text_color: look.text_color, root, node, preview, cell_cap: None };
    selection.wrap(NativeTheme::wrap(markdown::view_with(streamed.items(), look.markdown, &prose)))
}

struct Prose<'a> {
    selection: Group,
    source: &'a str,
    code_index: Cell<usize>,
    text_color: Color,
    root: Option<&'a std::path::Path>,
    node: NodeId,
    preview: Option<&'a Preview>,
    cell_cap: Option<Rc<Cell<f32>>>,
}

fn take_code(items: impl IntoIterator<Item = Item>, index: &mut usize) -> Option<String> {
    for item in items {
        match item {
            // Real and synthesized math blocks both bypass the code toolbar.
            Item::CodeBlock { language: Some(lang), .. } if lang == "math" => {}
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

fn is_mermaid(language: &str) -> bool {
    language.split_ascii_whitespace().next().is_some_and(|token| token.eq_ignore_ascii_case("mermaid"))
}

pub(super) struct MermaidSource {
    pub(super) text: Result<String, &'static str>,
    pub(super) sealed: bool,
}

/// Resolve the toolbar's non-math code ordinal against the original Markdown,
/// not the view's hard-break/streaming representation. Offset events let us
/// retain original CRLFs while using Markdown's indentation for nested fences.
fn mermaid_parts(source: &str, mut index: usize) -> Option<(usize, impl Iterator<Item = CowStr<'_>>)> {
    let options = Options::ENABLE_MATH | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut events = Parser::new_ext(source, options).into_offset_iter();
    while let Some((event, block)) = events.next() {
        let Event::Start(Tag::CodeBlock(kind)) = event else { continue };
        if matches!(&kind, CodeBlockKind::Fenced(lang) if lang.as_ref() == "math") { continue }
        if index != 0 {
            index -= 1;
            continue;
        }
        if !matches!(&kind, CodeBlockKind::Fenced(lang) if is_mermaid(lang)) { return None }
        let parts = events
            .take_while(|(event, _)| !matches!(event, Event::End(TagEnd::CodeBlock)))
            .filter_map(move |(event, range)| {
                let Event::Text(part) = event else { return None };
                let crlf = part.starts_with('\n') && source[..range.start].ends_with('\r');
                Some((crlf, part))
            })
            .flat_map(|(crlf, part)| [crlf.then_some(CowStr::Borrowed("\r")), Some(part)].into_iter().flatten());
        return Some((block.end, parts));
    }
    None
}

pub(super) fn mermaid_source(source: &str, index: usize) -> Option<MermaidSource> {
    let (end, mut parts) = mermaid_parts(source, index)?;
    // An append cannot change a fence once the line ending at its
    // boundary is in the source (including a nested block's implicit end).
    let sealed = source[end..].contains(['\r', '\n']);
    let text = parts.try_fold(String::new(), |mut text, part| {
        if part.len() > MAX_SOURCE_BYTES - text.len() { return Err(TOO_LARGE); }
        text.push_str(&part);
        Ok(text)
    });
    Some(MermaidSource { text, sealed })
}

pub(super) fn mermaid_source_matches(source: &str, index: usize, mut expected: &str) -> bool {
    let Some((_, mut parts)) = mermaid_parts(source, index) else { return false };
    // The pending source is already bounded; compare without copying, and
    // stop as soon as the current fence differs or exceeds its length.
    parts.all(|part| {
        let Some(rest) = expected.strip_prefix(part.as_ref()) else { return false };
        expected = rest;
        true
    }) && expected.is_empty()
}

fn copy_mermaid_source(source: &str, index: usize) -> Option<String> {
    let (_, parts) = mermaid_parts(source, index)?;
    let mut text = String::new();
    for part in parts {
        text.push_str(&part);
    }
    Some(text)
}

fn diagram_view(preview: &Preview) -> NativeElement<'_, Message> {
    let padding = kit::surface_padding(Surface::Well, [sp(Sp::S), sp(Sp::M)]);
    match &preview.status {
        PreviewStatus::Pending(_) => container(typed_plain("Rendering diagram…", T::Caption).class(Some(Tone::Muted))).padding(padding).into(),
        PreviewStatus::Finished(Err(error)) => container(column![
            typed_plain("Diagram preview unavailable", T::Label).class(Some(Tone::Danger)),
            typed_plain(*error, T::Caption).class(Some(Tone::Muted)),
        ]).padding(padding).into(),
        PreviewStatus::Finished(Ok(diagram)) => {
            let rail = omgui_ui_kit::widgets::scrollbar_width();
            let bar = Scrollbar::default().width(rail).scroller_width(rail).spacing(rail);
            let image = svg(diagram.svg.clone()).width(diagram.width).height(diagram.height);
            let viewport = scrollable(image).direction(Direction::Both { vertical: bar, horizontal: bar })
                .width(Fill).height(diagram.height.min(DIAGRAM_VIEWPORT_HEIGHT));
            container(viewport).id("transcript.mermaid.preview").padding(padding).into()
        }
    }
}

impl<'a> Prose<'a> {
    fn inline_text(&self, settings: Settings, text: &Text, size: iced::Pixels, line_height: LineHeight) -> NativeElement<'a, Message> {
        let spans = text.spans(settings.style);
        let spans = match self.root {
            Some(root) => super::links::link_spans(&spans, root, settings.style.link_color),
            None => spans.to_vec(),
        };
        let is_math = |s: &iced::widget::text::Span<'_, _>| s.highlight.is_some() && s.text.starts_with(math::INLINE_SENTINEL);
        let table_cell = self.cell_cap.is_some();
        if !spans.iter().any(is_math) {
            let spans = spans.iter().cloned().map(|s| if s.highlight.is_some() { s.size(settings.code_size) } else { s }).collect();
            return self.selection.text(spans, size, line_height, settings.style.font, table_cell);
        }
        let mut parts = Vec::<NativeElement<'a, Message>>::new();
        let mut run = Vec::new();
        for s in spans.iter() {
            if let Some(tex) = s.highlight.and_then(|_| s.text.strip_prefix(math::INLINE_SENTINEL)) {
                if !run.is_empty() {
                    parts.push(self.selection.text(std::mem::take(&mut run), size, line_height, settings.style.font, table_cell));
                }
                parts.push(math::view_inline(tex, size.0, self.text_color));
            } else {
                let span = s.clone();
                run.push(if span.highlight.is_some() { span.size(settings.code_size) } else { span });
            }
        }
        if !run.is_empty() {
            parts.push(self.selection.text(run, size, line_height, settings.style.font, table_cell));
        }
        row(parts).align_y(Vertical::Center).wrap().into()
    }
}

impl<'a> markdown::Viewer<'a, Message, NativeTheme> for Prose<'a> {
    fn on_link_click(url: markdown::Uri) -> Message { Message::Link(url) }

    fn paragraph(&self, settings: Settings, text: &Text) -> NativeElement<'a, Message> {
        let element = self.inline_text(settings, text, settings.text_size, line(LineRole::Prose).into());
        match &self.cell_cap {
            Some(cap) => NativeElement::new(Wrap { element, cap: Rc::clone(cap), width: Width::Cell }),
            None => element,
        }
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
        let cells = Prose { selection: self.selection.clone(), source: self.source, code_index: Cell::new(0), text_color: self.text_color, root: self.root, node: self.node, preview: None, cell_cap: Some(Rc::clone(&cap)) };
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
        let mermaid = language.is_some_and(is_mermaid);
        let active = self.preview.filter(|preview| mermaid && preview.block == index);
        let node = self.node;
        let diagram = mermaid.then(|| {
            let (title, action) = match active {
                Some(preview) => ("Hide diagram", DiagramMessage::Hide(preview.request.clone())),
                None => ("Preview diagram", DiagramMessage::Show { node, block: index }),
            };
            button(typed_plain(title, T::Caption)).class(ButtonKind::Ghost)
                .padding(kit::button_padding(ButtonKind::Ghost, [sp(Sp::Xs), sp(Sp::S)]))
                .on_press(Message::Diagram(action))
        });
        let copy = button(typed_plain("Copy code block", T::Caption)).class(ButtonKind::Ghost)
            .padding(kit::button_padding(ButtonKind::Ghost, [sp(Sp::Xs), sp(Sp::S)]))
            .on_press_with(move || {
                let raw = if mermaid {
                    copy_mermaid_source(source, index)
                } else {
                    let mut index = index;
                    take_code(markdown::parse(source), &mut index)
                };
                Message::Copy(raw.unwrap_or_else(|| code_text(code)))
            });
        let language = typed_plain(language.unwrap_or("text"), T::Caption).class(Some(Tone::Muted));
        let header = row![language, space::horizontal(), diagram, copy].align_y(Vertical::Center).padding(pad_x(Sp::S));
        container(column![header, body, active.map(diagram_view)]).width(Fill).class(Some(Surface::Well)).into()
    }
}

#[cfg(test)]
mod tests;
