//! Reusable non-UI projection for the Session tree tile.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeTurn {
    pub node_id: u64,
    pub seq: u64,
    pub prompt: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TreeSessionInfo {
    pub id: String,
    pub parent: Option<String>,
    pub forked_at: Option<u64>,
    pub title: String,
    pub harness: Option<String>,
    pub delegated: bool,
    pub turns: Vec<TreeTurn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeSlot {
    Session(usize),
    ForkPoint { session: usize, seq: u64, turn: Option<usize> },
    Turn { session: usize, turn: usize },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TreeLayout {
    pub family: Vec<TreeSessionInfo>,
    pub current: Option<usize>,
    pub on_path: Vec<bool>,
    pub layout: Vec<(u16, TreeSlot)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionTreeRowKind {
    Session,
    ForkPoint,
    Turn,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTreeRow {
    pub row_id: String,
    pub kind: SessionTreeRowKind,
    pub depth: u16,
    pub session_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    pub delegated: bool,
    pub is_current: bool,
    pub on_path: bool,
    pub has_children: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_node_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTreeSnapshot {
    pub current_id: String,
    pub rows: Vec<SessionTreeRow>,
}

/// Walk up parent links from `current` (breaking cycles) to the root, then return
/// the connected family IDs and the subset of IDs that have at least one child.
pub fn collect_family_ids(
    links: &HashMap<&str, (Option<&str>, Option<u64>)>,
    current: &str,
) -> (Vec<String>, HashSet<String>) {
    let mut top = current;
    let mut seen = HashSet::from([top]);
    while let Some(parent) = links.get(top).and_then(|link| link.0) {
        if !links.contains_key(parent) || !seen.insert(parent) {
            break;
        }
        top = parent;
    }
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (&id, link) in links {
        if let Some(parent) = link.0 {
            children.entry(parent).or_default().push(id);
        }
    }
    let mut family = Vec::new();
    let mut queue = vec![top];
    let mut visited = HashSet::new();
    while let Some(id) = queue.pop() {
        if visited.insert(id) {
            family.push(id.to_owned());
            queue.extend(children.get(id).into_iter().flatten().copied());
        }
    }
    let parents_with_children = family
        .iter()
        .filter(|id| children.contains_key(id.as_str()))
        .cloned()
        .collect();
    (family, parents_with_children)
}

pub fn build_tree_layout(sessions: Vec<TreeSessionInfo>, current: &str) -> TreeLayout {
    let n = sessions.len();
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (i, s) in sessions.iter().enumerate() {
        by_id.entry(&s.id).or_insert(i);
    }
    let declared: Vec<_> = sessions
        .iter()
        .map(|s| s.parent.as_deref().and_then(|p| by_id.get(p).copied()))
        .collect();
    let parent: Vec<_> = (0..n)
        .map(|i| {
            if (0..=n).try_fold(i, |at, _| declared[at]).is_some() {
                None
            } else {
                declared[i]
            }
        })
        .collect();
    let mut children = vec![Vec::new(); n];
    for (i, p) in parent.iter().enumerate() {
        if let Some(p) = *p {
            children[p].push(i);
        }
    }
    for list in &mut children {
        list.sort_by_key(|&c| (!sessions[c].delegated, sessions[c].forked_at.unwrap_or(0), &sessions[c].id));
    }
    let current = by_id.get(current).copied();
    let mut on_path = vec![false; n];
    std::iter::successors(current, |&i| parent[i]).for_each(|i| on_path[i] = true);
    let mut layout = Vec::with_capacity(n);
    for (i, p) in parent.iter().enumerate() {
        if p.is_none() {
            emit(&sessions, &children, current, i, 0, &mut layout);
        }
    }
    TreeLayout { family: sessions, current, on_path, layout }
}

fn emit(
    sessions: &[TreeSessionInfo],
    children: &[Vec<usize>],
    current: Option<usize>,
    session: usize,
    depth: u16,
    out: &mut Vec<(u16, TreeSlot)>,
) {
    out.push((depth, TreeSlot::Session(session)));
    let branches = &children[session];
    let (delegated, forks) = branches.split_at(branches.partition_point(|&c| sessions[c].delegated));
    for &child in delegated {
        emit(sessions, children, current, child, depth + 1, out);
    }
    let turns = &sessions[session].turns;
    let point = |c: usize| {
        let at = sessions[c].forked_at.unwrap_or(0);
        match turns.partition_point(|t| t.seq <= at) {
            0 => (None, at),
            after => (Some(after - 1), turns[after - 1].seq),
        }
    };
    let mut groups = forks
        .chunk_by(|&a, &b| point(a) == point(b))
        .map(|run| (point(run[0]), run))
        .peekable();
    let group = |((turn, seq), run): ((Option<usize>, u64), &[usize]), out: &mut Vec<(u16, TreeSlot)>| {
        out.push((depth + 1, TreeSlot::ForkPoint { session, seq, turn }));
        for &c in run {
            emit(sessions, children, current, c, depth + 2, out);
        }
    };
    if current != Some(session) {
        groups.for_each(|g| group(g, out));
        return;
    }
    while let Some(g) = groups.next_if(|g| g.0.0.is_none()) {
        group(g, out);
    }
    for turn in 0..turns.len() {
        out.push((depth + 1, TreeSlot::Turn { session, turn }));
        if let Some(g) = groups.next_if(|g| g.0.0 == Some(turn)) {
            group(g, out);
        }
    }
}

pub fn project_session_tree(
    sessions: Vec<TreeSessionInfo>,
    current: &str,
    harness_label: impl Fn(&str) -> String,
) -> SessionTreeSnapshot {
    let tree = build_tree_layout(sessions, current);
    let rows = tree
        .layout
        .iter()
        .enumerate()
        .map(|(i, &(depth, slot))| match slot {
            TreeSlot::Session(s) => {
                let info = &tree.family[s];
                let has_children = tree.layout.get(i + 1).is_some_and(|&(d, _)| d > depth);
                SessionTreeRow {
                    row_id: format!("session:{}", info.id),
                    kind: SessionTreeRowKind::Session,
                    depth,
                    session_id: info.id.clone(),
                    label: if info.title.is_empty() {
                        info.id.clone()
                    } else {
                        info.title.clone()
                    },
                    harness: info.harness.as_deref().map(&harness_label),
                    delegated: info.delegated,
                    is_current: tree.current == Some(s),
                    on_path: tree.on_path[s],
                    has_children,
                    turn_node_id: None,
                    seq: None,
                }
            }
            TreeSlot::ForkPoint { session, seq, turn } => {
                let info = &tree.family[session];
                let label = turn.map_or_else(
                    || format!("at #{seq}"),
                    |turn| info.turns[turn].prompt.clone(),
                );
                SessionTreeRow {
                    row_id: format!("fork:{}:{seq}", info.id),
                    kind: SessionTreeRowKind::ForkPoint,
                    depth,
                    session_id: info.id.clone(),
                    label,
                    harness: None,
                    delegated: false,
                    is_current: false,
                    on_path: false,
                    has_children: true,
                    turn_node_id: turn.map(|t| info.turns[t].node_id),
                    seq: Some(seq),
                }
            }
            TreeSlot::Turn { session, turn } => {
                let info = &tree.family[session];
                let t = &info.turns[turn];
                SessionTreeRow {
                    row_id: format!("turn:{}:{}", info.id, t.node_id),
                    kind: SessionTreeRowKind::Turn,
                    depth,
                    session_id: info.id.clone(),
                    label: t.prompt.clone(),
                    harness: None,
                    delegated: false,
                    is_current: false,
                    on_path: false,
                    has_children: false,
                    turn_node_id: Some(t.node_id),
                    seq: Some(t.seq),
                }
            }
        })
        .collect();
    SessionTreeSnapshot {
        current_id: current.to_owned(),
        rows,
    }
}

#[cfg(test)]
mod tests;
