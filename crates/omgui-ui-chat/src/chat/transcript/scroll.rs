use iced::advanced::widget::operation::{Focusable, Scrollable as ScrollState, TextInput};
use iced::advanced::widget::{Id, Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, overlay, renderer};
use iced::widget::Scrollable;
use iced::{Event, Length, Rectangle, Renderer, Size, Theme, Vector, keyboard, mouse};
use std::any::Any;
use std::cell::Cell;

#[derive(Clone, Copy, Default)]
pub(super) struct Input {
    pub direct: bool,
    modifiers: keyboard::Modifiers,
}

/// Iced calls the same viewport callback for direct scrolling and redraws.
/// Tag the callback with its event source without intercepting the event.
pub(super) struct InputSource<'a, M> {
    pub scrollable: Scrollable<'a, M>,
    pub input: &'a Cell<Input>,
}

impl<M> Widget<M, Theme, Renderer> for InputSource<'_, M> {
    fn tag(&self) -> tree::Tag { self.scrollable.tag() }
    fn state(&self) -> tree::State { self.scrollable.state() }
    fn children(&self) -> Vec<Tree> { self.scrollable.children() }
    fn diff(&self, tree: &mut Tree) { self.scrollable.diff(tree); }
    fn size(&self) -> Size<Length> { self.scrollable.size() }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.scrollable.layout(tree, renderer, limits)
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
        self.scrollable.update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        input.direct = false;
        self.input.set(input);
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.scrollable.operate(tree, layout, renderer, &mut VisibleFocus { operation, viewport: None });
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.scrollable.mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.scrollable.draw(tree, renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        self.scrollable.overlay(tree, layout, renderer, viewport, translation)
    }
}

/// The virtual list mounts overscan rows. Use the scrollable's current translation
/// to filter focus, even if an overscan widget has not received an update or draw.
struct VisibleFocus<'a> {
    operation: &'a mut dyn Operation,
    viewport: Option<Rectangle>,
}

impl Operation for VisibleFocus<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        let viewport = self.viewport;
        self.operation.traverse(&mut |operation| operate(&mut VisibleFocus { operation, viewport }));
    }

    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, state: &mut dyn ScrollState) {
        // Scrollable reports its own bounds before traversing content in unshifted coordinates.
        self.viewport.get_or_insert_with(|| bounds + translation);
        self.operation.scrollable(id, bounds, content, translation, state);
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if self.viewport.is_none_or(|viewport| viewport.intersects(&bounds)) {
            self.operation.focusable(id, bounds, state);
        } else {
            state.unfocus();
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) { self.operation.container(id, bounds); }
    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) { self.operation.text_input(id, bounds, state); }
    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) { self.operation.text(id, bounds, text); }
    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) { self.operation.custom(id, bounds, state); }
}
