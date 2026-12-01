use std::collections::{BTreeMap, HashSet};

use iced::widget::pane_grid::{self, Axis as GridAxis, Node, Pane};
use omgui_settings::app::{Axis, HiddenStack, Layout, Tile, WindowTab};

use super::drag::Drag;

const MIN_RATIO: f32 = 0.05;
const MAX_RATIO: f32 = 0.95;
const DOCK_RATIO: f32 = 0.70;
const CHAT: &str = "chat";
const SIDEBAR: &str = "sidebar";

/// A stack of tabs inside one pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stack {
    pub tabs: Vec<String>,
    pub active: usize,
}

/// The grid-backed tile layout.
pub struct Tiles {
    pub(crate) grid: pane_grid::State<Stack>,
    pub(crate) focus: Option<Pane>,
    dock_mru: Vec<Pane>,
    pub(crate) drag: Drag,
    pub(crate) menu: Option<(Pane, Option<pane_grid::Axis>)>,
    pub(crate) windows: Vec<WindowTab>,
    hidden: Vec<HiddenStack>,
    duplicates: Vec<String>,
    pub(crate) revision: u64,
}

struct Placement {
    axis: GridAxis,
    ratio: f32,
    after: bool,
    anchor: Pane,
    end: Pane,
}

impl Default for Tiles {
    fn default() -> Self {
        Self::from_layout(&Layout::default())
    }
}

impl Tiles {
    /// Builds a grid from a serialized layout, sanitizing it: ratios are
    /// clamped to [0.05, 0.95], empty stacks are dropped, and a duplicated tab
    /// id keeps its first occurrence (the rest are reported by
    /// `take_duplicates`). Unknown ids are kept as-is. Hidden stacks and
    /// detached window rows are normalized the same way; window rows dedup
    /// independently of the grid, since a tab may deliberately appear both
    /// detached and inline.
    pub fn from_layout(layout: &Layout) -> Self {
        let mut seen = HashSet::new();
        let mut duplicates = Vec::new();
        let main = tile_to_config(&layout.main, &mut seen, &mut duplicates).unwrap_or_else(|| {
            seen.insert(CHAT);
            pane_grid::Configuration::Pane(Stack { tabs: vec![CHAT.to_owned()], active: 0 })
        });
        let hidden = layout
            .hidden
            .iter()
            .filter_map(|hidden| {
                let Stack { tabs, active } = normalize_stack(&hidden.tabs, hidden.active, &mut seen, &mut duplicates)?;
                Some(HiddenStack {
                    active,
                    tabs,
                    beside: hidden.beside.clone(),
                    beside_end: hidden.beside_end.clone(),
                    axis: hidden.axis,
                    after: hidden.after,
                    ratio: clamp_ratio(hidden.ratio),
                })
            })
            .collect();
        // Detached window rows are deduplicated on their own: a tab may
        // intentionally appear both in a window and as an inline placeholder
        // or in a hidden dock, so those occurrences must not count here.
        let mut window_seen = HashSet::new();
        let windows = layout
            .windows
            .iter()
            .filter_map(|window| {
                if window_seen.insert(&window.tab) {
                    Some(window.clone())
                } else {
                    duplicates.push(window.tab.clone());
                    None
                }
            })
            .collect();
        let grid = pane_grid::State::with_configuration(main);
        let focus = grid.iter().find(|(_, stack)| stack.tabs.iter().any(|tab| tab == CHAT))
            .map(|(pane, _)| *pane).or_else(|| grid.panes.keys().next().copied());
        Self {
            grid,
            focus,
            dock_mru: Vec::new(),
            drag: Drag::default(),
            menu: None,
            windows,
            hidden,
            duplicates,
            revision: 0,
        }
    }

    /// Serializes the visible grid, hidden stacks and detached windows.
    pub fn to_layout(&self) -> Layout {
        Layout {
            main: node_to_tile(self.grid.layout(), &self.grid.panes),
            hidden: self.hidden.clone(),
            windows: self.windows.clone(),
        }
    }

    /// Drains the duplicated tab ids found by the last `from_layout`.
    pub fn take_duplicates(&mut self) -> Vec<String> {
        std::mem::take(&mut self.duplicates)
    }
    /// A monotonically increasing revision bumped whenever the serialized
    /// layout ([`Layout`]) changes: selection, open/close, dock/reset,
    /// resize, drops and detached window rows/sizes. Cursor, focus-only,
    /// menu and maximization events do not bump it.
    pub fn layout_revision(&self) -> u64 {
        self.revision
    }

    /// Marks the serialized layout as changed. Call after any mutation that
    /// affects [`Self::to_layout`] output.
    pub(crate) fn touch(&mut self) {
        self.revision += 1;
    }


    /// Finds the pane and tab index holding `id` in the visible grid.
    pub fn find(&self, id: &str) -> Option<(Pane, usize)> {
        self.grid.panes.iter().find_map(|(pane, stack)| {
            stack.tabs.iter().position(|t| t == id).map(|idx| (*pane, idx))
        })
    }

    /// Whether `id` is shown in a visible main stack (not hidden, not
    /// detached into an OS window).
    pub fn contains(&self, id: &str) -> bool {
        self.find(id).is_some()
    }

