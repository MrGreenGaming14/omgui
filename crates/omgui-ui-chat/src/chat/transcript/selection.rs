mod group;

pub(super) use group::Group;
use group::{Endpoint, Gesture, Press};
use super::Message;
use iced::advanced::graphics::text::{Paragraph, cosmic_text::{BidiParagraphs, Cursor}};
use iced::advanced::text::{self, Difference, Paragraph as _, Renderer as _};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, Shell, Widget, layout, renderer};
use iced::widget::{markdown::Uri, text::Span};
use iced::{Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Vector, mouse};
use omgui_ui_kit::widgets::{NativeElement, NativeTheme};

pub(super) fn selectable<'a>(
    spans: Vec<Span<'a, Uri>>, size: Pixels, line_height: text::LineHeight, font: Font,
) -> Element<'a, Message> {
    let group = Group::default();
    let body = group.text(spans, size, line_height, font, false);
    group.wrap(body)
}

struct Selectable<'a> {
    spans: Vec<Span<'a, Uri>>,
    size: Pixels,
    line_height: text::LineHeight,
    font: Font,
    selection: Selection,
}

struct Selection {
    part: usize,
    block: usize,
    table_cell: bool,
    group: Group,
}

#[derive(Default)]
struct State {
    paragraph: Paragraph,
    spans: Vec<Span<'static, Uri>>,
    source: String,
    lines: Vec<usize>,
}

impl State {
    fn hit(&self, at: Point) -> Option<Cursor> {
        self.paragraph.buffer().hit(at.x, at.y).map(|c| Cursor::new(c.line, c.index))
    }

    fn end(&self) -> Cursor { Cursor::new(self.lines.len(), 0) }

    fn slice(&self, start: Cursor, end: Cursor) -> Option<&str> {
        let offset = |c: Cursor| self.lines.get(c.line).copied().unwrap_or(self.source.len()) + c.index;
        self.source.get(offset(start)..offset(end))
    }
}

impl Selection {
    fn press(&self, at: Point, caret: Cursor, link: Option<usize>) {
        let endpoint = Endpoint { part: self.part, caret };
        self.group.set(Gesture { anchor: Some(endpoint), end: Some(endpoint), press: Some(Press { at, link, dragged: false }) });
    }

    fn drag(&self, cursor: mouse::Cursor, bounds: Rectangle, viewport: &Rectangle, hit: impl FnOnce(Point) -> Option<Cursor>) {
        let Some(at) = cursor.land().position() else { return };
        let point = Point::new(at.x - bounds.x, at.y - bounds.y);
        let inside = |point: f32, size: f32| (0.0..size).contains(&point);
        if !self.group.is_single() && (!viewport.contains(at) || !inside(point.y, bounds.height)
            || (self.table_cell && !inside(point.x, bounds.width))) {
            return;
        }
        // Several parts of a wrapped prose row can share this y coordinate.
        // Prefer the part under the pointer, or the nearest edge in that row.
        let distance = (-point.x).max(point.x - bounds.width).max(0.0);
        self.group.drag(at, distance, || hit(point).map(|caret| Endpoint { part: self.part, caret }));
    }

    fn range(&self, end: Cursor) -> Option<(Cursor, Cursor)> {
        self.group.gesture().range(self.part, end)
    }

    fn copy(&self, text: &str) { self.group.copy(self.block, text); }
}

struct Atom<'a> {
    source: String,
    body: NativeElement<'a, Message>,
    selection: Selection,
}

impl Atom<'_> {
    fn hit(point: Point, width: f32) -> Cursor {
        Cursor::new(0, (point.x >= width / 2.0) as usize)
    }

    fn selected(&self) -> bool {
        self.selection.range(Cursor::new(0, 1)).is_some_and(|(start, end)| start != end)
    }
}

