mod links;
mod math;
mod prose;
mod rows;
mod scroll;
mod selection;
mod table;

use iced::widget::{self, button, container, markdown, sensor, space, stack};
use iced::{Element, Fill, Task};
use omgui_core::{Dom, ElementKind, Node, NodeId, Op, Patch, Role, attr, is_harness_root_todo, schema::TEXT};
use omgui_ui_kit::style::{self as kit, ButtonKind};
use omgui_ui_kit::widgets::{Heights, VirtualList, plain, scrollable};
use omgui_ui_kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, generation, sp, text_size as ts, tokens, width};
use prose::Streamed;
use rows::RowCtx;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

const OVERSCAN: f32 = 600.0;
const DEFAULT_VIEWPORT: f32 = 1000.0;
const ACTIVITY_PAGE_SIZE: usize = 32;
const MAX_WINDOW: usize = 200;
const HEIGHT_EPSILON: f32 = 0.5;
const LINE: f32 = 22.0;
const ROW: f32 = 30.0;
const PADDING: f32 = 12.0;
/// Representative body-glyph sample used to convert a configured character count into pixels.
const LINE_CHARS_SAMPLE: &str = "the quick brown fox jumps over the lazy dog 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollMetrics {
    pub offset: f32,
    pub viewport: f32,
    pub content: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Scrolled { metrics: ScrollMetrics, direct: bool },
    Measured { key: NodeId, height: f32 },
    Toggle(NodeId),
    ToggleActivityEntry(NodeId),
    ActivityPage(NodeId, usize),
    Rewind(NodeId),
    OpenMcpApp(NodeId),
    Link(markdown::Uri),
    Copy(String),
    JumpToLatest,
    /// The scrollable was (re)built, so it sits at the top and needs its position back.
    Mounted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ItemKind { User, Assistant, System, Activity, Decision, Todo, Surface, Compaction, Ext }

#[derive(Clone, Debug, PartialEq)]
struct Item {
    key: NodeId,
    top: NodeId,
    kind: ItemKind,
    entries: Vec<NodeId>,
    mixed: bool,
}

#[derive(Default)]
struct AssistantView {
    // Estimates need this even before the row has been rendered and parsed.
    newlines: usize,
    streamed: OnceCell<Streamed>,
}

fn newline_count(text: &str) -> usize { text.bytes().filter(|&b| b == b'\n').count() }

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
    heights: RefCell<Heights>,
    hidden_todo: Cell<Option<NodeId>>,
    quiet: Cell<bool>,
    pos: HashMap<NodeId, usize>,
    owner: HashMap<NodeId, NodeId>,
    spans: HashMap<NodeId, Span>,
    measured: HashMap<NodeId, f32>,
    assistants: HashMap<NodeId, AssistantView>,
    activities: HashMap<NodeId, ActivityView>,
    expanded: HashSet<NodeId>,
    expanded_entries: HashSet<NodeId>,
    /// Nested activity entries the user folded while expansion is on.
    collapsed_entries: HashSet<NodeId>,
    /// Activity rows opened because their turn was running; they fold when it finishes, and a user fold sticks meanwhile.
    live: HashSet<NodeId>,
    /// Activity rows the user folded while expansion is on.
    collapsed: HashSet<NodeId>,
    metrics: ScrollMetrics,
    known: bool,
    follow: bool,
    scroll_input: Cell<scroll::Input>,
    /// Offset to put back once the rebuilt scrollable reports in; it starts at the top.
    restoring: Option<f32>,
    look: std::cell::Cell<prose::Look>,
    /// Configured transcript line length in characters (`None` = theme default).
    line_length: Option<u16>,
    /// Expand activity groups and their nested thoughts/tool calls by default.
    expand_activity: bool,
    /// Cached pixel width for `line_length` at the current theme generation.
    width: std::cell::Cell<Option<(u64, f32)>>,
    scroll_id: widget::Id,
}