    /// Whether `id` is currently drawn in the visible grid: the active tab of
    /// its pane, not shadowed by another pane's maximize.
    pub(crate) fn rendered(&self, id: &str) -> bool {
        let Some((pane, index)) = self.find(id) else { return false };
        let Some(stack) = self.grid.get(pane) else { return false };
        stack.active == index && !self.grid.maximized().is_some_and(|maximized| maximized != pane)
    }
    /// The tabs of the current dock, empty when there is no dock.
    pub fn dock_tabs(&self) -> &[String] {
        self.dock().and_then(|p| self.grid.get(p)).map_or(&[], |s| &s.tabs)
    }

    /// The dock: the most recently focused stack that is not holding `chat`
    /// or `sidebar`, falling back to the newest eligible pane.
    pub fn dock(&self) -> Option<Pane> {
        if let Some(pane) = self.dock_mru.iter().copied().find(|p| self.eligible(*p)) {
            return Some(pane);
        }
        self.grid.panes.keys().rev().copied().find(|p| self.eligible(*p))
    }

    /// Focuses a pane; an eligible pane also becomes the dock.
    pub fn focus_pane(&mut self, pane: Pane) {
        self.set_focus(pane);
    }

    /// Selects tab `index` of `pane` and focuses the pane.
    pub fn select(&mut self, pane: Pane, index: usize) {
        if let Some(stack) = self.grid.get_mut(pane) {
            let target = index.min(stack.tabs.len().saturating_sub(1));
            if stack.active != target {
                stack.active = target;
                self.touch();
            }
            self.set_focus(pane);
        }
    }

    /// Opens a tab: focuses it if already visible, otherwise pushes it to the
    /// dock, or splits the `chat` pane on its right at ratio 0.70 when there
    /// is no dock. `activate` selects the tab; without it the dock keeps its
    /// active tab.
    pub fn open(&mut self, id: &str, activate: bool) {
        if let Some((pane, idx)) = self.find(id) {
            if activate {
                self.select(pane, idx);
            }
            return;
        }
        self.remove_hidden_tab(id);
        let tab = id.to_owned();
        if let Some(dock) = self.dock() {
            if let Some(stack) = self.grid.get_mut(dock) {
                stack.tabs.push(tab);
                if activate {
                    stack.active = stack.tabs.len() - 1;
                }
            }
            if activate {
                self.set_focus(dock);
            }
            self.touch();
            return;
        }
        let target = self
            .find(CHAT)
            .map(|(pane, _)| pane)
            .or_else(|| self.grid.panes.keys().next().copied());
        if let Some(target) = target
            && let Some((new_pane, split)) =
                self.grid.split(GridAxis::Vertical, target, Stack { tabs: vec![tab], active: 0 })
        {
            self.grid.resize(split, DOCK_RATIO);
            if activate {
                self.set_focus(new_pane);
            }
            self.touch();
        }
    }

    /// Adds `id` to `pane`: into its stack, or as a new stack split off when
    /// `split` is given.
    pub fn add(&mut self, pane: Pane, id: &str, split: Option<GridAxis>) {
        if self.contains(id) || self.windows.iter().any(|window| window.tab == id) || self.grid.get(pane).is_none() {
            return;
        }
        self.remove_hidden_tab(id);
        let tab = id.to_owned();
        if let Some(axis) = split {
            if let Some((new_pane, _)) = self.grid.split(
                axis,
                pane,
                Stack { tabs: vec![tab], active: 0 },
            ) {
                self.set_focus(new_pane);
                self.touch();
            }
        } else if let Some(stack) = self.grid.get_mut(pane) {
            stack.tabs.push(tab);
            stack.active = stack.tabs.len() - 1;
            self.set_focus(pane);
            self.touch();
        }
    }

    /// Closes tab `index` of `pane`, returning its id. Closing the last tab
    /// closes the pane; the last remaining pane cannot be emptied. Popup and
    /// focus state for a closed pane is dropped.
    pub fn close(&mut self, pane: Pane, index: usize) -> Option<String> {
        let last_pane = self.grid.len() == 1;
        let removed = {
            let stack = self.grid.get_mut(pane)?;
            if index >= stack.tabs.len() {
                return None;
            }
            if stack.tabs.len() == 1 && last_pane {
                return None;
            }
            stack.tabs.remove(index)
        };
        if self.grid.get(pane).map_or(false, |stack| stack.tabs.is_empty()) {
            let sibling = self.grid.close(pane).map(|(_, sibling)| sibling);
            if self.focus == Some(pane) {
                self.focus = sibling.or_else(|| self.grid.panes.keys().next().copied());
            }
            self.dock_mru.retain(|p| *p != pane);
            if let Some((p, _)) = self.menu
                && p == pane
            {
                self.menu = None;
            }
        } else if let Some(stack) = self.grid.get_mut(pane) {
            if stack.active >= stack.tabs.len() {
                stack.active = stack.tabs.len() - 1;
            } else if index < stack.active {
                stack.active -= 1;
            }
        }
        self.touch();
        Some(removed)
    }

    /// Whether closing the last tab of `pane` is allowed. The last remaining
    /// pane cannot be emptied.
    pub fn can_close(&self, pane: Pane) -> bool {
        let Some(stack) = self.grid.get(pane) else { return false };
        stack.tabs.len() > 1 || self.grid.len() > 1
    }

