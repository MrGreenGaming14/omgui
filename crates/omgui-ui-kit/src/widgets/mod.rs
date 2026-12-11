mod controls;
mod form;
mod geometry;
mod measured_button;
mod native;
mod popover;
mod spinner;
mod virtual_list;

pub use controls::{checkbox, editor_field, input, input_bare, radio, scrollable, select, toggler};
pub use form::{Field, Form, action, check, confirm, dot, editor, errors, field, form_view, labeled, list_editor, move_item, pick, reorder, scroll, section, status};
pub use geometry::sidebar_list;
pub use measured_button::{native_action_with, new_session};
pub use native::{NativeElement, NativeTheme, markdown_view};
pub use popover::popover;
pub use spinner::{Spinner, spinner};
pub use virtual_list::{Heights, VirtualList, scroll_target};

use crate::icons::tinted;
use crate::style::{self, ButtonKind, MeterPart, Surface, Tone};
use crate::theme::{AlphaRole, ColorRole, LayoutRole, Paint, RadiusRole, SpaceRole, StyleState, TextRole, builtin_tokens, for_theme, sp, tokens};
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell, overlay, renderer};
use iced::widget::{Space, button, column, container, row, rule, stack, text, tooltip};
use iced::{Alignment, Element, Event, Fill, FillPortion, Length, Padding, Rectangle, Size, Theme, Vector, border, mouse};
use crate::icons::Icon;

/// Token size + token font + token line height; inherits its colour (use inside buttons, or chain .style/.color).
pub fn plain<'a>(s: impl text::IntoFragment<'a>, r: TextRole) -> text::Text<'a> {
    typed_plain(s, r)
}

/// Like [`plain`], but uses the caller's widget theme.
pub fn typed_plain<'a, T: text::Catalog + 'a>(s: impl text::IntoFragment<'a>, r: TextRole) -> text::Text<'a, T> {
    let t = tokens();
    text(s).size(t.text(r)).font(t.font(r)).line_height(text::LineHeight::Relative(t.line_height))
}

/// `plain` with the `font.mono` family (keeps role `r`'s size).
pub fn code<'a>(s: impl text::IntoFragment<'a>, r: TextRole) -> text::Text<'a> {
    plain(s, r).font(tokens().font(TextRole::Mono))
}

/// Text with the named tone instead of inheriting its colour.
pub fn label<'a>(s: impl text::IntoFragment<'a>, r: TextRole, tone: Tone) -> text::Text<'a> {
    plain(s, r).style(style::text(tone))
}

fn button_foreground_overridden(kind: ButtonKind) -> bool {
    let t = tokens();
    let base = builtin_tokens(t.variant);
    let key = kind.key();
    if key.fallback().is_none() && t.styles.get(&key) == base.styles.get(&key) {
        return false;
    }
    StyleState::ALL.iter().any(|&state| t.spec_of(key, state).fg != base.spec_of(key, state).fg)
}

/// Retain an intentional default tone unless the recipe supplies its own foreground.
pub fn button_label<'a>(s: impl text::IntoFragment<'a>, r: TextRole, fallback: Tone, kind: ButtonKind) -> text::Text<'a> {
    if button_foreground_overridden(kind) { plain(s, r) } else { label(s, r, fallback) }
}

/// A decorative button icon inherits explicit recipe foreground just like the label.
pub fn button_icon<'a, M: 'a>(icon: Icon, role: TextRole, fallback: Tone, kind: ButtonKind) -> Element<'a, M> {
    if button_foreground_overridden(kind) { crate::icons::inherited(icon, role) } else { tinted(icon, role, fallback).into() }
}

fn surface_foreground_overridden(surface: Surface) -> bool {
    let t = tokens();
    let key = crate::theme::StyleKey { component: "container", part: surface.as_str() };
    t.spec_of(key, StyleState::Base).fg != builtin_tokens(t.variant).spec_of(key, StyleState::Base).fg
}

pub fn card<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> container::Container<'a, M> {
    container(content).padding(style::surface_padding(Surface::Card, sp(SpaceRole::M))).style(style::container(Surface::Card))
}

