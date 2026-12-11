use super::geometry::paint_button;
use super::{NativeElement, plain, tip_if_cut, width_responsive};
use crate::icons::{Icon, inherited, scaled};
use crate::style::{self, ButtonKind};
use crate::text::{EllipsisMode, ellipsize_text, measure_text_width};
use crate::theme::{ColorRole, Corners, SpaceRole as Sp, StyleState, TextRole as T, TokenSet, builtin_tokens, for_theme, sp, tokens};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{button::Status, row, text};
use iced::{Alignment, Element, Event, Fill, Length, Padding, Rectangle, Renderer, Size, Theme, Vector, mouse, touch, window};
use std::cell::Cell;
use std::sync::Arc;

/// The sidebar's New session surface. The hint is optional and is dropped before truncating the title.
pub fn new_session<'a, M: Clone + 'a>(hint: Option<String>, on: Option<M>) -> Element<'a, M> {
    let kind = ButtonKind::NewSession;
    let content = width_responsive(move |budget| {
        const TITLE: &str = "New session";
        let t = tokens();
        let title_size = t.text(T::Body);
        let font = t.font(T::Body);
        let title_width = measure_text_width(TITLE, title_size, font);
        let gap = t.space(Sp::S);
        let icon_width = scaled(t.text(T::Label));
        let plus = (title_width + icon_width + gap <= budget).then(|| inherited(Icon::Plus, T::Label));
        let title_budget = if plus.is_some() { budget - icon_width - gap } else { budget };
        let keys = hint.as_ref()
            .filter(|hint| title_width + gap + measure_text_width(hint, t.text(T::Caption), t.font(T::Caption)) <= title_budget)
            .map(|hint| plain(hint.clone(), T::Caption).wrapping(text::Wrapping::None));
        let title = if title_width <= title_budget {
            plain(TITLE, T::Body).width(Fill).wrapping(text::Wrapping::None).into()
        } else {
            let shown = ellipsize_text(TITLE, title_budget, title_size, font, EllipsisMode::End);
            tip_if_cut(plain(shown.clone(), T::Body).width(Fill).wrapping(text::Wrapping::None).into(), &shown, TITLE)
        };
        row![plus, title, keys].width(Fill).spacing(gap).align_y(Alignment::Center).into()
    });
    let padding = [sp(Sp::Xs) * 1.75, sp(Sp::S) * 1.25];
    Element::new(MeasuredButton::new(content, kind, padding.into(), on))
}

/// A caption action for native compound widgets that builds its message only on activation.
pub fn native_action_with<'a, M: Clone + 'a>(
    content: impl Into<NativeElement<'a, M>>,
    kind: ButtonKind,
    padding: impl Into<Padding>,
    id: Id,
    on_press: impl Fn() -> M + 'a,
) -> NativeElement<'a, M> {
    Element::new(MeasuredButton::with_theme(content.into(), kind, padding.into(), Some(Press::With(Box::new(on_press))), |_| tokens()).id(Some(id)))
}

enum Press<'a, M> {
    Message(M),
    With(Box<dyn Fn() -> M + 'a>),
}

impl<M: Clone> Press<'_, M> {
    fn message(&self) -> M {
        match self {
            Self::Message(message) => message.clone(),
            Self::With(build) => build(),
        }
    }
}

pub(super) struct Track<M> {
    pub press: M,
    pub enter: M,
    pub leave: M,
}

// Accessibility: role button (tile tab when selecting a tile); its text supplies
// the label. The rectangular target includes the cut. Focus traversal plus
// Enter/Space work independently of the mouse/touch drag tracker.
pub(super) struct MeasuredButton<'a, M, WTheme = Theme> {
    content: Element<'a, M, WTheme>,
    kind: ButtonKind,
    padding: Padding,
    cut: Corners<f32>,
    size: Size<Length>,
    on: Option<Press<'a, M>>,
    track: Option<Track<M>>,
    id: Option<Id>,
    draw_tokens: fn(&WTheme) -> Arc<TokenSet>,
}

impl<'a, M> MeasuredButton<'a, M> {
    pub(super) fn new(content: Element<'a, M>, kind: ButtonKind, default: Padding, on: Option<M>) -> Self {
        Self::with_theme(content, kind, default, on.map(Press::Message), for_theme)
    }
}

