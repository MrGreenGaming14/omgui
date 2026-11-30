//! The Session tree tab: the active session's fork family from the `parent_session` / `forked_at` links and
//! the journals' turn rows (read off the UI thread), forks under the turn they started after.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use iced::font::{self, Font};
use iced::widget::text::Wrapping;
use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Center, Element, Fill, Task};
use loa_bus::{Listing, SessionId};
use loa_core::{Dom, ElementKind, NodeId, Op, Role, attr};
use loa_session::library::Library;

use crate::app::{App, Message};
use crate::kit::icons::{Icon, muted};
use crate::kit::style::{self as kit, ButtonKind, Tone};
use crate::kit::theme::{SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts};
use crate::kit::widgets::{icon_button, label, text_button};
use crate::live::Change;

/// Every `usize` is an index into the layout.
#[derive(Clone, Debug)]
pub enum Msg { Toggle(usize), Rewind(usize), Fork(usize), Open(usize), Select(usize), Loaded(Box<Loaded>) }

/// Where a session branched off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Link { parent: Option<String>, forked_at: Option<u64> }

impl Link {
    fn of(dom: &Dom) -> Self {
        let root = dom.root();
        Self { parent: root.and_then(|r| r.str_attr(attr::PARENT_SESSION)).map(str::to_owned), forked_at: root.and_then(|r| r.int_attr(attr::FORKED_AT)).and_then(|s| u64::try_from(s).ok()) }
    }
}

/// What one background read found: links of every stored session (when scanned) and turn rows with, for closed sessions, their first lines.
#[derive(Clone, Debug, Default)]
pub struct Loaded { scanned: bool, links: HashMap<String, Link>, turns: HashMap<String, (Vec<(NodeId, u64)>, Option<HashMap<NodeId, String>>)> }

/// A family member: id, parent, fork sequence, title, turns as (node, seq, first line).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Info { id: String, parent: Option<String>, forked_at: Option<u64>, title: String, turns: Vec<(NodeId, u64, String)> }

/// A layout row as indices into the family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot { Session(usize), ForkPoint { session: usize, seq: u64, turn: Option<usize> }, Turn { session: usize, turn: usize } }

/// `pending`: turns recorded while a read was in flight, merged into its result.
#[derive(Default)]
pub struct State {
    links: HashMap<String, Link>, scanned: bool, seqs: HashMap<String, Vec<(NodeId, u64)>>, closed_lines: HashMap<String, HashMap<NodeId, String>>,
    pending: HashMap<String, Vec<(NodeId, u64)>>, loading: bool, family: Vec<Info>, current: Option<usize>, on_path: Vec<bool>,
    layout: Vec<(u16, Slot)>, visible: Vec<usize>, collapsed: HashSet<String>, selected: Option<usize>,
}

fn own(msg: Msg) -> Message { Message::Sessions(super::Msg::Tree(msg)) }

