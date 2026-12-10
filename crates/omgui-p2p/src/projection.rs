use crate::protocol;
use omgui_contracts_base::session::{is_opencode_record, shared_text};
use omgui_bus::{Journal, Store};
use omgui_core::{Attrs, Dom, Draft, ElementKind, NodeId, Op, Patch, Value, attr, schema::{TEXT, is_shared_field}};
use omgui_trust::Action;
use omgui_util::error::{Errc, Result};
use std::collections::{HashMap, HashSet};

pub(crate) type Access<'a> = &'a dyn Fn(&Dom, Action, Option<NodeId>) -> bool;

pub(crate) struct Projection {
    project_call_links: bool,
    source: Dom,
    visible: Dom,
    ids: HashMap<NodeId, NodeId>,
    // Source-space referrers, including visible records waiting for a future Call.
    referrers: HashMap<NodeId, HashSet<NodeId>>,
}

impl Projection {
    pub fn source_node(&self, visible: NodeId) -> Option<NodeId> { self.ids.iter().find(|(_, v)| **v == visible).map(|(s, _)| *s) }

    pub fn source_draft(&self, draft: Draft) -> Option<Draft> {
        let source = |visible: NodeId| self.source_node(visible);
        Some(match draft {
            Draft::Insert { parent, index, kind, mut attrs, text } => {
                if has_call_reference(kind) && let Some(reference) = attrs.get_mut(attr::CALL) {
                    *reference = source(call_id(reference)?)?.into();
                }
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
            Draft::Set { node, name, mut value } => {
                if name == attr::CALL && has_call_reference(self.visible.get(node)?.kind) && let Some(reference) = &mut value {
                    *reference = source(call_id(reference)?)?.into();
                }
                Draft::Set { node: source(node)?, name, value }
            }
            Draft::Append { node, text } => Draft::Append { node: source(node)?, text },
            Draft::Remove { node } => Draft::Remove { node: source(node)? },
        })
    }

    pub fn seeded(source: &Dom, access: Access<'_>, project_call_links: bool) -> Result<(Self, Vec<Patch>)> {
        let mut projection = Self { project_call_links, source: source.clone(), visible: Dom::new(), ids: HashMap::new(), referrers: HashMap::new() };
        let whole = access(source, Action::View, None);
        let mut patches = Vec::new();
        let mut forward_calls = Vec::new();
        let ts = source.root().and_then(|root| root.int_attr(attr::CREATED)).unwrap_or_default();
        for node in source.iter() {
            let draft = if node.kind == ElementKind::Session {
                Draft::Insert { parent: NodeId::DOCUMENT, index: None, kind: node.kind, attrs: projection.visible_attrs(node.kind, &node.attrs, Some(whole), access, Some(node.id)), text: String::new() }
            } else {
                let Some(&parent) = projection.ids.get(&node.parent) else { continue };
                if !access(source, Action::View, Some(node.id)) {
                    continue;
                }
                Draft::Insert { parent, index: None, kind: node.kind, attrs: projection.visible_attrs(node.kind, &node.attrs, None, access, Some(node.id)), text: shared_text(node.kind, &node.attrs, &node.text).into() }
            };
            let patch = projection.visible.commit(draft, ts)?;
            if project_call_links && let Some(call) = reference_target(node) {
                projection.referrers.entry(call).or_default().insert(node.id);
                if !projection.ids.contains_key(&call) { forward_calls.push((patch.node, call)); }
            }
            projection.ids.insert(node.id, patch.node);
            patches.push(patch);
        }
        for (node, call) in forward_calls {
            if let Some(visible) = projection.visible_call(call, access) {
                patches.push(projection.visible.commit(Draft::set(node, attr::CALL, visible), ts)?);
            }
        }
        Ok((projection, patches))
    }

    pub fn accept(&mut self, source_patch: &Patch, access: Access<'_>) -> Result<Vec<Patch>> {
        let removing = matches!(source_patch.op, Op::Remove);
        let removed_ids: HashSet<NodeId> = if removing { self.source.descendants(source_patch.node).map(|node| node.id).collect() } else { HashSet::new() };
        let remove_allowed = removing && access(&self.source, Action::View, Some(source_patch.node));
        let mut patches = Vec::new();
        // Clear surviving links before removing their target, so observers never see a dangling link.
        let mut clear = Vec::new();
        for target in &removed_ids {
            if let Some(refs) = self.referrers.get(target) {
                for id in refs {
                    if !removed_ids.contains(id) && let Some(node) = self.ids.get(id).and_then(|id| self.visible.get(*id))
                        && node.attr(attr::CALL).is_some()
                    {
                        clear.push(node.id);
                    }
                }
            }
        }
        clear.sort_unstable();
        for node in clear {
            patches.push(self.visible.commit(Draft::Set { node, name: attr::CALL.into(), value: None }, source_patch.ts)?);
        }
        let setting_call = matches!(&source_patch.op, Op::Set { name, .. } if name == attr::CALL);
        if setting_call { self.forget_reference(source_patch.node); }
        for &id in &removed_ids { self.forget_reference(id); }
        self.source.apply(source_patch)?;
        let old_visible = self.ids.contains_key(&source_patch.node);
        let allowed = remove_allowed || access(&self.source, Action::View, Some(source_patch.node));
        let source = self.source.get(source_patch.node);
        let root_access = source.filter(|n| n.kind == ElementKind::Session).map(|_| access(&self.source, Action::View, None));
        let draft = match &source_patch.op {
            Op::Insert { kind: ElementKind::Session, attrs, .. } => Draft::Insert {
                parent: NodeId::DOCUMENT,
                index: None,
                kind: ElementKind::Session,
                attrs: self.visible_attrs(ElementKind::Session, attrs, Some(access(&self.source, Action::View, None)), access, Some(source_patch.node)),
                text: String::new(),
            },
            Op::Insert { parent, kind, attrs, text, .. } if allowed => {
                let Some(&visible_parent) = self.ids.get(parent) else { return Ok(patches) };
                let preceding = self.source.children(*parent).take_while(|child| child.id != source_patch.node).filter(|child| self.ids.contains_key(&child.id)).count();
                Draft::Insert { parent: visible_parent, index: Some(preceding as u32), kind: *kind, attrs: self.visible_attrs(*kind, attrs, None, access, Some(source_patch.node)), text: shared_text(*kind, attrs, text).into() }
            }
            Op::Set { name, .. } if name == TEXT && allowed && old_visible && root_access.is_none() => {
                let node = source.expect("updated node");
                Draft::set_text(self.ids[&node.id], shared_text(node.kind, &node.attrs, &node.text))
            }
            Op::Set { name, value } if old_visible && (root_access.is_some() || allowed) && source.is_some_and(|n| is_shared_field(n.kind, name, root_access.unwrap_or_default())) => {
                if name == attr::SESSION && source.is_some_and(|n| self.hides_legacy_session(n.id)) {
                    return Ok(patches);
                }
                let value = if name == attr::CALL && source.is_some_and(|n| has_call_reference(n.kind)) {
                    value.as_ref().and_then(call_id).and_then(|call| self.visible_call(call, access)).map(Into::into)
                } else {
                    value.clone()
                };
                Draft::Set { node: self.ids[&source_patch.node], name: name.clone(), value }
            }
            Op::Append { .. } if allowed && old_visible && source.is_some_and(|n| is_opencode_record(n.kind, &n.attrs)) => {
                let node = source.expect("appended node");
                Draft::set_text(self.ids[&node.id], shared_text(node.kind, &node.attrs, &node.text))
            }
            Op::Append { text } if allowed && old_visible => Draft::append(self.ids[&source_patch.node], text),
            Op::Remove if old_visible => {
                let node = self.ids[&source_patch.node];
                removed_ids.iter().for_each(|id| drop(self.ids.remove(id)));
                Draft::Remove { node }
            }
            _ => return Ok(patches),
        };
        let patch = self.visible.commit(draft, source_patch.ts)?;
        if matches!(source_patch.op, Op::Insert { .. }) {
            self.ids.insert(source_patch.node, patch.node);
        }
        if self.project_call_links && (setting_call || matches!(source_patch.op, Op::Insert { .. }))
            && let Some(call) = source.and_then(reference_target)
        {
            self.referrers.entry(call).or_default().insert(source_patch.node);
        }
        patches.push(patch);
        if matches!(source_patch.op, Op::Insert { kind: ElementKind::Call, .. })
            && let Some(refs) = self.referrers.get(&source_patch.node)
            && let Some(target) = self.visible_call(source_patch.node, access)
        {
            let mut links: Vec<_> = refs.iter().filter(|id| access(&self.source, Action::View, Some(**id)))
                .filter_map(|id| self.ids.get(id).copied()).collect();
            links.sort_unstable();
            for node in links {
                patches.push(self.visible.commit(Draft::set(node, attr::CALL, target), source_patch.ts)?);
            }
        }
        Ok(patches)
    }

    fn forget_reference(&mut self, id: NodeId) {
        if let Some(call) = self.source.get(id).and_then(reference_target)
            && let Some(refs) = self.referrers.get_mut(&call)
        {
            refs.remove(&id);
            if refs.is_empty() { self.referrers.remove(&call); }
        }
    }

    fn visible_call(&self, call: NodeId, access: Access<'_>) -> Option<NodeId> {
        // A single-patch subscriber cannot clear a cross-node attribute and remove its target in one update.
        // Omit these optional links from its entire projection, including seeds and subsequent Set operations.
        if !self.project_call_links { return None; }
        let visible = *self.ids.get(&call)?;
        viewable_call(&self.source, call, access).then_some(visible)
    }

    fn visible_attrs(&self, kind: ElementKind, attrs: &Attrs, root: Option<bool>, access: Access<'_>, node: Option<NodeId>) -> Attrs {
        let mut visible: Attrs = attrs.iter().filter(|(name, _)| is_shared_field(kind, name, root.unwrap_or_default())).filter_map(|(name, value)| {
            let value = if name == attr::CALL && has_call_reference(kind) { self.visible_call(call_id(value)?, access)?.into() } else { value.clone() };
            Some((name.clone(), value))
        }).collect();
        if node.is_some_and(|id| self.hides_legacy_session(id)) {
            visible.remove(attr::SESSION);
        }
        visible
    }

    /// A legacy session reference on a job names a local transcript. Only
    /// nondelegated subagent jobs inside omp sessions carry such paths; hide
    /// them everywhere a peer could read them while keeping delegated links
    /// and other job fields public.
    fn hides_legacy_session(&self, node: NodeId) -> bool {
        let Some(node) = self.source.get(node) else { return false };
        if node.kind != ElementKind::Job || node.str_attr(attr::KIND) != Some("subagent") { return false; }
        if node.attr(attr::DELEGATED_ACCESS).is_some() { return false; }
        self.source.ancestors(node.id).find(|n| n.kind == ElementKind::Session)
            .and_then(|session| session.str_attr(attr::HARNESS)) == Some("omp")
    }
}

fn reference_target(node: &omgui_core::Node) -> Option<NodeId> {
    if !has_call_reference(node.kind) { return None; }
    node.attr(attr::CALL).and_then(call_id)
}

pub(crate) fn can_link_call(dom: &Dom, draft: &Draft, access: Access<'_>) -> bool {
    let value = match draft {
        Draft::Insert { kind, attrs, .. } if has_call_reference(*kind) => attrs.get(attr::CALL),
        Draft::Set { node, name, value } if name == attr::CALL && dom.get(*node).is_some_and(|n| has_call_reference(n.kind)) => value.as_ref(),
        _ => None,
    };
    value.is_none_or(|value| call_id(value).is_some_and(|id| viewable_call(dom, id, access)))
}

fn viewable_call(dom: &Dom, id: NodeId, access: Access<'_>) -> bool {
    dom.get(id).is_some_and(|node| node.kind == ElementKind::Call) && access(dom, Action::View, Some(id))
}

fn has_call_reference(kind: ElementKind) -> bool { matches!(kind, ElementKind::Job | ElementKind::Decision) }

fn call_id(value: &Value) -> Option<NodeId> {
    Some(NodeId(u64::try_from(value.as_int()?).ok()?))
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
mod tests;
