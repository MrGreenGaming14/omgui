mod math;
mod prose;
mod rows;
mod selection;

use iced::widget::{self, button, container, markdown, scrollable::Direction, scrollable::Scrollbar, sensor, space, stack};
use iced::{Element, Fill, Task};
use omgui_core::{Dom, ElementKind, Node, NodeId, Op, Patch, Role, attr, schema::TEXT};
use crate::kit::style::{self as kit, ButtonKind};
use crate::kit::widgets::{Heights, SCROLLBAR, VirtualList, plain, scrollable};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, generation, sp, tokens, width};
use prose::Streamed;
use rows::RowCtx;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

const OVERSCAN: f32 = 600.0;
const DEFAULT_VIEWPORT: f32 = 1000.0;
const ACTIVITY_PAGE_SIZE: usize = 32;
const MAX_WINDOW: usize = 200;
const BOTTOM_SLACK: f32 = 8.0;
const HEIGHT_EPSILON: f32 = 0.5;
const LINE: f32 = 22.0;
const ROW: f32 = 30.0;
const PADDING: f32 = 12.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollMetrics {
    offset: f32,
    viewport: f32,
    content: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Scrolled(ScrollMetrics),
    Measured { key: NodeId, height: f32 },
    Toggle(NodeId),
    ToggleActivityEntry(NodeId),
    ActivityPage(NodeId, usize),
    Rewind(NodeId),
    OpenMcpApp(NodeId),
    Link(markdown::Uri),
    Copy(String),
    JumpToLatest,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ItemKind { User, Assistant, Thinking, System, Activity, Decision, Todo, Surface, Compaction, Ext }

#[derive(Clone, Debug, PartialEq)]
struct Item {
    key: NodeId,
    top: NodeId,
    kind: ItemKind,
    entries: Vec<NodeId>,
    mixed: bool,
}

#[derive(Default)]
struct ActivityView {
    summary: OnceCell<rows::ActivitySummary>,
    page: usize,
    individual_folds: bool,
}

impl ActivityView {
    fn range(&self, len: usize) -> Range<usize> {
        let start = self.page.min(len.saturating_sub(1) / ACTIVITY_PAGE_SIZE) * ACTIVITY_PAGE_SIZE;
        start..(start + ACTIVITY_PAGE_SIZE).min(len)
    }
}

#[derive(Clone, Copy, Debug)]
struct Span {
    first: NodeId,
    len: usize,
}

pub struct State {
    session: Option<NodeId>,
    root_todos: Option<NodeId>,
    items: Vec<Item>,
    heights: Heights,
    pos: HashMap<NodeId, usize>,
    owner: HashMap<NodeId, NodeId>,
    spans: HashMap<NodeId, Span>,
    measured: HashMap<NodeId, f32>,
    streamed: HashMap<NodeId, OnceCell<Streamed>>,
    activities: HashMap<NodeId, ActivityView>,
    expanded: HashSet<NodeId>,
    expanded_entries: HashSet<NodeId>,
    metrics: ScrollMetrics,
    known: bool,
    follow: bool,
    /// Offset to put back once the rebuilt scrollable reports in; it starts at the top.
    restoring: Option<f32>,
    look: std::cell::Cell<prose::Look>,
    scroll_id: widget::Id,
}

impl Default for State {
    fn default() -> Self {
        Self {
            session: None,
            root_todos: None,
            items: Vec::new(),
            heights: Heights::default(),
            pos: HashMap::new(),
            owner: HashMap::new(),
            spans: HashMap::new(),
            measured: HashMap::new(),
            streamed: HashMap::new(),
            activities: HashMap::new(),
            expanded: HashSet::new(),
            expanded_entries: HashSet::new(),
            metrics: ScrollMetrics::default(),
            known: false,
            follow: true,
            restoring: None,
            look: prose::Look::new(&tokens()).into(),
            scroll_id: widget::Id::unique(),
        }
    }
}

impl State {
    pub fn saved_scroll(&self) -> Option<f32> { (!self.follow).then_some(self.metrics.offset) }

    pub fn restore(&mut self, saved: Option<f32>) -> Task<Message> {
        self.restoring = saved;
        match saved {
            Some(offset) => {
                self.follow = false;
                self.metrics.offset = offset;
                self.scroll_to(offset)
            }
            None => {
                self.follow = true;
                widget::operation::snap_to_end(self.scroll_id.clone())
            }
        }
    }

    fn scroll_to(&self, offset: f32) -> Task<Message> {
        widget::operation::scroll_to(self.scroll_id.clone(), widget::operation::AbsoluteOffset { x: None, y: Some(offset) })
    }

    fn look(&self) -> prose::Look {
        let look = self.look.get();
        if look.generation == generation() { return look }
        let look = prose::Look::new(&tokens());
        self.look.set(look);
        look
    }

    pub fn reshown(&mut self) { (self.follow, self.known) = (true, false) }

    pub fn load(&mut self, dom: &Dom) {
        self.items.clear();
        self.heights = Heights::default();
        self.pos.clear();
        self.owner.clear();
        self.spans.clear();
        self.measured.clear();
        self.streamed.clear();
        self.activities.clear();
        self.expanded.clear();
        self.expanded_entries.clear();
        let root = dom.root().filter(|r| r.kind == ElementKind::Session);
        self.session = root.map(|r| r.id);
        self.root_todos = self.session.and_then(|session| dom.children_of_kind(session, ElementKind::Todo).next().map(|node| node.id));
        let Some(session) = self.session else { return };
        for node in dom.children(session) {
            if node.kind == ElementKind::Todo && Some(node.id) != self.root_todos { continue; }
            let top = node.id;
            let at = self.items.len();
            self.rebuild_top(dom, top, at..at);
        }
    }

    pub fn apply(&mut self, patch: &Patch, dom: &Dom) {
        match &patch.op {
            Op::Insert { kind: ElementKind::Session, .. } => self.load(dom),
            Op::Insert { .. } => self.inserted(dom, patch.node),
            Op::Set { name, .. } => self.set(dom, patch.node, name),
            Op::Append { text } => {
                if let (Some(streamed), Some(node)) = (self.streamed.get_mut(&patch.node).and_then(OnceCell::get_mut), dom.get(patch.node)) {
                    streamed.append(&node.text, text);
                }
                self.reestimate(dom, patch.node);
            }
            Op::Remove if Some(patch.node) == self.session => self.load(dom),
            Op::Remove if self.root_todos.is_some() && self.owner.get(&patch.node).copied() == self.root_todos => {
                self.owner.remove(&patch.node);
                self.refresh_root_todos(dom);
            }
            Op::Remove => {
                let top = if self.spans.contains_key(&patch.node) { Some(patch.node) } else { self.owner.get(&patch.node).and_then(|k| self.pos.get(k)).map(|i| self.items[*i].top) };
                if let Some(top) = top {
                    self.restructure(dom, top);
                }
            }
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Scrolled(metrics) => self.scrolled(metrics),
            Message::Measured { key, height } => self.measure(key, height),
            Message::Toggle(key) => {
                if !self.expanded.remove(&key) {
                    self.expanded.insert(key);
                }
                Task::none()
            }
            Message::ActivityPage(key, page) => {
                let Some(&index) = self.pos.get(&key) else { return Task::none() };
                let Some(activity) = self.activities.get_mut(&key) else { return Task::none() };
                activity.page = page;
                self.restore(Some(self.heights.prefix(index) as f32))
            }
            Message::ToggleActivityEntry(key) => {
                if !self.expanded_entries.remove(&key) {
                    self.expanded_entries.insert(key);
                }
                Task::none()
            }
            Message::Rewind(_) | Message::OpenMcpApp(_) | Message::Link(_) => Task::none(),
            Message::Copy(text) => iced::clipboard::write(text),
            Message::JumpToLatest => {
                (self.follow, self.restoring) = (true, None);
                widget::operation::snap_to_end(self.scroll_id.clone())
            }
        }
    }

    fn cx<'a>(&'a self, dom: &'a Dom, item: &Item, parse: bool, rewind: bool) -> Option<RowCtx<'a>> {
        let node = dom.get(item.key)?;
        let cell = self.streamed.get(&item.key);
        let streamed = if parse { cell.map(|c| c.get_or_init(|| Streamed::new(&node.text))) } else { cell.and_then(OnceCell::get) };
        Some(RowCtx { dom, node, expanded: self.expanded.contains(&item.key), streamed, look: self.look(), rewind, activity: self.activities.get(&item.key), expanded_entries: &self.expanded_entries })
    }

    pub fn view<'a, M: 'a>(&'a self, dom: &'a Dom, inset: f32, quiet: bool, rewind: impl Fn(NodeId) -> bool, apps: &[NodeId], map: impl Fn(Message) -> M + Clone + 'a, slot: impl Fn(NodeId) -> Element<'a, M>) -> Element<'a, M> {
        let window = self.window();
        let above = self.heights.prefix(window.start) as f32;
        let below = (self.heights.total() - self.heights.prefix(window.end)) as f32;
        let (keys, children) = self.items[window].iter().map(|item| {
                let key = item.key;
                let content: Element<'a, M> = match self.cx(dom, item, item.kind != ItemKind::Decision, item.kind == ItemKind::User && rewind(key)) {
                    _ if item.kind == ItemKind::Decision => slot(key),
                    Some(cx) => rows::view(item, &cx, apps, quiet).map(map.clone()),
                    None => space().into(),
                };
                let (on_show, on_resize) = (map.clone(), map.clone());
                let row = container(container(content).width(Fill).max_width(width(LayoutRole::ComposerWidth))).center_x(Fill).padding([PADDING / 2.0, sp(Sp::Gutter)]);
                let row = sensor(row).key(key.0).anticipate(OVERSCAN).on_show(move |size| on_show(Message::Measured { key, height: size.height }))
                    .on_resize(move |size| on_resize(Message::Measured { key, height: size.height }));
                (key.0, Element::from(row))
            }).unzip();
        let list = VirtualList { top: above, bottom: below + inset, keys, children };
        let on_scroll = map.clone();
        let bar = Scrollbar::new().width(SCROLLBAR).scroller_width(SCROLLBAR);
        let transcript = scrollable(list).id(self.scroll_id.clone()).direction(Direction::Vertical(bar)).width(Fill).height(Fill).on_scroll(move |v| {
            on_scroll(Message::Scrolled(ScrollMetrics { offset: v.absolute_offset().y, viewport: v.bounds().height, content: v.content_bounds().height }))
        });
        let root = stack![transcript];
        if self.follow {
            return root.into();
        }
        let jump = button(plain("Jump to latest ↓", T::Label)).style(kit::button(ButtonKind::Primary)).padding(kit::button_padding(ButtonKind::Primary, [sp(Sp::S), sp(Sp::L)])).on_press(Message::JumpToLatest);
        let pad = iced::Padding { bottom: sp(Sp::L) + inset, ..iced::Padding::new(sp(Sp::L)) };
        root.push(container(Element::from(jump).map(map)).padding(pad).center_x(Fill).align_bottom(Fill)).into()
    }

    fn window(&self) -> Range<usize> {
        let n = self.items.len();
        let viewport = Some(self.metrics.viewport).filter(|v| self.known && *v > 0.0).unwrap_or(DEFAULT_VIEWPORT) as f64;
        let bottom = (self.heights.total() - viewport).max(0.0);
        let top = if self.follow { bottom } else { f64::from(self.metrics.offset).clamp(0.0, bottom) };
        let range = self.heights.window(top, viewport, f64::from(OVERSCAN));
        if self.follow && range.end == n { n - (n - range.start).min(MAX_WINDOW)..n } else { range.start..range.end.min(range.start + MAX_WINDOW) }
    }

    fn scrolled(&mut self, metrics: ScrollMetrics) -> Task<Message> {
        if let Some(saved) = self.restoring {
            let target = saved.min((metrics.content - metrics.viewport).max(0.0));
            if (metrics.offset - target).abs() > HEIGHT_EPSILON {
                (self.metrics, self.known) = (ScrollMetrics { offset: target, ..metrics }, true);
                return self.scroll_to(target);
            }
            self.restoring = None;
        }
        let at_bottom = metrics.offset + metrics.viewport >= metrics.content - BOTTOM_SLACK;
        if at_bottom {
            self.follow = true;
        } else if self.known && metrics.offset + HEIGHT_EPSILON < self.metrics.offset {
            self.follow = false;
        }
        (self.metrics, self.known) = (metrics, true);
        if self.follow && !at_bottom { widget::operation::snap_to_end(self.scroll_id.clone()) } else { Task::none() }
    }

    fn measure(&mut self, key: NodeId, height: f32) -> Task<Message> {
        let Some((index, old)) = self.pos.get(&key).and_then(|&i| Some((i, self.heights.get(i)?))) else { return Task::none() };
        self.measured.insert(key, height);
        let delta = height - old;
        if delta.abs() < HEIGHT_EPSILON {
            return Task::none();
        }
        let above_viewport = self.heights.prefix(index + 1) <= f64::from(self.metrics.offset);
        self.heights.set(index, height);
        if self.follow || !above_viewport {
            return Task::none();
        }
        self.metrics.offset += delta;
        if let Some(saved) = self.restoring.as_mut() { *saved += delta }
        self.metrics.content += delta;
        widget::operation::scroll_by(self.scroll_id.clone(), widget::operation::AbsoluteOffset { x: 0.0, y: delta })
    }

    fn inserted(&mut self, dom: &Dom, id: NodeId) {
        let Some(node) = dom.get(id) else { return };
        if node.kind == ElementKind::Todo && Some(node.parent) == self.session {
            self.refresh_root_todos(dom);
            return;
        }
        if matches!(node.kind, ElementKind::Input | ElementKind::Result | ElementKind::Usage)
            && dom.get(node.parent).is_some_and(|parent| parent.kind == ElementKind::Call)
            && let Some(&key) = self.owner.get(&node.parent)
        {
            if node.kind == ElementKind::Result && let Some(activity) = self.activities.get_mut(&key) {
                activity.summary.take();
            }
            self.owner.insert(id, key);
            self.reestimate(dom, id);
            return;
        }
        let Some(top) = top_of(dom, id) else { return };
        if self.appends_at_end(dom, id, top) { self.append_rows(dom, id, top) } else { self.restructure(dom, top) }
    }

    fn appends_at_end(&self, dom: &Dom, id: NodeId, top: NodeId) -> bool {
        let mut child = id;
        while child != top {
            let Some(parent) = dom.get(child).and_then(|n| dom.get(n.parent)) else { return false };
            if parent.children.last() != Some(&child) {
                return false;
            }
            child = parent.id;
        }
        match self.items.last() {
            None => true,
            Some(last) if last.top == top => true,
            Some(_) if self.spans.contains_key(&top) => false,
            Some(_) => {
                let Some(siblings) = self.session.and_then(|s| dom.get(s)).map(|s| &s.children) else { return false };
                siblings.iter().rev().take_while(|s| **s != top).all(|s| !self.spans.contains_key(s))
            }
        }
    }

    // The root todo nodes are a single live list, updated in place by harnesses.
    fn refresh_root_todos(&mut self, dom: &Dom) {
        let first = self.session.and_then(|session| dom.children_of_kind(session, ElementKind::Todo).next().map(|node| node.id));
        let previous = std::mem::replace(&mut self.root_todos, first);
        let expanded = previous.is_some_and(|id| self.expanded.contains(&id));
        if let Some(old) = previous.filter(|old| Some(*old) != first) {
            self.restructure(dom, old);
        }
        if let Some(first) = first {
            if expanded { self.expanded.insert(first); }
            self.restructure(dom, first);
        }
    }

    fn emit(&mut self, dom: &Dom, top: NodeId, node: NodeId, out: &mut Vec<Item>) {
        let Some(node) = dom.get(node) else { return };
        let kind = match node.kind {
            ElementKind::Turn => return dom.children(node.id).for_each(|child| self.emit(dom, top, child.id, out)),
            ElementKind::Call | ElementKind::Job => return self.emit_activity(dom, top, node, out),
            ElementKind::Message => match node.str_attr(attr::ROLE).and_then(Role::parse) {
                Some(Role::User) => ItemKind::User,
                Some(Role::System) => ItemKind::System,
                _ if node.is_thinking() => ItemKind::Thinking,
                _ => ItemKind::Assistant,
            },
            ElementKind::Decision => ItemKind::Decision,
            ElementKind::Todo if Some(node.parent) == self.session => {
                if Some(node.id) == self.root_todos {
                    for todo in dom.children_of_kind(node.parent, ElementKind::Todo) {
                        self.emit_todo(dom, top, todo, out);
                    }
                }
                return;
            }
            ElementKind::Todo => return self.emit_todo(dom, top, node, out),
            ElementKind::Surface => ItemKind::Surface,
            ElementKind::Compaction => ItemKind::Compaction,
            ElementKind::Ext if !is_suppressed_ext(node) => ItemKind::Ext,
            _ => return,
        };
        out.push(Item { key: node.id, top, kind, entries: Vec::new(), mixed: false });
        self.owner.insert(node.id, node.id);
        dom.children(node.id).for_each(|child| self.emit(dom, top, child.id, out));
    }

    fn emit_todo(&mut self, dom: &Dom, top: NodeId, node: &Node, out: &mut Vec<Item>) {
        let key = match out.last_mut() {
            Some(last) if last.kind == ItemKind::Todo && last.top == top => {
                last.entries.push(node.id);
                last.key
            }
            _ => {
                out.push(Item { key: node.id, top, kind: ItemKind::Todo, entries: vec![node.id], mixed: false });
                node.id
            }
        };
        self.owner.insert(node.id, key);
        dom.children(node.id).for_each(|child| self.emit(dom, top, child.id, out));
    }

    fn emit_activity(&mut self, dom: &Dom, top: NodeId, node: &Node, out: &mut Vec<Item>) {
        let key = match out.last_mut() {
            Some(last) if last.kind == ItemKind::Activity && last.top == top => {
                last.mixed |= dom.get(last.key).is_some_and(|first| rows::different_activity(first, node));
                last.entries.push(node.id);
                last.key
            }
            _ => {
                out.push(Item { key: node.id, top, kind: ItemKind::Activity, entries: vec![node.id], mixed: false });
                node.id
            }
        };
        self.owner.insert(node.id, key);
        for child in dom.children(node.id) {
            match child.kind {
                ElementKind::Input | ElementKind::Result | ElementKind::Usage if node.kind == ElementKind::Call => dom.descendants(child.id).for_each(|part| { self.owner.insert(part.id, key); }),
                _ => self.emit(dom, top, child.id, out),
            }
        }
    }

    fn append_rows(&mut self, dom: &Dom, id: NodeId, top: NodeId) {
        let start = self.items.len();
        let last_entries = self.items.last().map_or(0, |last| last.entries.len());
        let was_mixed = self.items.last().is_some_and(|last| last.mixed);
        let mut items = std::mem::take(&mut self.items);
        self.emit(dom, top, id, &mut items);
        self.items = items;
        if start > 0 && self.items[start - 1].entries.len() != last_entries {
            let item = &self.items[start - 1];
            if let Some(activity) = self.activities.get_mut(&item.key) {
                activity.summary.take();
                if self.expanded.contains(&item.key) && !was_mixed && !activity.individual_folds && item.mixed {
                    self.expanded_entries.extend(item.entries[activity.range(last_entries)].iter().copied());
                }
            }
            self.reestimate(dom, item.key);
        }
        for index in start..self.items.len() {
            self.prepare_row(index);
            self.heights.push(self.height_of(dom, &self.items[index]));
            self.pos.insert(self.items[index].key, index);
        }
        let added = self.items.len() - start;
        if added > 0 {
            let first = self.items[start].key;
            self.spans.entry(top).and_modify(|span| span.len += added).or_insert(Span { first, len: added });
        }
    }

    fn restructure(&mut self, dom: &Dom, top: NodeId) {
        let range = self.span_range(top).unwrap_or_else(|| {
            let siblings = self.session.and_then(|s| dom.get(s)).map_or(&[][..], |s| &s.children);
            let at = siblings.iter().rev().skip_while(|s| **s != top).skip(1).find_map(|s| self.span_range(*s)).map_or(0, |r| r.end);
            at..at
        });
        self.rebuild_top(dom, top, range);
    }

    fn span_range(&self, top: NodeId) -> Option<Range<usize>> {
        let span = self.spans.get(&top)?;
        let start = *self.pos.get(&span.first)?;
        Some(start..start + span.len)
    }

    fn rebuild_top(&mut self, dom: &Dom, top: NodeId, range: Range<usize>) {
        let mut fresh = Vec::new();
        self.emit(dom, top, top, &mut fresh);
        let kept: HashSet<NodeId> = fresh.iter().map(|r| r.key).collect();
        let mut visible = HashSet::new();
        for old in &self.items[range.clone()] {
            if let Some(activity) = self.activities.get(&old.key)
                && self.expanded.contains(&old.key)
            {
                visible.extend(old.entries[activity.range(old.entries.len())].iter().copied().filter(|id| {
                    !(old.mixed || activity.individual_folds) || self.expanded_entries.contains(id)
                }));
            }
            for id in &old.entries {
                if !dom.contains(*id) {
                    self.expanded_entries.remove(id);
                }
            }
            if !kept.contains(&old.key) {
                self.activities.remove(&old.key);
                self.pos.remove(&old.key);
                self.measured.remove(&old.key);
                self.streamed.remove(&old.key);
                self.expanded.remove(&old.key);
            }
        }
        for item in fresh.iter().filter(|item| item.kind == ItemKind::Activity) {
            let old = self.pos.get(&item.key).map(|&i| &self.items[i]);
            if old.is_some_and(|old| old.entries == item.entries && old.mixed == item.mixed) { continue }
            let Some(index) = item.entries.iter().position(|id| visible.contains(id)) else {
                if !item.mixed { self.expanded.remove(&item.key); }
                else if self.expanded.contains(&item.key) {
                    for id in &item.entries { self.expanded_entries.remove(id); }
                }
                continue;
            };
            let activity = self.activities.entry(item.key).or_default();
            activity.page = index / ACTIVITY_PAGE_SIZE;
            self.expanded.insert(item.key);
            activity.individual_folds = !item.mixed && item.entries.iter().any(|id| !visible.contains(id));
            for id in &item.entries {
                if visible.contains(id) { self.expanded_entries.insert(*id); }
                else { self.expanded_entries.remove(id); }
            }
        }
        let (start, added) = (range.start, fresh.len());
        self.items.splice(range.clone(), fresh);
        (start..start + added).for_each(|index| self.prepare_row(index));
        let heights: Vec<f32> = self.items[start..start + added].iter().map(|r| self.height_of(dom, r)).collect();
        let end = if range.len() == added { start + added } else { self.items.len() };
        self.heights.splice(range, heights);
        for (index, row) in self.items.iter().enumerate().take(end).skip(start) {
            self.pos.insert(row.key, index);
        }
        match self.items.get(start).filter(|_| added > 0) {
            Some(first) => self.spans.insert(top, Span { first: first.key, len: added }),
            None => self.spans.remove(&top),
        };
    }

    fn prepare_row(&mut self, index: usize) {
        let row = &self.items[index];
        if row.kind == ItemKind::Activity {
            self.activities.entry(row.key).or_default().summary.take();
        }
        if row.kind == ItemKind::Assistant {
            self.streamed.entry(row.key).or_default();
        } else {
            self.streamed.remove(&row.key);
        }
    }

    fn set(&mut self, dom: &Dom, id: NodeId, name: &str) {
        let Some(node) = dom.get(id) else { return };
        if node.kind == ElementKind::Session && name == attr::HARNESS {
            for activity in self.activities.values_mut() { activity.summary.take(); }
        }
        if matches!((node.kind, name),
            (ElementKind::Call | ElementKind::Job, attr::STATUS | attr::STARTED | attr::ENDED | attr::TOOL | attr::TITLE | attr::CALL_ID | attr::CALL | attr::KIND | attr::ID)
            | (ElementKind::Result, attr::IS_ERROR))
            && let Some(key) = self.owner.get(&id)
            && let Some(activity) = self.activities.get_mut(key)
        {
            activity.summary.take();
            if node.kind == ElementKind::Call && name == attr::TOOL {
                let item = &mut self.items[self.pos[key]];
                let first = dom.get(item.key).unwrap();
                let mixed = item.entries.iter().skip(1).filter_map(|id| dom.get(*id)).any(|node| rows::different_activity(first, node));
                if mixed && !item.mixed && !activity.individual_folds && self.expanded.contains(key) {
                    self.expanded_entries.extend(item.entries[activity.range(item.entries.len())].iter().copied());
                }
                if item.mixed && !mixed {
                    activity.individual_folds = item.entries.iter().any(|id| !self.expanded_entries.contains(id));
                }
                item.mixed = mixed;
            }
        }
        if matches!((node.kind, name), (ElementKind::Message, attr::ROLE | attr::KIND)) {
            if let Some(top) = top_of(dom, id) {
                self.restructure(dom, top);
            }
        } else if name == TEXT {
            if let Some(cell) = self.streamed.get_mut(&id) {
                cell.take();
            }
            self.reestimate(dom, id);
        } else if node.kind == ElementKind::Todo && name == attr::STATE {
            self.reestimate(dom, id);
        }
    }

    fn reestimate(&mut self, dom: &Dom, id: NodeId) {
        let Some(key) = self.owner.get(&id).copied().filter(|k| !self.measured.contains_key(k)) else { return };
        let Some(&index) = self.pos.get(&key) else { return };
        let estimate = self.estimate(dom, &self.items[index]);
        self.heights.set(index, estimate);
    }

    fn height_of(&self, dom: &Dom, row: &Item) -> f32 { self.measured.get(&row.key).copied().unwrap_or_else(|| self.estimate(dom, row)) }
    fn estimate(&self, dom: &Dom, row: &Item) -> f32 { self.cx(dom, row, false, false).map_or(ROW, |cx| rows::estimate(row, &cx)) + PADDING }
}

