use std::any::Any;

use iced::advanced::{Clipboard, InputMethod, Shell, layout, overlay, renderer, widget::{Id, Operation, Tree, Widget, operation::{Scrollable, TextInput}}};
use iced::{Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector, mouse};
use omgui_ui_core::app::Message;

/// An obscured layer stays mounted, but cannot receive input or take part in
/// focus traversal. Its last focused control is still focused when uncovered.
pub(super) fn view<'a>(active: bool, child: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    Element::new(FocusScope { active, palette: false, child: child.into() })
}

pub(super) fn palette(child: Element<'_, Message>) -> Element<'_, Message> {
    Element::new(FocusScope { active: true, palette: true, child })
}

struct FocusScope<'a> { active: bool, palette: bool, child: Element<'a, Message> }

impl Widget<Message, Theme, Renderer> for FocusScope<'_> {
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.child)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(&[self.child.as_widget()]); }
    fn size(&self) -> Size<Length> { self.child.as_widget().size() }
    fn size_hint(&self) -> Size<Length> { self.child.as_widget().size_hint() }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.child.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: layout::Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        // Handle Escape before the palette's editor or the global shortcut
        // subscription sees it; a single press closes only this layer.
        if self.palette && matches!(event, Event::Keyboard(key) if super::is_escape(key)) {
            use omgui_ui_core::shell::{Msg, palette};
            shell.publish(Message::Shell(Msg::Palette(palette::Message::Close)));
            shell.capture_event();
            return;
        }
        let widget = self.child.as_widget_mut();
        let state = &mut tree.children[0];
        if self.active {
            widget.update(state, event, layout, cursor, renderer, clipboard, shell, viewport);
            if matches!(event, Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)))
                && omgui_ui_chat::chat::transcript::resolve_pointer_focus(widget, state, layout, renderer)
            {
                shell.request_redraw();
            }
        } else if matches!(event, Event::Window(_)) {
            // Keep geometry sensors and redraws running behind the modal without
            // letting the previous editor request an input method for this window.
            let mut messages = Vec::new();
            let mut background = Shell::new(&mut messages);
            widget.update(state, event, layout, mouse::Cursor::Unavailable, renderer, clipboard, &mut background, viewport);
            *background.input_method_mut() = InputMethod::Disabled;
            shell.merge(background, std::convert::identity);
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: layout::Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        if self.active { self.child.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer) }
        else { mouse::Interaction::None }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: layout::Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        let cursor = if self.active { cursor } else { mouse::Cursor::Unavailable };
        self.child.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(&mut self, tree: &mut Tree, layout: layout::Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        let child = self.child.as_widget_mut();
        let state = &mut tree.children[0];
        if self.active { child.operate(state, layout, renderer, operation); }
        else { child.operate(state, layout, renderer, &mut WithoutFocus(operation)); }
    }

    fn overlay<'a>(&'a mut self, tree: &'a mut Tree, layout: layout::Layout<'a>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        if !self.active { return None; }
        self.child.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

struct WithoutFocus<'a>(&'a mut dyn Operation);

impl Operation for WithoutFocus<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        self.0.traverse(&mut |inner| operate(&mut WithoutFocus(inner)));
    }
    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) { self.0.container(id, bounds); }
    fn scrollable(&mut self, id: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, state: &mut dyn Scrollable) {
        self.0.scrollable(id, bounds, content, translation, state);
    }
    fn text_input(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn TextInput) { self.0.text_input(id, bounds, state); }
    fn text(&mut self, id: Option<&Id>, bounds: Rectangle, text: &str) { self.0.text(id, bounds, text); }
    fn custom(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Any) { self.0.custom(id, bounds, state); }
}
