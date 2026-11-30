//! Protobuf wire format of patches and DOMs, shared by the journal and peers. Field numbers are frozen.

use loa_core::{Attrs, ElementKind, NodeId};
use loa_util::error::{Errc, Error, Result};

/// An attribute value. Exactly one variant is set.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Value { #[prost(oneof = "value::Kind", tags = "1, 2, 3, 4, 5, 6")] pub kind: Option<value::Kind> }

pub mod value {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Kind {
        #[prost(bool, tag = "1")] Bool(bool),
        #[prost(sint64, tag = "2")] Int(i64),
        #[prost(double, tag = "3")] Float(f64),
        #[prost(string, tag = "4")] Str(String),
        #[prost(bytes = "vec", tag = "5")] Bytes(Vec<u8>),
        #[prost(message, tag = "6")] List(super::ValueList),
    }
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct ValueList { #[prost(message, repeated, tag = "1")] pub items: Vec<Value> }

/// One named attribute; attribute maps travel sorted by name.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Attr {
    #[prost(string, tag = "1")] pub name: String,
    #[prost(message, optional, tag = "2")] pub value: Option<Value>,
}

/// A committed patch.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Patch {
    #[prost(uint64, tag = "1")] pub seq: u64,
    #[prost(uint64, tag = "2")] pub node: u64,
    #[prost(int64, tag = "3")] pub ts: i64,
    #[prost(message, optional, tag = "4")] pub op: Option<Op>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Op { #[prost(oneof = "op::Kind", tags = "1, 2, 3, 4")] pub kind: Option<op::Kind> }

pub mod op {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Kind {
        #[prost(message, tag = "1")] Insert(super::Insert),
        #[prost(message, tag = "2")] Set(super::Set),
        #[prost(message, tag = "3")] Append(super::Append),
        #[prost(message, tag = "4")] Remove(super::Remove),
    }
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Insert {
    #[prost(uint64, tag = "1")] pub parent: u64,
    #[prost(uint32, optional, tag = "2")] pub index: Option<u32>,
    #[prost(string, tag = "3")] pub kind: String,
    #[prost(message, repeated, tag = "4")] pub attrs: Vec<Attr>,
    #[prost(string, tag = "5")] pub text: String,
}

/// An absent value clears the attribute.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Set {
    #[prost(string, tag = "1")] pub name: String,
    #[prost(message, optional, tag = "2")] pub value: Option<Value>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Append { #[prost(string, tag = "1")] pub text: String }

#[derive(Clone, PartialEq, prost::Message)]
pub struct Remove {}

#[derive(Clone, PartialEq, prost::Message)]
pub struct Node {
    #[prost(uint64, tag = "1")] pub id: u64,
    #[prost(string, tag = "2")] pub kind: String,
    #[prost(uint64, tag = "3")] pub parent: u64,
    #[prost(uint64, repeated, tag = "4")] pub children: Vec<u64>,
    #[prost(message, repeated, tag = "5")] pub attrs: Vec<Attr>,
    #[prost(string, tag = "6")] pub text: String,
}

/// A whole DOM: every node, the next free id and the last applied sequence.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Dom {
    #[prost(uint64, tag = "1")] pub seq: u64,
    #[prost(uint64, tag = "2")] pub next_id: u64,
    #[prost(message, repeated, tag = "3")] pub nodes: Vec<Node>,
}

impl From<&loa_core::Value> for Value {
    fn from(v: &loa_core::Value) -> Self {
        use loa_core::Value as V;
        let kind = match v {
            V::Bool(b) => value::Kind::Bool(*b),
            V::Int(i) => value::Kind::Int(*i),
            V::Float(f) => value::Kind::Float(*f),
            V::Str(s) => value::Kind::Str(s.clone()),
            V::Bytes(b) => value::Kind::Bytes(b.clone()),
            V::List(items) => value::Kind::List(ValueList { items: items.iter().map(Value::from).collect() }),
        };
        Value { kind: Some(kind) }
    }
}

fn attrs_to_proto(attrs: &Attrs) -> Vec<Attr> {
    attrs.iter().map(|(name, value)| Attr { name: name.clone(), value: Some(value.into()) }).collect()
}

impl From<&loa_core::Patch> for Patch {
    fn from(p: &loa_core::Patch) -> Self {
        use loa_core::Op as O;
        let kind = match &p.op {
            O::Insert { parent, index, kind, attrs, text } => op::Kind::Insert(Insert {
                parent: parent.0,
                index: *index,
                kind: kind.as_str().to_owned(),
                attrs: attrs_to_proto(attrs),
                text: text.clone(),
            }),
            O::Set { name, value } => op::Kind::Set(Set { name: name.clone(), value: value.as_ref().map(Value::from) }),
            O::Append { text } => op::Kind::Append(Append { text: text.clone() }),
            O::Remove => op::Kind::Remove(Remove {}),
        };
        Patch { seq: p.seq, node: p.node.0, ts: p.ts, op: Some(Op { kind: Some(kind) }) }
    }
}

impl From<&loa_core::Dom> for Dom {
    fn from(d: &loa_core::Dom) -> Self {
        let node = |n: &loa_core::Node| Node {
            id: n.id.0,
            kind: n.kind.as_str().to_owned(),
            parent: n.parent.0,
            children: n.children.iter().map(|c| c.0).collect(),
            attrs: attrs_to_proto(&n.attrs),
            text: n.text.clone(),
        };
        Dom { seq: d.seq(), next_id: d.next_id().0, nodes: d.iter().map(node).collect() }
    }
}

fn parse_error(msg: String) -> Error { Error::new(Errc::Parse, msg) }

impl TryFrom<Value> for loa_core::Value {
    type Error = Error;