impl Default for State {
    fn default() -> Self {
        Self {
            session: None,
            root_todos: None,
            items: Vec::new(),
            heights: RefCell::default(),
            hidden_todo: Cell::default(),
            quiet: Cell::default(),
            pos: HashMap::new(),
            owner: HashMap::new(),
            spans: HashMap::new(),
            measured: HashMap::new(),
            assistants: HashMap::new(),
            activities: HashMap::new(),
            expanded: HashSet::new(),
            expanded_entries: HashSet::new(),
            collapsed_entries: HashSet::new(),
            live: HashSet::new(),
            collapsed: HashSet::new(),
            metrics: ScrollMetrics::default(),
            known: false,
            follow: true,
            scroll_input: Cell::default(),
            restoring: None,
            look: prose::Look::new(&tokens()).into(),
            line_length: None,
            expand_activity: false,
            width: std::cell::Cell::new(None),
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
                // Forget the old offset so a rebuilt scrollable's first report at the top doesn't read as scrolling up.
                (self.follow, self.known) = (true, false);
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

    /// Applies a configured line length, dropping stale measurements and re-estimating row heights
    /// so virtualization stays consistent with the new wrap width.
    pub fn set_line_length(&mut self, length: Option<u16>, dom: Option<&Dom>) {
        if self.line_length == length { return }
        self.line_length = length;
        self.measured.clear();
        self.width.set(None);
        if let Some(dom) = dom {
            for (index, item) in self.items.iter().enumerate() {
                let height = self.projected_height(dom, item);
                self.heights.get_mut().set(index, height);
            }
        }
    }

    /// Applies the configured activity expansion and re-estimates the affected virtual rows.
    pub fn set_expand_activity(&mut self, on: bool, dom: Option<&Dom>) {
        if self.expand_activity == on { return }
        self.expand_activity = on;
        for (index, item) in self.items.iter().enumerate() {
            if item.kind != ItemKind::Activity { continue }
            self.measured.remove(&item.key);
            if let Some(dom) = dom {
                let height = self.projected_height(dom, item);
                self.heights.get_mut().set(index, height);
            }
        }
    }

    fn group_open(&self, item: &Item) -> bool {
        if self.expand_activity && item.kind == ItemKind::Activity {
            !self.collapsed.contains(&item.key)
        } else {
            self.expanded.contains(&item.key)
        }
    }

    /// Pixel width for the configured line length: a measured representative Body-glyph average
    /// times the character count, refreshed only when the theme generation changes.
    fn line_width(&self) -> Option<f32> {
        let chars = self.line_length?;
        let generation = generation();
        if let Some((_, width)) = self.width.get().filter(|(cached, _)| *cached == generation) {
            return Some(width);
        }
        let avg = omgui_ui_kit::text::measure_text_width(LINE_CHARS_SAMPLE, ts(T::Body), tokens().font(T::Body)) / LINE_CHARS_SAMPLE.len() as f32;
        let width = avg * f32::from(chars);
        self.width.set(Some((generation, width)));
        Some(width)
    }

    pub fn reshown(&mut self) { (self.follow, self.known) = (true, false) }

    pub fn load(&mut self, dom: &Dom) {
        self.items.clear();
        self.heights = RefCell::default();
        self.hidden_todo.set(None);
        self.pos.clear();
        self.owner.clear();
        self.spans.clear();
        self.measured.clear();
        self.assistants.clear();
        self.activities.clear();
        self.expanded.clear();
        self.expanded_entries.clear();
        self.collapsed_entries.clear();
        self.live.clear();
        self.collapsed.clear();
        let root = dom.root().filter(|r| r.kind == ElementKind::Session);
        self.session = root.map(|r| r.id);
        self.root_todos = first_root_todo(dom);
        let Some(root) = root else { return };
        for node in dom.children(root.id) {
            if is_harness_root_todo(root, node) && Some(node.id) != self.root_todos { continue; }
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
                if let Some(assistant) = self.assistants.get_mut(&patch.node) {
                    assistant.newlines += newline_count(text);
                    if let Some(streamed) = assistant.streamed.get_mut() {
                        streamed.append(&dom.get(patch.node).unwrap().text, text);
                    }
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
            Message::Scrolled { metrics, direct } => self.scrolled(metrics, direct),
            Message::Mounted => self.restore(self.saved_scroll()),
            Message::Measured { key, height } => self.measure(key, height),
            Message::Toggle(key) => {
                let folds = if self.expand_activity && self.activities.contains_key(&key) {
                    &mut self.collapsed
                } else {
                    &mut self.expanded
                };
                if !folds.remove(&key) { folds.insert(key); }
                Task::none()
            }
            Message::ActivityPage(key, page) => {
                let Some(&index) = self.pos.get(&key) else { return Task::none() };
                let Some(activity) = self.activities.get_mut(&key) else { return Task::none() };
                activity.page = page;
                let offset = self.heights.get_mut().prefix(index) as f32;
                self.restore(Some(offset))
            }
            Message::ToggleActivityEntry(key) => {
                let folds = if self.expand_activity { &mut self.collapsed_entries } else { &mut self.expanded_entries };
                if !folds.remove(&key) { folds.insert(key); }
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

    fn cx<'a>(&'a self, dom: &'a Dom, item: &Item, parse: bool, rewind: bool, root: Option<&'a std::path::Path>) -> Option<RowCtx<'a>> {
        let node = dom.get(item.key)?;
        let assistant = self.assistants.get(&item.key);
        let streamed = assistant.and_then(|a| if parse { Some(a.streamed.get_or_init(|| Streamed::new(&node.text))) } else { a.streamed.get() });
        let entry_overrides = if self.expand_activity { &self.collapsed_entries } else { &self.expanded_entries };
        Some(RowCtx { dom, node, expanded: self.group_open(item), streamed, assistant_newlines: assistant.map_or(0, |a| a.newlines), look: self.look(), rewind, wide: self.line_length.is_some(), chars_per_line: self.line_length.map_or(rows::CHARS_PER_LINE, |n| n as usize), activity: self.activities.get(&item.key), entry_overrides, expand_activity: self.expand_activity, root })
    }

    /// Renders the transcript; with a `root`, file references inside it link to the file.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn view<'a, M: 'a>(&'a self, dom: &'a Dom, inset: f32, quiet: bool, root: Option<&'a std::path::Path>, rewind: impl Fn(NodeId) -> bool, apps: &[NodeId], tasks: &[&Node], map: impl Fn(Message) -> M + Clone + 'a, slot: impl Fn(NodeId) -> Element<'a, M>) -> Element<'a, M> {
        self.hide_panel_todos(dom, tasks);
        if self.quiet.replace(quiet) != quiet {
            let mut heights = self.heights.borrow_mut();
            for (index, item) in self.items.iter().enumerate().filter(|(_, item)| item.kind == ItemKind::Todo) {
                if self.hidden_todo.get() != Some(item.key) {
                    heights.set(index, self.estimate(dom, item));
                }
            }
        }
        let heights = self.heights.borrow();
        let hidden = self.hidden_todo.get();
        let window = self.window(&heights, hidden);
        let above = heights.prefix(window.start) as f32;
        let below = (heights.total() - heights.prefix(window.end)) as f32;
        let default_width = width(LayoutRole::ComposerWidth);
        let message_width = self.line_width().unwrap_or(default_width);
        let (keys, children) = self.items[window].iter().filter(|item| Some(item.key) != hidden).map(|item| {
                let key = item.key;
                let content: Element<'a, M> = match self.cx(dom, item, item.kind != ItemKind::Decision, item.kind == ItemKind::User && rewind(key), root) {
                    _ if item.kind == ItemKind::Decision => slot(key),
                    Some(cx) => rows::view(item, &cx, apps, quiet).map(map.clone()),
                    None => space().into(),
                };
                let (on_show, on_resize) = (map.clone(), map.clone());
                let max = if matches!(item.kind, ItemKind::Decision | ItemKind::Activity) { default_width } else { message_width };
                let row = container(container(content).width(Fill).max_width(max)).center_x(Fill).padding([PADDING / 2.0, sp(Sp::Gutter)]);
                let row = sensor(row).key(key.0).anticipate(OVERSCAN).on_show(move |size| on_show(Message::Measured { key, height: size.height }))
                    .on_resize(move |size| on_resize(Message::Measured { key, height: size.height }));
                (key.0, Element::from(row))
            }).unzip();
        let list = VirtualList { top: above, bottom: below + inset, keys, children };
        let on_scroll = map.clone();
        let input = &self.scroll_input;
        let scrollable = scrollable(list).id(self.scroll_id.clone()).width(Fill).height(Fill).on_scroll(move |v| {
            on_scroll(Message::Scrolled {
                metrics: ScrollMetrics { offset: v.absolute_offset().y, viewport: v.bounds().height, content: v.content_bounds().height },
                direct: input.get().direct,
            })
        });
        let transcript = Element::new(scroll::InputSource { scrollable, input });
        // A rebuilt scrollable starts at the top whatever rebuilt it; the sensor reports each mount before it draws.
        let on_mount = map.clone();
        let transcript = sensor(transcript).key(0u64).on_show(move |_| on_mount(Message::Mounted));
        let root = stack![transcript];
        if self.follow {
            return root.into();
        }
        let jump = button(plain("Jump to latest ↓", T::Label)).style(kit::button(ButtonKind::Primary)).padding(kit::button_padding(ButtonKind::Primary, [sp(Sp::S), sp(Sp::L)])).on_press(Message::JumpToLatest);
        let pad = iced::Padding { bottom: sp(Sp::L) + inset, ..iced::Padding::new(sp(Sp::L)) };
        root.push(container(Element::from(jump).map(map)).padding(pad).center_x(Fill).align_bottom(Fill)).into()
    }

    // The same row index serves editable and read-only views. Zero the heights as well as
    // omitting their widgets so a hidden list never occupies space in the virtual transcript.
    fn hide_panel_todos(&self, dom: &Dom, tasks: &[&Node]) {
        let hidden = self.root_todos.filter(|id| tasks.iter().any(|task| task.id == *id));
        let previous = self.hidden_todo.replace(hidden);
        if previous == hidden { return }
        let mut heights = self.heights.borrow_mut();
        if let Some(&index) = previous.as_ref().and_then(|id| self.pos.get(id)) {
            heights.set(index, self.estimate(dom, &self.items[index]));
        }
        if let Some(&index) = hidden.as_ref().and_then(|id| self.pos.get(id)) {
            heights.set(index, 0.0);
        }
    }

    fn window(&self, heights: &Heights, hidden: Option<NodeId>) -> Range<usize> {
        let n = self.items.len();
        let viewport = Some(self.metrics.viewport).filter(|v| self.known && *v > 0.0).unwrap_or(DEFAULT_VIEWPORT) as f64;
        let bottom = (heights.total() - viewport).max(0.0);
        let top = if self.follow { bottom } else { f64::from(self.metrics.offset).clamp(0.0, bottom) };
        let range = heights.window(top, viewport, f64::from(OVERSCAN));
        if range.len() <= MAX_WINDOW { return range }
        let visible = |i: &usize| Some(self.items[*i].key) != hidden;
        if self.follow && range.end == n {
            range.clone().rev().filter(visible).nth(MAX_WINDOW - 1).unwrap_or(range.start)..n
        } else {
            range.start..range.clone().filter(visible).nth(MAX_WINDOW - 1).map_or(range.end, |i| i + 1)
        }
    }

    fn scrolled(&mut self, metrics: ScrollMetrics, direct: bool) -> Task<Message> {
        let at_end = metrics.offset >= (metrics.content - metrics.viewport).max(0.0) - HEIGHT_EPSILON;
        if direct {
            self.restoring = None;
            self.follow = at_end;
        } else if let Some(saved) = self.restoring {
            let target = saved.min((metrics.content - metrics.viewport).max(0.0));
            if (metrics.offset - target).abs() > HEIGHT_EPSILON {
                (self.metrics, self.known) = (ScrollMetrics { offset: target, ..metrics }, true);
                return self.scroll_to(target);
            }
            self.restoring = None;
        }
        (self.metrics, self.known) = (metrics, true);
        if self.follow && !at_end { widget::operation::snap_to_end(self.scroll_id.clone()) } else { Task::none() }
    }

    fn measure(&mut self, key: NodeId, height: f32) -> Task<Message> {
        if self.hidden_todo.get() == Some(key) { return Task::none() }
        let heights = self.heights.get_mut();
        let Some((index, old)) = self.pos.get(&key).and_then(|&i| Some((i, heights.get(i)?))) else { return Task::none() };
        self.measured.insert(key, height);
        let delta = height - old;
        if delta.abs() < HEIGHT_EPSILON {
            return Task::none();
        }
        let above_viewport = heights.prefix(index + 1) <= f64::from(self.metrics.offset);
        heights.set(index, height);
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
        if node.kind == ElementKind::Todo && dom.root().is_some_and(|root| is_harness_root_todo(root, node)) {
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

    fn refresh_root_todos(&mut self, dom: &Dom) {
        let first = first_root_todo(dom);
        let prev = std::mem::replace(&mut self.root_todos, first);
        let expanded = prev.is_some_and(|id| self.expanded.contains(&id));
        if let Some(old) = prev.filter(|old| Some(*old) != first) {
            self.restructure(dom, old);
        }
        if let Some(root) = dom.root() {
            for node in dom.children_of_kind(root.id, ElementKind::Todo).filter(|node| Some(node.id) != first) {
                if self.spans.contains_key(&node.id) == is_harness_root_todo(root, node) {
                    self.restructure(dom, node.id);
                }
            }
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
            // Thoughts join the surrounding tool calls, so a run between two messages folds as one row.
            ElementKind::Message if node.is_thinking() => return self.emit_activity(dom, top, node, out),
            ElementKind::Message => match node.str_attr(attr::ROLE).and_then(Role::parse) {
                Some(Role::User) if matches!(node.str_attr(attr::BY), Some("delegate" | "jam")) => ItemKind::System,
                Some(Role::User) => ItemKind::User,
                Some(Role::System) => ItemKind::System,
                _ => ItemKind::Assistant,
            },
            ElementKind::Decision => ItemKind::Decision,
            ElementKind::Todo if Some(node.parent) == self.session => {
                let root = dom.root().unwrap();
                if is_harness_root_todo(root, node) {
                    if Some(node.id) == self.root_todos {
                        for todo in dom.children(root.id).filter(|todo| is_harness_root_todo(root, todo)) {
                            self.emit_todo(top, todo.id, out);
                        }
                    }
                } else {
                    self.emit_todo(top, node.id, out);
                }
                return;
            }
            ElementKind::Todo => return self.emit_todo(top, node.id, out),
            ElementKind::Surface => ItemKind::Surface,
            ElementKind::Compaction => ItemKind::Compaction,
            ElementKind::Ext if !is_suppressed_ext(node) => ItemKind::Ext,
            _ => return,
        };
        out.push(Item { key: node.id, top, kind, entries: Vec::new(), mixed: false });
        self.owner.insert(node.id, node.id);
        dom.children(node.id).for_each(|child| self.emit(dom, top, child.id, out));
    }

    fn emit_todo(&mut self, top: NodeId, id: NodeId, out: &mut Vec<Item>) {
        let key = match out.last_mut() {
            Some(last) if last.kind == ItemKind::Todo && last.top == top => {
                last.entries.push(id);
                last.key
            }
            _ => {
                out.push(Item { key: id, top, kind: ItemKind::Todo, entries: vec![id], mixed: false });
                id
            }
        };
        self.owner.insert(id, key);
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
            if self.live.contains(&item.key) && self.expanded.contains(&item.key) && item.mixed {
                self.open_thoughts(dom, start - 1, last_entries);
            }
            self.reestimate(dom, self.items[start - 1].key);
        }
        for index in start..self.items.len() {
            self.prepare_row(dom, index);
            self.open_live(dom, index);
            let height = self.projected_height(dom, &self.items[index]);
            self.heights.get_mut().push(height);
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
                    self.collapsed_entries.remove(id);
                }
            }
            if !kept.contains(&old.key) {
                self.activities.remove(&old.key);
                self.pos.remove(&old.key);
                self.measured.remove(&old.key);
                self.assistants.remove(&old.key);
                self.expanded.remove(&old.key);
                self.collapsed.remove(&old.key);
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
        (start..start + added).for_each(|index| self.prepare_row(dom, index));
        for index in start..start + added { self.open_live(dom, index); }
        let heights: Vec<f32> = self.items[start..start + added].iter().map(|r| self.projected_height(dom, r)).collect();
        let end = if range.len() == added { start + added } else { self.items.len() };
        self.heights.get_mut().splice(range, heights);
        for (index, row) in self.items.iter().enumerate().take(end).skip(start) {
            self.pos.insert(row.key, index);
        }
        match self.items.get(start).filter(|_| added > 0) {
            Some(first) => self.spans.insert(top, Span { first: first.key, len: added }),
            None => self.spans.remove(&top),
        };
    }

    fn prepare_row(&mut self, dom: &Dom, index: usize) {
        let row = &self.items[index];
        if row.kind == ItemKind::Activity {
            self.activities.entry(row.key).or_default().summary.take();
        }
        if row.kind == ItemKind::Assistant {
            self.assistants.entry(row.key).or_default().newlines = newline_count(&dom.get(row.key).unwrap().text);
        } else {
            self.assistants.remove(&row.key);
        }
    }

    /// Activity in a running turn opens as it arrives, following its newest page, so thoughts stream in view.
    fn open_live(&mut self, dom: &Dom, index: usize) {
        let item = &self.items[index];
        if item.kind != ItemKind::Activity || !dom.get(item.top).is_some_and(Node::is_open_turn) || !self.live.insert(item.key) { return }
        self.expanded.insert(item.key);
        self.activities.entry(item.key).or_default().page = usize::MAX;
        if item.mixed { self.open_thoughts(dom, index, 0) }
    }

    fn open_thoughts(&mut self, dom: &Dom, index: usize, from: usize) {
        self.expanded_entries.extend(self.items[index].entries[from..].iter().copied().filter(|id| dom.get(*id).is_some_and(Node::is_thinking)));
    }

    /// A finished turn folds the rows it opened while running.
    fn settle(&mut self, dom: &Dom, turn: NodeId) {
        let Some(range) = self.span_range(turn) else { return };
        for index in range {
            let key = self.items[index].key;
            if !self.live.remove(&key) { continue }
            self.expanded.remove(&key);
            for id in &self.items[index].entries { self.expanded_entries.remove(id); }
            if let Some(activity) = self.activities.get_mut(&key) { activity.page = 0; }
            self.reestimate(dom, key);
        }
    }

    fn set(&mut self, dom: &Dom, id: NodeId, name: &str) {
        let Some(node) = dom.get(id) else { return };
        if node.kind == ElementKind::Turn && name == attr::STATUS && !node.is_open_turn() {
            self.settle(dom, id);
        }
        if node.kind == ElementKind::Session && name == attr::HARNESS {
            for activity in self.activities.values_mut() { activity.summary.take(); }
            self.refresh_root_todos(dom);
        }
        if node.kind == ElementKind::Todo && Some(node.parent) == self.session {
            let grouped = self.root_todos.is_some() && self.owner.get(&id).copied() == self.root_todos;
            if grouped != dom.root().is_some_and(|root| is_harness_root_todo(root, node)) {
                self.refresh_root_todos(dom);
            }
        }
        if matches!((node.kind, name),
            (ElementKind::Call | ElementKind::Job, attr::STATUS | attr::STARTED | attr::ENDED | attr::TOOL | attr::TITLE | attr::CALL_ID | attr::CALL | attr::KIND | attr::ID)
            | (ElementKind::Result, attr::IS_ERROR) | (ElementKind::Message, attr::STATUS))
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
            if let Some(assistant) = self.assistants.get_mut(&id) {
                assistant.newlines = newline_count(&node.text);
                assistant.streamed.take();
            }
            self.reestimate(dom, id);
        } else if node.kind == ElementKind::Todo && name == attr::STATE {
            self.reestimate(dom, id);
        }
    }

    fn reestimate(&mut self, dom: &Dom, id: NodeId) {
        let Some(key) = self.owner.get(&id).copied().filter(|k| !self.measured.contains_key(k)) else { return };
        if self.hidden_todo.get() == Some(key) { return }
        let Some(&index) = self.pos.get(&key) else { return };
        let estimate = self.estimate(dom, &self.items[index]);
        self.heights.get_mut().set(index, estimate);
    }

    fn projected_height(&self, dom: &Dom, row: &Item) -> f32 {
        if self.hidden_todo.get() == Some(row.key) { 0.0 } else { self.height_of(dom, row) }
    }

    fn height_of(&self, dom: &Dom, row: &Item) -> f32 { self.measured.get(&row.key).copied().unwrap_or_else(|| self.estimate(dom, row)) }
    fn estimate(&self, dom: &Dom, row: &Item) -> f32 { self.cx(dom, row, false, false, None).map_or(ROW, |cx| rows::estimate(row, &cx, self.quiet.get())) + PADDING }
}

fn first_root_todo(dom: &Dom) -> Option<NodeId> {
    let root = dom.root()?;
    dom.children_of_kind(root.id, ElementKind::Todo).find(|todo| is_harness_root_todo(root, todo)).map(|todo| todo.id)
}

/// Resolve file destinations for a local session. The flag permits the system
/// opener only for files inside the session folder; other explicit links stay in-app.
pub(super) fn file_link(uri: &str, root: Option<&std::path::Path>) -> Option<Result<(omgui_ui_session::hooks::FileRef, bool), String>> {
    links::destination(uri, root)
}

/// omp ext types that render as-is: live RPC notices the user needs to see.
const OMP_SHOWN_EXT: &[&str] = &["command_output", "notice", "open_url", "prompt_error"];

fn is_suppressed_ext(node: &Node) -> bool {
    let kind = node.str_attr(attr::TYPE);
    if kind == Some(omgui_ui_session::sessions::COMMANDS_EXT) { return true }
    node.str_attr(attr::HARNESS) == Some("omp") && !kind.is_some_and(|k| OMP_SHOWN_EXT.contains(&k)) && ext_summary(node).is_none()
}

/// One readable line for omp import entries whose raw JSON carries user-facing content; None hides the row.
fn ext_summary(node: &Node) -> Option<String> {
    if node.str_attr(attr::HARNESS) != Some("omp") { return None }
    let kind = node.str_attr(attr::TYPE)?;
    let raw = if node.text.is_empty() { node.str_attr(attr::RAW).unwrap_or_default() } else { node.text.as_str() };
    let json: serde_json::Value = serde_json::from_str(raw).ok()?;
    let text = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Array(parts) => Some(parts.iter().filter_map(|p| p.as_str().or_else(|| p.get("text").and_then(serde_json::Value::as_str))).collect::<Vec<_>>().join(" ")),
        _ => None,
    };
    let summary = match kind {
        "branch_summary" => json.get("summary").and_then(text),
        "custom_message" => json.get("content").and_then(text),
        k if k.starts_with("message:") => json.get("message").and_then(|m| m.get("content")).and_then(text),
        "ttsr_injection" => json.get("injectedRules").and_then(serde_json::Value::as_array).map(|rules| rules.iter().filter_map(|r| r.as_str().or_else(|| r.get("name").and_then(serde_json::Value::as_str))).collect::<Vec<_>>().join(", ")).filter(|r| !r.is_empty()).map(|r| format!("Rules injected: {r}")),
        "custom:goal-completed" => {
            let data = json.get("data");
            let detail = ["summary", "message", "goal", "objective", "title"].iter().find_map(|f| data.and_then(|d| d.get(*f)).and_then(serde_json::Value::as_str));
            Some(detail.map_or_else(|| "Goal completed".to_owned(), |d| format!("Goal completed: {d}")))
        }
        _ => None,
    }?;
    let line = summary.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.to_owned())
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

