use super::{Atom, Message, Selectable, Selection};
use iced::advanced::graphics::text::cosmic_text::Cursor;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, renderer};
use iced::widget::{markdown::Uri, text::{LineHeight, Span}};
use iced::{Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme, keyboard, mouse};
use omgui_ui_kit::widgets::NativeElement;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Default)]
pub(in crate::chat::transcript) struct Group(Rc<Shared>);

#[derive(Default)]
struct Shared {
    next: Cell<usize>,
    gesture: Cell<Gesture>,
    drag_distance: Cell<f32>,
    copying: Cell<bool>,
    copied: RefCell<Copied>,
}

#[derive(Default)]
struct Copied {
    block: Option<usize>,
    text: String,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Endpoint {
    pub part: usize,
    pub caret: Cursor,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Gesture {
    pub anchor: Option<Endpoint>,
    pub end: Option<Endpoint>,
    pub press: Option<Press>,
}

#[derive(Clone, Copy)]
pub(super) struct Press {
    pub at: Point,
    pub link: Option<usize>,
    pub dragged: bool,
}

impl Gesture {
    pub(super) fn range(self, part: usize, last: Cursor) -> Option<(Cursor, Cursor)> {
        let (anchor, end) = (self.anchor?, self.end?);
        let (lo, hi) = (anchor.min(end), anchor.max(end));
        if lo == hi || !(lo.part..=hi.part).contains(&part) { return None; }
        Some((if lo.part == part { lo.caret } else { Cursor::new(0, 0) }, if hi.part == part { hi.caret } else { last }))
    }
}

impl Group {
    pub(in crate::chat::transcript) fn text<'a, T: 'a>(&self, spans: Vec<Span<'a, Uri>>, size: Pixels, line_height: LineHeight, font: Font, table_cell: bool) -> Element<'a, Message, T> {
        self.block(table_cell).text(spans, size, line_height, font)
    }

    pub(in crate::chat::transcript) fn block(&self, table_cell: bool) -> Block<'_> {
        Block { group: self, id: self.0.next.get(), table_cell }
    }

    pub(in crate::chat::transcript) fn wrap<'a>(self, body: Element<'a, Message>) -> Element<'a, Message> {
        Element::new(SelectionArea { body, group: self })
    }

    pub(super) fn gesture(&self) -> Gesture { self.0.gesture.get() }
    pub(super) fn set(&self, gesture: Gesture) { self.0.gesture.set(gesture); }
    pub(super) fn is_single(&self) -> bool { self.0.next.get() == 1 }

    pub(super) fn drag(&self, at: Point, distance: f32, endpoint: impl FnOnce() -> Option<Endpoint>) {
        let mut gesture = self.gesture();
        let Some(mut press) = gesture.press else { return };
        let delta = at - press.at;
        press.dragged |= delta.x * delta.x + delta.y * delta.y >= 9.0;
        if press.dragged && distance < self.0.drag_distance.get() && let Some(endpoint) = endpoint() {
            self.0.drag_distance.set(distance);
            gesture.end = Some(endpoint);
        }
        gesture.press = Some(press);
        self.set(gesture);
    }

    pub(super) fn copy(&self, block: usize, text: &str) {
        if text.is_empty() { return; }
        let mut out = self.0.copied.borrow_mut();
        if out.block.is_some_and(|prev| prev != block) { out.text.push_str("\n\n"); }
        out.block = Some(block);
        out.text.push_str(text);
    }

    pub(super) fn copying(&self) -> bool { self.0.copying.get() }
}

/// One logical block can be laid out as multiple selectable parts. Only block
/// boundaries contribute paragraph breaks when copying.
pub(in crate::chat::transcript) struct Block<'a> {
    group: &'a Group,
    id: usize,
    table_cell: bool,
}

impl Block<'_> {
    fn part(&self) -> Selection {
        let part = self.group.0.next.get();
        self.group.0.next.set(part + 1);
        Selection { group: self.group.clone(), part, block: self.id, table_cell: self.table_cell }
    }

    pub(in crate::chat::transcript) fn text<'a, T: 'a>(&self, spans: Vec<Span<'a, Uri>>, size: Pixels, line_height: LineHeight, font: Font) -> Element<'a, Message, T> {
        Element::new(Selectable { spans, size, line_height, font, selection: self.part() })
    }

    pub(in crate::chat::transcript) fn atom<'a>(&self, source: String, body: NativeElement<'a, Message>) -> NativeElement<'a, Message> {
        Element::new(Atom { source, body, selection: self.part() })
    }
}

struct SelectionArea<'a> {
    body: Element<'a, Message>,
    group: Group,
}

impl Widget<Message, Theme, Renderer> for SelectionArea<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<Gesture>() }
    fn state(&self) -> tree::State { tree::State::new(Gesture::default()) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.body)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.body)); }
    fn size(&self) -> Size<Length> { self.body.as_widget().size() }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.group.set(*tree.state.downcast_ref::<Gesture>());
        let node = self.body.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        *tree.state.downcast_mut::<Gesture>() = self.group.gesture();
        node
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.body.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let stored = tree.state.downcast_mut::<Gesture>();
        let reset = matches!(event, Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) | Event::Window(iced::window::Event::Unfocused));
        if reset && stored.anchor.is_some() { shell.request_redraw(); }
        self.group.set(if reset { Gesture::default() } else { *stored });
        self.group.0.drag_distance.set(f32::INFINITY);
        let copying = stored.anchor != stored.end && layout.bounds().intersects(viewport) && !shell.is_event_captured()
            && matches!(event, Event::Keyboard(keyboard::Event::KeyPressed { key, physical_key, modifiers, .. })
                if modifiers.command() && !modifiers.alt() && !modifiers.shift()
                    && key.to_latin(*physical_key).is_some_and(|c| c.eq_ignore_ascii_case(&'c')));
        self.group.0.copying.set(copying);
        self.body.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        if copying {
            self.group.0.copying.set(false);
            let text = self.group.0.copied.take().text;
            if !text.is_empty() && !shell.is_event_captured() {
                shell.publish(Message::Copy(text));
                shell.capture_event();
            }
        }
        let mut gesture = self.group.gesture();
        if gesture.end != stored.end { shell.request_redraw(); }
        if matches!(event, Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))) && let Some(press) = gesture.press.take() {
            if !press.dragged { gesture = Gesture::default(); }
            self.group.set(gesture);
            shell.request_redraw();
            shell.capture_event();
        }
        *stored = gesture;
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        self.body.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor,
        viewport: &Rectangle, renderer: &Renderer,
    ) -> mouse::Interaction {
        self.body.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
}