/// First line of the user's prompt in `turn`.
fn first_line(dom: &Dom, turn: NodeId) -> String {
    dom.children_of_kind(turn, ElementKind::Message).find(|m| m.str_attr(attr::ROLE) == Some(Role::User.as_str()))
        .and_then(|m| m.text.lines().map(str::trim).find(|l| !l.is_empty())).unwrap_or_default().to_owned()
}

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let t = &mut app.sessions.tree;
    let turn = |t: &State, i: usize| match t.layout.get(i) {
        Some(&(_, Slot::Turn { session, turn })) if t.current == Some(session) => Some((t.family[session].id.clone(), t.family[session].turns[turn].0)),
        _ => None,
    };
    match msg {
        Msg::Toggle(i) => {
            if let Some(&(_, Slot::Session(s))) = t.layout.get(i)
                && !t.collapsed.remove(&t.family[s].id)
            {
                t.collapsed.insert(t.family[s].id.clone());
            }
            t.refresh_visible();
        }
        Msg::Select(i) => t.selected = Some(i).filter(|&i| i < t.layout.len()).or(t.selected),
        Msg::Open(i) => {
            if let Some(&(_, Slot::Session(s))) = t.layout.get(i)
                && t.current != Some(s)
            {
                let id = SessionId::from(t.family[s].id.as_str());
                return crate::live::open(app, id);
            }
        }
        Msg::Fork(i) => {
            if let Some((session, node)) = turn(t, i) {
                return super::branch::fork_at(app, &session, node);
            }
        }
        Msg::Rewind(i) => {
            if let Some((session, node)) = turn(t, i) {
                return super::branch::rewind(app, &SessionId::from(session.as_str()), node);
            }
        }
        Msg::Loaded(loaded) => {
            t.merge(*loaded);
            return refresh(app);
        }
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(_) => refresh(app),
        Change::Loaded(id) | Change::TurnStarted { session: id, .. } if app.live.is_active(id.as_str()) => refresh(app),
        Change::Patch(id, patch) => {
            // Notes a turn the session just gained, so the tab shows it before the next journal read.
            if let Op::Insert { parent, kind: ElementKind::Turn, .. } = &patch.op
                && app.live.get(id.as_str()).and_then(|s| s.dom.root()).is_some_and(|root| root.id == *parent)
            {
                let t = &mut app.sessions.tree;
                t.closed_lines.remove(id.as_str());
                if let Some(seqs) = t.seqs.get_mut(id.as_str()).filter(|s| !s.iter().any(|(n, _)| *n == patch.node)) {
                    seqs.push((patch.node, patch.seq));
                }
                if t.loading {
                    t.pending.entry(id.to_string()).or_default().push((patch.node, patch.seq));
                }
            }
            Task::none()
        }
        _ => Task::none(),
    }
}

/// Session `id` was deleted.
pub fn forget(app: &mut App, id: &str) -> Task<Message> {
    let t = &mut app.sessions.tree;
    t.links.remove(id);
    (t.seqs.remove(id), t.closed_lines.remove(id), t.pending.remove(id));
    refresh(app)
}

/// Rebuilds the tab for the active session's family; reads the journals it lacks in the background.
fn refresh(app: &mut App) -> Task<Message> {
    let Some(current) = app.live.active.as_ref().map(ToString::to_string) else {
        app.sessions.tree.set_family(Vec::new(), "");
        return Task::none();
    };
    let t = &mut app.sessions.tree;
    for (id, session) in &app.live.sessions {
        t.links.insert(id.to_string(), Link::of(&session.dom));
    }
    // The family's root: the oldest ancestor still stored.
    let mut top = current.clone();
    let mut seen = HashSet::from([top.clone()]);
    while let Some(parent) = t.links.get(&top).and_then(|l| l.parent.clone()) {
        if !t.links.contains_key(&parent) || !seen.insert(parent.clone()) {
            break;
        }
        top = parent;
    }
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, link) in &t.links {
        if let Some(parent) = &link.parent {
            children.entry(parent.as_str()).or_default().push(id.as_str());
        }
    }
    let (mut family, mut queue, mut visited) = (Vec::new(), vec![top.as_str()], HashSet::new());
    while let Some(id) = queue.pop() {
        if visited.insert(id) {
            family.push(id);
            queue.extend(children.get(id).into_iter().flatten().copied());
        }
    }
    let mut missing = Vec::new();
    let infos = family.iter().map(|&id| {
        let link = t.links.get(id).cloned().unwrap_or_default();
        let open = app.live.get(id);
        let turns = if id == current || children.contains_key(id) {
            if !t.seqs.contains_key(id) || (open.is_none() && !t.closed_lines.contains_key(id)) {
                missing.push(id.to_owned());
            }
            let seqs = t.seqs.get(id).map(Vec::as_slice).unwrap_or_default();
            match open {
                Some(s) => seqs.iter().filter(|(n, _)| s.dom.contains(*n)).map(|&(n, seq)| (n, seq, first_line(&s.dom, n))).collect(),
                None => seqs.iter().map(|&(n, seq)| (n, seq, t.closed_lines.get(id).and_then(|l| l.get(&n)).cloned().unwrap_or_default())).collect(),
            }
        } else {
            Vec::new()
        };
        let title = app.shell.sidebar.session(id).map(|s| s.title.clone()).unwrap_or_default();
        Info { id: id.to_owned(), parent: link.parent, forked_at: link.forked_at, title, turns }
    }).collect();
    let t = &mut app.sessions.tree;
    t.set_family(infos, &current);
    if (t.scanned && missing.is_empty()) || t.loading {
        return Task::none();
    }
    t.loading = true;
    let (library, scan) = (Arc::clone(&app.services.library), !t.scanned);
    let open: HashSet<String> = app.live.sessions.keys().map(ToString::to_string).collect();
    Task::perform(async move { tokio::task::spawn_blocking(move || read(&library, scan, &missing, &open)).await.expect("the session tree read panicked") }, |l| own(Msg::Loaded(Box::new(l))))
}

