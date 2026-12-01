//! Tile drag-and-drop.
//!
//! Two kinds of drags are handled:
//! - Whole-pane drags routed from the tile renderer's `on_drag`
//!   ([`Msg::Grid`]): the grid itself tracks the picked pane and moves it on
//!   drop.
//! - Single-tab drags ([`Msg::TabPress`] and friends): moving a tab between
//!   stacks, reordering within one stack, or popping it out into its own OS
//!   window when released outside every pane.
//!
//! Coordinates: `mouse_area` reports positions relative to the widget it
//! wraps, so pane bodies report local positions and their size (from a
//! sensor); drop zones are computed from those locals. Click-vs-drag is
//! decided in the root frame: the root tracks the cursor over the whole grid,
//! and a press stores that shared coordinate as its origin, so movement is
//! comparable no matter which pane the cursor crosses.

use std::collections::HashMap;
use iced::advanced::{Clipboard, Shell, layout, overlay, renderer, widget::{Operation, Tree, Widget}};
use iced::widget::pane_grid::{self, Axis, Edge, Pane};
use iced::widget::{Space, column, container, mouse_area, row, sensor, stack};
use iced::{Element, Event, Fill, FillPortion, Length, Point, Rectangle, Renderer, Size, Task, Theme, Vector, mouse, touch};

use crate::app::{App, Message};
use crate::kit::theme::{AlphaRole, ColorRole, Paint, for_theme};
use crate::kit::widgets::Tab;
use crate::shell::windows::{self, Detached};

use super::{Stack, Tiles};

/// How far the cursor must travel before a tab press becomes a drag.
const MOVE_THRESHOLD: f32 = 6.0;

/// Where a dragged tab can be dropped inside a pane.
#[derive(Debug, Clone, Copy)]
pub enum Zone {
    /// Anywhere outside the edge bands: append to the target stack.
    Center,
    /// The outer 25 % along an edge: split off a new stack there.
    Edge(Edge),
    /// On top of the tab at `index` of the target stack.
    Tab(usize),
}

/// A single-tab drag in progress.
#[derive(Debug)]
struct TabDrag {
    id: String,
    from: Pane,
    index: usize,
    origin: Option<Point>,
    moved: bool,
}

/// Drag state carried by [`Tiles`].
#[derive(Debug, Default)]
pub struct Drag {
    tab: Option<TabDrag>,
    hover: Option<(Pane, Zone)>,
    pointer: Option<Point>,
    sizes: HashMap<Pane, Size>,
}

fn own(msg: Msg) -> Message { super::msg(super::Msg::Drag(msg)) }

#[derive(Debug, Clone)]
pub enum Msg {
    /// A whole-pane drag event from the tile renderer's `on_drag`.
    Grid(pane_grid::DragEvent),
    /// A tab was pressed; `index` is its position in `pane`'s stack.
    TabPress(Pane, usize),
    /// The cursor moved inside `pane`'s body, at a position local to it.
    Pointer(Pane, Point),
    /// The cursor entered the tab at `index` of `pane`'s strip.
    HoverTab(Pane, usize),
    /// The cursor left `pane`'s body.
    Leave(Pane),
    LeaveTab(Pane, usize),
    Outside,
    Cancel,
    /// The cursor moved over the grid root (one shared frame).
    Move(Point),
    /// A left-button release over the grid root.
    Release,
    /// `pane`'s body was sized.
    Resized(Pane, Size),
}

pub(super) fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let tiles = &mut app.shell.tiles;
    match msg {
        Msg::Grid(event) => grid_event(tiles, event),
        Msg::TabPress(pane, index) => {
            press(tiles, pane, index);
            Task::none()
        }
        Msg::Pointer(pane, position) => {
            pointer(tiles, pane, position);
            Task::none()
        }
        Msg::HoverTab(pane, index) => {
            if let Some(tab) = &mut tiles.drag.tab {
                if tab.origin.is_none() { tab.moved |= (pane, index) != (tab.from, tab.index); }
                tiles.drag.hover = Some((pane, Zone::Tab(index)));
            }
            Task::none()
        }
        Msg::Leave(pane) => {
            if matches!(tiles.drag.hover, Some((p, Zone::Center | Zone::Edge(_))) if p == pane) { tiles.drag.hover = None; }
            Task::none()
        }
        Msg::LeaveTab(pane, index) => {
            if matches!(tiles.drag.hover, Some((p, Zone::Tab(i))) if p == pane && i == index) { tiles.drag.hover = None; }
            Task::none()
        }
        Msg::Outside => {
            tiles.drag.hover = None;
            Task::none()
        }
        Msg::Move(position) => {
            tiles.drag.pointer = Some(position);
            if let Some(drag) = &mut tiles.drag.tab
                && let Some(origin) = drag.origin
            {
                drag.moved |= origin.distance(position) >= MOVE_THRESHOLD;
            }
            Task::none()
        }
        Msg::Release => release(app),
        Msg::Cancel => {
            cancel(&mut tiles.drag);
            Task::none()
        }
        Msg::Resized(pane, size) => {
            tiles.drag.sizes.insert(pane, size);
            Task::none()
        }
    }
}