    /// Hides the dock or restores the most recently hidden stack.
    pub fn toggle_dock(&mut self) {
        if let Some(hidden) = self.hidden.pop() {
            self.restore_hidden(hidden);
            self.touch();
        } else if let Some(pane) = self.dock() {
            let hidden_count = self.hidden.len();
            self.hide(pane);
            if self.hidden.len() > hidden_count {
                self.touch();
            }
        }
    }

    /// Maximizes `pane` or restores the layout when it already is. Panes that
    /// are not in the grid are ignored.
    pub fn toggle_maximize(&mut self, pane: Pane) {
        if self.grid.get(pane).is_none() {
            return;
        }
        if self.grid.maximized() == Some(pane) {
            self.grid.restore();
        } else {
            self.grid.maximize(pane);
        }
    }

    /// Restores a maximized layout; returns whether one was restored.
    pub fn restore(&mut self) -> bool {
        if self.grid.maximized().is_some() {
            self.grid.restore();
            true
        } else {
            false
        }
    }

    /// Prunes stale pane references after direct grid mutation (drag, swap,
    /// resize) by peers.
    pub fn reconcile(&mut self) {
        if let Some(pane) = self.focus
            && self.grid.get(pane).is_none()
        {
            self.focus = None;
        }
        self.dock_mru.retain(|pane| self.grid.get(*pane).is_some());
        if let Some((pane, _)) = self.menu
            && self.grid.get(pane).is_none()
        {
            self.menu = None;
        }
        for stack in self.grid.panes.values_mut() {
            if stack.active >= stack.tabs.len() {
                stack.active = stack.tabs.len().saturating_sub(1);
            }
        }
    }

    fn set_focus(&mut self, pane: Pane) {
        if self.grid.get(pane).is_none() {
            return;
        }
        if self.grid.maximized().is_some_and(|maximized| maximized != pane) {
            self.grid.restore();
        }
        self.focus = Some(pane);
        if self.eligible(pane) {
            if self.dock_mru.first() != Some(&pane) {
                self.dock_mru.retain(|p| *p != pane);
                self.dock_mru.insert(0, pane);
            }
        }
    }

    fn eligible(&self, pane: Pane) -> bool {
        self.grid.get(pane).is_some_and(|stack| {
            !stack.tabs.iter().any(|t| t == CHAT || t == SIDEBAR)
        })
    }


    fn hide(&mut self, pane: Pane) {
        if self.grid.len() <= 1 {
            return;
        }
        let Some(placement) = placement(self.grid.layout(), pane) else { return };
        let Some((stack, sibling)) = self.grid.close(pane) else { return };
        let beside = self
            .grid
            .get(placement.anchor)
            .and_then(|s| s.tabs.first().cloned())
            .unwrap_or_default();
        let beside_end = (placement.anchor != placement.end).then(|| {
            self.grid
                .get(placement.end)
                .and_then(|s| s.tabs.first().cloned())
                .unwrap_or_default()
        });
        self.hidden.push(HiddenStack {
            tabs: stack.tabs,
            active: stack.active,
            beside,
            beside_end,
            axis: axis_from_grid(placement.axis),
            after: placement.after,
            ratio: placement.ratio,
        });
        if self.focus == Some(pane) {
            self.focus = Some(sibling);
        }
        self.dock_mru.retain(|p| *p != pane);
        if let Some((p, _)) = self.menu
            && p == pane
        {
            self.menu = None;
        }
    }

    pub(in crate::shell) fn remove_hidden_tab(&mut self, id: &str) {
        let mut removed = false;
        self.hidden.retain_mut(|stack| {
            if let Some(index) = stack.tabs.iter().position(|tab| tab == id) {
                stack.tabs.remove(index);
                stack.active = active_after_remove(stack.active, index, stack.tabs.len());
                removed = true;
            }
            !stack.tabs.is_empty()
        });
        if removed {
            self.touch();
        }
    }

