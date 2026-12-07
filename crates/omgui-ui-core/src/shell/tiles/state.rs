use std::collections::{BTreeMap, HashSet};

use iced::widget::pane_grid::{self, Axis as GridAxis, Direction, Node, Pane};
use omgui_settings::app::{Axis, HiddenStack, Layout, Tile, WindowTab};

use super::{drag::Drag, Edit, MAX_RATIO, MIN_RATIO, SIDE_QUESTIONS};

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
    pub grid: pane_grid::State<Stack>,
    pub focus: Option<Pane>,
    dock_mru: Vec<Pane>,
    pub drag: Drag,
    pub menu: Option<(Pane, Edit)>,
    pub windows: Vec<WindowTab>,
    hidden: Vec<HiddenStack>,
    duplicates: Vec<String>,
    pub revision: u64,
}

struct Placement {
    split: pane_grid::Split,
    axis: GridAxis,
    ratio: f32,
    after: bool,
    anchor: Pane,
    end: Pane,
}

/// The only grid whose navigation can be projected into a narrow window picker.
pub struct ChatFirstGrid {
    pub chat: Pane,
    pub inspector: Option<Pane>,
}

impl Default for Tiles {
    fn default() -> Self {
        Self::from_layout(&Layout::default())
    }
}

impl Tiles {
    /// Builds the grid from a serialized layout, sanitizing ratios and duplicate tabs.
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
        // Window rows dedup independently: a tab may sit both detached and inline or hidden.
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

    /// Serializes the visible grid, hidden stacks and detached windows. Tabs
    /// `transient` accepts (per-file, session-only ones) are left out.
    pub fn to_layout(&self, transient: impl Fn(&str) -> bool) -> Layout {
        let keep = |tab: &String| !transient(tab);
        let hidden = self.hidden.iter().filter_map(|stack| {
            let (tabs, active) = kept(&stack.tabs, stack.active, keep)?;
            Some(HiddenStack { tabs, active, ..stack.clone() })
        }).collect();
        Layout {
            main: node_to_tile(self.grid.layout(), &self.grid.panes, keep).unwrap_or_else(|| Layout::default().main),
            hidden,
            windows: self.windows.iter().filter(|window| keep(&window.tab)).cloned().collect(),
        }
    }

    pub fn chat_first_grid(&self) -> Option<ChatFirstGrid> {
        if !self.windows.is_empty() || self.grid.maximized().is_some() {
            return None;
        }
        let Node::Split { axis: GridAxis::Vertical, ratio, a, b, .. } = self.grid.layout() else { return None };
        if *ratio != Layout::CHAT_FIRST_NAV_RATIO || self.single_pane(a, SIDEBAR).is_none() {
            return None;
        }
        let (chat, inspector) = match b.as_ref() {
            Node::Pane(_) => (self.single_pane(b, CHAT)?, None),
            Node::Split { axis: GridAxis::Vertical, ratio, a, b, .. } if *ratio == Layout::CHAT_FIRST_INSPECTOR_RATIO => {
                (self.single_pane(a, CHAT)?, Some(self.single_pane(b, SIDE_QUESTIONS)?))
            }
            _ => return None,
        };
        match self.hidden.as_slice() {
            [] => {}
            [hidden] if inspector.is_none()
                && hidden.tabs == [SIDE_QUESTIONS] && hidden.active == 0
                && hidden.beside == CHAT && hidden.beside_end.is_none()
                && hidden.axis == Axis::Row && hidden.after
                && hidden.ratio == Layout::CHAT_FIRST_INSPECTOR_RATIO => {}
            _ => return None,
        }
        Some(ChatFirstGrid { chat, inspector })
    }

    fn single_pane(&self, node: &Node, tab: &str) -> Option<Pane> {
        let Node::Pane(pane) = node else { return None };
        self.grid.get(*pane).filter(|stack| stack.tabs == [tab]).map(|_| *pane)
    }

