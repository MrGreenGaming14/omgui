use omgui_ui_session::sessions::StateAccess as _;
use std::collections::{HashMap, HashSet};

use iced::widget::text::Wrapping;
use iced::widget::{button, column, container, row, space, text};
use iced::{Center, Element, Fill, Task};
use omgui_bus::SessionId;
use omgui_core::{NodeId, attr};

use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::icons::{Icon, muted};
use omgui_ui_kit::style::{self as kit, ButtonKind, Tone};
use omgui_ui_kit::theme::{ColorRole as C, SpaceRole as Sp, TextRole as T, pad_x, sp, text_size as ts, tokens};
use omgui_ui_kit::widgets::{badge, icon_button, label, plain, scrollable, text_button};
use omgui_ui_session::sessions::{self, Change};

#[derive(Clone, Debug)]
pub enum Msg { Toggle(usize), Rewind(usize), Fork(usize), Open(usize), Select(usize) }

impl omgui_ui_core::app::FeatureMsg for Msg {
    fn update(self, app: &mut omgui_ui_core::app::App) -> iced::Task<omgui_ui_core::app::Message> { update(app, self) }
}


#[derive(Clone, Debug, PartialEq, Eq)]
struct Info {
    id: String, parent: Option<String>, forked_at: Option<u64>, title: String,
    harness: Option<String>, delegated: bool, turns: Vec<(NodeId, u64, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot { Session(usize), ForkPoint { session: usize, seq: u64, turn: Option<usize> }, Turn { session: usize, turn: usize } }

#[derive(Default)]
pub struct State {
    loading: bool, family: Vec<Info>, current: Option<usize>, on_path: Vec<bool>,
    layout: Vec<(u16, Slot)>, visible: Vec<usize>, collapsed: HashSet<String>, selected: Option<usize>,
}

/// Reaches this feature's state in [`App`](omgui_ui_core::app::App).
pub trait StateAccess {
    fn tree(&self) -> &State;
    fn tree_mut(&mut self) -> &mut State;
}

impl StateAccess for omgui_ui_core::app::App {
    fn tree(&self) -> &State { self.state() }
    fn tree_mut(&mut self) -> &mut State { self.state_mut() }
}


fn own(msg: Msg) -> Message { Message::from(msg) }

pub fn update(app: &mut App, msg: Msg) -> Task<Message> {
    let t = app.tree_mut();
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
                return sessions::open(app, id);
            }
        }
        Msg::Fork(i) => {
            if let Some((session, node)) = turn(t, i) { return sessions::branch::fork_at(app, &session, node) }
        }
        Msg::Rewind(i) => {
            if let Some((session, node)) = turn(t, i) { return sessions::rewind(app, &SessionId::from(session.as_str()), node) }
        }
    }
    Task::none()
}

pub fn changed(app: &mut App, change: &Change) -> Task<Message> {
    match change {
        Change::Activated(_) | Change::Closed(_) => refresh(app),
        Change::Loaded(id) if app.sessions().is_delegated(id.as_str()) => refresh(app),
        Change::Loaded(id) | Change::TurnStarted { session: id, .. } if app.sessions().is_active(id.as_str()) => refresh(app),
        Change::Patch(id, patch) if app.sessions().is_active(id.as_str()) && matches!(patch.op, omgui_core::Op::Remove) => refresh(app),
        _ => Task::none(),
    }
}

pub fn turns_read(app: &mut App) -> Task<Message> {
    app.tree_mut().loading = false;
    refresh(app)
}

pub fn refresh(app: &mut App) -> Task<Message> {
    let Some(current) = app.sessions().active.as_ref().map(ToString::to_string) else {
        app.tree_mut().set_family(Vec::new(), "");
        return Task::none();
    };
    let s = &app.sessions();
    let mut links: HashMap<&str, (Option<&str>, Option<u64>)> = s.stored.iter().map(|(id, row)| (id.as_str(), (row.parent.as_deref(), row.forked_at))).collect();
    for (id, session) in s.open.iter().filter(|(_, session)| session.is_local()) {
        let root = session.dom.root();
        let forked_at = root.and_then(|r| r.int_attr(attr::FORKED_AT)).and_then(|seq| u64::try_from(seq).ok());
        links.insert(id.as_str(), (root.and_then(|r| r.str_attr(attr::PARENT_SESSION)), forked_at));
    }
    let mut top = current.as_str();
    let mut seen = HashSet::from([top]);
    while let Some(parent) = links.get(top).and_then(|l| l.0) {
        if !links.contains_key(parent) || !seen.insert(parent) { break }
        top = parent;
    }
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (id, link) in &links {
        if let Some(parent) = link.0 { children.entry(parent).or_default().push(id) }
    }
    let (mut family, mut queue, mut visited) = (Vec::new(), vec![top], HashSet::new());
    while let Some(id) = queue.pop() {
        if visited.insert(id) {
            family.push(id);
            queue.extend(children.get(id).into_iter().flatten().copied());
        }
    }
    let mut missing = Vec::new();
    let infos = family.iter().map(|&id| {
        let (parent, forked_at) = links.get(id).copied().unwrap_or_default();
        let turns = if id == current || children.contains_key(id) {
            let read = match s.get(id).filter(|session| session.is_local()) {
                Some(open) => open.turns.as_ref().map(|seqs| seqs.iter().filter(|(n, _)| open.dom.contains(*n)).map(|&(n, seq)| (n, seq, omgui_contracts_base::session::turn_prompt(&open.dom, n).unwrap_or_default())).collect()),
                None => s.stored.get(id).and_then(|row| row.turns.clone()),
            };
            read.unwrap_or_else(|| {
                missing.push(SessionId::from(id));
                Vec::new()
            })
        } else {
            Vec::new()
        };
        let title = s.summary(id).map(|summary| summary.title.clone()).unwrap_or_default();
        let harness = s.harness_model(id).0.map(str::to_owned);
        let delegated = s.is_delegated(id);
        Info { id: id.to_owned(), parent: parent.map(str::to_owned), forked_at, title, harness, delegated, turns }
    }).collect();
    app.tree_mut().set_family(infos, &current);
    if missing.is_empty() || app.tree().loading { return Task::none() }
    app.tree_mut().loading = true;
    sessions::read_turns(app, missing)
}

