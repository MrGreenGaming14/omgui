//! Chat transcript rendered from the session DOM: one virtual-list row per item.

mod prose;
mod rows;
mod selection;
mod virtual_list;

use iced::widget::{self, button, container, markdown, scrollable, sensor, space, stack, text};
use iced::{Element, Fill, Task, Theme};
use loa_core::{Dom, ElementKind, MessageKind, Node, NodeId, Op, Patch, Role, attr, schema::TEXT};
use crate::kit::style::{self as kit, ButtonKind};
use crate::kit::theme::{LayoutRole, SpaceRole as Sp, TextRole as T, for_theme, generation, sp, text_size as ts, tokens, width};
use crate::kit::widgets::Heights;
use prose::Streamed;
use rows::RowCtx;
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use virtual_list::VirtualList;

/// Pixels of rows built above and below the viewport.
const OVERSCAN: f32 = 600.0;
/// Viewport height assumed until the scrollable reports one.
const DEFAULT_VIEWPORT: f32 = 1000.0;
/// Upper bound on rows built per frame, whatever their heights.
const MAX_WINDOW: usize = 200;
/// Distance from the end that still counts as "at the bottom".
const BOTTOM_SLACK: f32 = 8.0;
/// Measurement changes smaller than this are ignored.
const HEIGHT_EPSILON: f32 = 0.5;
const LINE: f32 = 22.0;
const ROW: f32 = 30.0;
const PADDING: f32 = 12.0;

/// `type` of the `<ext>` where adapters record the harness's slash commands: composer data, not a transcript row.
pub const COMMANDS_EXT: &str = "available_commands_update";

/// What the transcript asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Intent {
    /// A user message was clicked: rewind the session to it.
    Rewind(NodeId),
    OpenLink(String),
}

/// Where a decision card goes: the app renders the card for `node` in its place.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Slot {
    pub node: NodeId,
}

/// The scroll position as the scrollable reports it, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollMetrics {
    /// Distance from the top of the content to the top of the viewport.
    offset: f32,
    viewport: f32,
    content: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Scrolled(ScrollMetrics),
    /// A row was laid out at `height`.
    Measured { key: NodeId, height: f32 },
    /// Expand or collapse the row starting at this node.
    Toggle(NodeId),
    Rewind(NodeId),
    Link(markdown::Uri),
    Copy(String),
    JumpToLatest,
}

/// What one row shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ItemKind { User, Assistant, Thinking, System, Calls, Decision, Job, Todo, Surface, Compaction, Ext }

/// One row: `key` is the node it starts at (a call group's first call), `top` the child of `<session>` it belongs to, `calls` every call of a call group.
#[derive(Clone, Debug, PartialEq)]
struct Item {
    key: NodeId,
    top: NodeId,
    kind: ItemKind,
    calls: Vec<NodeId>,
}

/// The rows of one child of `<session>`, which are always contiguous.
#[derive(Clone, Copy, Debug)]
struct Span {
    first: NodeId,
    len: usize,
}

/// The transcript component.
pub struct State {
    session: Option<NodeId>,
    items: Vec<Item>,
    heights: Heights,
    /// Row index by row key.
    pos: HashMap<NodeId, usize>,
    /// Row key of every node a row shows.
    owner: HashMap<NodeId, NodeId>,
    spans: HashMap<NodeId, Span>,
    measured: HashMap<NodeId, f32>,
    /// Parsed markdown of assistant rows, made the first time a row is drawn.
    streamed: HashMap<NodeId, OnceCell<Streamed>>,
    expanded: HashSet<NodeId>,
    metrics: ScrollMetrics,
    /// The scrollable has reported a viewport at least once.
    known: bool,
    /// Keep the newest content in view.
    follow: bool,
    /// `id` of the session the rows show; loading another one starts it following at the bottom.
    shown: Option<String>,
    look: std::cell::Cell<prose::Look>,
    scroll_id: widget::Id,
    /// Room under the last row for what floats over the bottom edge (the composer).
    bottom_inset: f32,
    /// Hides interactive actions like Rewind.
    read_only: bool,
}

impl Default for State {
    fn default() -> Self { Self::new(&Theme::Dark) }
}

impl State {
    pub fn new(theme: &Theme) -> Self {
        Self {
            session: None,
            items: Vec::new(),
            heights: Heights::default(),
            pos: HashMap::new(),
            owner: HashMap::new(),
            spans: HashMap::new(),
            measured: HashMap::new(),
            streamed: HashMap::new(),
            expanded: HashSet::new(),
            metrics: ScrollMetrics::default(),
            known: false,
            follow: true,
            shown: None,
            look: prose::Look::new(&for_theme(theme)).into(),
            scroll_id: widget::Id::unique(),
            bottom_inset: 0.0,
            read_only: false,
        }
    }