    /// Restores a hidden stack next to its sibling at the recorded side and
    /// ratio. When the sibling is a single stack, the active is split off it
    /// directly; when the sibling spans a subtree, the grid is rebuilt around
    /// the subtree's lowest common ancestor so the exact parent geometry is
    /// reproduced.
    fn restore_hidden(&mut self, hidden: HiddenStack) {
        let first_tab = hidden.tabs.first().cloned();
        let stack = Stack { active: hidden.active, tabs: hidden.tabs };
        let axis = axis_to_grid(hidden.axis);
        let start = self.find(&hidden.beside).map(|(pane, _)| pane);
        let end = hidden.beside_end.as_deref().and_then(|id| self.find(id).map(|(pane, _)| pane));
        let Some(start) = start else {
            let target = self.dock().or_else(|| self.grid.panes.keys().next().copied());
            if let Some(target) = target
                && let Some((new_pane, split)) = self.grid.split(axis, target, stack)
            {
                if !hidden.after {
                    self.grid.swap(target, new_pane);
                }
                self.grid.resize(split, hidden.ratio);
                self.set_focus(new_pane);
            }
            return;
        };
        let end = end.unwrap_or(start);
        if start == end {
            if let Some((new_pane, split)) = self.grid.split(axis, start, stack) {
                if !hidden.after {
                    self.grid.swap(start, new_pane);
                }
                self.grid.resize(split, hidden.ratio);
                self.set_focus(new_pane);
            }
            return;
        }
        // The sibling is a subtree: rebuild the grid around its lowest common
        // ancestor with the hidden stack grafted back in the same position.
        let identity: Vec<(String, Pane)> = self
            .grid
            .panes
            .iter()
            .map(|(pane, stack)| (stack.tabs.first().cloned().unwrap_or_default(), *pane))
            .collect();
        let mut panes = std::mem::take(&mut self.grid.panes);
        let layout = self.grid.layout();
        let target = lca(layout, start, end);
        let config = rebuild_with_hidden(layout, &mut panes, target, &mut Some(stack), axis, hidden.ratio, hidden.after);
        let grid = pane_grid::State::with_configuration(config);
        let remap: BTreeMap<Pane, Pane> = identity
            .into_iter()
            .filter_map(|(tab, old)| {
                grid.panes
                    .iter()
                    .find(|(_, stack)| stack.tabs.first().map(String::as_str) == Some(tab.as_str()))
                    .map(|(pane, _)| (old, *pane))
            })
            .collect();
        self.grid = grid;
        self.focus = self.focus.and_then(|pane| remap.get(&pane).copied());
        self.dock_mru = self.dock_mru.iter().filter_map(|pane| remap.get(pane).copied()).collect();
        self.menu = self.menu.and_then(|(pane, axis)| remap.get(&pane).map(|pane| (*pane, axis)));
        self.drag = Drag::default();
        if let Some(tab) = first_tab
            && let Some((pane, _)) = self.find(&tab)
        {
            self.set_focus(pane);
        }
    }
}

fn axis_to_grid(axis: Axis) -> GridAxis {
    match axis {
        Axis::Row => GridAxis::Vertical,
        Axis::Column => GridAxis::Horizontal,
    }
}

fn axis_from_grid(axis: GridAxis) -> Axis {
    match axis {
        GridAxis::Vertical => Axis::Row,
        GridAxis::Horizontal => Axis::Column,
    }
}

fn clamp_ratio(ratio: f32) -> f32 {
    if ratio.is_nan() { 0.5 } else { ratio.clamp(MIN_RATIO, MAX_RATIO) }
}

fn normalize_stack<'a>(
    tabs: &'a [String],
    active: usize,
    seen: &mut HashSet<&'a str>,
    duplicates: &mut Vec<String>,
) -> Option<Stack> {
    let mut kept = Vec::new();
    let mut before = 0;
    for (index, tab) in tabs.iter().enumerate() {
        if seen.insert(tab) {
            kept.push(tab.clone());
            before += usize::from(index < active);
        } else {
            duplicates.push(tab.clone());
        }
    }
    if kept.is_empty() { return None; }
    let active = tabs.get(active).and_then(|tab| kept.iter().position(|t| t == tab))
        .unwrap_or_else(|| before.min(kept.len() - 1));
    Some(Stack { tabs: kept, active })
}

fn tile_to_config<'a>(
    tile: &'a Tile,
    seen: &mut HashSet<&'a str>,
    duplicates: &mut Vec<String>,
) -> Option<pane_grid::Configuration<Stack>> {
    match tile {
        Tile::Split { split, ratio, a, b } => {
            let a = tile_to_config(a, seen, duplicates);
            let b = tile_to_config(b, seen, duplicates);
            let (a, b) = match (a, b) {
                (None, None) => return None,
                (Some(a), None) => return Some(a),
                (None, Some(b)) => return Some(b),
                (Some(a), Some(b)) => (a, b),
            };
            Some(pane_grid::Configuration::Split {
                axis: axis_to_grid(*split),
                ratio: clamp_ratio(*ratio),
                a: Box::new(a),
                b: Box::new(b),
            })
        }
        Tile::Stack { tabs, active } => normalize_stack(tabs, *active, seen, duplicates).map(pane_grid::Configuration::Pane),
    }
}

fn node_to_tile(node: &Node, panes: &BTreeMap<Pane, Stack>) -> Tile {
    match node {
        Node::Split { axis, ratio, a, b, .. } => Tile::Split {
            split: axis_from_grid(*axis),
            ratio: *ratio,
            a: Box::new(node_to_tile(a, panes)),
            b: Box::new(node_to_tile(b, panes)),
        },
        Node::Pane(pane) => {
            let stack = panes.get(pane);
            Tile::Stack {
                tabs: stack.map_or_else(Vec::new, |s| s.tabs.clone()),
                active: stack.map_or(0, |s| s.active),
            }
        }
    }
}

fn active_after_remove(active: usize, removed: usize, remaining: usize) -> usize {
    (active - usize::from(removed < active)).min(remaining.saturating_sub(1))
}

fn first_pane(node: &Node) -> Pane {
    match node {
        Node::Split { a, .. } => first_pane(a),
        Node::Pane(pane) => *pane,
    }
}

fn last_pane(node: &Node) -> Pane {
    match node {
        Node::Split { b, .. } => last_pane(b),
        Node::Pane(pane) => *pane,
    }
}