pub fn badge<'a, M: 'a>(s: impl text::IntoFragment<'a>, tone: Tone) -> Element<'a, M> {
    let inherits = matches!(tone, Tone::Normal | Tone::Muted | Tone::Faint)
        && surface_foreground_overridden(Surface::Badge);
    let text = if inherits { plain(s, TextRole::Caption) } else { label(s, TextRole::Caption, tone) };
    container(text.wrapping(text::Wrapping::None)).padding(style::surface_padding(Surface::Badge, Padding::ZERO.left(sp(SpaceRole::Xs)).right(sp(SpaceRole::Xs)))).style(style::container(Surface::Badge)).into()
}

pub fn text_button<'a, M: Clone + 'a>(s: impl text::IntoFragment<'a>, kind: ButtonKind, on: Option<M>) -> Element<'a, M> { action(s, kind, on).into() }

pub fn icon_button<'a, M: Clone + 'a>(icon: Icon, hint: &'a str, on: Option<M>) -> Element<'a, M> {
    let kind = ButtonKind::Ghost;
    let b = button(button_icon(icon, TextRole::Body, Tone::Muted, kind)).padding(style::button_padding(kind, sp(SpaceRole::Xs))).style(style::button(kind)).on_press_maybe(on);
    tip(b, hint, tooltip::Position::Bottom)
}

pub fn tip<'a, M: 'a>(content: impl Into<Element<'a, M>>, tip: impl text::IntoFragment<'a>, position: tooltip::Position) -> Element<'a, M> {
    let bubble = container(plain(tip, TextRole::Caption)).padding(style::surface_padding(Surface::Tooltip, [sp(SpaceRole::Xs), sp(SpaceRole::S)])).style(style::container(Surface::Tooltip));
    tooltip(content, bubble, position).into()
}

pub fn tip_if_cut<'a, M: 'a>(el: Element<'a, M>, shown: &str, full: &str) -> Element<'a, M> {
    if shown == full {
        return el;
    }
    tip(el, full.to_owned(), tooltip::Position::Bottom)
}

pub fn menu_row<'a, M: Clone + 'a>(icon: Option<Icon>, s: impl text::IntoFragment<'a>, selected: bool, on: M) -> Element<'a, M> {
    let mut r = row![].spacing(sp(SpaceRole::S)).align_y(Alignment::Center);
    if let Some(i) = icon { r = r.push(button_icon(i, TextRole::Body, Tone::Muted, ButtonKind::Row { selected })) }
    row_button(r.push(plain(s, TextRole::Body)), selected, on)
}

pub fn two_line_row<'a, M: Clone + 'a>(title: impl text::IntoFragment<'a>, detail: impl text::IntoFragment<'a>, selected: bool, on: M) -> Element<'a, M> {
    row_button(column![plain(title, TextRole::Body), button_label(detail, TextRole::Caption, Tone::Faint, ButtonKind::Row { selected })], selected, on)
}

pub fn row_button<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>, selected: bool, on: M) -> Element<'a, M> {
    button(content).width(Fill).padding(style::button_padding(ButtonKind::Row { selected }, [sp(SpaceRole::Xs), sp(SpaceRole::S)])).style(style::button(ButtonKind::Row { selected })).on_press(on).into()
}

pub fn mono_block<'a, M: 'a>(s: impl text::IntoFragment<'a>) -> Element<'a, M> {
    container(plain(s, TextRole::Mono)).width(Fill).padding(style::surface_padding(Surface::Well, sp(SpaceRole::S))).style(style::container(Surface::Well)).into()
}

pub fn meter<'a, M: 'a>(fraction: f32) -> Element<'a, M> {
    meter_slot(Some(fraction))
}

/// Draws just the meter track when the value is unavailable.
pub fn meter_slot<'a, M: 'a>(fraction: Option<f32>) -> Element<'a, M> {
    let f = fraction.unwrap_or_default().clamp(0.0, 1.0);
    let part = if f >= 0.8 { MeterPart::Danger } else if f >= 0.5 { MeterPart::Warn } else { MeterPart::Fill };
    let filled = (f * 1000.0).round() as u16;
    let fill = (filled > 0).then(|| container(Space::new()).width(FillPortion(filled)).height(Fill).padding(style::meter_padding(part)).style(style::meter(part)));
    let rest = (filled < 1000).then(|| Space::new().width(FillPortion(1000 - filled)));
    container(row![fill, rest]).width(Fill).height(sp(SpaceRole::Xs) + 2.0).padding(style::meter_padding(MeterPart::Track)).style(style::meter(MeterPart::Track)).into()
}

pub fn section_header<'a, M: 'a>(title: impl text::IntoFragment<'a>, actions: impl IntoIterator<Item = Element<'a, M>>) -> Element<'a, M> {
    let head = row![label(title, TextRole::Heading, Tone::Normal), Space::new().width(Fill)].align_y(Alignment::Center);
    head.extend(actions).spacing(sp(SpaceRole::S)).into()
}

pub fn collapsible<'a, M: Clone + 'a>(title: impl text::IntoFragment<'a>, open: bool, toggle: M, body: impl FnOnce() -> Element<'a, M>) -> Element<'a, M> {
    let kind = ButtonKind::Flat;
    let chevron = button_icon(if open { Icon::ChevronDown } else { Icon::ChevronRight }, TextRole::Caption, Tone::Muted, kind);
    let head = button(row![chevron, button_label(title, TextRole::Label, Tone::Muted, kind)].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center));
    let head = head.padding(style::button_padding(kind, Padding::ZERO)).style(style::button(kind)).on_press(toggle);
    if open { column![head, body()].spacing(sp(SpaceRole::Xs)).into() } else { head.into() }
}

