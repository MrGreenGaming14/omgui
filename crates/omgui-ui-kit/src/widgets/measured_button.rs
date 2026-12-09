use super::geometry::paint_button;
use super::{plain, tip_if_cut, width_responsive};
use crate::icons::{Icon, inherited, scaled};
use crate::style::{self, ButtonKind};
use crate::text::{EllipsisMode, ellipsize_text, measure_text_width};
use crate::theme::{ColorRole, Corners, SpaceRole as Sp, StyleState, TextRole as T, builtin_tokens, for_theme, sp, tokens};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Renderer as _};
use iced::advanced::widget::operation::Focusable;
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, overlay};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{button::Status, row, text};
use iced::{Alignment, Element, Event, Fill, Length, Padding, Rectangle, Renderer, Size, Theme, Vector, mouse, touch, window};
use std::cell::Cell;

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

pub(super) struct Track<M> {
    pub press: M,
    pub enter: M,
    pub leave: M,
}

// Accessibility: role button (tile tab when selecting a tile); its text supplies
// the label. The rectangular target includes the cut. Focus traversal plus
// Enter/Space work independently of the mouse/touch drag tracker.
pub(super) struct MeasuredButton<'a, M> {
    content: Element<'a, M>,
    kind: ButtonKind,
    padding: Padding,
    cut: Corners<f32>,
    size: Size<Length>,
    on: Option<M>,
    track: Option<Track<M>>,
    id: Option<Id>,
}

impl<'a, M> MeasuredButton<'a, M> {
    pub(super) fn new(content: Element<'a, M>, kind: ButtonKind, default: Padding, on: Option<M>) -> Self {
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
        Self { content, kind, padding, cut, size: Size::new(size.width.fluid(), size.height.fluid()), on, track: None, id: None }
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

impl<M: Clone> Widget<M, Theme, Renderer> for MeasuredButton<'_, M> {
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
                if over && let Some(on) = &self.on { shell.publish(on.clone()); }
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
                        shell.publish(on.clone());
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

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, _: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let visible = bounds.intersection(viewport);
        state.hidden.set(visible.is_none());
        let Some(visible) = visible else { return };
        let t = for_theme(theme);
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

    fn overlay<'a>(&'a mut self, tree: &'a mut Tree, layout: Layout<'a>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'a, M, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_session_uses_the_full_width_and_drops_its_shortcut_before_its_title() {
        use iced_test::Simulator;
        const HINT: &str = "Ctrl+Shift+N";
        crate::fonts::load_builtin();
        let view = || new_session(Some(HINT.into()), Some("start"));
        let mut wide = Simulator::with_size(iced::Settings::default(), Size::new(250.0, 80.0), view());
        let title = wide.find("New session").unwrap().bounds();
        let hint = wide.find(HINT).unwrap().bounds();
        assert!(title.x + title.width <= hint.x);
        wide.point_at((248.0, title.center_y()));
        wide.simulate(iced_test::simulator::click());
        assert_eq!(wide.into_messages().collect::<Vec<_>>(), ["start"]);

        let mut narrow = Simulator::with_size(iced::Settings::default(), Size::new(138.0, 80.0), view());
        assert!(narrow.find("New session").is_ok());
        assert!(narrow.find(HINT).is_err());
    }

    #[test]
    fn both_cut_corners_clear_the_text_column_without_changing_vertical_padding() {
        let pad = Padding { top: 3.0, bottom: 8.0, left: 4.0, right: 4.0 };
        let cut = Corners { top_left: 14.0, bottom_left: 15.0, top_right: 0.0, bottom_right: 10.0 };
        assert_eq!(clear_cut(pad, cut, 9.0), Padding { left: 6.0, ..pad });
        assert_eq!(clear_cut(pad, cut, 15.0), Padding { left: 11.0, ..pad });
    }

    #[test]
    fn tracked_chamfer_keeps_its_rectangular_hit_target_separate_from_close() {
        use super::super::{Tab, tab_strip_tracked};
        use iced::widget::button;
        crate::fonts::load_builtin();
        let mut theme = (*tokens()).clone();
        let recipe = "[style.tile.tab.selected]\ncut.bottom_right = 12\n".parse::<toml::Table>().unwrap();
        assert!(theme.apply_table(&recipe).is_empty());
        crate::theme::set_active(theme);
        let id = "chamfer-test-pill";
        let tab = Tab { label: "Chat", icon: None, active: true, on: "select", id: Some(id.into()),
            trailing: Some(button("Close tile").on_press("close").into()) };
        let strip = tab_strip_tracked([tab], |_| "drag", |_| "enter", |_| "leave", None, false);
        let mut ui = iced_test::Simulator::new(strip);
        ui.click("Close tile").unwrap();
        let bounds = ui.find(Id::new(id)).unwrap().visible_bounds().unwrap();
        ui.point_at((bounds.x + bounds.width - 1.0, bounds.y + bounds.height - 1.0));
        ui.simulate(iced_test::simulator::click());
        let actions: Vec<_> = ui.into_messages().filter(|m| *m != "enter" && *m != "leave").collect();
        assert_eq!(actions, ["close", "drag"]);
    }

    #[test]
    fn keyboard_activation_does_not_start_a_tab_drag() {
        use iced::advanced::{clipboard, renderer::Headless, widget::operation::focusable};
        use iced_test::runtime::{UserInterface, user_interface::Cache};
        use iced_test::simulator::{press_key, release_key, tap_key};
        crate::fonts::load_builtin();
        let mut renderer = iced_test::futures::futures::executor::block_on(<Renderer as Headless>::new(crate::fonts::DEFAULT, iced::Pixels(14.0), None)).unwrap();
        let id = Id::new("keyboard-tab");
        let pill = MeasuredButton::new(plain("Chat", T::Label).into(), ButtonKind::TileTab { active: true }, Padding::from(4.0), Some("select"))
            .id(Some(id.clone())).track(Some(Track { press: "drag", enter: "enter", leave: "leave" }));
        let mut ui = UserInterface::build(Element::new(pill), Size::new(200.0, 80.0), Cache::default(), &mut renderer);
        let mut messages = Vec::new();
        ui.operate(&renderer, &mut focusable::focus(id));
        let enter = Key::Named(Named::Enter);
        let space = Key::Named(Named::Space);
        let events = tap_key(enter, None).chain(tap_key(space.clone(), None)).chain([press_key(space.clone(), None)]).collect::<Vec<_>>();
        let _ = ui.update(&events, mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
        assert_eq!(messages, ["select", "select"]);
        ui.operate(&renderer, &mut focusable::unfocus());
        let _ = ui.update(&[release_key(space)], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
        assert_eq!(messages, ["select", "select"]);
    }
}