impl State {
    fn set_family(&mut self, sessions: Vec<Info>, current: &str) {
        let n = sessions.len();
        let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(n);
        for (i, s) in sessions.iter().enumerate() {
            by_id.entry(&s.id).or_insert(i);
        }
        let declared: Vec<_> = sessions.iter().map(|s| s.parent.as_deref().and_then(|p| by_id.get(p).copied())).collect();
        let parent: Vec<_> = (0..n).map(|i| if (0..=n).try_fold(i, |at, _| declared[at]).is_some() { None } else { declared[i] }).collect();
        let mut children = vec![Vec::new(); n];
        (0..n).for_each(|i| if let Some(p) = parent[i] { children[p].push(i) });
        children.iter_mut().for_each(|l| l.sort_by_key(|&c| (!sessions[c].delegated, sessions[c].forked_at.unwrap_or(0), &sessions[c].id)));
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

fn emit(sessions: &[Info], children: &[Vec<usize>], current: Option<usize>, session: usize, depth: u16, out: &mut Vec<(u16, Slot)>) {
    out.push((depth, Slot::Session(session)));
    let branches = &children[session];
    let (delegated, forks) = branches.split_at(branches.partition_point(|&c| sessions[c].delegated));
    for &child in delegated { emit(sessions, children, current, child, depth + 1, out); }
    let turns = &sessions[session].turns;
    let point = |c: usize| {
        let at = sessions[c].forked_at.unwrap_or(0);
        match turns.partition_point(|t| t.1 <= at) {
            0 => (None, at),
            after => (Some(after - 1), turns[after - 1].1),
        }
    };
    let mut groups = forks.chunk_by(|&a, &b| point(a) == point(b)).map(|run| (point(run[0]), run)).peekable();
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
    let t = &app.tree();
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
                let chevron = match (t.layout.get(i + 1).is_some_and(|&(d, _)| d > depth), t.collapsed.contains(&info.id)) {
                    (false, _) => space().width(indent).into(),
                    (true, true) => icon_button(Icon::ChevronRight, "Expand", Some(own(Msg::Toggle(i)))),
                    (true, false) => icon_button(Icon::ChevronDown, "Collapse", Some(own(Msg::Toggle(i)))),
                };
                let mut name = plain(if info.title.is_empty() { &info.id } else { &info.title }, T::Body);
                if current { name = name.font(iced::Font { weight: iced::font::Weight::Bold, ..tokens().font(T::Body) }) }
                if t.on_path[s] {
                    name = name.color(tokens().color(C::Accent));
                }
                let harness = info.harness.as_deref().map(|id| badge(app.services.harnesses.label(id), Tone::Muted));
                row![lead, chevron, pick(name), harness, (!current).then(|| action("Open", Msg::Open(i)))].spacing(sp(Sp::Xs)).align_y(Center).into()
            }
            Slot::ForkPoint { session, seq, turn } => {
                let line = turn.map_or_else(|| format!("at #{seq}"), |turn| t.family[session].turns[turn].2.clone());
                row![lead, muted(Icon::GitCompare, ts(T::Caption)), container(label(line, T::Label, Tone::Muted).wrapping(Wrapping::None)).width(Fill).clip(true)].spacing(sp(Sp::S)).align_y(Center).into()
            }
            Slot::Turn { session, turn } => {
                row![lead, pick(plain(&t.family[session].turns[turn].2, T::Body)), action("Rewind", Msg::Rewind(i)), action("Fork", Msg::Fork(i))].spacing(sp(Sp::Xs)).align_y(Center).into()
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
        Info { id: id.into(), parent: parent.map(|(p, _)| p.into()), forked_at: parent.map(|(_, at)| at), title: String::new(), harness: None, delegated: false, turns }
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
    fn delegated_children_appear_directly_under_the_parent_session() {
        let parent = info("parent", None, &[(10, 1, "first")]);
        let mut child = info("child", Some(("parent", 0)), &[]);
        child.delegated = true;
        let fork = info("fork", Some(("parent", 1)), &[]);
        let mut state = State::default();
        state.set_family(vec![parent, child, fork], "parent");
        assert_eq!(outline(&state), ["S parent*", "  S child", "  T first", "  F first", "    S fork"]);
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
