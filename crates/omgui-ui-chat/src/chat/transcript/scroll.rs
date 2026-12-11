use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, overlay, renderer};
use iced::advanced::widget::{self, operation::{self, Outcome}};
use iced::widget::{Id, Scrollable};
use iced::{Event, Length, Rectangle, Renderer, Size, Task, Theme, Vector, keyboard, mouse};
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

/// Locate the first rendered line of the occurrence in the materialized row.
pub(super) fn locate(scroll: Id, row: Id, marker: Id) -> Task<super::Message> {
    widget::operate(Locate { scroll, row, marker, viewport: None, row_y: None, hit: None })
}

struct Locate {
    scroll: Id,
    row: Id,
    marker: Id,
    viewport: Option<f32>,
    row_y: Option<f32>,
    hit: Option<Rectangle>,
}

impl Operation<super::Message> for Locate {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<super::Message>)) { operate(self); }

    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, _: Rectangle, _: Vector, _: &mut dyn operation::Scrollable) {
        if id == Some(&self.scroll) { self.viewport = Some(bounds.height); }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&self.row) { self.row_y = Some(bounds.y); }
    }

    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, _: &str) {
        if id == Some(&self.marker) { self.hit = Some(bounds); }
    }

    fn finish(&self) -> Outcome<super::Message> {
        match (self.viewport, self.row_y, self.hit) {
            (Some(viewport), Some(row_y), Some(hit)) => Outcome::Some(super::Message::FindLocated {
                marker: self.marker.clone(), within: (hit.center_y() - row_y - viewport / 2.0).max(0.0),
            }),
            _ => Outcome::None,
        }
    }
}