    /// Drains the duplicated tab ids found by the last `from_layout`.
    pub fn take_duplicates(&mut self) -> Vec<String> {
        std::mem::take(&mut self.duplicates)
    }
    /// A revision bumped whenever the serialized layout changes.
    pub fn layout_revision(&self) -> u64 {
        self.revision
    }

    /// Marks the serialized layout as changed.
    pub fn touch(&mut self) {
        self.revision += 1;
    }

    /// Finds the pane and tab index holding `id` in the visible grid.
    pub fn find(&self, id: &str) -> Option<(Pane, usize)> {
        self.grid.panes.iter().find_map(|(pane, stack)| {
            stack.tabs.iter().position(|t| t == id).map(|idx| (*pane, idx))
        })
    }

    /// Whether `id` is shown in a visible main stack.
    pub fn contains(&self, id: &str) -> bool {
        self.find(id).is_some()
    }

    /// Whether `id` is anywhere in the layout: a visible or hidden stack, or a detached window.
    pub fn holds(&self, id: &str) -> bool {
        self.contains(id) || self.hidden.iter().any(|stack| stack.tabs.iter().any(|tab| tab == id)) || self.windows.iter().any(|window| window.tab == id)
    }

    /// Whether `id` is the active tab of its visible, unshadowed pane.
    pub fn rendered(&self, id: &str) -> bool {
        let Some((pane, index)) = self.find(id) else { return false };
        let Some(stack) = self.grid.get(pane) else { return false };
        stack.active == index && !self.grid.maximized().is_some_and(|maximized| maximized != pane)
    }
    /// The tabs of the current dock, empty when there is no dock.
    pub fn dock_tabs(&self) -> &[String] {
        self.dock().and_then(|p| self.grid.get(p)).map_or(&[], |s| &s.tabs)
    }

    /// The dock: the most recently focused eligible stack.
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

    /// Opens `id`: selects it if visible, else docks it, or splits chat when there is no dock.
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