pub struct Tab<'a, M> {
    pub label: &'a str,
    pub icon: Option<Icon>,
    pub active: bool,
    pub on: M,
    pub id: Option<String>,
    pub trailing: Option<Element<'a, M>>,
}

/// Bounds of the selected tile's label and trailing controls together.
pub fn tile_tab_group_id(pill_id: &str) -> iced::widget::Id { format!("{pill_id}-group").into() }

fn tab_pill<'a, M: Clone + 'a>(t: Tab<'a, M>, tile: bool, track: Option<measured_button::Track<M>>) -> Element<'a, M> {
    let group_id = t.id.as_deref().filter(|_| tile && t.active).map(tile_tab_group_id);
    let kind = if tile { ButtonKind::TileTab { active: t.active } } else { ButtonKind::Tab { active: t.active } };
    let mut r = row![].spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center);
    if let Some(i) = t.icon { r = r.push(button_icon(i, TextRole::Label, if t.active { Tone::Normal } else { Tone::Muted }, kind)) }
    let r = r.push(plain(t.label, TextRole::Label));
    let padding = [sp(SpaceRole::Xs), sp(SpaceRole::S)];
    let pill: Element<'a, M> = if tile {
        Element::new(measured_button::MeasuredButton::new(r.into(), kind, padding.into(), Some(t.on))
            .id(t.id.map(Into::into)).track(track))
    } else {
        let pill = button(r).padding(style::button_padding(kind, padding)).style(style::button(kind)).on_press(t.on);
        match t.id { Some(id) => container(pill).id(id), None => container(pill) }.into()
    };
    let group = row![pill].push(t.trailing).align_y(Alignment::Center);
    match group_id {
        Some(id) => container(group).id(id).into(),
        None => group.into(),
    }
}

pub fn tab_strip<'a, M: Clone + 'a>(tabs: impl IntoIterator<Item = Tab<'a, M>>) -> Element<'a, M> {
    row(tabs.into_iter().map(|t| tab_pill(t, false, None))).spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center).into()
}

/// Tile selector without drag tracking, used by locked panes.
pub fn tile_tab_strip<'a, M: Clone + 'a>(tabs: impl IntoIterator<Item = Tab<'a, M>>) -> Element<'a, M> {
    row(tabs.into_iter().map(|t| tab_pill(t, true, None))).spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center).into()
}

/// Uses the ordinary tab presentation, but delegates selection to the drag tracker.
pub fn tab_strip_tracked<'a, M: Clone + 'a>(
    tabs: impl IntoIterator<Item = Tab<'a, M>>,
    press: impl Fn(usize) -> M,
    enter: impl Fn(usize) -> M,
    leave: impl Fn(usize) -> M,
    hovered: Option<usize>,
    trailing: bool,
) -> Element<'a, M> {
    let pills = tabs.into_iter().enumerate().map(|(i, t)| {
        let pill = tab_pill(t, true, Some(measured_button::Track { press: press(i), enter: enter(i), leave: leave(i) }));
        if hovered == Some(i) {
            let align = if trailing { Alignment::End } else { Alignment::Start };
            let marker = container(
                container(Space::new()).width(3).height(Fill).style(drop_marker()),
            )
            .width(Fill)
            .height(Fill)
            .align_x(align);
            stack![pill, marker].into()
        } else {
            stack![pill].into()
        }
    });
    row(pills).spacing(sp(SpaceRole::Xs)).align_y(Alignment::Center).into()
}

/// Width of the app's own scrollbars (`layout.scrollbar.width`), clamped to 2–24 px.
pub fn scrollbar_width() -> f32 { tokens().layout(LayoutRole::ScrollbarWidth).clamp(2.0, 24.0) }

