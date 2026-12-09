//! Tile drag-and-drop: whole-pane drags are routed by the pane grid itself;
//! single-tab drags move tabs between stacks, reorder within one stack, or
//! detach into an OS window when released outside every pane. Widgets report
//! local positions; the root frame tracks the cursor in one shared frame so
//! movement is comparable across panes.

use omgui_ui_core::shell::tiles::drag::*;
use iced::advanced::{Clipboard, Shell, layout, overlay, renderer, widget::{Operation, Tree, Widget}};
use iced::widget::pane_grid::{Axis, Edge, Pane};
use iced::widget::{Space, column, container, mouse_area, row, sensor, stack};
use iced::{Element, Event, Fill, FillPortion, Length, Rectangle, Renderer, Size, Task, Theme, Vector, mouse, touch};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::theme::{AlphaRole, ColorRole, Paint, for_theme};
use omgui_ui_kit::widgets::Tab;
use crate::shell::windows;
use omgui_ui_core::shell::windows::Detached;

use super::Stack;

fn own(msg: Msg) -> Message { super::msg(super::Msg::Drag(msg)) }

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let tiles = &mut app.shell.tiles;
    match msg {
        Msg::Grid(event) => return grid_event(tiles, event),
        Msg::Release => return release(app),
        Msg::TabPress(pane, index) => press(tiles, pane, index),
        Msg::Pointer(pane, position) => pointer(tiles, pane, position),
        Msg::HoverTab(pane, index) => {
            if let Some(tab) = &mut tiles.drag.tab {
                if tab.origin.is_none() { tab.moved |= (pane, index) != (tab.from, tab.index); }
                tiles.drag.hover = Some((pane, Zone::Tab(index)));
            }
        }
        Msg::Leave(pane) => {
            if matches!(tiles.drag.hover, Some((p, Zone::Center | Zone::Edge(_))) if p == pane) { tiles.drag.hover = None; }
        }
        Msg::LeaveTab(pane, index) => {
            if matches!(tiles.drag.hover, Some((p, Zone::Tab(i))) if p == pane && i == index) { tiles.drag.hover = None; }
        }
        Msg::Outside => tiles.drag.hover = None,
        Msg::Move(position) => {
            tiles.drag.pointer = Some(position);
            if let Some(drag) = &mut tiles.drag.tab
                && !drag.moved
                && let Some(origin) = drag.origin
            {
                drag.moved = origin.distance(position) >= MOVE_THRESHOLD;
            }
        }
        Msg::Cancel => { cancel(&mut tiles.drag); }
        Msg::Resized(pane, size) => { tiles.drag.sizes.insert(pane, size); }
    }
    Task::none()
}

fn release(app: &mut App) -> Task<Message> {
    let tiles = &mut app.shell.tiles;
    let Some(tab) = tiles.drag.tab.take() else { return Task::none() };
    let hover = tiles.drag.hover.take();
    let Some((from, index)) = tiles.find(&tab.id).filter(|(pane, _)| *pane == tab.from) else { return Task::none() };
    if !tab.moved {
        tiles.select(from, index);
        return Task::none();
    }
    let Some((target, zone)) = hover else {
        return windows::detach(app, Detached::Tab(tab.id));
    };
    if tiles.grid.get(target).is_none() { return Task::none(); }
    match zone {
        Zone::Edge(edge) => {
            if from == target && !tiles.grid.get(from).is_some_and(|s| s.tabs.len() > 1) { return Task::none(); }
            let axis = match edge {
                Edge::Left | Edge::Right => Axis::Vertical,
                Edge::Top | Edge::Bottom => Axis::Horizontal,
            };
            let Some((new, _)) = tiles.grid.split(axis, target, Stack { tabs: Vec::new(), active: 0 }) else { return Task::none() };
            let id = tiles.close(from, index).expect("validated source tab");
            tiles.grid.get_mut(new).expect("new pane").tabs.push(id);
            if matches!(edge, Edge::Left | Edge::Top) { tiles.grid.swap(new, target); }
            tiles.focus_pane(new);
        }
        Zone::Center | Zone::Tab(_) => {
            let insert = match zone { Zone::Tab(i) => i, _ => tiles.grid.get(target).unwrap().tabs.len() };
            tiles.move_tab(from, index, target, insert);
        }
    }
    Task::none()
}

/// Wraps the whole tile grid: tracks the cursor in one shared frame and turns
/// releases into drops while a tab drag is active.
pub(super) fn root<'a>(app: &'a App, body: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    Element::new(Root { body: body.into(), dragging: app.shell.tiles.drag.tab.is_some() })
}

// Observe the press before children capture it, and release after they update
// hover. Unlike MouseArea, release must also work outside our bounds.
struct Root<'a> { body: Element<'a, Message>, dragging: bool }