    /// Adds `id` to `pane`: into its stack, or as a new stack split off on the `side` given.
    pub fn add(&mut self, pane: Pane, id: &str, side: Option<Direction>) {
        if self.contains(id) || self.windows.iter().any(|window| window.tab == id) || self.grid.get(pane).is_none() {
            return;
        }
        self.remove_hidden_tab(id);
        let tab = id.to_owned();
        if let Some(side) = side {
            let axis = match side {
                Direction::Left | Direction::Right => GridAxis::Vertical,
                Direction::Up | Direction::Down => GridAxis::Horizontal,
            };
            if let Some((new_pane, _)) = self.grid.split(axis, pane, Stack { tabs: vec![tab], active: 0 }) {
                if matches!(side, Direction::Left | Direction::Up) {
                    self.grid.swap(pane, new_pane);
                }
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

    /// Replaces the active tab without disturbing its pane, siblings or scroll position.
    pub fn replace(&mut self, pane: Pane, id: &str) {
        if self.contains(id) || self.windows.iter().any(|window| window.tab == id) { return; }
        let Some(stack) = self.grid.get_mut(pane) else { return };
        let old = std::mem::replace(&mut stack.tabs[stack.active], id.to_owned());
        self.remove_hidden_tab(id);
        for hidden in &mut self.hidden {
            if hidden.beside == old { hidden.beside = id.to_owned(); }
            if hidden.beside_end.as_deref() == Some(old.as_str()) { hidden.beside_end = Some(id.to_owned()); }
        }
        self.set_focus(pane);
        self.touch();
    }

    /// Moves a tab within or between stacks. A vacated source pane is closed.
    pub fn move_tab(&mut self, from: Pane, index: usize, target: Pane, insert: usize) {
        let Some(source) = self.grid.get(from) else { return };
        if index >= source.tabs.len() || self.grid.get(target).is_none() { return; }
        let id = if from == target {
            self.grid.get_mut(from).unwrap().tabs.remove(index)
        } else {
            self.close(from, index).expect("validated source tab and destination pane")
        };
        let stack = self.grid.get_mut(target).unwrap();
        let insert = insert.min(stack.tabs.len());
        stack.tabs.insert(insert, id);
        self.select(target, insert);
        self.touch();
    }

    /// Closes tab `index` of `pane`, returning its id; closing the last tab closes the pane, and the last pane cannot empty.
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
            self.clear_pane_state(pane);
        } else if let Some(stack) = self.grid.get_mut(pane) {
            stack.active = active_after_remove(stack.active, index, stack.tabs.len());
        }
        self.touch();
        Some(removed)
    }

    /// Whether the last tab of `pane` may be closed.
    pub fn can_close(&self, pane: Pane) -> bool {
        let Some(stack) = self.grid.get(pane) else { return false };
        stack.tabs.len() > 1 || self.grid.len() > 1
    }

    /// Hides the dock or restores the most recently hidden stack.
    pub fn toggle_dock(&mut self) {
        if !self.restore_last_hidden() && let Some(pane) = self.dock() {
            self.hide_pane(pane);
        }
    }

    pub fn hidden_stacks(&self) -> impl Iterator<Item = &HiddenStack> {
        self.hidden.iter()
    }

    pub fn restore_last_hidden(&mut self) -> bool {
        let Some(hidden) = self.hidden.pop() else { return false };
        self.restore_hidden(hidden);
        self.touch();
        true
    }

    pub fn restore_tab(&mut self, id: &str) -> bool {
        let Some(index) = self.hidden.iter().position(|stack| stack.tabs.iter().any(|tab| tab == id)) else { return false };
        let hidden = self.hidden.remove(index);
        self.restore_hidden(hidden);
        self.touch();
        self.open(id, true);
        true
    }

    pub fn reattach(&mut self, id: &str) {
        if !self.restore_tab(id) {
            self.open(id, true);
        }
    }

    /// Maximizes `pane`, or restores the layout when it is already maximized.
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

    /// Prunes stale pane references after direct grid mutation by drag/drop.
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

    pub fn resize_step(&self, pane: Pane, step: f32) -> Option<(pane_grid::Split, f32)> {
        let parent = placement(self.grid.layout(), pane)?;
        let step = if parent.after { -step } else { step };
        let ratio = clamp_ratio(parent.ratio + step);
        (ratio != parent.ratio).then_some((parent.split, ratio))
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
    fn clear_pane_state(&mut self, pane: Pane) {
        self.dock_mru.retain(|p| *p != pane);
        self.drag.sizes.remove(&pane);
        if let Some((p, _)) = self.menu
            && p == pane
        {
            self.menu = None;
        }
    }

    pub fn hide_pane(&mut self, pane: Pane) {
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
        self.clear_pane_state(pane);
        self.touch();
    }

    pub fn remove_hidden_tab(&mut self, id: &str) {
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

    /// Restores a hidden stack beside its recorded sibling: splitting straight off
    /// a single stack, or rebuilding the grid around the sibling subtree's LCA.
    fn restore_hidden(&mut self, hidden: HiddenStack) {
        let first_tab = hidden.tabs.first().cloned();
        let stack = Stack { active: hidden.active, tabs: hidden.tabs };
        let axis = axis_to_grid(hidden.axis);
        let start = self.find(&hidden.beside).map(|(pane, _)| pane);
        let end = hidden.beside_end.as_deref().and_then(|id| self.find(id).map(|(pane, _)| pane));
        let Some(start) = start else {
            let target = self.dock().or_else(|| self.grid.panes.keys().next().copied());
            if let Some(target) = target {
                self.split_off_stack(axis, target, stack, hidden.after, hidden.ratio);
            }
            return;
        };
        let end = end.unwrap_or(start);
        if start == end {
            self.split_off_stack(axis, start, stack, hidden.after, hidden.ratio);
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
        let target = lca(layout, start, end).expect("both sibling panes are in the grid");
        let mut hidden_stack = Some(stack);
        let config = tree_to_config(layout, &mut panes, &mut |node, inner| {
            if !std::ptr::eq(node, target) { return inner; }
            let hidden_pane = pane_grid::Configuration::Pane(hidden_stack.take().expect("one graft target"));
            let (a, b) = if hidden.after { (inner, hidden_pane) } else { (hidden_pane, inner) };
            pane_grid::Configuration::Split { axis, ratio: hidden.ratio, a: Box::new(a), b: Box::new(b) }
        });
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
    /// Splits `stack` off `anchor` at side `after` and ratio, focusing the new pane.
    fn split_off_stack(&mut self, axis: GridAxis, anchor: Pane, stack: Stack, after: bool, ratio: f32) {
        if let Some((new_pane, split)) = self.grid.split(axis, anchor, stack) {
            if !after {
                self.grid.swap(anchor, new_pane);
            }
            self.grid.resize(split, ratio);
            self.set_focus(new_pane);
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

/// The tabs of a stack that `keep` accepts, with the active index moved to the
/// nearest kept tab; `None` when every tab was dropped.
fn kept(tabs: &[String], active: usize, keep: impl Fn(&String) -> bool) -> Option<(Vec<String>, usize)> {
    if tabs.iter().all(&keep) { return Some((tabs.to_vec(), active)) }
    let before = tabs.iter().take(active).filter(|tab| keep(tab)).count();
    let tabs: Vec<String> = tabs.iter().filter(|tab| keep(tab)).cloned().collect();
    let active = before.min(tabs.len().checked_sub(1)?);
    Some((tabs, active))
}

fn node_to_tile(node: &Node, panes: &BTreeMap<Pane, Stack>, keep: impl Fn(&String) -> bool + Copy) -> Option<Tile> {
    match node {
        Node::Split { axis, ratio, a, b, .. } => match (node_to_tile(a, panes, keep), node_to_tile(b, panes, keep)) {
            (Some(a), Some(b)) => Some(Tile::Split { split: axis_from_grid(*axis), ratio: *ratio, a: Box::new(a), b: Box::new(b) }),
            (one, other) => one.or(other),
        },
        Node::Pane(pane) => match panes.get(pane) {
            Some(stack) => kept(&stack.tabs, stack.active, keep).map(|(tabs, active)| Tile::Stack { tabs, active }),
            None => Some(Tile::Stack { tabs: Vec::new(), active: 0 }),
        },
    }
}

fn active_after_remove(active: usize, removed: usize, remaining: usize) -> usize {
    (active - usize::from(removed < active)).min(remaining.saturating_sub(1))
}

fn outer_pane(mut node: &Node, last: bool) -> Pane {
    loop {
        match node {
            Node::Pane(pane) => return *pane,
            Node::Split { a, b, .. } => node = if last { b } else { a },
        }
    }
}

/// The smallest subtree containing both panes.
fn lca<'a>(node: &'a Node, a: Pane, b: Pane) -> Option<&'a Node> {
    match node {
        Node::Pane(p) => (*p == a || *p == b).then_some(node),
        Node::Split { a: left, b: right, .. } => match (lca(left, a, b), lca(right, a, b)) {
            (Some(_), Some(_)) => Some(node),
            (found @ Some(_), _) | (_, found @ Some(_)) => found,
            (None, None) => None,
        },
    }
}

fn tree_to_config(
    node: &Node,
    panes: &mut BTreeMap<Pane, Stack>,
    graft: &mut impl FnMut(&Node, pane_grid::Configuration<Stack>) -> pane_grid::Configuration<Stack>,
) -> pane_grid::Configuration<Stack> {
    let config = match node {
        Node::Split { axis, ratio, a, b, .. } => pane_grid::Configuration::Split {
            axis: *axis,
            ratio: *ratio,
            a: Box::new(tree_to_config(a, panes, graft)),
            b: Box::new(tree_to_config(b, panes, graft)),
        },
        Node::Pane(pane) => pane_grid::Configuration::Pane(panes.remove(pane).expect("pane in layout")),
    };
    graft(node, config)
}

/// The split geometry around a pane: axis, ratio, which side it sat on, and
/// the first and last anchor panes of the surviving side.
fn placement(node: &Node, pane: Pane) -> Option<Placement> {
    match node {
        Node::Split { id, axis, ratio, a, b } => {
            let (sibling, after) = if matches!(a.as_ref(), Node::Pane(p) if *p == pane) {
                (b, false)
            } else if matches!(b.as_ref(), Node::Pane(p) if *p == pane) {
                (a, true)
            } else {
                return placement(a, pane).or_else(|| placement(b, pane));
            };
            Some(Placement { split: *id, axis: *axis, ratio: *ratio, after, anchor: outer_pane(sibling, false), end: outer_pane(sibling, true) })
        }
        Node::Pane(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Editor tabs, the transient kind the root leaves out of saved layouts.
    fn editor(tab: &str) -> bool { tab.starts_with("editor:") }

    fn s(tabs: &[&str]) -> Vec<String> {
        tabs.iter().map(|t| t.to_string()).collect()
    }

    fn stack(tabs: &[&str], active: usize) -> Tile {
        Tile::Stack { tabs: s(tabs), active }
    }

    fn placement_of(tiles: &Tiles, pane: Pane) -> Placement {
        placement(tiles.grid.layout(), pane).unwrap()
    }
    fn mk_layout(main: Tile) -> Layout {
        Layout { main, hidden: Vec::new(), windows: Vec::new() }
    }

    fn split_tile(axis: Axis, ratio: f32, a: Tile, b: Tile) -> Tile {
        Tile::Split { split: axis, ratio, a: Box::new(a), b: Box::new(b) }
    }

    fn hidden(tabs: &[&str], active: usize, beside: &str, axis: Axis, after: bool, ratio: f32) -> HiddenStack {
        HiddenStack {
            tabs: s(tabs),
            active,
            beside: beside.to_owned(),
            beside_end: None,
            axis,
            after,
            ratio,
        }
    }

    #[test]
    fn load_sanitizes_and_reports_first_duplicate() {

        // the default layout round-trips verbatim
        assert_eq!(Tiles::from_layout(&Layout::default()).to_layout(editor), Layout::default());
        let layout = mk_layout(split_tile(
            Axis::Row,
            2.0,
            stack(&["sidebar", "sidebar"], 0),
            split_tile(Axis::Column, 0.0, stack(&["nope"], 0), stack(&[], 0)),
        ));
        let mut tiles = Tiles::from_layout(&layout);
        assert_eq!(tiles.take_duplicates(), s(&["sidebar"]));
        assert_eq!(
            tiles.to_layout(editor),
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
        let layout = mk_layout(stack(&[], 0));
        let tiles = Tiles::from_layout(&layout);
        assert!(tiles.contains("chat"));
        // dedup keeps the first occurrence and clamps active to the kept tabs
        let layout = Layout {
            main: Tile::Stack { tabs: s(&["a", "b", "a"]), active: 2 },
            hidden: vec![hidden(&["c", "c", "d"], 5, "a", Axis::Row, true, 3.0)],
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
            hidden: vec![hidden(&["diff"], 0, "chat", Axis::Row, true, 0.5)],
            windows: vec![
                // duplicate rows with distinct sizes: only the first survives
                WindowTab { tab: "diff".to_owned(), width: 320.0, height: 240.0 },
                WindowTab { tab: "diff".to_owned(), width: 640.0, height: 480.0 },
                // the same tab also sits inline in the grid: an intentional placeholder window dedup must not touch
                WindowTab { tab: "files".to_owned(), width: 800.0, height: 600.0 },
                // unrelated window values survive verbatim
                WindowTab { tab: "term".to_owned(), width: 500.0, height: 400.0 },
            ],
        };
        let mut tiles = Tiles::from_layout(&layout);
        assert_eq!(tiles.take_duplicates(), s(&["diff"]));
        assert_eq!(
            tiles.to_layout(editor),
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
        let saved = tiles.to_layout(editor);
        let mut reloaded = Tiles::from_layout(&saved);
        assert_eq!(reloaded.take_duplicates(), Vec::<String>::new());
        assert_eq!(reloaded.to_layout(editor), saved);
    }

    #[test]
    fn open_docks_into_focused_eligible_stack_or_splits_chat() {
        let mut tiles = Tiles::default();
        let dock = tiles.dock().unwrap();
        tiles.open("jobs", true);
        assert_eq!(tiles.find("jobs").unwrap().0, dock);
        assert_eq!(tiles.grid.get(dock).unwrap().active, 4);

        let mut tiles = Tiles::from_layout(&mk_layout(stack(&["chat"], 0)));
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
        tiles.add(chat, "files", Some(Direction::Down));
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
        let before = mk_layout(split_tile(Axis::Column, 0.23, stack(&["files", "tools"], 1), stack(&["chat"], 0)));
        let nested = mk_layout(split_tile(
            Axis::Row, 0.5, stack(&["chat"], 0),
            split_tile(Axis::Row, 0.45, stack(&["files", "tools"], 0),
                split_tile(Axis::Column, 0.6, stack(&["diff"], 0), stack(&["terminal"], 0))),
        ));
        for (layout, end) in [(Layout::default(), None), (before.clone(), None), (nested, Some("terminal"))] {
            let mut tiles = Tiles::from_layout(&layout);
            tiles.focus_pane(tiles.find("files").unwrap().0);
            tiles.toggle_dock();
            assert!(!tiles.contains("files"));
            let saved = tiles.to_layout(editor);
            assert_eq!(saved.hidden.len(), 1);
            assert_eq!(saved.hidden[0].beside_end.as_deref(), end);
            let mut reloaded = Tiles::from_layout(&saved);
            reloaded.toggle_dock();
            assert_eq!(reloaded.to_layout(editor), layout);
        }

        let mut tiles = Tiles::from_layout(&before);
        tiles.toggle_dock();
        tiles.open("files", true);
        tiles.toggle_dock();
        assert!(tiles.rendered("files") && tiles.rendered("tools"));
    }

    #[test]
    fn add_splits_on_the_requested_side() {
        for (side, axis, after) in [
            (Direction::Left, GridAxis::Vertical, false),
            (Direction::Right, GridAxis::Vertical, true),
            (Direction::Up, GridAxis::Horizontal, false),
            (Direction::Down, GridAxis::Horizontal, true),
        ] {
            let mut tiles = Tiles::from_layout(&mk_layout(stack(&["chat"], 0)));
            let (chat, _) = tiles.find("chat").unwrap();
            tiles.add(chat, "files", Some(side));
            let (files, _) = tiles.find("files").unwrap();
            assert_ne!(files, chat);
            assert_eq!(tiles.focus, Some(files));
            assert_eq!(tiles.grid.adjacent(chat, side), Some(files), "{side:?}");
            let p = placement_of(&tiles, files);
            assert_eq!((p.axis, p.after), (axis, after), "{side:?}");
        }
    }

    #[test]
    fn close_adjusts_active_and_prunes_stale_state() {
        let layout = mk_layout(stack(&["a", "b", "c"], 2));
        let mut tiles = Tiles::from_layout(&layout);
        let pane = tiles.find("a").unwrap().0;
        tiles.menu = Some((pane, Edit::Split(Direction::Right)));
        assert!(tiles.can_close(pane));
        assert_eq!(tiles.close(pane, 0), Some("a".to_owned()));
        assert_eq!(tiles.grid.get(pane).unwrap().tabs, s(&["b", "c"]));
        assert_eq!(tiles.grid.get(pane).unwrap().active, 1);
        assert_eq!(tiles.close(pane, 99), None);
        assert_eq!(tiles.close(pane, 1), Some("c".to_owned()));
        assert_eq!(tiles.grid.get(pane).unwrap().tabs, s(&["b"]));
        assert_eq!(tiles.grid.get(pane).unwrap().active, 0);
        // menu survives closing tabs while the pane stays open
        assert_eq!(tiles.menu, Some((pane, Edit::Split(Direction::Right))));
        // the last remaining pane cannot be emptied
        assert_eq!(tiles.close(pane, 0), None);
        assert!(tiles.contains("b"));

        // closing panes prunes stale focus/menu/dock state
        let layout = mk_layout(split_tile(Axis::Row, 0.5, stack(&["a"], 0), stack(&["b"], 0)));
        let mut tiles = Tiles::from_layout(&layout);
        let a = tiles.find("a").unwrap().0;
        let b = tiles.find("b").unwrap().0;
        tiles.focus_pane(a);
        tiles.menu = Some((a, Edit::Add));
        assert_eq!(tiles.close(a, 0), Some("a".to_owned()));
        assert!(!tiles.contains("a"));
        assert_eq!(tiles.focus, Some(b));
        assert!(tiles.menu.is_none());
        assert_eq!(tiles.dock(), Some(b));
        assert_eq!(tiles.close(b, 0), None);
    }

    #[test]
    fn rendered_tracks_active_tab_and_maximize_shadowing() {
        let layout = mk_layout(split_tile(Axis::Row, 0.5, stack(&["sidebar"], 0), stack(&["chat", "jobs"], 0)));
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
        let mut tiles = Tiles::from_layout(&mk_layout(stack(&["chat", "jobs"], 0)));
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
        let mut tiles = Tiles::from_layout(&mk_layout(stack(&["chat"], 0)));
        tiles.toggle_dock();
        tiles.toggle_dock();
        assert_eq!(tiles.layout_revision(), 0);
        // removing a hidden tab bumps; a miss does not
        let mut tiles = Tiles::from_layout(&Layout {
            main: stack(&["chat"], 0),
            hidden: vec![hidden(&["files", "tools"], 0, "chat", Axis::Row, true, 0.5)],
            windows: Vec::new(),
        });
        tiles.remove_hidden_tab("files");
        assert_eq!(tiles.layout_revision(), 1);
        tiles.remove_hidden_tab("nope");
        assert_eq!(tiles.layout_revision(), 1);
    }

    #[test]
    fn to_layout_drops_editor_tabs_and_round_trips() {
        let layout = Layout {
            main: split_tile(
                Axis::Row,
                0.6,
                split_tile(
                    Axis::Column,
                    0.4,
                    // active on an editor tab: moves to the nearest kept tab before it
                    stack(&["files", "editor:/a", "chat", "editor:/b"], 3),
                    // only editor tabs: the split collapses to its sibling
                    stack(&["editor:/c"], 0),
                ),
                // active after an editor tab: shifts left by the dropped tab
                stack(&["editor:/d", "tools", "diff"], 2),
            ),
            hidden: vec![
                hidden(&["editor:/e", "logs"], 0, "tools", Axis::Row, true, 0.5),
                hidden(&["editor:/f"], 0, "chat", Axis::Column, false, 0.5),
            ],
            windows: vec![
                WindowTab { tab: "editor:/g".to_owned(), width: 320.0, height: 240.0 },
                WindowTab { tab: "notes".to_owned(), width: 800.0, height: 600.0 },
            ],
        };
        let tiles = Tiles::from_layout(&layout);
        assert!(tiles.holds("editor:/e") && tiles.holds("editor:/f") && tiles.holds("editor:/g"));
        assert!(!tiles.contains("editor:/e"));
        let saved = tiles.to_layout(editor);
        assert_eq!(
            saved,
            Layout {
                main: split_tile(Axis::Row, 0.6, stack(&["files", "chat"], 1), stack(&["tools", "diff"], 1)),
                hidden: vec![hidden(&["logs"], 0, "tools", Axis::Row, true, 0.5)],
                windows: vec![WindowTab { tab: "notes".to_owned(), width: 800.0, height: 600.0 }],
            }
        );
        assert_eq!(Tiles::from_layout(&saved).to_layout(editor), saved);
    }
}