    /// A transcript of `dom` shown outside the center; `read_only` offers no rewind.
    pub fn of(dom: &Dom, theme: &Theme, read_only: bool) -> Self {
        let mut state = Self { read_only, ..Self::new(theme) };
        state.load(dom);
        state
    }

    pub fn set_bottom_inset(&mut self, inset: f32) { self.bottom_inset = inset }

    /// The saved scroll offset when scrolled up, or `None` while following the end.
    pub fn saved_scroll(&self) -> Option<f32> { (!self.follow).then_some(self.metrics.offset) }

    /// Restores a saved scroll offset (`None` snaps to the end).
    pub fn restore(&mut self, saved: Option<f32>) -> Task<Message> {
        match saved {
            Some(offset) => {
                self.follow = false;
                self.metrics.offset = offset;
                widget::operation::scroll_to(self.scroll_id.clone(), widget::operation::AbsoluteOffset { x: None, y: Some(offset) })
            }
            None => {
                self.follow = true;
                widget::operation::snap_to_end(self.scroll_id.clone())
            }
        }
    }

    /// The look of the active token generation, rebuilt after a theme change.
    fn look(&self) -> prose::Look {
        let look = self.look.get();
        if look.generation == generation() { return look }
        let look = prose::Look::new(&tokens());
        self.look.set(look);
        look
    }

    /// Rebuilds every row from `dom`.
    pub fn load(&mut self, dom: &Dom) {
        self.items.clear();
        self.heights = Heights::default();
        self.pos.clear();
        self.owner.clear();
        self.spans.clear();
        self.measured.clear();
        self.streamed.clear();
        self.expanded.clear();
        let root = dom.root().filter(|r| r.kind == ElementKind::Session);
        self.session = root.map(|r| r.id);
        let shown = root.and_then(|r| r.str_attr(attr::ID));
        if shown != self.shown.as_deref() {
            self.shown = shown.map(str::to_owned);
            // The old offset belongs to the other session: forget it, so the shorter content it reports next doesn't read as a scroll up.
            (self.follow, self.known) = (true, false);
        }
        let Some(session) = self.session else { return };
        let tops: Vec<NodeId> = dom.children(session).map(|n| n.id).collect();
        for top in tops {
            let at = self.items.len();
            self.rebuild_top(dom, top, at..at);
        }
    }

