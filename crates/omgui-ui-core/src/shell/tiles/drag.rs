//! Tile drag state: single-tab drags between stacks, reorders and detaches.

use std::collections::HashMap;
use iced::widget::pane_grid::{self, Edge, Pane};
use iced::{Point, Size, Task};

use crate::app::Message;

use super::Tiles;

/// How far the cursor must travel before a tab press becomes a drag.
pub const MOVE_THRESHOLD: f32 = 6.0;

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
pub struct TabDrag {
    pub id: String,
    pub from: Pane,
    pub index: usize,
    pub origin: Option<Point>,
    pub moved: bool,
}

/// Drag state carried by [`Tiles`].
#[derive(Debug, Default)]
pub struct Drag {
    pub tab: Option<TabDrag>,
    pub hover: Option<(Pane, Zone)>,
    pub pointer: Option<Point>,
    pub sizes: HashMap<Pane, Size>,
}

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

pub fn grid_event(tiles: &mut Tiles, event: pane_grid::DragEvent) -> Task<Message> {
    if let pane_grid::DragEvent::Dropped { pane, target } = event {
        tiles.grid.drop(pane, target);
        tiles.focus_pane(pane);
        tiles.reconcile();
        tiles.touch();
    }
    Task::none()
}

pub fn press(tiles: &mut Tiles, pane: Pane, index: usize) {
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

pub fn pointer(tiles: &mut Tiles, pane: Pane, position: Point) {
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

pub fn zone_at(position: Point, size: Size) -> Zone {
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

/// Cancels an in-flight tab drag; returns whether one was cancelled.
pub fn cancel(drag: &mut Drag) -> bool {
    if drag.tab.take().is_some() {
        drag.hover = None;
        true
    } else {
        false
    }
}