    #[test]
    fn following_session_snaps_to_end_on_restore() {
        let mut state = State::default();
        let task = state.restore(None);
        assert!(state.follow);
        assert_eq!(state.saved_scroll(), None);
        assert!(iced_runtime::task::into_stream(task).is_some(), "following sessions snap to end");
    }

    #[test]
    fn a_remount_from_any_cause_puts_the_position_back() {
        let metrics = |offset, direct| Message::Scrolled { metrics: ScrollMetrics { offset, viewport: 600.0, content: 1000.0 }, direct };
        let mut state = State::default();
        let _ = state.update(metrics(400.0, false));
        let _ = state.update(metrics(120.0, true));
        let _ = state.update(Message::Mounted);
        let task = state.update(metrics(0.0, false));
        assert!(iced_runtime::task::into_stream(task).is_some(), "the rebuilt scrollable is scrolled back");
        assert_eq!(state.saved_scroll(), Some(120.0));
        let _ = state.update(metrics(120.0, false));
        let _ = state.update(metrics(0.0, true));
        assert_eq!(state.saved_scroll(), Some(0.0), "a genuine scroll to the top after the restore sticks");

        let mut following = State::default();
        let _ = following.update(metrics(400.0, false));
        let _ = following.update(Message::Mounted);
        let _ = following.update(metrics(0.0, false));
        assert_eq!(following.saved_scroll(), None, "a following transcript keeps following through a remount");
    }

