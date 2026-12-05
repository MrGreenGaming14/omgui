use crate::patch::{Attrs, Draft, Op, Patch};
use crate::schema::{self, ElementKind, TEXT};
use crate::value::Value;
use omgui_util::error::{Errc, Result, fail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct NodeId(pub u64);

impl NodeId {
    pub const DOCUMENT: NodeId = NodeId(0);
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { self.0.fmt(f) }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub kind: ElementKind,
    pub parent: NodeId,
    pub children: Vec<NodeId>,
    pub attrs: Attrs,
    pub text: String,
    /// When the node was inserted: its insert patch's timestamp in Unix ms (0 when unknown).
    #[serde(default)]
    pub created: i64,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&Value> { self.attrs.get(name) }
    pub fn str_attr(&self, name: &str) -> Option<&str> { self.attr(name)?.as_str() }
    pub fn int_attr(&self, name: &str) -> Option<i64> { self.attr(name)?.as_int() }
    pub fn bool_attr(&self, name: &str) -> Option<bool> { self.attr(name)?.as_bool() }

    pub fn is_waiting_decision(&self) -> bool {
        self.kind == ElementKind::Decision && self.str_attr(schema::attr::STATUS) == Some(schema::DecisionStatus::Waiting.as_str())
    }

    pub fn is_waiting_approval(&self) -> bool {
        self.is_waiting_decision() && self.str_attr(schema::attr::KIND) == Some(schema::DecisionKind::Approval.as_str())
    }

    pub fn is_user_message(&self) -> bool {
        self.kind == ElementKind::Message && self.str_attr(schema::attr::ROLE) == Some(schema::Role::User.as_str())
    }

    pub fn is_thinking(&self) -> bool {
        self.kind == ElementKind::Message && self.str_attr(schema::attr::KIND) == Some(schema::MessageKind::Thinking.as_str())
    }

    pub fn is_open_turn(&self) -> bool {
        self.kind == ElementKind::Turn
            && matches!(self.str_attr(schema::attr::STATUS).and_then(schema::TurnStatus::parse), Some(schema::TurnStatus::Running | schema::TurnStatus::Waiting))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dom {
    nodes: HashMap<NodeId, Node>,
    root: Option<NodeId>,
    last_id: u64,
    seq: u64,
}

impl Dom {
    pub fn new() -> Self { Self::default() }

    pub fn from_parts(nodes: impl IntoIterator<Item = Node>, next_id: NodeId, seq: u64) -> Result<Self> {
        let corrupt = |msg: String| fail(Errc::Corrupt, msg);
        let mut map = HashMap::new();
        for node in nodes {
            let id = node.id;
            if map.insert(id, node).is_some() {
                return corrupt(format!("node {id} appears twice"));
            }
        }
        let mut roots = map.values().filter(|n| n.parent == NodeId::DOCUMENT);
        let root = roots.next().map(|n| n.id);
        let extra = roots.count();
        if extra > 0 || (root.is_none() && !map.is_empty()) {
            return corrupt(format!("expected one root, found {}", extra + usize::from(root.is_some())));
        }
        let mut seen = std::collections::HashSet::with_capacity(map.len());
        let mut stack: Vec<NodeId> = root.into_iter().collect();
        seen.extend(root);
        while let Some(parent) = stack.pop() {
            for child in &map[&parent].children {
                if !(map.get(child).is_some_and(|n| n.parent == parent) && seen.insert(*child)) {
                    return corrupt(format!("node {parent} lists child {child}, which is missing, listed twice or names another parent"));
                }
                stack.push(*child);
            }
        }
        if let Some(lost) = map.keys().find(|id| !seen.contains(id)) {
            return corrupt(format!("node {lost} can't be reached from the root"));
        }
        let max = map.keys().copied().max().unwrap_or(NodeId::DOCUMENT);
        if next_id <= max {
            return corrupt(format!("next id {next_id} isn't above node {max}"));
        }
        Ok(Self { nodes: map, root, last_id: next_id.0 - 1, seq })
    }

    pub fn seq(&self) -> u64 { self.seq }
    pub fn next_id(&self) -> NodeId { NodeId(self.last_id + 1) }
    pub fn root(&self) -> Option<&Node> { self.get(self.root?) }
    pub fn get(&self, id: NodeId) -> Option<&Node> { self.nodes.get(&id) }
    pub fn contains(&self, id: NodeId) -> bool { self.nodes.contains_key(&id) }
    pub fn len(&self) -> usize { self.nodes.len() }
    pub fn is_empty(&self) -> bool { self.nodes.is_empty() }

    pub fn children(&self, id: NodeId) -> impl Iterator<Item = &Node> {
        let ids = self.get(id).map_or(&[][..], |n| &n.children);
        ids.iter().filter_map(|c| self.get(*c))
    }

    pub fn children_of_kind(&self, id: NodeId, kind: ElementKind) -> impl Iterator<Item = &Node> {
        self.children(id).filter(move |n| n.kind == kind)
    }

    pub fn descendants(&self, id: NodeId) -> impl Iterator<Item = &Node> {
        let mut stack: Vec<NodeId> = self.get(id).map(|n| n.id).into_iter().collect();
        std::iter::from_fn(move || {
            let node = self.get(stack.pop()?)?;
            stack.extend(node.children.iter().rev());
            Some(node)
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = &Node> {
        self.root.into_iter().flat_map(|root| self.descendants(root))
    }

    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = &Node> {
        let mut next = self.get(id).map(|n| n.parent);
        std::iter::from_fn(move || {
            let node = self.get(next?)?;
            next = Some(node.parent);
            Some(node)
        })
    }

    pub fn prepare(&self, draft: Draft, ts: i64) -> Patch {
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

    pub fn commit(&mut self, draft: Draft, ts: i64) -> Result<Patch> {
        let patch = self.prepare(draft, ts);
        self.apply(&patch)?;
        Ok(patch)
    }

    pub fn apply(&mut self, patch: &Patch) -> Result<()> {
        self.check(patch)?;
        self.mutate(patch);
        Ok(())
    }

    pub fn check(&self, patch: &Patch) -> Result<()> {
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
                let parent_kind = if *parent == NodeId::DOCUMENT {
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

    fn mutate(&mut self, patch: &Patch) {
        let id = patch.node;
        match &patch.op {
            Op::Insert { parent, index, kind, attrs, text } => {
                match self.nodes.get_mut(parent) {
                    Some(node) => node.children.insert(index.map_or(node.children.len(), |i| i as usize), id),
                    None => self.root = Some(id),
                }
                let (kind, parent, attrs, text) = (*kind, *parent, attrs.clone(), text.clone());
                self.nodes.insert(id, Node { id, kind, parent, children: Vec::new(), attrs, text, created: patch.ts });
                self.last_id = id.0;
            }
            Op::Set { name, value } => {
                let node = self.nodes.get_mut(&id).expect("checked");
                match (name.as_str(), value) {
                    (TEXT, Some(Value::Str(text))) => node.text.clone_from(text),
                    (TEXT, _) => node.text.clear(),
                    (_, Some(value)) => drop(node.attrs.insert(name.clone(), value.clone())),
                    (_, None) => drop(node.attrs.remove(name)),
                }
            }
            Op::Append { text } => self.nodes.get_mut(&id).expect("checked").text.push_str(text),
            Op::Remove => {
                let parent = self.nodes[&id].parent;
                let doomed: Vec<NodeId> = self.descendants(id).map(|n| n.id).collect();
                for gone in doomed {
                    self.nodes.remove(&gone);
                }
                match self.nodes.get_mut(&parent) {
                    Some(node) => node.children.retain(|c| *c != id),
                    None => self.root = None,
                }
            }
        }
        self.seq = patch.seq;
    }
}