impl<'a, M, WTheme> MeasuredButton<'a, M, WTheme> {
    fn with_theme(content: Element<'a, M, WTheme>, kind: ButtonKind, default: Padding, on: Option<Press<'a, M>>, draw_tokens: fn(&WTheme) -> Arc<TokenSet>) -> Self {
        let t = tokens();
        let key = kind.key();
        let padding = t.look_with(key, style::button_state(kind, Status::Active)).padding(default);
        let mut cut = Corners::<f32>::default();
        if let Some(states) = t.styles.get(&key) {
            for spec in states.0.iter().flatten() {
                cut.top_left = cut.top_left.max(spec.cut.top_left.unwrap_or_default());
                cut.top_right = cut.top_right.max(spec.cut.top_right.unwrap_or_default());
                cut.bottom_left = cut.bottom_left.max(spec.cut.bottom_left.unwrap_or_default());
                cut.bottom_right = cut.bottom_right.max(spec.cut.bottom_right.unwrap_or_default());
            }
        }
        let size = content.as_widget().size_hint();
        Self { content, kind, padding, cut, size: Size::new(size.width.fluid(), size.height.fluid()), on, track: None, id: None, draw_tokens }
    }

    pub(super) fn track(mut self, track: Option<Track<M>>) -> Self { self.track = track; self }
    pub(super) fn id(mut self, id: Option<Id>) -> Self { self.id = id; self }
}

