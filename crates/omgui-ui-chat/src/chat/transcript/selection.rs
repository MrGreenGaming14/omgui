mod group;

pub(super) use group::Group;
use group::{Endpoint, Gesture, Press};
use super::Message;
use iced::advanced::graphics::text::{Paragraph, cosmic_text::{BidiParagraphs, Cursor}};
use iced::advanced::text::{self, Difference, Paragraph as _, Renderer as _};
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, Shell, Widget, layout, renderer};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{Id, markdown::Uri, text::Span};
use iced::{Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Vector, mouse, window};
use omgui_ui_kit::theme::{ColorRole, tokens};
use std::{cell::Cell, ops::Range};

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
    block: usize,
    table_cell: bool,
    group: Group,
}

struct Link {
    id: Id,
    spans: Range<usize>,
    regions: Vec<Rectangle>,
    focused: bool,
    key: Option<Named>,
}

impl Focusable for Link {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) { self.focused = true; }
    fn unfocus(&mut self) { self.focused = false; self.key = None; }
}

impl Link {
    fn layout(&mut self, paragraph: &Paragraph) {
        self.regions.clear();
        for region in self.spans.clone().flat_map(|i| paragraph.span_bounds(i)) {
            if let Some(last) = self.regions.last_mut()
                && last.y == region.y
                && last.x <= region.x + region.width + 0.1
                && region.x <= last.x + last.width + 0.1
            {
                let x = last.x.min(region.x);
                last.width = (last.x + last.width).max(region.x + region.width) - x;
                last.x = x;
                last.height = last.height.max(region.height);
            } else {
                self.regions.push(region);
            }
        }
    }

    fn visible_regions(&self, origin: Vector, clip: Rectangle) -> impl Iterator<Item = Rectangle> + '_ {
        self.regions.iter().filter_map(move |region| (*region + origin).intersection(&clip))
    }
}

#[derive(Default)]
struct State {
    paragraph: Paragraph,
    spans: Vec<Span<'static, Uri>>,
    source: String,
    lines: Vec<usize>,
    links: Vec<Link>,
    link_viewport: Cell<Rectangle>,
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

    fn rebuild_links(&mut self, unchanged: usize) {
        // Iced's Markdown spans retain the destination, not an opening-tag id.
        // Adjacent formatting fragments with the same destination form one stop.
        let mut index = 0;
        let mut start = 0;
        for spans in self.spans.chunk_by(|a, b| a.link == b.link) {
            let end = start + spans.len();
            if spans[0].link.is_some() {
                let spans = start..end;
                if let Some(link) = self.links.get_mut(index) {
                    // Keep the gesture only for the same run in the unchanged prefix.
                    if end > unchanged || link.spans != spans {
                        link.id = Id::unique();
                        link.spans = spans;
                        link.unfocus();
                    }
                } else {
                    self.links.push(Link { id: Id::unique(), spans, regions: Vec::new(), focused: false, key: None });
                }
                index += 1;
            }
            start = end;
        }
        self.links.truncate(index);
    }

