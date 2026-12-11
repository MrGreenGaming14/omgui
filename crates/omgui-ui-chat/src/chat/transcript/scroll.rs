use iced::advanced::widget::{Operation, Tree, operation::{self, scrollable as scroll_op}, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, overlay, renderer};
use iced::widget::{Id, Scrollable};
use iced::{Event, Length, Rectangle, Renderer, Size, Theme, Vector, keyboard, mouse};
use std::cell::Cell;

#[derive(Clone, Copy, Default)]
pub(super) struct Input {
    pub direct: bool,
    footnote_scroll: bool,
    modifiers: keyboard::Modifiers,
}

/// Iced calls the same viewport callback for direct scrolling and redraws.
/// Tag the callback with its event source without intercepting the event.
pub(super) struct InputSource<'a, M> {
    pub scrollable: Scrollable<'a, M>,
    pub input: &'a Cell<Input>,
    pub footnote_target: &'a Cell<Option<Id>>,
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
            Event::Window(iced::window::Event::RedrawRequested(_)) => std::mem::take(&mut input.footnote_scroll),
            _ => false,
        };
        self.input.set(input);
        self.scrollable.update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        if let Some(target) = self.footnote_target.take() {
            // A visible reference and its note belong to the same mounted virtual row.
            let mut find = FindNote { target, viewport: None, y: None };
            self.scrollable.operate(tree, layout, renderer, &mut find);
            if let Some((bounds, content, current)) = find.viewport && let Some(y) = find.y {
                let y = (y - content.y).clamp(0.0, (content.height - bounds.height).max(0.0));
                if y != current {
                    self.scrollable.operate(tree, layout, renderer, &mut ScrollNoteTo(y));
                    // The new viewport is reported on redraw, but this was a user gesture.
                    input.footnote_scroll = true;
                    shell.request_redraw();
                }
            }
        }
        input.direct = false;
        self.input.set(input);
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.scrollable.operate(tree, layout, renderer, operation);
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

struct FindNote {
    target: Id,
    viewport: Option<(Rectangle, Rectangle, f32)>,
    y: Option<f32>,
}

impl Operation for FindNote {
    fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation)) {
        if self.y.is_none() { children(self); }
    }

    fn scrollable(&mut self, _: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, _: &mut dyn operation::Scrollable) {
        self.viewport.get_or_insert((bounds, content, translation.y));
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&self.target) { self.y = Some(bounds.y); }
    }
}

// This is invoked on the transcript scrollable itself, not the whole widget tree.
struct ScrollNoteTo(f32);

impl Operation for ScrollNoteTo {
    fn traverse(&mut self, _: &mut dyn FnMut(&mut dyn Operation)) {}

    fn scrollable(&mut self, _: Option<&Id>, _: Rectangle, _: Rectangle, _: Vector, state: &mut dyn operation::Scrollable) {
        state.scroll_to(scroll_op::AbsoluteOffset { x: None, y: Some(self.0) });
    }
}