pub fn tab_scroll<'a, M: 'a>(tabs: impl Into<Element<'a, M>>) -> iced::widget::Scrollable<'a, M> {
    let width = scrollbar_width();
    let bar = iced::widget::scrollable::Scrollbar::new().width(width).scroller_width(width).spacing(iced::Pixels::ZERO);
    iced::widget::scrollable(tabs).direction(iced::widget::scrollable::Direction::Horizontal(bar)).style(style::scrollbar).width(Fill)
}

fn drop_marker() -> impl Fn(&Theme) -> container::Style {
    move |theme| container::Style {
        background: Some(for_theme(theme).paint(Paint::Alpha(ColorRole::Accent, AlphaRole::Tint)).into()),
        border: border::rounded(for_theme(theme).radius(RadiusRole::Chip)),
        ..container::Style::default()
    }
}

pub fn side_nav<'a, T: Copy + PartialEq + 'a, M: Clone + 'a, const N: usize>(title: Option<&'a str>, items: [(T, &'static str, Option<&'static str>); N], selected: T, on: impl Fn(T) -> M + 'a, body: impl Fn() -> Element<'a, M> + 'a) -> Element<'a, M> {
    width_responsive(move |available| {
        let mut nav = column![].push(title.map(|t| container(label(t, TextRole::Heading, Tone::Normal)).padding(sp(SpaceRole::S)))).spacing(sp(SpaceRole::Xs));
        let mut group = None;
        for (item, name, heading) in items {
            if heading.is_some() && heading != group {
                group = heading;
                nav = nav.push(container(label(heading.unwrap_or_default(), TextRole::Caption, Tone::Faint)).padding(sp(SpaceRole::S)));
            }
            nav = nav.push(menu_row(None, name, item == selected, on(item)));
        }
        let nav_width = (tokens().layout(LayoutRole::NavWidth) * 0.75).min(available / 3.0);
        let nav = container(nav).width(nav_width).height(Fill).padding(sp(SpaceRole::S));
        row![nav.style(style::container(Surface::Side)), rule::vertical(1).style(style::rule), container(body()).width(Fill).height(Fill).padding(sp(SpaceRole::L))].into()
    })
}


pub fn width_responsive<'a, M, T, R>(
    view: impl Fn(f32) -> Element<'a, M, T, R> + 'a,
) -> Element<'a, M, T, R>
where
    M: 'a,
    T: 'a,
    R: renderer::Renderer + 'a,
{
    Element::new(DimensionResponsive { view: Box::new(view), content: None, vertical: false })
}

pub fn height_responsive<'a, M, T, R>(
    view: impl Fn(f32) -> Element<'a, M, T, R> + 'a,
) -> Element<'a, M, T, R>
where
    M: 'a,
    T: 'a,
    R: renderer::Renderer + 'a,
{
    Element::new(DimensionResponsive { view: Box::new(view), content: None, vertical: true })
}

struct DimensionResponsive<'a, M, T, R> {
    view: Box<dyn Fn(f32) -> Element<'a, M, T, R> + 'a>,
    content: Option<(f32, Element<'a, M, T, R>)>,
    vertical: bool,
}

impl<M, T, R: renderer::Renderer> Widget<M, T, R> for DimensionResponsive<'_, M, T, R> {
    fn children(&self) -> Vec<Tree> {
        self.content.as_ref().map(|(_, el)| Tree::new(el)).into_iter().collect()
    }

    fn diff(&self, tree: &mut Tree) {
        if let Some((_, el)) = &self.content {
            tree.diff_children(&[el.as_widget()]);
        }
    }

    fn size(&self) -> Size<Length> { Size::new(Length::Fill, if self.vertical { Length::Fill } else { Length::Shrink }) }

    fn size_hint(&self) -> Size<Length> { self.size() }

    fn layout(&mut self, tree: &mut Tree, renderer: &R, limits: &layout::Limits) -> layout::Node {
        let extent = if self.vertical { limits.max().height } else { limits.max().width };
        if self.content.as_ref().is_none_or(|(cached, _)| *cached != extent) {
            let el = (self.view)(extent);
            tree.diff_children(&[el.as_widget()]);
            self.content = Some((extent, el));
        }
        let (_, el) = self.content.as_mut().expect("just built");
        let child_limits = layout::Limits::new(Size::ZERO, limits.max());
        el.as_widget_mut().layout(&mut tree.children[0], renderer, &child_limits)
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &R, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, M>, viewport: &Rectangle) {
        if let (Some((_, el)), Some(child_tree)) = (&mut self.content, tree.children.first_mut()) {
            el.as_widget_mut().update(child_tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &R) -> mouse::Interaction {
        match (&self.content, tree.children.first()) {
            (Some((_, el)), Some(child_tree)) => el.as_widget().mouse_interaction(child_tree, layout, cursor, viewport, renderer),
            _ => mouse::Interaction::default(),
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut R, theme: &T, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        if let (Some((_, el)), Some(child_tree)) = (&self.content, tree.children.first()) {
            el.as_widget().draw(child_tree, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &R, operation: &mut dyn Operation) {
        if let (Some((_, el)), Some(child_tree)) = (&mut self.content, tree.children.first_mut()) {
            el.as_widget_mut().operate(child_tree, layout, renderer, operation);
        }
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &R, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, M, T, R>> {
        match (&mut self.content, tree.children.first_mut()) {
            (Some((_, el)), Some(child_tree)) => el.as_widget_mut().overlay(child_tree, layout, renderer, viewport, translation),
            _ => None,
        }
    }
}
