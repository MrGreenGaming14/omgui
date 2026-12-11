use super::Message;
use iced::advanced::widget::{Operation, Tree, operation::Focusable, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, Shell, Widget, layout, renderer};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{button, text};
use iced::{Color, Event, Length, Rectangle, Renderer, Size, mouse, window};
use omgui_ui_kit::style::{self, ButtonKind};
use omgui_ui_kit::theme::{ColorRole, SpaceRole as Sp, TextRole as T, sp, tokens};
use omgui_ui_kit::widgets::{NativeElement, NativeTheme, typed_plain};
use std::cell::Cell;

pub(super) fn open<'a>(url: &'a str, label: String) -> NativeElement<'a, Message> {
    let kind = ButtonKind::Secondary;
    let button = button(typed_plain(label, T::Caption).wrapping(text::Wrapping::WordOrGlyph))
        .class(kind).padding(style::button_padding(kind, [sp(Sp::Xs), sp(Sp::S)]))
        .on_press_with(move || Message::OpenImage(url.to_owned()));
    NativeElement::new(Open { url, button })
}

// Iced's Button handles pointer/touch but does not participate in focus traversal.
struct Open<'a> {
    url: &'a str,
    button: button::Button<'a, Message, NativeTheme>,
}

struct Focus {
    url: String,
    focused: bool,
    pressed: Option<Named>,
    hidden: Cell<bool>,
}

impl Focus {
    fn new(url: &str) -> Self { Self { url: url.to_owned(), focused: false, pressed: None, hidden: Cell::new(false) } }
}

impl Focusable for Focus {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) { self.focused = true; }
    fn unfocus(&mut self) { self.focused = false; self.pressed = None; }
}

impl Widget<Message, NativeTheme, Renderer> for Open<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<Focus>() }
    fn state(&self) -> tree::State { tree::State::new(Focus::new(self.url)) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.button as &dyn Widget<Message, NativeTheme, Renderer>)] }
    fn diff(&self, tree: &mut Tree) {
        let focus = tree.state.downcast_mut::<Focus>();
        if focus.url != self.url {
            *focus = Focus::new(self.url);
            tree.children = self.children();
        } else {
            tree.children[0].diff(&self.button as &dyn Widget<Message, NativeTheme, Renderer>);
        }
    }
    fn size(&self) -> Size<Length> { Widget::size(&self.button) }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.button.layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        let focus = tree.state.downcast_mut::<Focus>();
        if !focus.hidden.get() { operation.focusable(None, layout.bounds(), focus); }
        self.button.operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor,
        renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle,
    ) {
        let focus = tree.state.downcast_mut::<Focus>();
        let bounds = layout.bounds();
        focus.hidden.set(!bounds.intersects(viewport));
        let cursor = if cursor.is_over(*viewport) { cursor } else { mouse::Cursor::Unavailable };
        if focus.hidden.get() || matches!(event, Event::Window(window::Event::Unfocused))
            || matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_))) && !cursor.is_over(bounds) {
            if focus.focused { shell.request_redraw(); }
            focus.unfocus();
        }
        if focus.focused && !shell.is_event_captured() {
            match event {
                Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(key @ (Named::Enter | Named::Space)), modifiers, repeat, .. }) if modifiers.is_empty() => {
                    if !repeat { focus.pressed = Some(*key); }
                    shell.capture_event();
                }
                Event::Keyboard(keyboard::Event::KeyReleased { key: Key::Named(key), modifiers, .. }) if focus.pressed == Some(*key) => {
                    focus.pressed = None;
                    if modifiers.is_empty() { shell.publish(Message::OpenImage(self.url.to_owned())); }
                    shell.capture_event();
                }
                _ => {}
            }
        }
        self.button.update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        if cursor.is_over(*viewport) { self.button.mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer) }
        else { mouse::Interaction::None }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &NativeTheme, style: &renderer::Style,
        layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let focus = tree.state.downcast_ref::<Focus>();
        focus.hidden.set(!bounds.intersects(viewport));
        if focus.hidden.get() { return }
        self.button.draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        if focus.focused {
            renderer.fill_quad(renderer::Quad {
                bounds,
                border: iced::border::color(tokens().color(ColorRole::Focus)).width(2.0),
                ..Default::default()
            }, Color::TRANSPARENT); // lint:allow — the outline must not cover the themed button.
        }
    }
}
