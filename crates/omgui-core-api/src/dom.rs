use crate::{Attrs, ElementKind, NodeId, Value, schema};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub kind: ElementKind,
    pub parent: NodeId,
    pub children: Vec<NodeId>,
    pub attrs: Attrs,
    pub text: String,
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
        self.is_waiting_decision() && self.str_attr(schema::attr::KIND) == Some(crate::DecisionKind::Approval.into())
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
pub struct ActivityIndex {
    pub open_turns: usize,
    pub running_shells: usize,
    pub waiting: Vec<NodeId>,
}

/// A session snapshot. Use `omgui_core::DomEdit` to update the tree and its activity index together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dom {
    pub nodes: HashMap<NodeId, Node>,
    pub root: Option<NodeId>,
    pub last_id: u64,
    pub seq: u64,
    pub activity: ActivityIndex,
}

impl Dom {
    pub fn new() -> Self { Self::default() }

    pub fn seq(&self) -> u64 { self.seq }
    pub fn next_id(&self) -> NodeId { NodeId(self.last_id + 1) }
    pub fn root(&self) -> Option<&Node> { self.get(self.root?) }
    pub fn get(&self, id: NodeId) -> Option<&Node> { self.nodes.get(&id) }
    pub fn contains(&self, id: NodeId) -> bool { self.nodes.contains_key(&id) }
    pub fn len(&self) -> usize { self.nodes.len() }
    pub fn is_empty(&self) -> bool { self.nodes.is_empty() }
    pub fn has_open_turn(&self) -> bool { self.activity.open_turns != 0 }
    pub fn has_running_shell(&self) -> bool { self.activity.running_shells != 0 }

    pub fn waiting_decisions(&self) -> impl ExactSizeIterator<Item = &Node> {
        self.activity.waiting.iter().map(|id| &self.nodes[id])
    }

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
}