    #[test]
    fn growth_under_a_following_transcript_snaps_to_the_exact_end() {
        let at = |offset, content, direct| Message::Scrolled { metrics: ScrollMetrics { offset, viewport: 600.0, content }, direct };
        let snaps = |task: Task<Message>| iced_runtime::task::into_stream(task).is_some();
        let mut state = State::default();
        assert!(!snaps(state.update(at(400.0, 1000.0, false))), "already at the end");
        assert!(snaps(state.update(at(400.0, 1005.0, false))), "a taller composer inset still reaches the end");
        assert!(!snaps(state.update(at(405.0, 1005.0, false))), "at the end again");
        assert!(!snaps(state.update(at(401.0, 1005.0, true))), "a small upward gesture leaves follow");
        assert!(!snaps(state.update(at(401.0, 1029.0, false))), "stream growth cannot undo a small upward scroll");
        assert_eq!(state.saved_scroll(), Some(401.0));

        let _ = state.update(at(429.0, 1029.0, true));
        assert!(state.follow, "a direct return to the bottom resumes following");
        assert!(!snaps(state.update(at(465.0, 1125.0, true))), "growth before input can make an upward gesture's absolute offset increase");
        assert_eq!(state.saved_scroll(), Some(465.0));
    }

    fn transcript_dom(user: &str, assistant: &str, system: Option<&str>) -> Dom {
        use omgui_core::{DomWriter, MemorySink, TurnStatus, Value};
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink);
        let root = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from("reading-width")),
            (attr::HARNESS, "test".into()),
            (attr::NODE, "test".into()),
            (attr::CREATED, 1i64.into()),
        ], "").unwrap();
        let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done.as_str())], "").unwrap();
        w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User.as_str())], user).unwrap();
        w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant.as_str())], assistant).unwrap();
        if let Some(system) = system {
            w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::System.as_str())], system).unwrap();
        }
        sink.dom()
    }

    #[test]
    fn delegated_messages_are_not_user_bubbles_and_cannot_rewind() {
        use omgui_core::{DomWriter, MemorySink, TurnStatus, Value};
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink);
        let root = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Value::from("delegation")),
            (attr::HARNESS, "test".into()),
            (attr::NODE, "test".into()),
            (attr::CREATED, 1i64.into()),
        ], "").unwrap();
        let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done.as_str())], "").unwrap();
        let user = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User.as_str())], "Start the task").unwrap();
        let result = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User.as_str()), (attr::BY, "delegate")], "Delegated task result from the app").unwrap();
        let jam = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User.as_str()), (attr::BY, "jam")], "Run graph finished").unwrap();
        let dom = sink.dom();
        let mut state = State::default();
        state.load(&dom);

        for (key, has_rewind) in [(result, false), (jam, false), (user, true)] {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 600.0), state.view(&dom, 0.0, false, None, |id| id == key, &[], &[], |m| m, |_| space().into()));
            assert_eq!(ui.find("Rewind").is_ok(), has_rewind);
            assert_eq!(state.items.iter().find(|item| item.key == key).unwrap().kind == ItemKind::User, has_rewind);
        }
    }

    #[test]
    fn system_rows_wrap_at_configured_line_length_and_viewport() {
        use iced::Size;
        fn text_width(text: &str, ui: &mut iced_test::Simulator<'_, Message>) -> f32 {
            ui.find(|candidate: iced_test::selector::Candidate<'_>| match candidate {
                iced_test::selector::Candidate::Text { bounds, content, .. } if content == text => Some(bounds.width),
                _ => None,
            }).unwrap()
        }
        fn render(text: &str, state: &State, dom: &Dom, size: Size) -> f32 {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, state.view(dom, 0.0, false, None, |_| false, &[], &[], |m| m, |_| space().into()));
            text_width(text, &mut ui)
        }
        let text = "the quick brown fox jumps over the lazy dog".repeat(20);
        let dom = transcript_dom("", "", Some(&text));
        let mut state = State::default();
        state.load(&dom);
        let default = render(&text, &state, &dom, Size::new(1200.0, 800.0));
        state.set_line_length(Some(40), Some(&dom));
        let forty = render(&text, &state, &dom, Size::new(1200.0, 800.0));
        state.set_line_length(Some(80), Some(&dom));
        let eighty = render(&text, &state, &dom, Size::new(1200.0, 800.0));
        state.set_line_length(Some(200), Some(&dom));
        let two_hundred = render(&text, &state, &dom, Size::new(1200.0, 800.0));
        assert!(forty < eighty && eighty < two_hundred, "wider settings wrap later: {forty} < {eighty} < {two_hundred}");
        assert!(forty < default, "a configured line length narrows the theme default: {forty} vs {default}");
        assert!(two_hundred > default, "a configured width replaces the composer cap: {two_hundred} vs {default}");
        state.set_line_length(None, Some(&dom));
        let fit_default = render(&text, &state, &dom, Size::new(360.0, 600.0));
        state.set_line_length(Some(40), Some(&dom));
        let fit_forty = render(&text, &state, &dom, Size::new(360.0, 600.0));
        state.set_line_length(Some(200), Some(&dom));
        let fit_two_hundred = render(&text, &state, &dom, Size::new(360.0, 600.0));
        assert!(fit_forty <= fit_default, "a narrow viewport still bounds the 40-char width: {fit_forty} vs {fit_default}");
        assert_eq!(fit_two_hundred, fit_default, "the viewport, not the setting, bounds very wide settings");
        assert!(fit_default <= 360.0, "nothing exceeds the viewport: {fit_default}");
    }

    #[test]
    fn configured_width_wraps_user_and_assistant_rows_taller() {
        use iced::{Event, Size};
        use std::collections::HashMap;
        let user = "Please think carefully about the following request and provide a detailed answer covering every single point raised here ".repeat(8);
        let assistant = "Here is a very thorough response that keeps going on and on across many long words and clauses without stopping until it reaches the end of the paragraph ".repeat(8);
        let dom = transcript_dom(&user, &assistant, None);
        let mut state = State::default();
        state.load(&dom);
        let user_key = state.items.iter().find(|i| i.kind == ItemKind::User).unwrap().key;
        let assistant_key = state.items.iter().find(|i| i.kind == ItemKind::Assistant).unwrap().key;
        let measured = |state: &State, size: Size| {
            let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, state.view(&dom, 0.0, false, None, |_| false, &[], &[], |m| m, |_| space().into()));
            let redraw = Event::Window(iced::window::Event::RedrawRequested(std::time::Instant::now()));
            for _ in 0..6 { let _ = ui.simulate([redraw.clone()]); }
            let mut heights: HashMap<NodeId, f32> = HashMap::new();
            for message in ui.into_messages() {
                if let Message::Measured { key, height } = message {
                    heights.insert(key, height);
                }
            }
            assert!(heights.contains_key(&user_key) && heights.contains_key(&assistant_key), "sensors measured both rows: {heights:?}");
            heights
        };
        let base = measured(&state, Size::new(1200.0, 800.0));
        state.set_line_length(Some(40), Some(&dom));
        let capped = measured(&state, Size::new(1200.0, 800.0));
        assert!(capped[&user_key] > base[&user_key], "user wraps taller under a configured line length: {} vs {}", capped[&user_key], base[&user_key]);
        assert!(capped[&assistant_key] > base[&assistant_key], "assistant wraps taller under a configured line length: {} vs {}", capped[&assistant_key], base[&assistant_key]);
        // A viewport narrower than every cap makes the setting irrelevant: identical heights.
        state.set_line_length(None, Some(&dom));
        let tight_base = measured(&state, Size::new(250.0, 600.0));
        state.set_line_length(Some(40), Some(&dom));
        let tight_capped = measured(&state, Size::new(250.0, 600.0));
        assert_eq!(tight_base[&user_key], tight_capped[&user_key]);
        assert_eq!(tight_base[&assistant_key], tight_capped[&assistant_key]);
    }

    #[test]
    fn estimates_track_configured_chars_per_line_and_invalidate_reestimates() {
        let user = "A somewhat long user message that will wrap onto several lines under a tighter line length setting ".repeat(4);
        let assistant = "An even longer assistant reply whose wrapping determines the estimate for the row ".repeat(6);
        let dom = transcript_dom(&user, &assistant, None);
        let mut state = State::default();
        state.load(&dom);
        let before: Vec<f32> = (0..state.heights.get_mut().len()).map(|i| state.heights.get_mut().get(i).unwrap()).collect();
        let user_index = state.items.iter().position(|i| i.kind == ItemKind::User).unwrap();
        let assistant_index = state.items.iter().position(|i| i.kind == ItemKind::Assistant).unwrap();
        let _ = state.measure(state.items[user_index].key, 100.0);
        state.set_line_length(Some(40), Some(&dom));
        assert!(state.measured.is_empty(), "width changes drop stale measurements");
        assert!(state.heights.get_mut().get(user_index).unwrap() > before[user_index], "user estimate grows under a narrower line length");
        assert!(state.heights.get_mut().get(assistant_index).unwrap() > before[assistant_index], "assistant estimate grows under a narrower line length");
        state.set_line_length(None, Some(&dom));
        assert_eq!((0..state.heights.get_mut().len()).map(|i| state.heights.get_mut().get(i).unwrap()).collect::<Vec<_>>(), before, "theme default restores original estimates");
    }

    fn apply_draft(dom: &mut Dom, state: &mut State, draft: omgui_core::Draft) {
        let patch = dom.commit(draft, 0).unwrap();
        state.apply(&patch, dom);
    }

    #[test]
    fn assistant_estimate_tracks_appends_and_replacements_without_rendering() {
        use omgui_core::Draft;
        let mut dom = transcript_dom("", "", None);
        let mut state = State::default();
        state.load(&dom);
        let key = state.items.iter().find(|item| item.kind == ItemKind::Assistant).unwrap().key;
        let height = |state: &State| state.heights.borrow().get(state.pos[&key]).unwrap();
        assert_eq!(height(&state), LINE + PADDING);

        let unicode = "🦀".repeat(24); // 96 bytes, enough for an extra estimated line.
        for (chunk, lines) in [("first\r", 1), ("\n", 2), (unicode.as_str(), 3), ("\n\né\u{2028}", 5), ("", 5)] {
            apply_draft(&mut dom, &mut state, Draft::append(key, chunk));
            assert_eq!(height(&state), LINE * lines as f32 + PADDING, "after appending {chunk:?}");
        }

        let same_length = "x".repeat(dom.get(key).unwrap().text.len());
        apply_draft(&mut dom, &mut state, Draft::set_text(key, same_length));
        assert_eq!(height(&state), 2.0 * LINE + PADDING, "same-byte-length replacement removes newlines");
        apply_draft(&mut dom, &mut state, Draft::append(key, "\n"));
        assert_eq!(height(&state), 3.0 * LINE + PADDING);
        apply_draft(&mut dom, &mut state, Draft::clear(key, TEXT));
        assert_eq!(height(&state), LINE + PADDING);
        apply_draft(&mut dom, &mut state, Draft::append(key, "\n"));
        assert_eq!(height(&state), 2.0 * LINE + PADDING);
    }

    #[test]
    fn assistant_estimate_stays_current_across_width_changes_and_rebuilds() {
        use omgui_core::Draft;
        let mut dom = transcript_dom("", &"é\n".repeat(20), None);
        let mut state = State::default();
        state.load(&dom);
        let key = state.items.iter().find(|item| item.kind == ItemKind::Assistant).unwrap().key;
        let height = |state: &State| state.heights.borrow().get(state.pos[&key]).unwrap();
        assert_eq!(height(&state), 21.0 * LINE + PADDING);

        let _ = state.measure(key, 100.0);
        apply_draft(&mut dom, &mut state, Draft::set_text(key, "🦀\n".repeat(11)));
        apply_draft(&mut dom, &mut state, Draft::append(key, "\n"));
        assert_eq!(height(&state), 100.0);
        state.set_line_length(Some(40), Some(&dom));
        assert_eq!(height(&state), 14.0 * LINE + PADDING, "width change estimates the current text");

        apply_draft(&mut dom, &mut state, Draft::set(key, attr::ROLE, Role::System.as_str()));
        apply_draft(&mut dom, &mut state, Draft::append(key, "\n\n"));
        apply_draft(&mut dom, &mut state, Draft::set(key, attr::ROLE, Role::Assistant.as_str()));
        assert_eq!(height(&state), 16.0 * LINE + PADDING, "returning assistant row reads current text");

        dom.commit(Draft::set_text(key, "reloaded\n"), 0).unwrap();
        state.load(&dom);
        assert_eq!(height(&state), 2.0 * LINE + PADDING);
        apply_draft(&mut dom, &mut state, Draft::append(key, "\n"));
        assert_eq!(height(&state), 3.0 * LINE + PADDING);
    }

    #[test]
    fn omp_bookkeeping_ext_is_hidden_and_custom_messages_read_as_summaries() {
        use omgui_core::{Draft, Value};
        let mut dom = Dom::new();
        let mut insert = |parent, kind, attrs: Vec<(&'static str, Value)>, text: &str| dom.commit(Draft::insert(parent, kind, attrs, text), 0).unwrap().node;
        let session = insert(NodeId::DOCUMENT, ElementKind::Session, vec![(attr::ID, "s".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "local".into()), (attr::CREATED, 0i64.into())], "");
        let turn = insert(session, ElementKind::Turn, Vec::new(), "");
        let ext = |kind: &str| vec![(attr::HARNESS, Value::from("omp")), (attr::TYPE, Value::from(kind))];
        let hidden: Vec<NodeId> = ["custom:tool_execution_start", "custom:system-prompt-digest", "custom:session_exit", "custom:todo_hud_state", "session_init", "model_usage", "credential_pin", "title", "service_tier_change", "reset_boundary", "some_future_entry"]
            .into_iter().map(|kind| insert(turn, ElementKind::Ext, ext(kind), r#"{"type":"custom","data":{"x":1}}"#)).collect();
        let message = insert(turn, ElementKind::Ext, ext("custom_message"), r#"{"type":"custom_message","customType":"note","content":[{"type":"text","text":"\nRemember the tests"}]}"#);
        let empty_rules = insert(turn, ElementKind::Ext, ext("ttsr_injection"), r#"{"type":"ttsr_injection","injectedRules":[]}"#);
        let notice = insert(turn, ElementKind::Ext, ext("notice"), r#"{"message":"hi"}"#);
        let mut state = State::default();
        state.load(&dom);
        assert_eq!(state.items.iter().map(|item| item.key).collect::<Vec<_>>(), [message, notice]);
        assert!(hidden.iter().chain([&empty_rules]).all(|id| dom.get(*id).is_some()), "suppressed ext nodes stay in the DOM");
        assert_eq!(ext_summary(dom.get(message).unwrap()).as_deref(), Some("Remember the tests"));
    }

    #[test]
    fn running_turn_activity_streams_open_and_folds_when_the_turn_finishes() {
        use omgui_core::{Draft, MessageKind, TurnStatus, Value};
        let mut dom = Dom::new();
        let session = dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, vec![(attr::ID, Value::from("s")), (attr::HARNESS, "omp".into()), (attr::NODE, "local".into()), (attr::CREATED, 0i64.into())], ""), 0).unwrap().node;
        let mut state = State::default();
        state.load(&dom);
        let insert = |dom: &mut Dom, state: &mut State, parent, kind, attrs: Vec<(&'static str, Value)>| {
            let patch = dom.commit(Draft::insert(parent, kind, attrs, ""), 0).unwrap();
            state.apply(&patch, dom);
            patch.node
        };
        let thinking = || vec![(attr::ROLE, Value::from(Role::Assistant.as_str())), (attr::KIND, MessageKind::Thinking.as_str().into())];
        let call = || vec![(attr::TOOL, Value::from("read"))];
        let turn = insert(&mut dom, &mut state, session, ElementKind::Turn, vec![(attr::STATUS, TurnStatus::Running.as_str().into())]);
        let first = insert(&mut dom, &mut state, turn, ElementKind::Message, thinking());
        assert!(state.expanded.contains(&first), "a thought in a running turn opens");
        apply_draft(&mut dom, &mut state, Draft::append(first, "streaming"));
        insert(&mut dom, &mut state, turn, ElementKind::Call, call());
        let second = insert(&mut dom, &mut state, turn, ElementKind::Message, thinking());
        assert!(state.expanded.contains(&first) && state.expanded_entries.contains(&second), "later thoughts in the run open too");

        insert(&mut dom, &mut state, turn, ElementKind::Message, vec![(attr::ROLE, Value::from(Role::Assistant.as_str()))]);
        let folded = insert(&mut dom, &mut state, turn, ElementKind::Call, call());
        let _ = state.update(Message::Toggle(folded));
        insert(&mut dom, &mut state, turn, ElementKind::Message, thinking());
        assert!(!state.expanded.contains(&folded), "a row the user folded stays folded while the turn runs");

        state.load(&dom);
        assert!(state.expanded.contains(&first), "reopening a running session shows its live activity");
        apply_draft(&mut dom, &mut state, Draft::set(turn, attr::STATUS, TurnStatus::Done.as_str()));
        assert!(state.expanded.is_empty() && state.expanded_entries.is_empty(), "a finished turn folds its activity");
        state.load(&dom);
        assert!(state.expanded.is_empty(), "finished turns load folded");
    }
}