impl Widget<Message, NativeTheme, Renderer> for Atom<'_> {
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.body)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.body)); }
    fn size(&self) -> Size<Length> { self.body.as_widget().size() }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.body.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, _: &mut Tree, layout: Layout<'_>, _: &Renderer, operation: &mut dyn Operation) {
        operation.text(None, layout.bounds(), &self.source);
    }

    fn update(&mut self, _: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        _: &Renderer, _: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if !shell.is_event_captured() && cursor.is_over(*viewport) && let Some(point) = cursor.position_in(bounds) {
                    self.selection.press(bounds.position() + (point - Point::ORIGIN), Self::hit(point, bounds.width), None);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::ButtonReleased(mouse::Button::Left))
                if self.selection.group.gesture().press.is_some() => {
                    self.selection.drag(cursor, bounds, viewport, |point| Some(Self::hit(point, bounds.width)));
                }
            Event::Keyboard(_) if self.selection.group.copying() && self.selected() => self.selection.copy(&self.source),
            _ => {}
        }
    }

    fn mouse_interaction(&self, _: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, _: &Renderer) -> mouse::Interaction {
        if !cursor.is_levitating() && cursor.is_over(layout.bounds()) && cursor.is_over(*viewport) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &NativeTheme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(visible) = bounds.intersection(viewport) else { return };
        if self.selected() {
            let color = omgui_ui_kit::style::selection(&omgui_ui_kit::theme::tokens());
            renderer.fill_quad(renderer::Quad { bounds: visible, ..Default::default() }, color);
        }
        self.body.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
}

impl Selectable<'_> {
    fn drag(&self, state: &State, cursor: mouse::Cursor, bounds: Rectangle, viewport: &Rectangle) {
        self.selection.drag(cursor, bounds, viewport, |at| {
            if at.y >= state.paragraph.min_height() { Some(state.end()) } else { state.hit(at) }
        });
    }
}