    fn update_link_focus(&mut self, event: &Event, bounds: Rectangle, viewport: Rectangle, shell: &mut Shell<'_, Message>) {
        self.link_viewport.set(viewport);
        let Some(link) = self.links.iter_mut().find(|link| link.focused) else { return };
        let origin = bounds.position() - Point::ORIGIN;
        // The floating composer can consume the press while leaving release to the transcript.
        let pointer = matches!(event, Event::Mouse(
            mouse::Event::ButtonPressed(mouse::Button::Left) | mouse::Event::ButtonReleased(mouse::Button::Left)
        ));
        if pointer || matches!(event, Event::Window(window::Event::Unfocused))
            || bounds.intersection(&viewport).is_none_or(|clip| link.visible_regions(origin, clip).next().is_none())
        {
            link.unfocus();
            if !matches!(event, Event::Window(window::Event::RedrawRequested(_))) { shell.request_redraw(); }
            return;
        }
        match event {
            Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(key @ (Named::Enter | Named::Space)), modifiers, repeat, .. })
                if modifiers.is_empty() && !shell.is_event_captured() =>
            {
                if !repeat && link.key.is_none() { link.key = Some(*key); }
                shell.capture_event();
            }
            Event::Keyboard(keyboard::Event::KeyReleased { key: Key::Named(key), modifiers, .. }) if link.key == Some(*key) => {
                link.key = None;
                if modifiers.is_empty() && !shell.is_event_captured() {
                    let target = self.spans[link.spans.start].link.clone().expect("link span has a destination");
                    shell.publish(Message::Link(target));
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }
}

impl Selectable<'_> {
    fn drag(&self, state: &State, at: Point, in_block: bool) {
        let mut gesture = self.group.gesture();
        let (Some(anchor), Some(mut press)) = (gesture.anchor, gesture.press) else { return };
        if !in_block && !self.group.is_single() { return; }
        let distance = at - press.at;
        press.dragged |= self.block != anchor.block || distance.x * distance.x + distance.y * distance.y >= 9.0;
        gesture.press = Some(press);
        if press.dragged {
            let caret = if at.y >= state.paragraph.min_height() { Some(state.end()) } else { state.hit(at) };
            if let Some(caret) = caret {
                gesture.end = Some(Endpoint { block: self.block, caret });
            }
        }
        self.group.set(gesture);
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
        // Span's equality describes shaping and does not compare destinations.
        let unchanged = state.spans.iter().zip(&self.spans)
            .take_while(|(old, new)| old == new && old.link == new.link).count();
        let reshape = if unchanged != state.spans.len() || unchanged != self.spans.len() {
            let source: String = self.spans.iter().map(|s| s.text.as_ref()).collect();
            if !source.starts_with(&state.source) {
                self.group.set(Gesture::default());
            }
            let start = source.as_ptr() as usize;
            state.lines.clear();
            state.lines.extend(BidiParagraphs::new(&source).map(|line| line.as_ptr() as usize - start));
            state.source = source;
            state.spans = self.spans.iter().cloned().map(Span::to_static).collect();
            state.paragraph = Paragraph::with_spans(spec);
            state.rebuild_links(unchanged);
            true
        } else {
            match state.paragraph.compare(spec.with_content(())) {
                Difference::None => false,
                Difference::Bounds => { state.paragraph.resize(limits.max()); true }
                Difference::Shape => { state.paragraph = Paragraph::with_spans(spec); true }
            }
        };
        if reshape {
            for link in &mut state.links { link.layout(&state.paragraph); }
        }
        layout::Node::new(limits.resolve(Length::Shrink, Length::Shrink, state.paragraph.min_bounds()))
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, _: &Renderer, operation: &mut dyn Operation) {
        let bounds = layout.bounds();
        for span in &self.spans {
            operation.text(None, bounds, &span.text);
        }
        let state = tree.state.downcast_mut::<State>();
        let clip = bounds.intersection(&state.link_viewport.get());
        let origin = bounds.position() - Point::ORIGIN;
        for link in &mut state.links {
            if let Some(visible) = clip.and_then(|clip| link.visible_regions(origin, clip).next()) {
                let id = link.id.clone();
                operation.focusable(Some(&id), visible, link);
            } else if link.focused {
                link.unfocus();
            }
        }
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        _: &Renderer, _: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        if !state.links.is_empty() {
            let link_viewport = if self.table_cell { self.group.table_viewport(*viewport) } else { *viewport };
            state.update_link_focus(event, bounds, link_viewport, shell);
        }
        let inside = || cursor.position_in(bounds).filter(|_| cursor.is_over(*viewport));
        let at = || cursor.land().position_from(bounds.position());
        let in_block = |p: Point| p.y >= 0.0 && p.y < bounds.height && cursor.land().is_over(*viewport)
            && (!self.table_cell || (p.x >= 0.0 && p.x < bounds.width));
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if !shell.is_event_captured() && let Some(at) = inside() && let Some(caret) = state.hit(at) {
                    let endpoint = Endpoint { block: self.block, caret };
                    let link = state.paragraph.hit_span(at).filter(|&i| self.spans.get(i).is_some_and(|s| s.link.is_some()));
                    self.group.set(Gesture { anchor: Some(endpoint), end: Some(endpoint), press: Some(Press { at, link, dragged: false }) });
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) if self.group.gesture().press.is_some() => {
                if let Some(at) = at() { self.drag(state, at, in_block(at)); }
                shell.request_redraw();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if self.group.gesture().press.is_some() => {
                if let Some(at) = at() { self.drag(state, at, in_block(at)); }
                let gesture = self.group.gesture();
                if gesture.anchor.is_some_and(|a| a.block == self.block)
                    && let Some(press) = gesture.press.filter(|p| !p.dragged)
                    && let Some(index) = press.link
                    && inside().and_then(|at| state.paragraph.hit_span(at)) == Some(index)
                    && let Some(link) = self.spans.get(index).and_then(|s| s.link.clone()) {
                    shell.publish(Message::Link(link));
                }
            }
            Event::Keyboard(_) if self.group.copying() => {
                if let Some((start, end)) = self.group.gesture().range(self.block, state.end())
                    && let Some(text) = state.slice(start, end) {
                    self.group.copy(text);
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
        let Some(visible) = bounds.intersection(viewport) else { return };
        let state = tree.state.downcast_ref::<State>();
        if !state.links.is_empty() { state.link_viewport.set(*viewport); }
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
        if let Some((start, end)) = self.group.gesture().range(self.block, state.end()) {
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
        if let Some(link) = state.links.iter().find(|link| link.focused) {
            let border = Border { color: tokens().color(ColorRole::Focus), width: 1.0, ..Border::default() };
            for bounds in link.visible_regions(origin, visible) {
                renderer.fill_quad(renderer::Quad { bounds, border, ..Default::default() }, Color::TRANSPARENT); // lint:allow draw only the focus outline
            }
        }
    }
}
