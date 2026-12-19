use crate::{fail, schema};
use omgui_core_api::{Dom, Draft, ElementKind, Node, NodeId, Op, Patch, Value, JobKind, JobStatus, attr, dom::ActivityIndex, schema::TEXT};
use omgui_util_api::error::{Errc, Result};
use std::collections::HashMap;

/// Validated snapshot construction and single-writer patch application.
pub trait DomEdit: Sized {
    fn from_parts(nodes: impl IntoIterator<Item = Node>, next_id: NodeId, seq: u64) -> Result<Self>;
    fn prepare(&self, draft: Draft, ts: i64) -> Patch;
    fn commit(&mut self, draft: Draft, ts: i64) -> Result<Patch>;
    fn apply(&mut self, patch: &Patch) -> Result<()>;
    fn check(&self, patch: &Patch) -> Result<()>;
}

impl DomEdit for Dom {
    fn from_parts(nodes: impl IntoIterator<Item = Node>, next_id: NodeId, seq: u64) -> Result<Self> {
        let corrupt = |msg: String| fail(Errc::Corrupt, msg);
        let mut map = HashMap::new();
        for node in nodes {
            let id = node.id;
            if map.insert(id, node).is_some() {
                return corrupt(format!("node {id} appears twice"));
            }
        }
        let mut roots = map.values().filter(|n| n.parent == omgui_core_api::DOCUMENT);
        let root = roots.next().map(|n| n.id);
        let extra = roots.count();
        if extra > 0 || (root.is_none() && !map.is_empty()) {
            return corrupt(format!("expected one root, found {}", extra + usize::from(root.is_some())));
        }
        let mut seen = std::collections::HashSet::with_capacity(map.len());
        let mut stack: Vec<NodeId> = root.into_iter().collect();
        let mut activity = ActivityIndex::default();
        seen.extend(root);
        while let Some(parent) = stack.pop() {
            let node = &map[&parent];
            add(&mut activity, parent, activity_of(node, root));
            for child in node.children.iter().rev() {
                if !(map.get(child).is_some_and(|n| n.parent == parent) && seen.insert(*child)) {
                    return corrupt(format!("node {parent} lists child {child}, which is missing, listed twice or names another parent"));
                }
                stack.push(*child);
            }
        }
        if let Some(lost) = map.keys().find(|id| !seen.contains(id)) {
            return corrupt(format!("node {lost} can't be reached from the root"));
        }
        let max = map.keys().copied().max().unwrap_or(omgui_core_api::DOCUMENT);
        if next_id <= max {
            return corrupt(format!("next id {next_id} isn't above node {max}"));
        }
        Ok(Self { nodes: map, root, last_id: next_id.0 - 1, seq, activity })
    }

    fn prepare(&self, draft: Draft, ts: i64) -> Patch {
        let (node, op) = match draft {
            Draft::Insert { parent, index, kind, attrs, text } => {
                (self.next_id(), Op::Insert { parent, index, kind, attrs, text })
            }
            Draft::Set { node, name, value } => (node, Op::Set { name, value }),
            Draft::Append { node, text } => (node, Op::Append { text }),
            Draft::Remove { node } => (node, Op::Remove),
        };
        Patch { seq: self.seq + 1, node, ts, op }
    }

    fn commit(&mut self, draft: Draft, ts: i64) -> Result<Patch> {
        let patch = self.prepare(draft, ts);
        self.apply(&patch)?;
        Ok(patch)
    }

    fn apply(&mut self, patch: &Patch) -> Result<()> {
        self.check(patch)?;
        mutate(self, patch);
        Ok(())
    }

    fn check(&self, patch: &Patch) -> Result<()> {
        if patch.seq != self.seq + 1 {
            return fail(Errc::Conflict, format!("patch seq {} applied to a DOM that expects {}", patch.seq, self.seq + 1));
        }
        let id = patch.node;
        let node = |id| match self.get(id) {
            Some(node) => Ok(node),
            None => fail(Errc::NotFound, format!("node {id} doesn't exist")),
        };
        match &patch.op {
            Op::Insert { parent, index, kind, attrs, .. } => {
                if id.0 <= self.last_id {
                    return fail(Errc::Conflict, format!("node id {id} was used before, the next free id is {}", self.next_id()));
                }
                let parent_kind = if *parent == omgui_core_api::DOCUMENT {
                    if self.root.is_some() {
                        return fail(Errc::AlreadyExists, "the document already has a root");
                    }
                    None
                } else {
                    let p = node(*parent)?;
                    if let Some(index) = *index
                        && index as usize > p.children.len()
                    {
                        let len = p.children.len();
                        return fail(Errc::InvalidArgument, format!("index {index} is past the {len} children of node {parent}"));
                    }
                    Some(p.kind)
                };
                schema::validate_insert(parent_kind, *kind, attrs.iter().map(|(k, v)| (k.as_str(), v)))
            }
            Op::Set { name, value } => schema::validate_set(node(id)?.kind, name, value.as_ref()),
            Op::Append { .. } | Op::Remove => node(id).map(drop),
        }
    }
}