fn subtree_contains(node: &Node, pane: Pane) -> bool {
    match node {
        Node::Pane(p) => *p == pane,
        Node::Split { a, b, .. } => subtree_contains(a, pane) || subtree_contains(b, pane),
    }
}

/// The smallest subtree containing both panes.
fn lca<'a>(node: &'a Node, a: Pane, b: Pane) -> &'a Node {
    match node {
        Node::Pane(_) => node,
        Node::Split { a: left, b: right, .. } => {
            let a_left = subtree_contains(left, a);
            let b_left = subtree_contains(left, b);
            if a_left && b_left {
                lca(left, a, b)
            } else if !a_left && !b_left {
                lca(right, a, b)
            } else {
                node
            }
        }
    }
}

fn tree_to_config(node: &Node, panes: &mut BTreeMap<Pane, Stack>) -> pane_grid::Configuration<Stack> {
    match node {
        Node::Split { axis, ratio, a, b, .. } => pane_grid::Configuration::Split {
            axis: *axis,
            ratio: *ratio,
            a: Box::new(tree_to_config(a, panes)),
            b: Box::new(tree_to_config(b, panes)),
        },
        Node::Pane(pane) => pane_grid::Configuration::Pane(panes.remove(pane).unwrap_or_else(|| Stack { tabs: Vec::new(), active: 0 })),
    }
}

/// Rebuilds a configuration from the live layout, grafting `stack` around the
/// `target` subtree at the recorded side and ratio. Stacks are moved out of
/// `panes`, never cloned.
fn rebuild_with_hidden(
    node: &Node,
    panes: &mut BTreeMap<Pane, Stack>,
    target: &Node,
    stack: &mut Option<Stack>,
    axis: GridAxis,
    ratio: f32,
    after: bool,
) -> pane_grid::Configuration<Stack> {
    if std::ptr::eq(node, target) {
        let inner = tree_to_config(node, panes);
        let hidden = pane_grid::Configuration::Pane(stack.take().expect("the hidden stack is grafted once"));
        let (a, b) = if after { (Box::new(inner), Box::new(hidden)) } else { (Box::new(hidden), Box::new(inner)) };
        return pane_grid::Configuration::Split { axis, ratio: clamp_ratio(ratio), a, b };
    }
    match node {
        Node::Split { axis: current_axis, ratio: current_ratio, a, b, .. } => pane_grid::Configuration::Split {
            axis: *current_axis,
            ratio: *current_ratio,
            a: Box::new(rebuild_with_hidden(a, panes, target, stack, axis, ratio, after)),
            b: Box::new(rebuild_with_hidden(b, panes, target, stack, axis, ratio, after)),
        },
        Node::Pane(_) => tree_to_config(node, panes),
    }
}