/// Journal reads for [`refresh`]: links of every stored session when `scan`, and the turn rows of `missing`.
fn read(library: &Library, scan: bool, missing: &[String], open: &HashSet<String>) -> Loaded {
    let mut loaded = Loaded { scanned: scan, ..Loaded::default() };
    if scan {
        for listing in library.store().list().unwrap_or_default() {
            let Listing::Session(info) = listing else { continue };
            if !open.contains(&info.id)
                && let Ok(dom) = library.load(&info.id)
            {
                loaded.links.insert(info.id, Link::of(&dom));
            }
        }
    }
    for id in missing {
        let seqs = library.turn_seqs(id).unwrap_or_default();
        let lines = (!open.contains(id)).then(|| {
            let dom = library.load(id).ok();
            seqs.iter().filter_map(|&(node, _)| Some((node, first_line(dom.as_ref()?, node)))).collect()
        });
        loaded.turns.insert(id.clone(), (seqs, lines));
    }
    loaded
}

impl State {
    fn merge(&mut self, loaded: Loaded) {
        self.loading = false;
        if loaded.scanned {
            self.scanned = true;
            for (id, link) in loaded.links {
                self.links.entry(id).or_insert(link);
            }
        }
        let mut pending = std::mem::take(&mut self.pending);
        for (id, (mut seqs, mut lines)) in loaded.turns {
            if !self.links.contains_key(&id) {
                continue;
            }
            if let Some(recorded) = pending.remove(&id) {
                let mut known = HashSet::new();
                seqs.extend(recorded);
                seqs.retain(|(node, _)| known.insert(*node));
                seqs.sort_by_key(|(_, seq)| *seq);
                // The lines were read before these turns existed; a later read repairs them.
                lines = None;
            }
            match lines {
                Some(lines) => drop(self.closed_lines.insert(id.clone(), lines)),
                None => drop(self.closed_lines.remove(&id)),
            }
            self.seqs.insert(id, seqs);
        }
    }