fn activity_of(node: &Node, root: Option<NodeId>) -> Activity {
    match node.kind {
        ElementKind::Turn if node.is_open_turn() => Activity::OpenTurn,
        ElementKind::Decision if node.is_waiting_decision() => Activity::Waiting,
        ElementKind::Job if Some(node.parent) == root
            && node.str_attr(attr::KIND) == Some(JobKind::Shell.as_str())
            && node.str_attr(attr::STATUS) == Some(JobStatus::Running.as_str()) => Activity::RunningShell,
        _ => Activity::None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Activity { None, OpenTurn, RunningShell, Waiting }

fn add(index: &mut ActivityIndex, id: NodeId, activity: Activity) {
    match activity {
        Activity::OpenTurn => index.open_turns += 1,
        Activity::RunningShell => index.running_shells += 1,
        Activity::Waiting => index.waiting.push(id),
        Activity::None => {}
    }
}

fn remove(index: &mut ActivityIndex, id: NodeId, activity: Activity) {
    match activity {
        Activity::OpenTurn => index.open_turns -= 1,
        Activity::RunningShell => index.running_shells -= 1,
        Activity::Waiting => index.waiting.retain(|&other| other != id),
        Activity::None => {}
    }
}

fn add_activity(dom: &mut Dom, id: NodeId, activity: Activity) {
    if activity == Activity::Waiting && !dom.activity.waiting.is_empty()
        && dom.root().and_then(|root| root.children.last()) != Some(&id)
    {
        let index = dom.iter().take_while(|node| node.id != id).filter(|node| node.is_waiting_decision()).count();
        dom.activity.waiting.insert(index, id);
    } else {
        add(&mut dom.activity, id, activity);
    }
}

fn mutate(dom: &mut Dom, patch: &Patch) {
    let id = patch.node;
    match &patch.op {
        Op::Insert { parent, index, kind, attrs, text } => {
            match dom.nodes.get_mut(parent) {
                Some(node) => node.children.insert(index.map_or(node.children.len(), |i| i as usize), id),
                None => dom.root = Some(id),
            }
            let (kind, parent, attrs, text) = (*kind, *parent, attrs.clone(), text.clone());
            let node = Node { id, kind, parent, children: Vec::new(), attrs, text, created: patch.ts };
            let activity = activity_of(&node, dom.root);
            dom.nodes.insert(id, node);
            add_activity(dom, id, activity);
            dom.last_id = id.0;
        }
        Op::Set { name, value } => {
            let node = dom.nodes.get_mut(&id).expect("checked");
            let previous = matches!(name.as_str(), attr::STATUS | attr::KIND).then(|| activity_of(node, dom.root));
            match (name.as_str(), value) {
                (TEXT, Some(Value::Str(text))) => node.text.clone_from(text),
                (TEXT, _) => node.text.clear(),
                (_, Some(value)) => drop(node.attrs.insert(name.clone(), value.clone())),
                (_, None) => drop(node.attrs.remove(name)),
            }
            if let Some(previous) = previous {
                let current = activity_of(node, dom.root);
                if current != previous {
                    remove(&mut dom.activity, id, previous);
                    add_activity(dom, id, current);
                }
            }
        }
        Op::Append { text } => dom.nodes.get_mut(&id).expect("checked").text.push_str(text),
        Op::Remove => {
            let parent = dom.nodes[&id].parent;
            let doomed: Vec<NodeId> = dom.descendants(id).map(|n| n.id).collect();
            for gone in doomed {
                let node = dom.nodes.remove(&gone).expect("descendant");
                remove(&mut dom.activity, gone, activity_of(&node, dom.root));
            }
            match dom.nodes.get_mut(&parent) {
                Some(node) => node.children.retain(|c| *c != id),
                None => dom.root = None,
            }
        }
    }
    dom.seq = patch.seq;
}