/// The split geometry around a pane: axis, ratio, which side it sat on, and
/// the first and last anchor panes of the surviving side.
fn placement(node: &Node, pane: Pane) -> Option<Placement> {
    match node {
        Node::Split { axis, ratio, a, b, .. } => {
            if matches!(a.as_ref(), Node::Pane(p) if *p == pane) {
                Some(Placement { axis: *axis, ratio: *ratio, after: false, anchor: first_pane(b), end: last_pane(b) })
            } else if matches!(b.as_ref(), Node::Pane(p) if *p == pane) {
                Some(Placement { axis: *axis, ratio: *ratio, after: true, anchor: first_pane(a), end: last_pane(a) })
            } else {
                placement(a, pane).or_else(|| placement(b, pane))
            }
        }
        Node::Pane(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(tabs: &[&str]) -> Vec<String> {
        tabs.iter().map(|t| t.to_string()).collect()
    }

    fn stack(tabs: &[&str], active: usize) -> Tile {
        Tile::Stack { tabs: s(tabs), active }
    }

    fn placement_of(tiles: &Tiles, pane: Pane) -> Placement {
        placement(tiles.grid.layout(), pane).unwrap()
    }

    #[test]
    fn default_layout_roundtrip() {
        let layout = Layout::default();
        let tiles = Tiles::from_layout(&layout);
        assert_eq!(tiles.to_layout(), layout);
    }

    #[test]
    fn load_sanitizes_and_reports_first_duplicate() {
        let layout = Layout {
            main: Tile::Split {
                split: Axis::Row,
                ratio: 2.0,
                a: Box::new(stack(&["sidebar", "sidebar"], 0)),
                b: Box::new(Tile::Split {
                    split: Axis::Column,
                    ratio: 0.0,
                    a: Box::new(stack(&["nope"], 0)),
                    b: Box::new(stack(&[], 0)),
                }),
            },
            hidden: Vec::new(),
            windows: Vec::new(),
        };
        let mut tiles = Tiles::from_layout(&layout);
        assert_eq!(tiles.take_duplicates(), s(&["sidebar"]));
        assert_eq!(
            tiles.to_layout(),
            Layout {
                main: Tile::Split {
                    split: Axis::Row,
                    ratio: 0.95,
                    a: Box::new(stack(&["sidebar"], 0)),
                    b: Box::new(stack(&["nope"], 0)),
                },
                hidden: Vec::new(),
                windows: Vec::new(),
            }
        );
        // all-empty layout falls back to a chat stack
        let layout = Layout { main: stack(&[], 0), hidden: Vec::new(), windows: Vec::new() };
        let tiles = Tiles::from_layout(&layout);
        assert!(tiles.contains("chat"));
        // dedup keeps the first occurrence and clamps active to the kept tabs
        let layout = Layout {
            main: Tile::Stack { tabs: s(&["a", "b", "a"]), active: 2 },
            hidden: vec![HiddenStack {
                tabs: s(&["c", "c", "d"]),
                active: 5,
                beside: "a".to_owned(),
                beside_end: None,
                axis: Axis::Row,
                after: true,
                ratio: 3.0,
            }],
            windows: Vec::new(),
        };
        let mut tiles = Tiles::from_layout(&layout);
        assert_eq!(tiles.take_duplicates(), s(&["a", "c"]));
        assert_eq!(tiles.hidden.len(), 1);
        assert_eq!(tiles.hidden[0].tabs, s(&["c", "d"]));
        assert_eq!(tiles.hidden[0].active, 1);
        assert_eq!(tiles.hidden[0].ratio, 0.95);
        let pane = *tiles.grid.panes.keys().next().unwrap();
        assert_eq!(tiles.grid.get(pane).unwrap().tabs, s(&["a", "b"]));
        assert_eq!(tiles.grid.get(pane).unwrap().active, 0);
    }
    #[test]
    fn window_rows_dedup_keep_first_and_inline_placeholder() {
        let layout = Layout {
            main: stack(&["files", "chat"], 0),
            hidden: vec![HiddenStack {
                tabs: s(&["diff"]),
                active: 0,
                beside: "chat".to_owned(),
                beside_end: None,
                axis: Axis::Row,
                after: true,
                ratio: 0.5,
            }],
            windows: vec![
                // duplicate rows with distinct sizes: only the first survives
                WindowTab { tab: "diff".to_owned(), width: 320.0, height: 240.0 },
                WindowTab { tab: "diff".to_owned(), width: 640.0, height: 480.0 },
                // the same tab also sits inline in the grid: an intentional
                // placeholder that window dedup must not touch
                WindowTab { tab: "files".to_owned(), width: 800.0, height: 600.0 },
                // unrelated window values survive verbatim
                WindowTab { tab: "term".to_owned(), width: 500.0, height: 400.0 },
            ],
        };
        let mut tiles = Tiles::from_layout(&layout);
        assert_eq!(tiles.take_duplicates(), s(&["diff"]));
        assert_eq!(
            tiles.to_layout(),
            Layout {
                main: stack(&["files", "chat"], 0),
                hidden: layout.hidden.clone(),
                windows: vec![
                    WindowTab { tab: "diff".to_owned(), width: 320.0, height: 240.0 },
                    WindowTab { tab: "files".to_owned(), width: 800.0, height: 600.0 },
                    WindowTab { tab: "term".to_owned(), width: 500.0, height: 400.0 },
                ],
            }
        );
        // the sanitized layout round-trips idempotently
        let saved = tiles.to_layout();
        let mut reloaded = Tiles::from_layout(&saved);
        assert_eq!(reloaded.take_duplicates(), Vec::<String>::new());
        assert_eq!(reloaded.to_layout(), saved);
    }

    #[test]
    fn open_docks_into_focused_eligible_stack_or_splits_chat() {
        let mut tiles = Tiles::default();
        let dock = tiles.dock().unwrap();
        tiles.open("jobs", true);
        assert_eq!(tiles.find("jobs").unwrap().0, dock);
        assert_eq!(tiles.grid.get(dock).unwrap().active, 4);

        let mut tiles = Tiles::from_layout(&Layout {
            main: stack(&["chat"], 0),
            hidden: Vec::new(),
            windows: Vec::new(),
        });
        tiles.open("jobs", true);
        assert!(tiles.contains("jobs"));
        let (jobs, _) = tiles.find("jobs").unwrap();
        let (chat, _) = tiles.find("chat").unwrap();
        assert_ne!(jobs, chat);
        assert_eq!(tiles.grid.len(), 2);
        let p = placement_of(&tiles, jobs);
        assert_eq!(p.axis, GridAxis::Vertical);
        assert_eq!(p.after, true);
        assert!((p.ratio - 0.70).abs() < 1e-6);
        // focusing an eligible stack makes it the dock
        tiles.add(chat, "files", Some(GridAxis::Horizontal));
        let files = tiles.find("files").unwrap().0;
        tiles.focus_pane(files);
        assert_eq!(tiles.dock(), Some(files));
        tiles.open("harnesses", true);
        let (harnesses, idx) = tiles.find("harnesses").unwrap();
        assert_eq!(harnesses, files);
        assert_eq!(tiles.grid.get(files).unwrap().active, idx);
        assert_eq!(tiles.grid.len(), 3);
        // opening an already-visible tab never duplicates it
        tiles.open("harnesses", false);
        assert_eq!(tiles.find("harnesses").unwrap().0, files);
        assert_eq!(tiles.grid.len(), 3);
        // opening without activation keeps the dock's active tab
        let before = tiles.grid.get(files).unwrap().active;
        tiles.open("peers", false);
        assert!(tiles.contains("peers"));
        assert_eq!(tiles.grid.get(files).unwrap().active, before);
        assert_eq!(tiles.grid.len(), 3);
        tiles.toggle_maximize(chat);
        tiles.open("harnesses", true);
        assert_eq!(tiles.grid.maximized(), None);
        tiles.close(files, 2);
        tiles.close(files, 1);
        tiles.close(files, 0);
        assert_eq!(tiles.dock(), Some(jobs));
    }

    #[test]
    fn toggle_dock_hides_and_restores_same_side_ratio() {
        let mut tiles = Tiles::default();
        let dock_pane = tiles.find("files").unwrap().0;
        tiles.focus_pane(dock_pane);
        let before = placement_of(&tiles, dock_pane);
        tiles.toggle_dock();
        assert!(!tiles.contains("files"));
        assert!(tiles.dock().is_none());
        assert_eq!(tiles.hidden.len(), 1);
        // hidden stacks persist through save/load
        let saved = tiles.to_layout();
        assert_eq!(saved.hidden.len(), 1);
        let mut reloaded = Tiles::from_layout(&saved);
        assert_eq!(reloaded.hidden, saved.hidden);
        reloaded.toggle_dock();
        let (files, _) = reloaded.find("files").unwrap();
        let after = placement_of(&reloaded, files);
        assert_eq!(after.axis, before.axis);
        assert_eq!(after.after, before.after);
        assert!((after.ratio - before.ratio).abs() < 1e-6);
        assert_eq!(reloaded.hidden.len(), 0);
        assert_eq!(reloaded.to_layout(), Layout::default());

        let layout = Layout {
            main: Tile::Split {
                split: Axis::Column, ratio: 0.23,
                a: Box::new(stack(&["files", "tools"], 1)),
                b: Box::new(stack(&["chat"], 0)),
            },
            hidden: Vec::new(),
            windows: Vec::new(),
        };
        let mut tiles = Tiles::from_layout(&layout);
        tiles.toggle_dock();
        tiles.toggle_dock();
        assert_eq!(tiles.to_layout(), layout);
        tiles.toggle_dock();
        tiles.open("files", true);
        tiles.toggle_dock();
        let (files, _) = tiles.find("files").unwrap();
        assert_eq!(tiles.grid.get(files).unwrap().tabs, s(&["files"]));
        let (tools, index) = tiles.find("tools").unwrap();
        assert_eq!(tiles.grid.get(tools).unwrap().active, index);
    }

    #[test]
    fn close_adjusts_active_and_prunes_stale_state() {
        let layout = Layout { main: stack(&["a", "b", "c"], 2), hidden: Vec::new(), windows: Vec::new() };
        let mut tiles = Tiles::from_layout(&layout);
        let pane = tiles.find("a").unwrap().0;
        tiles.menu = Some((pane, Some(GridAxis::Vertical)));
        assert!(tiles.can_close(pane));
        assert_eq!(tiles.close(pane, 0), Some("a".to_owned()));
        assert_eq!(tiles.grid.get(pane).unwrap().tabs, s(&["b", "c"]));
        assert_eq!(tiles.grid.get(pane).unwrap().active, 1);
        assert_eq!(tiles.close(pane, 99), None);
        assert_eq!(tiles.close(pane, 1), Some("c".to_owned()));
        assert_eq!(tiles.grid.get(pane).unwrap().tabs, s(&["b"]));
        assert_eq!(tiles.grid.get(pane).unwrap().active, 0);
        // menu survives closing tabs while the pane stays open
        assert_eq!(tiles.menu, Some((pane, Some(GridAxis::Vertical))));
        // the last remaining pane cannot be emptied
        assert_eq!(tiles.close(pane, 0), None);
        assert!(tiles.contains("b"));

        // closing panes prunes stale focus/menu/dock state
        let layout = Layout {
            main: Tile::Split {
                split: Axis::Row,
                ratio: 0.5,
                a: Box::new(stack(&["a"], 0)),
                b: Box::new(stack(&["b"], 0)),
            },
            hidden: Vec::new(),
            windows: Vec::new(),
        };
        let mut tiles = Tiles::from_layout(&layout);
        let a = tiles.find("a").unwrap().0;
        let b = tiles.find("b").unwrap().0;
        tiles.focus_pane(a);
        tiles.menu = Some((a, None));
        assert_eq!(tiles.close(a, 0), Some("a".to_owned()));
        assert!(!tiles.contains("a"));
        assert_eq!(tiles.focus, Some(b));
        assert!(tiles.menu.is_none());
        assert_eq!(tiles.dock(), Some(b));
        assert_eq!(tiles.close(b, 0), None);
    }

    #[test]
    fn hide_save_load_restore_nested_layout_roundtrip() {
        let layout = Layout {
            main: Tile::Split {
                split: Axis::Row,
                ratio: 0.5,
                a: Box::new(stack(&["chat"], 0)),
                b: Box::new(Tile::Split {
                    split: Axis::Row,
                    ratio: 0.45,
                    a: Box::new(stack(&["files", "tools"], 0)),
                    b: Box::new(Tile::Split {
                        split: Axis::Column,
                        ratio: 0.6,
                        a: Box::new(stack(&["diff"], 0)),
                        b: Box::new(stack(&["terminal"], 0)),
                    }),
                }),
            },
            hidden: Vec::new(),
            windows: Vec::new(),
        };
        let mut tiles = Tiles::from_layout(&layout);
        let files = tiles.find("files").unwrap().0;
        tiles.focus_pane(files);
        assert_eq!(tiles.dock(), Some(files));
        tiles.toggle_dock();
        assert!(!tiles.contains("files"));
        assert_eq!(tiles.hidden.len(), 1);
        let hidden = &tiles.hidden[0];
        assert_eq!(hidden.beside, "diff");
        assert_eq!(hidden.beside_end.as_deref(), Some("terminal"));
        assert_eq!(hidden.axis, Axis::Row);
        assert!(!hidden.after);
        // save/load preserves the sibling bounds and restores the exact geometry
        let saved = tiles.to_layout();
        let mut reloaded = Tiles::from_layout(&saved);
        assert_eq!(reloaded.hidden, saved.hidden);
        reloaded.toggle_dock();
        assert_eq!(reloaded.to_layout(), layout);
        assert_eq!(reloaded.hidden.len(), 0);
    }
    #[test]
    fn rendered_tracks_active_tab_and_maximize_shadowing() {
        let layout = Layout {
            main: Tile::Split {
                split: Axis::Row,
                ratio: 0.5,
                a: Box::new(stack(&["sidebar"], 0)),
                b: Box::new(stack(&["chat", "jobs"], 0)),
            },
            hidden: Vec::new(),
            windows: Vec::new(),
        };
        let mut tiles = Tiles::from_layout(&layout);
        let (chat, _) = tiles.find("chat").unwrap();
        let (sidebar, _) = tiles.find("sidebar").unwrap();
        // the active tab of an unshadowed pane is rendered
        assert!(tiles.rendered("chat"));
        // an inactive tab in the same stack is not rendered
        tiles.select(chat, 1);
        assert!(!tiles.rendered("chat"));
        tiles.select(chat, 0);
        assert!(tiles.rendered("chat"));
        // another pane's maximize shadows chat
        tiles.toggle_maximize(sidebar);
        assert!(!tiles.rendered("chat"));
        // maximizing chat itself renders it full-screen
        tiles.toggle_maximize(sidebar);
        tiles.toggle_maximize(chat);
        assert!(tiles.rendered("chat"));
        tiles.toggle_maximize(chat);
        assert!(tiles.rendered("chat"));
        // closing the chat tab hides it
        tiles.close(chat, 1);
        assert!(tiles.rendered("chat"));
        tiles.close(chat, 0);
        assert!(!tiles.rendered("chat"));
    }

    #[test]
    fn layout_revision_tracks_serialized_changes_only() {
        let mut tiles = Tiles::from_layout(&Layout {
            main: stack(&["chat", "jobs"], 0),
            hidden: Vec::new(),
            windows: Vec::new(),
        });
        let (chat, _) = tiles.find("chat").unwrap();
        assert_eq!(tiles.layout_revision(), 0);
        // selection changes bump; reselecting the active tab does not
        tiles.select(chat, 1);
        tiles.select(chat, 1);
        assert_eq!(tiles.layout_revision(), 1);
        // focus-only, maximization and opening a visible tab are not serialized
        tiles.focus_pane(chat);
        tiles.toggle_maximize(chat);
        tiles.toggle_maximize(chat);
        tiles.open("jobs", false);
        assert_eq!(tiles.layout_revision(), 1);
        // opening a missing tab splits off a new pane and bumps
        tiles.open("files", true);
        assert_eq!(tiles.layout_revision(), 2);
        let (files, _) = tiles.find("files").unwrap();
        tiles.close(files, 0);
        assert_eq!(tiles.layout_revision(), 3);
        // dock hide/restore each bump once
        tiles.open("tools", true);
        let (tools, _) = tiles.find("tools").unwrap();
        tiles.focus_pane(tools);
        let rev = tiles.layout_revision();
        tiles.toggle_dock();
        assert!(!tiles.contains("tools"));
        assert_eq!(tiles.layout_revision(), rev + 1);
        tiles.toggle_dock();
        assert!(tiles.contains("tools"));
        assert_eq!(tiles.layout_revision(), rev + 2);
        tiles.toggle_dock();
        tiles.toggle_dock();
        assert_eq!(tiles.layout_revision(), rev + 4);
        // toggling with nothing to hide does not bump
        let mut tiles = Tiles::from_layout(&Layout { main: stack(&["chat"], 0), hidden: Vec::new(), windows: Vec::new() });
        tiles.toggle_dock();
        tiles.toggle_dock();
        assert_eq!(tiles.layout_revision(), 0);
        // removing a hidden tab bumps; a miss does not
        let mut tiles = Tiles::from_layout(&Layout {
            main: stack(&["chat"], 0),
            hidden: vec![HiddenStack { tabs: s(&["files", "tools"]), active: 0, beside: "chat".to_owned(), beside_end: None, axis: Axis::Row, after: true, ratio: 0.5 }],
            windows: Vec::new(),
        });
        tiles.remove_hidden_tab("files");
        assert_eq!(tiles.layout_revision(), 1);
        tiles.remove_hidden_tab("nope");
        assert_eq!(tiles.layout_revision(), 1);
    }
}
