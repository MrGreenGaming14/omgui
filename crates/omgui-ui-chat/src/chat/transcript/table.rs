use super::Message;
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, overlay, renderer};
use iced::{Event, Length, Rectangle, Renderer, Size, Vector, mouse};
use omgui_ui_kit::widgets::{NativeElement, NativeTheme};
use std::{cell::Cell, rc::Rc};

pub(super) enum Width {
    Cell,
    Table { columns: usize, padding: f32, minimum: f32 },
}

/// Give Iced's horizontally scrollable Markdown table finite-width cells.
/// Iced owns the table's row layout and selection widgets; its Markdown rows
/// are opaque to visitors, so pass the width to each cell during layout.
pub(super) struct Wrap<'a> {
    pub element: NativeElement<'a, Message>,
    pub cap: Rc<Cell<f32>>,
    pub width: Width,
}

impl Widget<Message, NativeTheme, Renderer> for Wrap<'_> {
    fn tag(&self) -> tree::Tag { self.element.as_widget().tag() }
    fn state(&self) -> tree::State { self.element.as_widget().state() }
    fn children(&self) -> Vec<Tree> { self.element.as_widget().children() }
    fn diff(&self, tree: &mut Tree) { self.element.as_widget().diff(tree); }
    fn size(&self) -> Size<Length> { self.element.as_widget().size() }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let widget = self.element.as_widget_mut();
        match self.width {
            Width::Cell => widget.layout(tree, renderer, &limits.max_width(self.cap.get())),
            Width::Table { columns, padding, minimum } => {
                let available = limits.max().width;
                let fair = (available / columns as f32 - padding).max(minimum);
                self.cap.set(fair);
                let node = widget.layout(tree, renderer, limits);
                // With two columns an unused part of the equal split can go
                // to the longer column, without widening short labels.
                if columns == 2 && let Some(content) = node.children().first() {
                    let spare = available - content.size().width;
                    if spare > 1.0 && (fair + padding) * 2.0 <= available + f32::EPSILON {
                        self.cap.set(fair + spare);
                        let expanded = widget.layout(tree, renderer, limits);
                        if expanded.children().first().is_none_or(|child| child.size().width <= available) { return expanded }
                        self.cap.set(fair);
                        return widget.layout(tree, renderer, limits);
                    }
                }
                node
            }
        }
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        // Iced's horizontal scrollable also claims touch drags with no
        // overflow. A fitting table must let the transcript handle them.
        if matches!(self.width, Width::Table { .. }) && matches!(event, Event::Touch(_))
            && layout.children().next().is_some_and(|body| body.bounds().width <= layout.bounds().width) {
            return;
        }
        self.element.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.element.as_widget_mut().operate(tree, layout, renderer, operation);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.element.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &NativeTheme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.element.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, NativeTheme, Renderer>> {
        self.element.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}