fn grid_event(tiles: &mut Tiles, event: pane_grid::DragEvent) -> Task<Message> {
    if let pane_grid::DragEvent::Dropped { pane, target } = event {
        tiles.grid.drop(pane, target);
        tiles.focus_pane(pane);
        tiles.reconcile();
        tiles.touch();
    }
    Task::none()
}

fn press(tiles: &mut Tiles, pane: Pane, index: usize) {
    if tiles.drag.tab.is_some() {
        return;
    }
    let Some(stack) = tiles.grid.get(pane) else { return };
    if stack.tabs.len() == 1 && tiles.grid.len() == 1 {
        tiles.select(pane, index);
        return;
    }
    let Some(id) = stack.tabs.get(index).cloned() else { return };
    tiles.drag.hover = Some((pane, Zone::Tab(index)));
    tiles.drag.tab = Some(TabDrag {
        id,
        from: pane,
        index,
        origin: tiles.drag.pointer,
        moved: false,
    });
}

fn pointer(tiles: &mut Tiles, pane: Pane, position: Point) {
    let Some(drag) = &mut tiles.drag.tab else { return };
    if drag.origin.is_none() { drag.moved |= pane != drag.from; }
    let zone = tiles
        .drag
        .sizes
        .get(&pane)
        .copied()
        .map_or(Zone::Center, |size| zone_at(position, size));
    tiles.drag.hover = Some((pane, zone));
}

fn zone_at(position: Point, size: Size) -> Zone {
    let edge_w = size.width * 0.25;
    let edge_h = size.height * 0.25;
    let candidates = [
        (position.x < edge_w, Edge::Left, position.x),
        (position.x > size.width - edge_w, Edge::Right, size.width - position.x),
        (position.y < edge_h, Edge::Top, position.y),
        (position.y > size.height - edge_h, Edge::Bottom, size.height - position.y),
    ];
    candidates
        .iter()
        .filter(|(hit, _, _)| *hit)
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(_, edge, _)| Zone::Edge(*edge))
        .unwrap_or(Zone::Center)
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
        if tiles.can_close(from) && let Some(id) = tiles.close(from, index) {
            return windows::detach(app, Detached::Tab(id));
        }
        return Task::none();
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
            let id = if from == target {
                tiles.grid.get_mut(from).unwrap().tabs.remove(index)
            } else {
                tiles.close(from, index).expect("validated source tab")
            };
            let stack = tiles.grid.get_mut(target).unwrap();
            let insert = insert.min(stack.tabs.len());
            stack.tabs.insert(insert, id);
            tiles.select(target, insert);
        }
    }
    tiles.drag.sizes.retain(|pane, _| tiles.grid.get(*pane).is_some());
    tiles.reconcile();
    tiles.touch();
    Task::none()
}

