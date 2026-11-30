//! Owner-ordered patch sharing: a peer sees an independently numbered projection of the owner's
//! journal, never the patches its grant hides.

use crate::protocol;
use loa_bus::{Journal, Store};
use loa_core::{Dom, Draft, ElementKind, NodeId, Op, Patch, Value, attr};
use loa_trust::Action;
use loa_util::error::{Errc, Result};
use std::collections::HashMap;

/// Whether the peer may take `action` on the session in the DOM, or on the node in it.
pub(crate) type Access<'a> = &'a dyn Fn(&Dom, Action, Option<NodeId>) -> bool;

/// Filters the source journal in order, from a [`Projection::seeded`] start.
pub(crate) struct Projection {
    source: Dom,
    visible: Dom,
    ids: HashMap<NodeId, NodeId>,
}

impl Projection {
    /// The owner's id of the node the peer sees as `visible`.
    pub fn source_node(&self, visible: NodeId) -> Option<NodeId> { self.ids.iter().find(|(_, v)| **v == visible).map(|(s, _)| *s) }

    /// A draft against the visible DOM in the owner's ids; `None` when it names a hidden node.
    pub fn source_draft(&self, draft: Draft) -> Option<Draft> {
        let source = |visible: NodeId| self.source_node(visible);
        Some(match draft {
            Draft::Insert { parent, index, kind, attrs, text } => {
                let parent_source = source(parent)?;
                // The peer counts only the children it sees: place the node after the source child it would follow.
                let index = match index {
                    None => None,
                    Some(0) => Some(0),
                    Some(i) => {
                        let source_prev = source(*self.visible.get(parent)?.children.get(i as usize - 1)?)?;
                        let position = self.source.get(parent_source)?.children.iter().position(|c| *c == source_prev)?;
                        Some(u32::try_from(position + 1).ok()?)
                    }
                };
                Draft::Insert { parent: parent_source, index, kind, attrs, text }
            }
            Draft::Set { node, name, value } => Draft::Set { node: source(node)?, name, value },
            Draft::Append { node, text } => Draft::Append { node: source(node)?, text },
            Draft::Remove { node } => Draft::Remove { node: source(node)? },
        })
    }

    /// A projection of the owner's current DOM and the patches that build the peer's view.
    pub fn seeded(source: &Dom, access: Access<'_>) -> Result<(Self, Vec<Patch>)> {
        let mut projection = Self { source: source.clone(), visible: Dom::new(), ids: HashMap::new() };
        let whole = access(source, Action::View, None);
        let mut patches = Vec::new();
        let ts = source.root().and_then(|root| root.int_attr(attr::CREATED)).unwrap_or_default();
        for node in source.iter() {
            let draft = if node.kind == ElementKind::Session {
                Draft::Insert { parent: NodeId::DOCUMENT, index: None, kind: node.kind, attrs: root_attrs(&node.attrs, whole), text: String::new() }
            } else {
                let Some(&parent) = projection.ids.get(&node.parent) else { continue };
                if !access(source, Action::View, Some(node.id)) {
                    continue;
                }
                Draft::Insert { parent, index: None, kind: node.kind, attrs: node.attrs.clone(), text: node.text.clone() }
            };
            let patch = projection.visible.commit(draft, ts)?;
            projection.ids.insert(node.id, patch.node);
            patches.push(patch);
        }
        Ok((projection, patches))
    }