    /// Replaces the family; `current` is the session open in the chat. Cycles become roots.
    fn set_family(&mut self, sessions: Vec<Info>, current: &str) {
        let n = sessions.len();
        let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(n);
        for (i, s) in sessions.iter().enumerate() {
            by_id.entry(&s.id).or_insert(i);
        }
        let declared: Vec<_> = sessions.iter().map(|s| s.parent.as_deref().and_then(|p| by_id.get(p).copied())).collect();
        // A session whose ancestry continues after more steps than there are sessions reaches a cycle.
        let parent: Vec<_> = (0..n).map(|i| if (0..=n).try_fold(i, |at, _| declared[at]).is_some() { None } else { declared[i] }).collect();
        let mut children = vec![Vec::new(); n];
        (0..n).for_each(|i| if let Some(p) = parent[i] { children[p].push(i) });
        children.iter_mut().for_each(|l| l.sort_by_key(|&c| (sessions[c].forked_at.unwrap_or(0), &sessions[c].id)));
        let current = by_id.get(current).copied();
        let mut on_path = vec![false; n];
        std::iter::successors(current, |&i| parent[i]).for_each(|i| on_path[i] = true);
        let mut layout = Vec::with_capacity(n);
        (0..n).filter(|&i| parent[i].is_none()).for_each(|r| emit(&sessions, &children, current, r, 0, &mut layout));
        (self.on_path, self.current, self.layout, self.family, self.selected) = (on_path, current, layout, sessions, None);
        let family = &self.family;
        self.collapsed.retain(|id| family.iter().any(|s| s.id == *id));
        self.refresh_visible();
    }

    fn refresh_visible(&mut self) {
        self.visible.clear();
        let mut hidden_below: Option<u16> = None;
        for (i, &(depth, slot)) in self.layout.iter().enumerate() {
            if hidden_below.is_some_and(|limit| depth > limit) {
                continue;
            }
            self.visible.push(i);
            hidden_below = matches!(slot, Slot::Session(s) if self.collapsed.contains(&self.family[s].id)).then_some(depth);
        }
    }
}

/// Appends the rows of `session` and its subtree: the current session lists every turn with its fork point
/// after it (forks before the first turn first); others only fork points.
fn emit(sessions: &[Info], children: &[Vec<usize>], current: Option<usize>, session: usize, depth: u16, out: &mut Vec<(u16, Slot)>) {
    out.push((depth, Slot::Session(session)));
    let turns = &sessions[session].turns;
    let point = |c: usize| {
        let at = sessions[c].forked_at.unwrap_or(0);
        match turns.partition_point(|t| t.1 <= at) {
            0 => (None, at),
            after => (Some(after - 1), turns[after - 1].1),
        }
    };
    let mut groups = children[session].chunk_by(|&a, &b| point(a) == point(b)).map(|run| (point(run[0]), run)).peekable();
    let group = |((turn, seq), run): ((Option<usize>, u64), &[usize]), out: &mut Vec<(u16, Slot)>| {
        out.push((depth + 1, Slot::ForkPoint { session, seq, turn }));
        run.iter().for_each(|&c| emit(sessions, children, current, c, depth + 2, out));
    };
    if current != Some(session) {
        return groups.for_each(|g| group(g, out));
    }
    while let Some(g) = groups.next_if(|g| g.0.0.is_none()) {
        group(g, out);
    }
    for turn in 0..turns.len() {
        out.push((depth + 1, Slot::Turn { session, turn }));
        if let Some(g) = groups.next_if(|g| g.0.0 == Some(turn)) {
            group(g, out);
        }
    }
}