/// Cancels an in-flight tab drag; returns whether one was cancelled.
pub(super) fn cancel(drag: &mut Drag) -> bool {
    if drag.tab.take().is_some() {
        drag.hover = None;
        true
    } else {
        false
    }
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
    crate::kit::widgets::tab_strip_tracked(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::TestApp;
    use omgui_settings::app::{Axis as LayoutAxis, Layout, Tile};

    fn stack(tabs: &[&str], active: usize) -> Tile {
        Tile::Stack { tabs: tabs.iter().map(|&tab| tab.into()).collect(), active }
    }

    fn split(axis: LayoutAxis, ratio: f32, a: Tile, b: Tile) -> Tile {
        Tile::Split { split: axis, ratio, a: Box::new(a), b: Box::new(b) }
    }

    fn fixture(main: Tile) -> TestApp {
        let mut test = App::test("drag");
        test.app.shell.tiles = Tiles::from_layout(&Layout { main, hidden: vec![], windows: vec![] });
        test
    }

    fn send(test: &mut TestApp, msgs: impl IntoIterator<Item = Msg>) {
        for msg in msgs { test.send(own(msg)); }
    }

    #[test]
    fn right_edge_splits_and_closes_empty_source() {
        let mut test = fixture(split(LayoutAxis::Row, 0.7, stack(&["chat"], 0), stack(&["files"], 0)));
        let (from, _) = test.app.shell.tiles.find("files").unwrap();
        let (chat, _) = test.app.shell.tiles.find("chat").unwrap();
        send(&mut test, [Msg::Resized(chat, Size::new(700.0, 400.0)), Msg::TabPress(from, 0), Msg::Pointer(chat, Point::new(630.0, 200.0)), Msg::Release]);
        assert!(test.app.shell.tiles.grid.get(from).is_none());
        assert_eq!(test.app.shell.tiles.to_layout().main, split(LayoutAxis::Row, 0.5, stack(&["chat"], 0), stack(&["files"], 0)));
    }

    #[test]
    fn reorders_in_both_directions() {
        let mut test = fixture(stack(&["diff", "files", "chat"], 0));
        let (pane, _) = test.app.shell.tiles.find("files").unwrap();
        send(&mut test, [Msg::TabPress(pane, 1), Msg::HoverTab(pane, 0), Msg::Release]);
        assert_eq!(test.app.shell.tiles.to_layout().main, stack(&["files", "diff", "chat"], 0));
        // Adjacent forward move: files onto diff (the next tab) lands after it.
        send(&mut test, [Msg::TabPress(pane, 0), Msg::HoverTab(pane, 1), Msg::Release]);
        assert_eq!(test.app.shell.tiles.to_layout().main, stack(&["diff", "files", "chat"], 1));
        // Drop onto the last tab: files onto chat lands at the last index.
        send(&mut test, [Msg::TabPress(pane, 1), Msg::HoverTab(pane, 2), Msg::Release]);
        assert_eq!(test.app.shell.tiles.to_layout().main, stack(&["diff", "chat", "files"], 2));
        // Same-stack center drop appends: drag diff into the body center.
        send(&mut test, [
            Msg::Move(Point::new(0.0, 0.0)),
            Msg::TabPress(pane, 0),
            Msg::Move(Point::new(10.0, 10.0)),
            Msg::Resized(pane, Size::new(700.0, 400.0)),
            Msg::Pointer(pane, Point::new(350.0, 200.0)),
            Msg::Release,
        ]);
        assert_eq!(test.app.shell.tiles.to_layout().main, stack(&["chat", "files", "diff"], 2));
    }

    #[test]
    fn small_movement_selects_even_if_hover_changed() {
        let mut test = fixture(stack(&["a", "b", "c"], 0));
        let (pane, _) = test.app.shell.tiles.find("a").unwrap();
        send(&mut test, [Msg::Move(Point::new(10.0, 10.0)), Msg::TabPress(pane, 1), Msg::HoverTab(pane, 0), Msg::Move(Point::new(15.0, 10.0)), Msg::Release]);
        assert_eq!(test.app.shell.tiles.to_layout().main, stack(&["a", "b", "c"], 1));
    }

    #[test]
    fn single_tab_cannot_be_dragged() {
        let mut test = fixture(stack(&["chat"], 0));
        let (pane, _) = test.app.shell.tiles.find("chat").unwrap();
        send(&mut test, [Msg::TabPress(pane, 0), Msg::Outside, Msg::Release]);
        assert_eq!(test.app.shell.tiles.to_layout().main, stack(&["chat"], 0));
        assert!(test.app.shell.tiles.windows.is_empty());
    }

    #[test]
    fn whole_pane_moves_to_grid_edge() {
        let mut test = fixture(split(LayoutAxis::Row, 0.7, stack(&["chat"], 0), stack(&["files", "diff"], 0)));
        let (pane, _) = test.app.shell.tiles.find("files").unwrap();
        send(&mut test, [Msg::Grid(pane_grid::DragEvent::Dropped { pane, target: pane_grid::Target::Edge(Edge::Top) })]);
        assert_eq!(test.app.shell.tiles.to_layout().main, split(LayoutAxis::Column, 0.5, stack(&["files", "diff"], 0), stack(&["chat"], 0)));
    }

    #[test]
    fn outside_drop_detaches_and_cancel_preserves_the_stack() {
        let mut test = fixture(stack(&["chat", "files"], 0));
        let (pane, _) = test.app.shell.tiles.find("chat").unwrap();
        let outside = [Msg::Move(Point::new(0.0, 0.0)), Msg::TabPress(pane, 1), Msg::Move(Point::new(6.0, 0.0)), Msg::Outside];
        send(&mut test, outside.clone());
        assert!(cancel(&mut test.app.shell.tiles.drag));
        send(&mut test, [Msg::Release]);
        assert_eq!(test.app.shell.tiles.to_layout().main, stack(&["chat", "files"], 0));
        send(&mut test, outside.into_iter().chain([Msg::Release]));
        assert_eq!(test.app.shell.tiles.to_layout().main, stack(&["chat"], 0));
        assert!(test.app.shell.windows.is_detached("files"));
    }
}