    fn try_from(v: Value) -> Result<Self> {
        use loa_core::Value as V;
        Ok(match v.kind.ok_or_else(|| parse_error("a value has no variant".into()))? {
            value::Kind::Bool(b) => V::Bool(b),
            value::Kind::Int(i) => V::Int(i),
            value::Kind::Float(f) => V::Float(f),
            value::Kind::Str(s) => V::Str(s),
            value::Kind::Bytes(b) => V::Bytes(b),
            value::Kind::List(list) => V::List(list.items.into_iter().map(V::try_from).collect::<Result<_>>()?),
        })
    }
}

fn kind_from_proto(kind: String) -> Result<ElementKind> {
    ElementKind::parse(&kind).ok_or_else(|| parse_error(format!("unknown element kind {kind:?}")))
}

fn attrs_from_proto(attrs: Vec<Attr>) -> Result<Attrs> {
    let mut out = Attrs::new();
    for attr in attrs {
        let value = attr.value.ok_or_else(|| parse_error("a value has no variant".into()))?.try_into()?;
        if out.contains_key(&attr.name) {
            return Err(parse_error(format!("attribute {:?} appears twice", attr.name)));
        }
        out.insert(attr.name, value);
    }
    Ok(out)
}

impl TryFrom<Patch> for loa_core::Patch {
    type Error = Error;

    fn try_from(p: Patch) -> Result<Self> {
        use loa_core::Op as O;
        let kind = p.op.and_then(|op| op.kind).ok_or_else(|| parse_error(format!("patch {} has no op", p.seq)))?;
        let op = match kind {
            op::Kind::Insert(i) => O::Insert {
                parent: NodeId(i.parent),
                index: i.index,
                kind: kind_from_proto(i.kind)?,
                attrs: attrs_from_proto(i.attrs)?,
                text: i.text,
            },
            op::Kind::Set(s) => O::Set { name: s.name, value: s.value.map(TryInto::try_into).transpose()? },
            op::Kind::Append(a) => O::Append { text: a.text },
            op::Kind::Remove(Remove {}) => O::Remove,
        };
        Ok(loa_core::Patch { seq: p.seq, node: NodeId(p.node), ts: p.ts, op })
    }
}

impl TryFrom<Dom> for loa_core::Dom {
    type Error = Error;

    fn try_from(d: Dom) -> Result<Self> {
        let node = |n: Node| -> Result<loa_core::Node> {
            let (id, parent, children) = (NodeId(n.id), NodeId(n.parent), n.children.into_iter().map(NodeId).collect());
            Ok(loa_core::Node { id, kind: kind_from_proto(n.kind)?, parent, children, attrs: attrs_from_proto(n.attrs)?, text: n.text })
        };
        loa_core::Dom::from_parts(d.nodes.into_iter().map(node).collect::<Result<Vec<_>>>()?, NodeId(d.next_id), d.seq)
    }
}

/// Decodes message `M` and converts it to `T`, e.g. a [`Patch`] to a `loa_core::Patch`.
pub(crate) fn decode<M: prost::Message + Default + TryInto<T, Error = Error>, T>(bytes: &[u8]) -> Result<T> {
    M::decode(bytes).map_err(|e| parse_error(e.to_string()))?.try_into()
}