    /// What a source patch changed in the projection, if anything.
    pub fn accept(&mut self, source_patch: &Patch, access: Access<'_>) -> Result<Option<Patch>> {
        let removing = matches!(source_patch.op, Op::Remove);
        let removed_ids: Vec<NodeId> = if removing { self.source.descendants(source_patch.node).map(|node| node.id).collect() } else { Vec::new() };
        let remove_allowed = removing && access(&self.source, Action::View, Some(source_patch.node));
        self.source.apply(source_patch)?;
        let old_visible = self.ids.contains_key(&source_patch.node);
        let allowed = remove_allowed || access(&self.source, Action::View, Some(source_patch.node));
        let is_root = self.source.root().is_some_and(|root| root.id == source_patch.node);
        let draft = match &source_patch.op {
            // A turn-only grant must not reveal project paths, digest, context or root extension data.
            Op::Insert { kind: ElementKind::Session, attrs, .. } => Draft::Insert {
                parent: NodeId::DOCUMENT,
                index: None,
                kind: ElementKind::Session,
                attrs: root_attrs(attrs, access(&self.source, Action::View, None)),
                text: String::new(),
            },
            Op::Insert { parent, kind, attrs, text, .. } if allowed => {
                let Some(&visible_parent) = self.ids.get(parent) else { return Ok(None) };
                let preceding = self.source.children(*parent).take_while(|child| child.id != source_patch.node).filter(|child| self.ids.contains_key(&child.id)).count();
                Draft::Insert { parent: visible_parent, index: Some(preceding as u32), kind: *kind, attrs: attrs.clone(), text: text.clone() }
            }
            Op::Set { name, value } if old_visible && is_root && root_attr_visible(name, access(&self.source, Action::View, None)) => {
                Draft::Set { node: self.ids[&source_patch.node], name: name.clone(), value: value.clone() }
            }
            Op::Set { name, value } if allowed && old_visible && !is_root => Draft::Set { node: self.ids[&source_patch.node], name: name.clone(), value: value.clone() },
            Op::Append { text } if allowed && old_visible => Draft::Append { node: self.ids[&source_patch.node], text: text.clone() },
            Op::Remove if old_visible => {
                let node = self.ids[&source_patch.node];
                removed_ids.iter().for_each(|id| drop(self.ids.remove(id)));
                Draft::Remove { node }
            }
            _ => return Ok(None),
        };
        let patch = self.visible.commit(draft, source_patch.ts)?;
        if matches!(source_patch.op, Op::Insert { .. }) {
            self.ids.insert(source_patch.node, patch.node);
        }
        Ok(Some(patch))
    }
}

/// Root attributes a peer sees: provenance always, the title with a whole-session grant.
fn root_attr_visible(name: &str, whole_session: bool) -> bool {
    matches!(name, attr::ID | attr::SCHEMA | attr::HARNESS | attr::NODE | attr::CREATED) || (whole_session && name == attr::TITLE)
}

fn root_attrs<'a, M: FromIterator<(String, Value)>>(attrs: impl IntoIterator<Item = (&'a String, &'a Value)>, whole: bool) -> M {
    attrs.into_iter().filter(|(name, _)| root_attr_visible(name, whole)).map(|(name, value)| (name.clone(), value.clone())).collect()
}

/// Copies mirrored `patches` into a new journal this node owns, re-rooted as a fork.
pub(crate) fn fork(store: &Store, patches: &[Patch], new_id: &str, local_node: &str) -> Result<Journal> {
    let built: Result<Journal> = (|| {
        let journal = store.create(new_id)?;
        let mut dom = Dom::new();
        for patch in patches {
            dom.apply(patch)?;
            journal.append(patch)?;
        }
        let root = dom.root().ok_or_else(|| protocol("the session has no root"))?;
        let (root, source) = (root.id, root.str_attr(attr::ID).unwrap_or_default().to_owned());
        let at = i64::try_from(dom.seq()).unwrap_or(i64::MAX);
        let ts = loa_core::now_ms();
        for draft in [
            Draft::set(root, attr::ID, new_id),
            Draft::set(root, attr::PARENT_SESSION, source.as_str()),
            Draft::set(root, attr::FORKED_AT, Value::Int(at)),
            Draft::set(root, attr::NODE, local_node),
        ] {
            let patch = dom.commit(draft, ts)?;
            journal.append_applied(&patch, &dom)?;
        }
        journal.write_snapshot(&dom)?;
        journal.sync()?;
        Ok(journal)
    })();
    // Leave no half made session behind; a store that refuses the id leaves nothing to delete.
    if let Err(error) = &built
        && !matches!(error.code, Errc::AlreadyExists | Errc::InvalidArgument)
    {
        let _ = store.delete(new_id);
    }
    built
}