    /// Updates the rows after `patch` was applied; `dom` is the state after it.
    pub fn apply(&mut self, patch: &Patch, dom: &Dom) {
        match &patch.op {
            Op::Insert { kind: ElementKind::Session, .. } => self.load(dom),
            Op::Insert { .. } => self.inserted(dom, patch.node),
            Op::Set { name, .. } => self.set(dom, patch.node, name),
            Op::Append { text } => {
                // A row not drawn yet parses the whole text when it is.
                if let (Some(streamed), Some(node)) = (self.streamed.get_mut(&patch.node).and_then(OnceCell::get_mut), dom.get(patch.node)) {
                    streamed.append(&node.text, text);
                }
                self.reestimate(dom, patch.node);
            }
            Op::Remove if Some(patch.node) == self.session => self.load(dom),
            Op::Remove => {
                let top = if self.spans.contains_key(&patch.node) { Some(patch.node) } else { self.owner.get(&patch.node).and_then(|k| self.pos.get(k)).map(|i| self.items[*i].top) };
                if let Some(top) = top {
                    self.restructure(dom, top);
                }
            }
        }
    }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Intent>) {
        match message {
            Message::Scrolled(metrics) => (self.scrolled(metrics), None),
            Message::Measured { key, height } => (self.measure(key, height), None),
            Message::Toggle(key) => {
                if !self.expanded.remove(&key) {
                    self.expanded.insert(key);
                }
                (Task::none(), None)
            }
            Message::Rewind(node) => (Task::none(), Some(Intent::Rewind(node))),
            Message::Link(uri) => (Task::none(), Some(Intent::OpenLink(uri))),
            Message::Copy(text) => (iced::clipboard::write(text), None),
            Message::JumpToLatest => {
                self.follow = true;
                (widget::operation::snap_to_end(self.scroll_id.clone()), None)
            }
        }
    }

    /// The context of `item`'s row; `parse` fills an assistant row's markdown cache, as drawing does, while estimates use what is parsed already.
    fn cx<'a>(&'a self, dom: &'a Dom, item: &Item, parse: bool) -> Option<RowCtx<'a>> {
        let node = dom.get(item.key)?;
        let cell = self.streamed.get(&item.key);
        let streamed = if parse { cell.map(|c| c.get_or_init(|| Streamed::new(&node.text))) } else { cell.and_then(OnceCell::get) };
        Some(RowCtx { dom, node, expanded: self.expanded.contains(&item.key), streamed, look: self.look(), read_only: self.read_only })
    }

    /// The transcript: rows built only around the viewport; `slot` draws the card of a decision row.
    pub fn view<'a, M: 'a>(&'a self, dom: &'a Dom, map: impl Fn(Message) -> M + Clone + 'a, slot: impl Fn(Slot) -> Element<'a, M>) -> Element<'a, M> {
        let window = self.window();
        let above = self.heights.prefix(window.start) as f32;
        let below = (self.heights.total() - self.heights.prefix(window.end)) as f32;
        let (keys, children) = self.items[window].iter().map(|item| {
                let key = item.key;
                let content: Element<'a, M> = match self.cx(dom, item, item.kind != ItemKind::Decision) {
                    _ if item.kind == ItemKind::Decision => slot(Slot { node: key }),
                    Some(cx) => rows::view(item, &cx).map(map.clone()),
                    None => space().into(),
                };
                let (on_show, on_resize) = (map.clone(), map.clone());
                let row = container(container(content).width(Fill).max_width(width(LayoutRole::ComposerWidth))).center_x(Fill).padding([PADDING / 2.0, sp(Sp::Gutter)]);
                let row = sensor(row).key(key.0).anticipate(OVERSCAN).on_show(move |size| on_show(Message::Measured { key, height: size.height }))
                    .on_resize(move |size| on_resize(Message::Measured { key, height: size.height }));
                (key.0, Element::from(row))
            }).unzip();
        // Keyed by row, so each row keeps its widget state while the window slides; the rows outside the window are padding, not spacers.
        let list = VirtualList { top: above, bottom: below + self.bottom_inset, keys, children };
        let on_scroll = map.clone();
        let bar = scrollable::Scrollbar::new().width(crate::kit::widgets::SCROLLBAR).scroller_width(crate::kit::widgets::SCROLLBAR);
        let transcript = scrollable(list).id(self.scroll_id.clone()).direction(scrollable::Direction::Vertical(bar)).width(Fill).height(Fill).on_scroll(move |v| {
            on_scroll(Message::Scrolled(ScrollMetrics { offset: v.absolute_offset().y, viewport: v.bounds().height, content: v.content_bounds().height }))
        });
        // The root stays a stack whether or not the button shows, so the scrollable keeps its state (and its offset) when following stops.
        let root = stack![transcript];
        if self.follow {
            return root.into();
        }
        let jump = button(text("Jump to latest ↓").size(ts(T::Label))).style(kit::button(ButtonKind::Primary)).padding([sp(Sp::S), sp(Sp::L)]).on_press(Message::JumpToLatest);
        let pad = iced::Padding { bottom: sp(Sp::L) + self.bottom_inset, ..iced::Padding::new(sp(Sp::L)) };
        root.push(container(Element::from(jump).map(map)).padding(pad).center_x(Fill).align_bottom(Fill)).into()
    }

    /// Rows intersecting the viewport plus [`OVERSCAN`] on each side, at most [`MAX_WINDOW`].
    fn window(&self) -> Range<usize> {
        let n = self.items.len();
        let viewport = Some(self.metrics.viewport).filter(|v| self.known && *v > 0.0).unwrap_or(DEFAULT_VIEWPORT) as f64;
        let bottom = (self.heights.total() - viewport).max(0.0);
        let top = if self.follow { bottom } else { f64::from(self.metrics.offset).clamp(0.0, bottom) };
        let overscan = f64::from(OVERSCAN);
        let (Some(first), Some(last)) = (self.heights.find((top - overscan).max(0.0)), self.heights.find(top + viewport + overscan)) else { return 0..0 };
        if self.follow && last + 1 == n { n - (n - first).min(MAX_WINDOW)..n } else { first..(last + 1).min(first + MAX_WINDOW) }
    }

    fn scrolled(&mut self, metrics: ScrollMetrics) -> Task<Message> {
        let at_bottom = metrics.offset + metrics.viewport >= metrics.content - BOTTOM_SLACK;
        if at_bottom {
            self.follow = true;
        } else if self.known && metrics.offset + HEIGHT_EPSILON < self.metrics.offset {
            // The user scrolled up; content growing under a still viewport keeps following.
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
        // A row above the viewport changed size: shift the offset so the reading position stays.
        self.metrics.offset += delta;
        self.metrics.content += delta;
        widget::operation::scroll_by(self.scroll_id.clone(), widget::operation::AbsoluteOffset { x: 0.0, y: delta })
    }

    fn inserted(&mut self, dom: &Dom, id: NodeId) {
        let Some(top) = top_of(dom, id) else { return };
        if self.appends_at_end(dom, id, top) { self.append_rows(dom, id, top) } else { self.restructure(dom, top) }
    }

    /// True when the rows of `id` go after every row: `id` is last within `top`, and no row follows the rows of `top`.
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

    /// Appends the rows of the subtree at `node` under `top` to `out`, grouping consecutive calls of one tool, and records every visited node's row key.
    fn emit(&mut self, dom: &Dom, top: NodeId, node: NodeId, out: &mut Vec<Item>) {
        let Some(node) = dom.get(node) else { return };
        let kind = match node.kind {
            ElementKind::Turn => return dom.children(node.id).for_each(|child| self.emit(dom, top, child.id, out)),
            ElementKind::Call => return self.emit_call(dom, top, node, out),
            ElementKind::Message => match node.str_attr(attr::ROLE).and_then(Role::parse) {
                Some(Role::User) => ItemKind::User,
                Some(Role::System) => ItemKind::System,
                _ if node.str_attr(attr::KIND).and_then(MessageKind::parse) == Some(MessageKind::Thinking) => ItemKind::Thinking,
                _ => ItemKind::Assistant,
            },
            ElementKind::Decision => ItemKind::Decision,
            ElementKind::Job => ItemKind::Job,
            ElementKind::Todo => ItemKind::Todo,
            ElementKind::Surface => ItemKind::Surface,
            ElementKind::Compaction => ItemKind::Compaction,
            ElementKind::Ext if !is_suppressed_ext(node) => ItemKind::Ext,
            _ => return,
        };
        out.push(Item { key: node.id, top, kind, calls: Vec::new() });
        self.owner.insert(node.id, node.id);
        dom.children(node.id).for_each(|child| self.emit(dom, top, child.id, out));
    }

    fn emit_call(&mut self, dom: &Dom, top: NodeId, node: &Node, out: &mut Vec<Item>) {
        let tool = node.str_attr(attr::TOOL);
        let key = match out.last_mut() {
            Some(last) if last.kind == ItemKind::Calls && last.top == top && dom.get(last.calls[0]).and_then(|f| f.str_attr(attr::TOOL)) == tool => {
                last.calls.push(node.id);
                last.key
            }
            _ => {
                out.push(Item { key: node.id, top, kind: ItemKind::Calls, calls: vec![node.id] });
                node.id
            }
        };
        self.owner.insert(node.id, key);
        for child in dom.children(node.id) {
            match child.kind {
                ElementKind::Input | ElementKind::Result | ElementKind::Usage => dom.descendants(child.id).for_each(|part| { self.owner.insert(part.id, key); }),
                _ => self.emit(dom, top, child.id, out),
            }
        }
    }

    /// Appends the rows of the subtree at `id`, after every row; a call may join the last group.
    fn append_rows(&mut self, dom: &Dom, id: NodeId, top: NodeId) {
        let start = self.items.len();
        let last_calls = self.items.last().map_or(0, |last| last.calls.len());
        let mut items = std::mem::take(&mut self.items);
        self.emit(dom, top, id, &mut items);
        self.items = items;
        if start > 0 && self.items[start - 1].calls.len() != last_calls {
            self.reestimate(dom, self.items[start - 1].key);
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

    /// Rebuilds the rows of `top` in place, or inserts them after the nearest earlier sibling.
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

    /// Replaces the rows in `range` with the current rows of `top`.
    fn rebuild_top(&mut self, dom: &Dom, top: NodeId, range: Range<usize>) {
        let mut fresh = Vec::new();
        self.emit(dom, top, top, &mut fresh);
        let kept: HashSet<NodeId> = fresh.iter().map(|r| r.key).collect();
        for old in &self.items[range.clone()] {
            if !kept.contains(&old.key) {
                self.pos.remove(&old.key);
                self.measured.remove(&old.key);
                self.streamed.remove(&old.key);
                self.expanded.remove(&old.key);
            }
        }
        let (start, added) = (range.start, fresh.len());
        self.items.splice(range.clone(), fresh);
        (start..start + added).for_each(|index| self.prepare_row(index));
        let heights: Vec<f32> = self.items[start..start + added].iter().map(|r| self.height_of(dom, r)).collect();
        self.heights.splice(range, heights);
        for (index, row) in self.items.iter().enumerate().skip(start) {
            self.pos.insert(row.key, index);
        }
        match self.items.get(start).filter(|_| added > 0) {
            Some(first) => self.spans.insert(top, Span { first: first.key, len: added }),
            None => self.spans.remove(&top),
        };
    }

    /// Gives a new assistant row an empty parse cell, filled the first time the row is drawn; rows that existed before keep their parse.
    fn prepare_row(&mut self, index: usize) {
        let row = &self.items[index];
        if row.kind == ItemKind::Assistant {
            self.streamed.entry(row.key).or_default();
        } else {
            self.streamed.remove(&row.key);
        }
    }

    fn set(&mut self, dom: &Dom, id: NodeId, name: &str) {
        let Some(node) = dom.get(id) else { return };
        if matches!((node.kind, name), (ElementKind::Call, attr::TOOL) | (ElementKind::Message, attr::ROLE | attr::KIND)) {
            if let Some(top) = top_of(dom, id) {
                self.restructure(dom, top);
            }
        } else if name == TEXT {
            if let Some(cell) = self.streamed.get_mut(&id) {
                // Parsed again when the row is next drawn.
                cell.take();
            }
            self.reestimate(dom, id);
        }
    }

    /// Refreshes the estimate of the row showing `id` while it is unmeasured.
    fn reestimate(&mut self, dom: &Dom, id: NodeId) {
        let Some(key) = self.owner.get(&id).copied().filter(|k| !self.measured.contains_key(k)) else { return };
        let Some(&index) = self.pos.get(&key) else { return };
        let estimate = self.estimate(dom, &self.items[index]);
        self.heights.set(index, estimate);
    }

    fn height_of(&self, dom: &Dom, row: &Item) -> f32 { self.measured.get(&row.key).copied().unwrap_or_else(|| self.estimate(dom, row)) }
    fn estimate(&self, dom: &Dom, row: &Item) -> f32 { self.cx(dom, row, false).map_or(ROW, |cx| rows::estimate(row, &cx)) + PADDING }
}

/// The harness's command list, and omp's subagent progress: data, not rows.
fn is_suppressed_ext(node: &Node) -> bool {
    let kind = node.str_attr(attr::TYPE);
    kind == Some(COMMANDS_EXT) || (node.str_attr(attr::HARNESS) == Some("omp") && kind == Some("subagent_progress"))
}

/// The child of `<session>` holding `id`; `None` for the session itself or a missing node.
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
mod tests {
    use super::*;
    use crate::app::{App, Message as AppMsg};
    use crate::chat;
    use crate::sessions::Change;
    use crate::shell;
    use iced::keyboard::{self, Key, Modifiers, key::{Named, NativeCode, Physical}};

    #[test]
    fn scroll_position_survives_screen_close_and_session_switch() {
        let mut test = App::test("fake");
        let first = test.session("first");
        let _ = test.app.update(AppMsg::Chat(chat::Msg::Transcript(Message::Scrolled(ScrollMetrics { offset: 400.0, viewport: 600.0, content: 1000.0 }))));
        let _ = test.app.update(AppMsg::Chat(chat::Msg::Transcript(Message::Scrolled(ScrollMetrics { offset: 120.0, viewport: 600.0, content: 1000.0 }))));
        assert_eq!(test.app.chat.transcript.saved_scroll(), Some(120.0));
        assert_eq!(test.app.sessions.get(first.as_str()).and_then(|s| s.scroll), Some(120.0));

        shell::show_screen(&mut test.app, "models");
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
        assert_eq!(test.app.chat.transcript.saved_scroll(), Some(120.0));
        assert!(iced_runtime::task::into_stream(task).is_some(), "closing a screen via Escape issues a scroll restore task");

        shell::show_screen(&mut test.app, "models");
        let task = test.app.update(AppMsg::Models(crate::settings::models::Msg::Close));
        assert!(test.app.shell.screen.is_none());
        assert_eq!(test.app.chat.transcript.saved_scroll(), Some(120.0));
        assert!(iced_runtime::task::into_stream(task).is_some(), "closing a screen via screen message issues a scroll restore task");

        let second = test.session("second");
        assert_ne!(first, second);
        assert_eq!(test.app.chat.transcript.saved_scroll(), None);
        assert_eq!(test.app.sessions.get(first.as_str()).and_then(|s| s.scroll), Some(120.0));

        test.app.sessions.active = Some(first.clone().into());
        let task = chat::changed(&mut test.app, &Change::Activated(Some(first.into())));
        assert_eq!(test.app.chat.transcript.saved_scroll(), Some(120.0));
        assert!(iced_runtime::task::into_stream(task).is_some(), "switching back issues a scroll restore task");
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