fn clear_cut(mut padding: Padding, cut: Corners<f32>, max: f32) -> Padding {
    padding.left = padding.left.max(cut.top_left.min(max) - padding.top).max(cut.bottom_left.min(max) - padding.bottom);
    padding.right = padding.right.max(cut.top_right.min(max) - padding.top).max(cut.bottom_right.min(max) - padding.bottom);
    padding
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pointer { Mouse, Finger(touch::Finger) }

fn pointer_press(event: &Event) -> Option<Pointer> {
    match event {
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => Some(Pointer::Mouse),
        Event::Touch(touch::Event::FingerPressed { id, .. }) => Some(Pointer::Finger(*id)),
        _ => None,
    }
}

fn pointer_release(event: &Event) -> Option<(Pointer, bool)> {
    match event {
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Some((Pointer::Mouse, true)),
        Event::Touch(touch::Event::FingerLifted { id, .. }) => Some((Pointer::Finger(*id), true)),
        Event::Touch(touch::Event::FingerLost { id, .. }) => Some((Pointer::Finger(*id), false)),
        _ => None,
    }
}

#[derive(Default)]
struct State {
    id: Option<Id>,
    pointer: Option<Pointer>,
    key: Option<Named>,
    focused: bool,
    hovered: bool,
    hidden: Cell<bool>,
}

impl Focusable for State {
    fn is_focused(&self) -> bool { self.focused }
    fn focus(&mut self) { self.focused = true; }
    fn unfocus(&mut self) { self.focused = false; self.key = None; }
}

impl<M: Clone, WTheme> Widget<M, WTheme, Renderer> for MeasuredButton<'_, M, WTheme> {
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State { id: self.id.clone(), ..State::default() }) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.content)] }
    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        if state.id != self.id { *state = State { id: self.id.clone(), ..State::default() }; }
        tree.diff_children(std::slice::from_ref(&self.content));
    }
    fn size(&self) -> Size<Length> { self.size }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let mut layout = |padding| layout::padded(limits, self.size.width, self.size.height, padding, |limits| {
            self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
        });
        let node = layout(self.padding);
        let max = limits.max().width.min(node.size().height) / 2.0;
        let padding = clear_cut(self.padding, self.cut, max);
        if self.padding == padding { node } else { layout(padding) }
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        // Keep the original container id available to bounds/scroll operations.
        operation.container(self.id.as_ref(), bounds);
        if self.on.is_some() && !state.hidden.get() {
            operation.focusable(self.id.as_ref(), bounds, state);
        }
        operation.traverse(&mut |op| {
            self.content.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, op);
        });
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle) {
        let visible = layout.bounds().intersection(viewport);
        let over = visible.is_some_and(|area| cursor.is_over(area));
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout.children().next().unwrap(), cursor, renderer, clipboard, shell, viewport);

        let state = tree.state.downcast_mut::<State>();
        state.hidden.set(visible.is_none());
        let before = (state.hovered, state.pointer, state.key, state.focused);
        if self.on.is_none() || visible.is_none() || matches!(event, Event::Window(window::Event::Unfocused)) {
            state.unfocus();
            state.pointer = None;
        }
        if over != state.hovered {
            state.hovered = over;
            if let Some(track) = &self.track {
                shell.publish((if over { &track.enter } else { &track.leave }).clone());
            }
        }
        if let Some(pointer) = pointer_press(event) {
            if !over { state.unfocus(); }
            // Pointer activation does not acquire keyboard focus; Tab owns focus traversal.
            if !shell.is_event_captured() && self.on.is_some() && over && state.pointer.is_none() {
                state.pointer = Some(pointer);
                if let Some(track) = &self.track { shell.publish(track.press.clone()); }
                shell.capture_event();
            }
        }
        if let Some((pointer, activate)) = pointer_release(event)
            && state.pointer == Some(pointer)
        {
            state.pointer = None;
            // The drag tracker owns release for tracked tabs, including drops outside this pill.
            if self.track.is_none() && activate && !shell.is_event_captured() {
                if over && let Some(on) = &self.on { shell.publish(on.message()); }
                shell.capture_event();
            }
        }
        if let Some(on) = &self.on {
            match event {
                Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(key @ (Named::Enter | Named::Space)), modifiers, repeat, .. })
                    if state.focused && modifiers.is_empty() && !shell.is_event_captured() =>
                {
                    if !repeat && state.key.is_none() { state.key = Some(*key); }
                    shell.capture_event();
                }
                Event::Keyboard(keyboard::Event::KeyReleased { key: Key::Named(key), modifiers, .. }) if state.key == Some(*key) => {
                    state.key = None;
                    if state.focused && modifiers.is_empty() && !shell.is_event_captured() {
                        shell.publish(on.message());
                        shell.capture_event();
                    }
                }
                _ => {}
            }
        }
        if before != (state.hovered, state.pointer, state.key, state.focused) && !matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            shell.request_redraw();
        }
    }

    fn mouse_interaction(&self, _: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, _: &Renderer) -> mouse::Interaction {
        if self.on.is_some() && layout.bounds().intersection(viewport).is_some_and(|area| cursor.is_over(area)) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &WTheme, _: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let visible = bounds.intersection(viewport);
        state.hidden.set(visible.is_none());
        let Some(visible) = visible else { return };
        let t = (self.draw_tokens)(theme);
        let status = if self.on.is_none() { Status::Disabled }
            else if state.key.is_some() || (state.pointer.is_some() && state.hovered) { Status::Pressed }
            else if state.hovered { Status::Hovered }
            else { Status::Active };
        let key = self.kind.key();
        let mut interaction = style::button_state(self.kind, status);
        interaction.hovered = state.hovered && !interaction.disabled;
        if self.track.is_some() && (interaction.hovered || interaction.pressed) && state.key.is_none() {
            // Tracked tabs had no pointer tint before recipes exposed independent
            // hover and press feedback. Preserve that default unless opted in.
            let generic = ButtonKind::Tab { active: interaction.selected }.key();
            let base = builtin_tokens(t.variant);
            let transient_changed = |k: crate::theme::StyleKey, state: StyleState| {
                t.styles.get(&k).and_then(|states| states.0[state as usize])
                    != base.styles.get(&k).and_then(|states| states.0[state as usize])
            };
            if ![StyleState::Hover, StyleState::SelectedHover, StyleState::Pressed].into_iter()
                .any(|state| transient_changed(key, state) || transient_changed(generic, state))
            {
                interaction.hovered = false;
                interaction.pressed = false;
            }
        }
        let normal = t.look_with(key, interaction);
        interaction.focused = state.focused && self.on.is_some();
        let look = if interaction.focused { t.look_with(key, interaction) } else { normal };
        let foreground = look.fg.unwrap_or_else(|| t.color(ColorRole::Text));
        let focus = (interaction.focused && (look.border == normal.border || look.border.width == 0.0 || look.border.color.a == 0.0))
            .then_some(foreground);
        if bounds.is_within(viewport) {
            paint_button(renderer, bounds, viewport, look, focus);
        } else {
            renderer.with_layer(*viewport, |r| paint_button(r, bounds, viewport, look, focus));
        }

        let child = layout.children().next().unwrap();
        if let Some(content_clip) = child.bounds().intersection(&visible) {
            renderer.with_layer(content_clip, |r| {
                self.content.as_widget().draw(&tree.children[0], r, theme, &renderer::Style { text_color: foreground }, child, cursor, &content_clip);
            });
        }
    }

    fn overlay<'a>(&'a mut self, tree: &'a mut Tree, layout: Layout<'a>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'a, M, WTheme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests;
