use super::{LINE, Message, ScrollMetrics};
use iced::advanced::widget::{Id, Operation, Tree, operation::{self, Focusable}, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, overlay, renderer::{self, Renderer as _}};
use iced::widget::{Scrollable, scrollable::{AbsoluteOffset, RelativeOffset}};
use iced::{Color, Event, Length, Rectangle, Renderer, Size, Theme, Vector, border, keyboard, mouse, window};
use omgui_ui_kit::theme::{ColorRole, RadiusRole, for_theme};
use std::any::Any;
use std::cell::Cell;

#[derive(Clone, Copy, Default)]
pub(super) struct Input {
    pub direct: bool,
    modifiers: keyboard::Modifiers,
}

struct Focus {
    id: Id,
    focused: bool,
    pointer_request: bool,
}

impl Focusable for Focus {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) { self.focused = true; }
    fn unfocus(&mut self) { self.focused = false; }
}

#[derive(Default)]
struct PointerFocus {
    target: Option<Id>,
    changed: bool,
}

impl Operation for PointerFocus {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) { operate(self); }

    fn custom(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Any) {
        if let Some(focus) = state.downcast_mut::<Focus>() {
            if std::mem::take(&mut focus.pointer_request) {
                self.target = Some(focus.id.clone());
            } else if focus.focused {
                focus.unfocus();
                self.changed = true;
            }
        }
    }
}

/// Resolves a transcript's blank-space press against the active tree after
/// dispatch. Stacked controls (including the composer) may have captured the
/// press before the viewport saw it.
pub fn resolve_pointer_focus<M>(widget: &mut dyn Widget<M, Theme, Renderer>, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer) -> bool {
    let mut pointer = PointerFocus::default();
    widget.operate(tree, layout, renderer, &mut pointer);
    if let Some(id) = pointer.target {
        widget.operate(tree, layout, renderer, &mut operation::focusable::focus(id));
        true
    } else {
        pointer.changed
    }
}

#[derive(Clone, Copy)]
enum Navigation { Start, End, Line(f32), Page(f32) }

impl Navigation {
    fn key(event: &Event) -> Option<Self> {
        use keyboard::{Key, Modifiers, key::Named};
        let Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(key), modifiers, .. }) = event else { return None };
        match (*key, *modifiers) {
            (Named::Home, Modifiers::NONE | Modifiers::CTRL) => Some(Self::Start),
            (Named::End, Modifiers::NONE | Modifiers::CTRL) => Some(Self::End),
            (Named::ArrowUp, Modifiers::NONE) => Some(Self::Line(-1.0)),
            (Named::ArrowDown, Modifiers::NONE) => Some(Self::Line(1.0)),
            (Named::PageUp, Modifiers::NONE) => Some(Self::Page(-1.0)),
            (Named::PageDown, Modifiers::NONE) => Some(Self::Page(1.0)),
            _ => None,
        }
    }
}

struct Navigate {
    key: Navigation,
    inset: f32,
    metrics: ScrollMetrics,
}

impl Operation for Navigate {
    // This is invoked on the transcript scrollable itself, not its content.
    fn traverse(&mut self, _: &mut dyn FnMut(&mut dyn Operation)) {}

    fn scrollable(&mut self, _: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, state: &mut dyn operation::Scrollable) {
        let end = (content.height - bounds.height).max(0.0);
        let offset = match self.key {
            Navigation::Start => 0.0,
            Navigation::End => end,
            Navigation::Line(direction) => translation.y + direction * LINE,
            Navigation::Page(direction) => translation.y + direction * (bounds.height - self.inset - LINE).max(LINE),
        }.clamp(0.0, end);
        if offset == end {
            state.snap_to(RelativeOffset { x: None, y: Some(1.0) });
        } else if offset != translation.y {
            state.scroll_to(AbsoluteOffset { x: None, y: Some(offset) });
        }
        self.metrics = ScrollMetrics { offset, viewport: bounds.height, content: content.height };
    }
}

/// A focus target for the viewport, with Iced's scrollable state kept in its
/// own subtree. `input` still tags native scroll reports with their event source.
pub(super) struct Viewport<'a, M, F> {
    pub scrollable: Scrollable<'a, M>,
    pub input: &'a Cell<Input>,
    pub id: &'a Id,
    pub inset: f32,
    pub map: F,
}

impl<M, F: Fn(Message) -> M> Widget<M, Theme, Renderer> for Viewport<'_, M, F> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<Focus>() }
    fn state(&self) -> tree::State {
        tree::State::new(Focus { id: self.id.clone(), focused: false, pointer_request: false })
    }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.scrollable as &dyn Widget<M, Theme, Renderer>)] }
    fn diff(&self, tree: &mut Tree) {
        if tree.state.downcast_ref::<Focus>().id != *self.id { tree.state = self.state(); }
        tree.children[0].diff(&self.scrollable as &dyn Widget<M, Theme, Renderer>);
    }
    fn size(&self) -> Size<Length> { self.scrollable.size() }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.scrollable.layout(&mut tree.children[0], renderer, limits)
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle) {
        let mut input = self.input.get();
        if let Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) = event {
            input.modifiers = *modifiers;
        }
        input.direct = match event {
            Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { x, y } }) => {
                let vertical = if input.modifiers.shift() && !cfg!(target_os = "macos") { x } else { y };
                *vertical != 0.0
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { y, .. } }) => *y != 0.0,
            Event::Mouse(_) | Event::Touch(_) => true,
            _ => false,
        };
        self.input.set(input);
        let child = &mut tree.children[0];
        self.scrollable.update(child, event, layout, cursor, renderer, clipboard, shell, viewport);
        input.direct = false;
        self.input.set(input);

        let focus = tree.state.downcast_mut::<Focus>();
        let bounds = layout.bounds();
        if matches!(event, Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))) {
            focus.pointer_request = !shell.is_event_captured() && cursor.is_over(bounds) && cursor.is_over(*viewport);
        } else if focus.focused && matches!(event, Event::Window(window::Event::Unfocused)) {
            focus.unfocus();
            shell.request_redraw();
        }
        if focus.focused && bounds.intersects(viewport) && !shell.is_event_captured() && let Some(key) = Navigation::key(event) {
            let mut navigation = Navigate { key, inset: self.inset, metrics: ScrollMetrics::default() };
            self.scrollable.operate(child, layout, renderer, &mut navigation);
            // Update virtualization and following now, not from Iced's later redraw report.
            shell.publish((self.map)(Message::Scrolled { metrics: navigation.metrics, direct: true }));
            shell.capture_event();
            shell.request_redraw();
        }
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        let focus = tree.state.downcast_mut::<Focus>();
        let bounds = layout.bounds();
        operation.focusable(Some(self.id), bounds, focus);
        operation.custom(Some(self.id), bounds, focus);
        self.scrollable.operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.scrollable.mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.scrollable.draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        let bounds = layout.bounds();
        if tree.state.downcast_ref::<Focus>().focused && let Some(clip) = bounds.intersection(viewport) {
            let tokens = for_theme(theme);
            let border = border::rounded(tokens.radius(RadiusRole::Row)).width(2).color(tokens.color(ColorRole::Focus));
            renderer.with_layer(clip, |renderer| renderer.fill_quad(renderer::Quad { bounds, border, ..renderer::Quad::default() }, Color::TRANSPARENT)); // lint:allow draw only the themed focus outline
        }
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        self.scrollable.overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}