impl Widget<Message, Theme, Renderer> for Root<'_> {
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.body)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(&[self.body.as_widget()]); }
    fn size(&self) -> Size<Length> { self.body.as_widget().size() }
    fn size_hint(&self) -> Size<Length> { self.body.as_widget().size_hint() }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.body.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: layout::Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        let press = matches!(event, Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) | Event::Touch(touch::Event::FingerPressed { .. }));
        let release = matches!(event, Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) | Event::Touch(touch::Event::FingerLifted { .. }));
        let moved = matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. }) | Event::Touch(touch::Event::FingerMoved { .. }));
        if (press || (self.dragging && (moved || release))) && let Some(position) = cursor.position() {
            shell.publish(own(Msg::Move(position)));
        }
        self.body.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
        if self.dragging {
            if matches!(event, Event::Mouse(mouse::Event::CursorLeft)) || ((moved || release) && !cursor.is_over(layout.bounds())) {
                shell.publish(own(Msg::Outside));
            }
            if release || matches!(event, Event::Touch(touch::Event::FingerLost { .. })) {
                shell.publish(own(if release { Msg::Release } else { Msg::Cancel }));
                shell.capture_event();
            }
        }
    }
    fn mouse_interaction(&self, tree: &Tree, layout: layout::Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        if self.dragging { mouse::Interaction::Grabbing } else {
            self.body.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
        }
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: layout::Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.body.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }
    fn operate(&mut self, tree: &mut Tree, layout: layout::Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.body.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn overlay<'a>(&'a mut self, tree: &'a mut Tree, layout: layout::Layout<'a>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        self.body.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Wraps one pane body: reports local pointer moves and exits, records the
/// pane size, and paints the translucent drop-target preview while a drag
/// hovers this pane.
pub(super) fn body<'a>(app: &'a App, pane: Pane, body: Element<'a, Message>) -> Element<'a, Message> {
    let drag = &app.shell.tiles.drag;
    let overlay = drag
        .tab
        .as_ref()
        .filter(|tab| tab.moved)
        .and_then(|_| drag.hover.as_ref())
        .and_then(|(hovered, zone)| (*hovered == pane).then_some(*zone));
    let preview = match overlay {
        Some(Zone::Center) => Some(target_layer(Fill, Fill)),
        Some(Zone::Edge(edge)) => Some(edge_band(edge)),
        _ => None,
    };
    let content = stack![container(body).width(Fill).height(Fill)].push(preview);
    sensor(mouse_area(content).on_move(move |position| own(Msg::Pointer(pane, position))).on_exit(own(Msg::Leave(pane))))
        .key(pane)
        .on_show(move |size| own(Msg::Resized(pane, size)))
        .on_resize(move |size| own(Msg::Resized(pane, size)))
        .into()
}

/// Wraps one tab strip with per-tab press and hover tracking and a drop
/// marker on the hovered pill.
pub(super) fn tab_strip<'a>(
    app: &'a App,
    pane: Pane,
    tabs: impl IntoIterator<Item = Tab<'a, Message>>,
) -> Element<'a, Message> {
    let drag = &app.shell.tiles.drag;
    let tab = drag.tab.as_ref().filter(|tab| tab.moved);
    let hovered = tab
        .and_then(|_| drag.hover.as_ref())
        .and_then(|(hovered, zone)| (*hovered == pane).then_some(zone))
        .and_then(|zone| match zone {
            Zone::Tab(index) => Some(*index),
            _ => None,
        });
    let trailing = match (tab, hovered) {
        (Some(tab), Some(index)) => tab.from == pane && index > tab.index,
        _ => false,
    };
    omgui_ui_kit::widgets::tab_strip_tracked(
        tabs,
        move |index| own(Msg::TabPress(pane, index)),
        move |index| own(Msg::HoverTab(pane, index)),
        move |index| own(Msg::LeaveTab(pane, index)),
        hovered,
        trailing,
    )
}

fn target_layer<'a>(width: Length, height: Length) -> Element<'a, Message> {
    container(Space::new()).width(width).height(height).style(target_style).into()
}

fn edge_band<'a>(edge: Edge) -> Element<'a, Message> {
    match edge {
        Edge::Left => row![target_layer(FillPortion(1), Fill), Space::new().width(FillPortion(1))].into(),
        Edge::Right => row![Space::new().width(FillPortion(1)), target_layer(FillPortion(1), Fill)].into(),
        Edge::Top => column![target_layer(Fill, FillPortion(1)), Space::new().height(FillPortion(1))].into(),
        Edge::Bottom => column![Space::new().height(FillPortion(1)), target_layer(Fill, FillPortion(1))].into(),
    }
}

fn target_style(theme: &Theme) -> container::Style {
    container::Style::default().background(for_theme(theme).paint(Paint::Alpha(ColorRole::Accent, AlphaRole::Tint)))
}