fn is_suppressed_ext(node: &Node) -> bool {
    let kind = node.str_attr(attr::TYPE);
    kind == Some(crate::sessions::COMMANDS_EXT) || (node.str_attr(attr::HARNESS) == Some("omp") && matches!(kind, Some("subagent_progress" | "set_editor_text" | "restore_editor_text")))
}

fn top_of(dom: &Dom, id: NodeId) -> Option<NodeId> {
    let mut top = dom.get(id).filter(|n| n.kind != ElementKind::Session)?;
    for ancestor in dom.ancestors(id) {
        if ancestor.kind == ElementKind::Session {
            return Some(top.id);
        }
        top = ancestor;
    }
    None
}

#[cfg(test)]
#[path = "../../../tests/unit/transcript_activity.rs"]
mod activity_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Message as AppMsg};
    use crate::chat;
    use crate::sessions::Change;
    use crate::settings::models::{Msg as ModelsMsg, Page};
    use iced::keyboard::{self, Key, Modifiers, key::{Named, NativeCode, Physical}};

    #[test]
    fn scroll_position_survives_screen_close_and_session_switch() {
        let mut test = App::test("fake");
        let first = test.session("first");
        let first_key = Some(first.clone().into());
        let _ = test.app.update(AppMsg::Chat(chat::Msg::Transcript(first_key.clone(), Message::Scrolled(ScrollMetrics { offset: 400.0, viewport: 600.0, content: 1000.0 }))));
        let _ = test.app.update(AppMsg::Chat(chat::Msg::Transcript(first_key, Message::Scrolled(ScrollMetrics { offset: 120.0, viewport: 600.0, content: 1000.0 }))));
        assert_eq!(chat::active_saved_scroll(&test.app), Some(120.0));
        assert_eq!(test.app.sessions.get(first.as_str()).and_then(|s| s.scroll), Some(120.0));

        test.send(AppMsg::Models(ModelsMsg::Show(Page::Model)));
        let esc = keyboard::Event::KeyPressed {
            key: Key::Named(Named::Escape),
            modified_key: Key::Named(Named::Escape),
            physical_key: Physical::Unidentified(NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        };
        let task = test.app.update(AppMsg::Key(esc));
        assert!(test.app.shell.screen.is_none());
        assert_eq!(chat::active_saved_scroll(&test.app), Some(120.0));
        assert!(iced_runtime::task::into_stream(task).is_some(), "closing a screen via Escape issues a scroll restore task");

        test.send(AppMsg::Models(ModelsMsg::Show(Page::Model)));
        let task = test.app.update(AppMsg::Models(ModelsMsg::Close));
        assert!(test.app.shell.screen.is_none());
        assert_eq!(chat::active_saved_scroll(&test.app), Some(120.0));
        assert!(iced_runtime::task::into_stream(task).is_some(), "closing a screen via screen message issues a scroll restore task");

        let second = test.session("second");
        assert_ne!(first, second);
        assert_eq!(chat::active_saved_scroll(&test.app), None);
        assert_eq!(test.app.sessions.get(first.as_str()).and_then(|s| s.scroll), Some(120.0));

        test.app.sessions.active = Some(first.clone().into());
        let task = chat::changed(&mut test.app, &Change::Activated(Some(first.into())));
        assert_eq!(chat::active_saved_scroll(&test.app), Some(120.0));
        assert!(iced_runtime::task::into_stream(task).is_some(), "switching back issues a scroll restore task");
    }

    #[test]
    fn a_rebuilt_transcript_reporting_the_top_is_scrolled_back_not_saved() {
        let mut test = App::test("fake");
        let id = test.session("first");
        let key: crate::chat::Key = Some(id.clone().into());
        let scrolled = |test: &mut crate::app::tests::TestApp, offset: f32| test.app.update(AppMsg::Chat(chat::Msg::Transcript(key.clone(), Message::Scrolled(ScrollMetrics { offset, viewport: 600.0, content: 1000.0 }))));
        let _ = scrolled(&mut test, 400.0);
        let _ = scrolled(&mut test, 120.0);
        test.send(AppMsg::Models(ModelsMsg::Show(Page::Model)));
        let _ = test.app.update(AppMsg::Models(ModelsMsg::Close));
        let task = scrolled(&mut test, 0.0);
        assert!(iced_runtime::task::into_stream(task).is_some(), "the rebuilt scrollable is moved back to the saved offset");
        assert_eq!(test.app.sessions.get(id.as_str()).and_then(|s| s.scroll), Some(120.0));
        let _ = scrolled(&mut test, 120.0);
        let _ = scrolled(&mut test, 60.0);
        assert_eq!(test.app.sessions.get(id.as_str()).and_then(|s| s.scroll), Some(60.0), "scrolling after the restore is the user's again");
    }

    #[test]
    fn following_session_snaps_to_end_on_restore() {
        let mut state = State::default();
        let task = state.restore(None);
        assert!(state.follow);
        assert_eq!(state.saved_scroll(), None);
        assert!(iced_runtime::task::into_stream(task).is_some(), "following sessions snap to end");
    }
}
