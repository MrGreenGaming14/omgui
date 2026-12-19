use omgui_core_api::NodeId;
use crate::schema::{ElementKind, TEXT};
use crate::value::{IntoAttrs, Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Attrs = BTreeMap<String, Value>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Patch {
    pub seq: u64,
    pub node: NodeId,
    pub ts: i64,
    pub op: Op,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Op {
    Insert { parent: NodeId, index: Option<u32>, kind: ElementKind, attrs: Attrs, text: String },
    Set { name: String, value: Option<Value> },
    Append { text: String },
    Remove,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Draft {
    Insert { parent: NodeId, index: Option<u32>, kind: ElementKind, attrs: Attrs, text: String },
    Set { node: NodeId, name: String, value: Option<Value> },
    Append { node: NodeId, text: String },
    Remove { node: NodeId },
}

impl Draft {
    pub fn insert(parent: NodeId, kind: ElementKind, attrs: impl IntoAttrs, text: impl Into<String>) -> Self {
        Draft::Insert { parent, index: None, kind, attrs: attrs.into_attrs(), text: text.into() }
    }

    pub fn set(node: NodeId, name: impl Into<String>, value: impl Into<Value>) -> Self {
        Draft::Set { node, name: name.into(), value: Some(value.into()) }
    }

    pub fn clear(node: NodeId, name: impl Into<String>) -> Self {
        Draft::Set { node, name: name.into(), value: None }
    }

    pub fn set_text(node: NodeId, text: impl Into<String>) -> Self {
        Self::set(node, TEXT, text.into())
    }

    pub fn append(node: NodeId, text: impl Into<String>) -> Self {
        Draft::Append { node, text: text.into() }
    }

    pub fn remove(node: NodeId) -> Self {
        Draft::Remove { node }
    }
}
