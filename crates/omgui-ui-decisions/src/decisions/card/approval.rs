use std::cell::Cell;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::{Operation, Tree, Widget, operation::Focusable, tree};
use iced::advanced::{Clipboard, Shell, overlay};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{Id, button, row};
use iced::{Border, Color, Element, Event, Length, Rectangle, Renderer, Size, Theme, Vector, mouse, touch, window};
use omgui_core::{NodeId, answer};
use omgui_session::decision::Decision;
use omgui_ui_kit::style as kit;
use omgui_ui_kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, for_theme, sp};
use omgui_ui_kit::widgets::{code, plain};

use super::{CardMsg, choice_kind};

pub(super) const KEY_HINT: &str = "From the composer, press Shift+Tab to focus choices. Then press a number and Enter.";

type Keys = [Option<usize>; 3];

pub(super) fn choices<'a>(decision: &Decision, focus: Option<&Id>) -> Element<'a, CardMsg> {
    let mut keys = [None; 3];
    let controls = row(decision.approvals().into_iter().enumerate().map(|(index, (value, title, _))| {
        // Keep Deny on 3 even when the harness doesn't offer a session grant.
        let digit = if value == answer::DENY { 3 } else { index + 1 };
        keys[digit - 1] = Some(index);
        let content = row![code(digit, T::Caption), plain(title, T::Label)].spacing(sp(Sp::S)).align_y(iced::Alignment::Center);
        let kind = choice_kind(value);
        button(content).padding(kit::button_padding(kind, [sp(Sp::Xs), sp(Sp::M)])).style(kit::button(kind))
            .on_press_maybe(focus.map(|_| CardMsg::Choose(decision.id, digit - 1))).into()
    })).spacing(sp(Sp::S)).into();
    match focus {
        Some(id) => Element::new(Choices { controls, id: id.clone(), decision: decision.id, keys }),
        None => controls,
    }
}

// The row is one tab stop, with numbered selection and explicit confirmation.
// Its buttons keep their own pointer targets. Leaving the row disarms Enter.
struct Choices<'a> {
    controls: Element<'a, CardMsg>,
    id: Id,
    decision: NodeId,
    keys: Keys,
}

struct State {
    id: Id,
    focused: bool,
    selected: Option<usize>,
    hidden: Cell<bool>,
}

impl State {
    fn new(id: Id) -> Self { Self { id, focused: false, selected: None, hidden: Cell::new(false) } }
}

impl Focusable for State {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) { self.focused = true; }
    fn unfocus(&mut self) { self.focused = false; self.selected = None; }
}

impl Widget<CardMsg, Theme, Renderer> for Choices<'_> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State::new(self.id.clone())) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.controls)] }
    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.id != self.id { *state = State::new(self.id.clone()); }
        state.selected = state.selected.filter(|&slot| self.keys[slot].is_some());
        tree.diff_children(std::slice::from_ref(&self.controls));
    }
    fn size(&self) -> Size<Length> { self.controls.as_widget().size() }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.controls.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.controls.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
        let state = tree.state.downcast_mut::<State>();
        if !state.hidden.get() { operation.focusable(Some(&self.id), layout.bounds(), state); }
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, CardMsg>, viewport: &Rectangle) {
        self.controls.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        let visible = layout.bounds().intersection(viewport);
        let state = tree.state.downcast_mut::<State>();
        state.hidden.set(visible.is_none());
        let before = (state.focused, state.selected);
        let disarm = match event {
            // Scrollable can forward an outside press with a levitating cursor.
            Event::Mouse(mouse::Event::ButtonPressed(_)) => !visible.is_some_and(|area| cursor.is_over(area)),
            Event::Touch(touch::Event::FingerPressed { position, .. }) => !visible.is_some_and(|area| area.contains(*position)),
            Event::Window(window::Event::Unfocused) => true,
            _ => visible.is_none(),
        };
        if disarm {
            state.unfocus();
        }
        if state.focused && !shell.is_event_captured()
            && let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, repeat, .. }) = event
            && modifiers.is_empty()
        {
            match key.as_ref() {
                Key::Named(Named::Enter) => {
                    if !repeat && let Some(slot) = state.selected.take() {
                        shell.publish(CardMsg::Choose(self.decision, slot));
                    }
                    shell.capture_event();
                }
                Key::Character(digit) => {
                    let slot = match digit { "1" => Some(0), "2" => Some(1), "3" => Some(2), _ => None };
                    if let Some(slot) = slot.filter(|&slot| self.keys[slot].is_some()) {
                        if !repeat { state.selected = Some(slot); }
                        shell.capture_event();
                    }
                }
                _ => {}
            }
        }
        if before != (state.focused, state.selected) { shell.request_redraw(); }
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.controls.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.controls.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        let state = tree.state.downcast_ref::<State>();
        let visible = layout.bounds().intersection(viewport);
        state.hidden.set(visible.is_none());
        if let Some(clip) = visible.filter(|_| state.focused) {
            let bounds = state.selected.and_then(|slot| self.keys[slot]).and_then(|index| layout.children().nth(index))
                .map_or_else(|| layout.bounds(), |child| child.bounds());
            let color = for_theme(theme).color(C::Focus);
            renderer.with_layer(clip, |renderer| {
                renderer.fill_quad(renderer::Quad { bounds, border: Border { color, width: 2.0, ..Border::default() }, ..Default::default() }, Color::TRANSPARENT); // lint:allow draw only the focus outline
            });
        }
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, CardMsg, Theme, Renderer>> {
        self.controls.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}