pub fn view_tab<'a>(app: &'a App, id: &str) -> Option<Element<'a, Message>> {
    if id != "session" {
        return None;
    }
    let t = &app.sessions.tree;
    let indent = sp(Sp::Xl);
    let rows = t.visible.iter().map(|&i| -> Element<'a, Message> {
        let (depth, slot) = t.layout[i];
        let lead = space().width(indent * f32::from(depth));
        let pick = |label: text::Text<'a>| {
            let selected = t.selected == Some(i);
            button(container(label.size(ts(T::Body)).wrapping(Wrapping::None)).width(Fill).clip(true)).on_press(own(Msg::Select(i))).style(kit::button(ButtonKind::Row { selected })).padding([sp(Sp::Xs), sp(Sp::S)]).width(Fill)
        };
        let action = |s: &'a str, m| text_button(s, ButtonKind::Ghost, Some(own(m)));
        let content: Element<'a, Message> = match slot {
            Slot::Session(s) => {
                let info = &t.family[s];
                let current = t.current == Some(s);
                // The layout row after a session is deeper exactly when it has a subtree.
                let chevron = match (t.layout.get(i + 1).is_some_and(|&(d, _)| d > depth), t.collapsed.contains(&info.id)) {
                    (false, _) => space().width(indent).into(),
                    (true, true) => icon_button(Icon::ChevronRight, "Expand", Some(own(Msg::Toggle(i)))),
                    (true, false) => icon_button(Icon::ChevronDown, "Collapse", Some(own(Msg::Toggle(i)))),
                };
                let mut name = text(if info.title.is_empty() { &info.id } else { &info.title });
                if current {
                    name = name.font(Font { weight: font::Weight::Bold, ..Font::DEFAULT });
                }
                if t.on_path[s] {
                    name = name.style(kit::text(Tone::Accent));
                }
                row![lead, chevron, pick(name), (!current).then(|| action("Open", Msg::Open(i)))].spacing(sp(Sp::Xs)).align_y(Center).into()
            }
            Slot::ForkPoint { session, seq, turn } => {
                let line = turn.map_or_else(|| format!("at #{seq}"), |turn| t.family[session].turns[turn].2.clone());
                row![lead, muted(Icon::GitCompare, ts(T::Caption)), container(label(line, T::Label, Tone::Muted).wrapping(Wrapping::None)).width(Fill).clip(true)].spacing(sp(Sp::S)).align_y(Center).into()
            }
            Slot::Turn { session, turn } => {
                row![lead, pick(text(&t.family[session].turns[turn].2)), action("Rewind", Msg::Rewind(i)), action("Fork", Msg::Fork(i))].spacing(sp(Sp::Xs)).align_y(Center).into()
            }
        };
        container(content).align_y(Center).into()
    });
    Some(scrollable(column(rows).padding(pad_x(Sp::S))).height(Fill).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: &str, parent: Option<(&str, u64)>, turns: &[(u64, u64, &str)]) -> Info {
        let turns = turns.iter().map(|&(n, seq, l)| (NodeId(n), seq, l.to_owned())).collect();
        Info { id: id.into(), parent: parent.map(|(p, _)| p.into()), forked_at: parent.map(|(_, at)| at), title: String::new(), turns }
    }

    fn outline(s: &State) -> Vec<String> {
        s.visible.iter().map(|&i| {
            let (depth, slot) = s.layout[i];
            let body = match slot {
                Slot::Session(x) => format!("S {}{}", s.family[x].id, if s.current == Some(x) { "*" } else if s.on_path[x] { "+" } else { "" }),
                Slot::ForkPoint { session, seq, turn } => format!("F {}", turn.map_or_else(|| format!("at #{seq}"), |t| s.family[session].turns[t].2.clone())),
                Slot::Turn { session, turn } => format!("T {}", s.family[session].turns[turn].2),
            };
            format!("{}{body}", "  ".repeat(usize::from(depth)))
        }).collect()
    }

    #[test]
    fn forks_hang_under_their_turns_and_cycles_become_roots() {
        let root = || info("root", None, &[(10, 1, "one"), (20, 5, "two"), (30, 9, "three")]);
        let cases: [(Vec<Info>, &str, &[&str]); 3] = [
            (vec![info("b", Some(("root", 9)), &[]), root(), info("x", Some(("root", 5)), &[])], "root", &["S root*", "  T one", "  T two", "  F two", "    S x", "  T three", "  F three", "    S b"]),
            (vec![info("root", None, &[(10, 4, "one")]), info("a", Some(("root", 2)), &[])], "root", &["S root*", "  F at #2", "    S a", "  T one"]),
            (vec![info("a", Some(("b", 1)), &[]), info("b", Some(("a", 1)), &[]), info("d", Some(("d", 1)), &[])], "x", &["S a", "S b", "S d"]),
        ];
        for (family, current, want) in cases {
            let mut s = State::default();
            s.set_family(family, current);
            assert_eq!(outline(&s), want);
        }
    }
}