impl<T> Widget<Message, T, Renderer> for Selectable<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State::default()) }
    fn size(&self) -> Size<Length> { Size::new(Length::Shrink, Length::Shrink) }

    fn layout(&mut self, tree: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let spec = text::Text {
            content: self.spans.as_slice(), bounds: limits.max(), size: self.size, line_height: self.line_height,
            font: self.font, align_x: text::Alignment::Left, align_y: iced::alignment::Vertical::Top,
            wrapping: text::Wrapping::WordOrGlyph, shaping: text::Shaping::Advanced,
        };
        if state.spans != self.spans {
            let source: String = self.spans.iter().map(|s| s.text.as_ref()).collect();
            if !source.starts_with(&state.source) {
                self.selection.group.set(Gesture::default());
            }
            let start = source.as_ptr() as usize;
            state.lines.clear();
            state.lines.extend(BidiParagraphs::new(&source).map(|line| line.as_ptr() as usize - start));
            state.source = source;
            state.spans = self.spans.iter().cloned().map(Span::to_static).collect();
            state.paragraph = Paragraph::with_spans(spec);
        } else {
            match state.paragraph.compare(spec.with_content(())) {
                Difference::None => {}
                Difference::Bounds => state.paragraph.resize(limits.max()),
                Difference::Shape => state.paragraph = Paragraph::with_spans(spec),
            }
        }
        layout::Node::new(limits.resolve(Length::Shrink, Length::Shrink, state.paragraph.min_bounds()))
    }

    fn operate(&mut self, _: &mut Tree, layout: Layout<'_>, _: &Renderer, operation: &mut dyn Operation) {
        for span in &self.spans {
            operation.text(None, layout.bounds(), &span.text);
        }
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        _: &Renderer, _: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let inside = || cursor.position_in(bounds).filter(|_| cursor.is_over(*viewport));
        let group = &self.selection.group;
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if !shell.is_event_captured() && let Some(at) = inside() && let Some(caret) = state.hit(at) {
                    let press = bounds.position() + (at - Point::ORIGIN);
                    let link = state.paragraph.hit_span(at).filter(|&i| self.spans.get(i).is_some_and(|s| s.link.is_some()));
                    self.selection.press(press, caret, link);
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if group.gesture().press.is_some() => {
                self.drag(state, cursor, bounds, viewport);
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if group.gesture().press.is_some() => {
                self.drag(state, cursor, bounds, viewport);
                let gesture = group.gesture();
                if gesture.anchor.is_some_and(|a| a.part == self.selection.part)
                    && let Some(press) = gesture.press.filter(|p| !p.dragged)
                    && let Some(index) = press.link
                    && inside().and_then(|at| state.paragraph.hit_span(at)) == Some(index)
                    && let Some(link) = self.spans.get(index).and_then(|s| s.link.clone()) {
                    shell.publish(Message::Link(link));
                }
            }
            Event::Keyboard(_) if group.copying() => {
                if let Some((start, end)) = self.selection.range(state.end())
                    && let Some(text) = state.slice(start, end) {
                    self.selection.copy(text);
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, _: &Renderer,
    ) -> mouse::Interaction {
        let Some(at) = cursor.position_in(layout.bounds()).filter(|_| !cursor.is_levitating() && cursor.is_over(*viewport)) else {
            return mouse::Interaction::None;
        };
        let state = tree.state.downcast_ref::<State>();
        if state.paragraph.hit_span(at).and_then(|i| self.spans.get(i)).is_some_and(|s| s.link.is_some()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::Text
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, _: &T, style: &renderer::Style,
        layout: Layout<'_>, _: mouse::Cursor, viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if !bounds.intersects(viewport) { return }
        let state = tree.state.downcast_ref::<State>();
        let origin = bounds.position() - Point::ORIGIN;
        for (i, span) in self.spans.iter().enumerate().filter(|(_, s)| s.highlight.is_some() || s.link.is_some() || s.underline || s.strikethrough) {
            for region in state.paragraph.span_bounds(i) {
                if let Some(highlight) = span.highlight {
                    let start = region.position() + origin - Vector::new(span.padding.left, span.padding.top);
                    let size = region.size() + Size::new(span.padding.x(), span.padding.y());
                    renderer.fill_quad(renderer::Quad { bounds: Rectangle::new(start, size), border: highlight.border, ..Default::default() }, highlight.background);
                }
                let size = span.size.unwrap_or(self.size).0;
                let baseline = (region.height + size) / 2.0;
                let color = span.color.unwrap_or(style.text_color);
                let position = region.position() + origin;
                let mut line = |y| renderer.fill_quad(renderer::Quad { bounds: Rectangle::new(position + Vector::new(0.0, y), Size::new(region.width, 1.0)), ..Default::default() }, color);
                if span.underline || span.link.is_some() { line(baseline); }
                if span.strikethrough { line(baseline - size / 2.5); }
            }
        }
        if let Some((start, end)) = self.selection.range(state.end()) {
            let color = omgui_ui_kit::style::selection(&omgui_ui_kit::theme::tokens());
            for run in state.paragraph.buffer().layout_runs().filter(|r| (start.line..=end.line).contains(&r.line_i)) {
                let from = if run.line_i == start.line { start.index } else { 0 };
                let to = if run.line_i == end.line { end.index } else { run.text.len() };
                let mut extent: Option<(f32, f32)> = None;
                let mut paint = |left: f32, right: f32| {
                    let quad = Rectangle::new(Point::new(bounds.x + left, bounds.y + run.line_top), Size::new(right - left, run.line_height));
                    renderer.fill_quad(renderer::Quad { bounds: quad, ..Default::default() }, color);
                };
                for glyph in run.glyphs {
                    let (lo, hi) = (from.max(glyph.start), to.min(glyph.end));
                    if lo >= hi || glyph.w <= 0.0 { continue; }
                    let (mut left, mut right) = (0.0, 1.0);
                    if (lo, hi) != (glyph.start, glyph.end) {
                        let count = run.text[glyph.start..glyph.end].chars().count() as f32;
                        left = run.text[glyph.start..lo].chars().count() as f32 / count;
                        right = 1.0 - run.text[hi..glyph.end].chars().count() as f32 / count;
                    }
                    if glyph.level.is_rtl() { (left, right) = (1.0 - right, 1.0 - left); }
                    let (left, right) = (glyph.x + glyph.w * left, glyph.x + glyph.w * right);
                    extent = match extent {
                        Some((a, b)) if left <= b + 0.1 && right >= a - 0.1 => Some((a.min(left), b.max(right))),
                        Some((a, b)) => { paint(a, b); Some((left, right)) }
                        None => Some((left, right)),
                    };
                }
                if let Some((left, right)) = extent { paint(left, right); }
            }
        }
        renderer.fill_paragraph(&state.paragraph, bounds.position(), style.text_color, *viewport);
    }
}
