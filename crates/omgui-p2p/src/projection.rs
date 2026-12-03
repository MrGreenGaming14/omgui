use crate::protocol;
use omgui_bus::{Journal, Store};
use omgui_core::{Attrs, Dom, Draft, ElementKind, NodeId, Op, Patch, attr, schema::is_host_only_attr};
use omgui_trust::Action;
use omgui_util::error::{Errc, Result};
use std::collections::HashMap;

pub(crate) type Access<'a> = &'a dyn Fn(&Dom, Action, Option<NodeId>) -> bool;

pub(crate) struct Projection {
    source: Dom,
    visible: Dom,
    ids: HashMap<NodeId, NodeId>,
}

impl Projection {
    pub fn source_node(&self, visible: NodeId) -> Option<NodeId> { self.ids.iter().find(|(_, v)| **v == visible).map(|(s, _)| *s) }

    pub fn source_draft(&self, draft: Draft) -> Option<Draft> {
        let source = |visible: NodeId| self.source_node(visible);
        Some(match draft {
            Draft::Insert { parent, index, kind, attrs, text } => {
                let parent_source = source(parent)?;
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

    pub fn seeded(source: &Dom, access: Access<'_>) -> Result<(Self, Vec<Patch>)> {
        let mut projection = Self { source: source.clone(), visible: Dom::new(), ids: HashMap::new() };
        let whole = access(source, Action::View, None);
        let mut patches = Vec::new();
        let ts = source.root().and_then(|root| root.int_attr(attr::CREATED)).unwrap_or_default();
        for node in source.iter() {
            let draft = if node.kind == ElementKind::Session {
                Draft::Insert { parent: NodeId::DOCUMENT, index: None, kind: node.kind, attrs: visible_attrs(&node.attrs, Some(whole)), text: String::new() }
            } else {
                let Some(&parent) = projection.ids.get(&node.parent) else { continue };
                if !access(source, Action::View, Some(node.id)) {
                    continue;
                }
                Draft::Insert { parent, index: None, kind: node.kind, attrs: visible_attrs(&node.attrs, None), text: node.text.clone() }
            };
            let patch = projection.visible.commit(draft, ts)?;
            projection.ids.insert(node.id, patch.node);
            patches.push(patch);
        }
        Ok((projection, patches))
    }

    pub fn accept(&mut self, source_patch: &Patch, access: Access<'_>) -> Result<Option<Patch>> {
        let removing = matches!(source_patch.op, Op::Remove);
        let removed_ids: Vec<NodeId> = if removing { self.source.descendants(source_patch.node).map(|node| node.id).collect() } else { Vec::new() };
        let remove_allowed = removing && access(&self.source, Action::View, Some(source_patch.node));
        self.source.apply(source_patch)?;
        let old_visible = self.ids.contains_key(&source_patch.node);
        let allowed = remove_allowed || access(&self.source, Action::View, Some(source_patch.node));
        let is_root = self.source.root().is_some_and(|root| root.id == source_patch.node);
        let draft = match &source_patch.op {
            Op::Insert { kind: ElementKind::Session, attrs, .. } => Draft::Insert {
                parent: NodeId::DOCUMENT,
                index: None,
                kind: ElementKind::Session,
                attrs: visible_attrs(attrs, Some(access(&self.source, Action::View, None))),
                text: String::new(),
            },
            Op::Insert { parent, kind, attrs, text, .. } if allowed => {
                let Some(&visible_parent) = self.ids.get(parent) else { return Ok(None) };
                let preceding = self.source.children(*parent).take_while(|child| child.id != source_patch.node).filter(|child| self.ids.contains_key(&child.id)).count();
                Draft::Insert { parent: visible_parent, index: Some(preceding as u32), kind: *kind, attrs: visible_attrs(attrs, None), text: text.clone() }
            }
            Op::Set { name, value } if old_visible && (is_root || allowed) && attr_visible(name, is_root.then(|| access(&self.source, Action::View, None))) => {
                Draft::Set { node: self.ids[&source_patch.node], name: name.clone(), value: value.clone() }
            }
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

fn attr_visible(name: &str, root: Option<bool>) -> bool {
    match root {
        Some(whole) => matches!(name, attr::ID | attr::SCHEMA | attr::HARNESS | attr::NODE | attr::CREATED) || (whole && name == attr::TITLE),
        None => !is_host_only_attr(name),
    }
}

fn visible_attrs(attrs: &Attrs, root: Option<bool>) -> Attrs {
    attrs.iter().filter(|(name, _)| attr_visible(name, root)).map(|(name, value)| (name.clone(), value.clone())).collect()
}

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
        let ts = omgui_util::time::now_ms();
        for draft in omgui_bus::lineage(root, new_id, &source, dom.seq()).into_iter().chain([Draft::set(root, attr::NODE, local_node)]) {
            let patch = dom.commit(draft, ts)?;
            journal.append_applied(&patch, &dom)?;
        }
        journal.write_snapshot(&dom)?;
        journal.sync()?;
        Ok(journal)
    })();
    if let Err(error) = &built
        && !matches!(error.code, Errc::AlreadyExists | Errc::InvalidArgument)
    {
        let _ = store.delete(new_id);
    }
    built
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_contracts::harness::{DraftAttachments, Prompt};
    use omgui_core::Value;

    #[test]
    fn editor_files_stay_out_of_seed_and_live_patches_and_older_peer_replicas() {
        let mut source = Dom::new();
        let root_attrs = [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "omp".into()), (attr::CREATED, Value::Int(1))];
        let root = source.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, root_attrs, ""), 1).unwrap();
        let files = DraftAttachments { mentions: vec!["notes.md".into()], images: [(1, "fixture.png".into())].into() };
        let prompt = Prompt { text: "@notes.md [Image #1]".into(), editor_files: files.clone(), ..Default::default() };
        let message = || prompt.journal_message(root.node, [(attr::ROLE, "user"), ("x-shared", "tag")]).unwrap();
        let first = source.commit(message(), 2).unwrap();
        let (mut projection, seed) = Projection::seeded(&source, &|_, _, _| true).unwrap();
        let second = source.commit(message(), 3).unwrap();
        let public = projection.accept(&second, &|_, _, _| true).unwrap().unwrap();
        for patch in [seed.last().unwrap(), &public] {
            let Op::Insert { attrs, text, .. } = &patch.op else { panic!("expected a message") };
            assert!(!attrs.contains_key(attr::EDITOR_FILES));
            assert_eq!(attrs.get("x-shared"), Some(&Value::from("tag")));
            assert_eq!(text, &prompt.text);
        }
        assert_eq!(DraftAttachments::from_message(source.get(first.node).unwrap()).unwrap(), files);
        let marker = source.commit(Draft::set(root.node, attr::PENDING_REWIND, "pending fixture"), 4).unwrap();
        let update = source.commit(Draft::set(second.node, attr::EDITOR_FILES, "updated fixture"), 5).unwrap();
        for patch in [&marker, &update] {
            assert!(projection.accept(patch, &|_, _, _| true).unwrap().is_none());
        }

        // Decode the unfiltered frames an older owner would send before the
        // recorder persists them. A following public update must still apply.
        let append = source.commit(Draft::append(second.node, " done"), 6).unwrap();
        let received = [&root, &first, &second, &marker, &update, &append].into_iter().map(Into::into).collect();
        let mut replica = Dom::new();
        for patch in crate::wire::patches(received).unwrap() { replica.apply(&patch).unwrap(); }
        assert!(replica.iter().all(|node| node.attrs.keys().all(|name| !is_host_only_attr(name))));
        assert_eq!(replica.get(second.node).unwrap().text, format!("{} done", prompt.text));
    }
}
