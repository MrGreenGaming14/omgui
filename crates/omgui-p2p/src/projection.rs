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
mod tests {
    use super::*;
    use omgui_contracts_harness::{DraftAttachments, Prompt};
    use omgui_core::{Value, schema::is_host_only_field};

    fn accepted(projection: &mut Projection, patch: &Patch, access: Access<'_>) -> Option<Patch> {
        let mut patches = projection.accept(patch, access).unwrap();
        assert!(patches.len() <= 1);
        patches.pop()
    }

    #[test]
    fn job_call_references_follow_visible_node_numbers() {
        use ElementKind as K;
        let mut source = Dom::new();
        let attrs = [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "omp".into()), (attr::CREATED, Value::Int(1))];
        let root = source.commit(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, ""), 1).unwrap().node;
        let turn = source.commit(Draft::insert(root, K::Turn, Attrs::new(), ""), 1).unwrap().node;
        let mut add_call = || source.commit(Draft::insert(turn, K::Call, [(attr::TOOL, "bash")], ""), 1).unwrap().node;
        let hidden = add_call();
        let call = add_call();
        let access = |_: &Dom, _: Action, node: Option<NodeId>| node != Some(hidden);
        let (mut live, _) = Projection::seeded(&source, &access, true).unwrap();
        let job = source.commit(Draft::Insert { parent: turn, index: Some(0), kind: K::Job,
            attrs: [(attr::KIND.into(), Value::from("shell")), (attr::CALL.into(), call.into())].into_iter().collect(),
            text: String::new() }, 1).unwrap();
        accepted(&mut live, &job, &access).unwrap();
        let (seed, _) = Projection::seeded(&source, &access, true).unwrap();
        for projection in [&live, &seed] {
            let visible_call = projection.ids[&call];
            let visible_job = projection.ids[&job.node];
            assert_eq!(projection.visible.get(visible_job).unwrap().attr(attr::CALL), Some(&visible_call.into()));
            assert_eq!(projection.source_draft(Draft::set(visible_job, attr::CALL, visible_call)), Some(Draft::set(job.node, attr::CALL, call)));
        }
        let update = source.commit(Draft::set(job.node, attr::CALL, hidden), 2).unwrap();
        accepted(&mut live, &update, &access).unwrap();
        assert!(live.visible.get(live.ids[&job.node]).unwrap().attr(attr::CALL).is_none());
        let (seed, _) = Projection::seeded(&source, &access, true).unwrap();
        assert!(seed.visible.get(seed.ids[&job.node]).unwrap().attr(attr::CALL).is_none());
    }

    #[test]
    fn peer_forks_keep_todo_series_through_seed_live_updates_and_rewind() {
        use omgui_core::ElementKind as K;
        let mut source = Dom::new();
        let attrs = [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "claude-code".into()), (attr::CREATED, Value::Int(1))];
        let root = source.commit(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, ""), 1).unwrap().node;
        let hidden = source.commit(Draft::insert(root, K::Todo, [(attr::ID, "private-task")], "private"), 2).unwrap().node;
        let a = source.commit(Draft::insert(root, K::Turn, [(attr::STATUS, "done")], ""), 3).unwrap().node;
        let first = source.commit(Draft::insert(a, K::Todo, [(attr::TODO_SERIES, "series"), (attr::STATE, "pending")], "First"), 4).unwrap().node;
        source.commit(Draft::insert(a, K::Todo, [(attr::STATE, "pending")], "Unrelated"), 5).unwrap();
        let access = |_: &Dom, _: Action, node: Option<NodeId>| node != Some(hidden);
        let (mut live, mut patches) = Projection::seeded(&source, &access, true).unwrap();
        let b = source.commit(Draft::insert(root, K::Turn, [(attr::STATUS, "done")], ""), 6).unwrap();
        patches.push(accepted(&mut live, &b, &access).unwrap());
        let revision = source.commit(Draft::insert(b.node, K::Todo, [(attr::TODO_SERIES, "series"), (attr::STATE, "done")], "Renamed"), 7).unwrap();
        patches.push(accepted(&mut live, &revision, &access).unwrap());
        let (_, seed) = Projection::seeded(&source, &access, true).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path(), omgui_bus::JournalOptions::default()).unwrap();
        for (name, history) in [("live", patches), ("seed", seed)] {
            let journal = fork(&store, &history, name, "peer").unwrap();
            let mut view = journal.load().unwrap();
            assert!(view.iter().all(|node| node.str_attr(attr::ID) != Some("private-task")));
            assert_eq!(view.get(first).unwrap().text, "Unrelated"); // Node numbers changed in the peer fork.
            let series = |view: &Dom| view.iter().filter(|n| n.str_attr(attr::TODO_SERIES) == Some("series"))
                .map(|n| (n.text.clone(), n.str_attr(attr::STATE).unwrap().to_owned())).collect::<Vec<_>>();
            assert_eq!(series(&view), [("First".into(), "pending".into()), ("Renamed".into(), "done".into())]);
            let last_turn = view.children_of_kind(view.root().unwrap().id, K::Turn).last().unwrap().id;
            view.commit(Draft::remove(last_turn), 8).unwrap();
            assert_eq!(series(&view), [("First".into(), "pending".into())]);
            assert!(view.get(first).unwrap().str_attr(attr::TODO_SERIES).is_none());
        }
    }

    #[test]
    fn projected_opencode_fork_exports_the_shared_conversation() {
        use omgui_core::MemorySink;
        use omgui_harness::{kit::NativeCodec, opencode::OpenCodeNative};
        use serde_json::Value as Json;
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../omgui-harness/fixtures/opencode/native.json");
        let sink = MemorySink::new();
        OpenCodeNative::import(&fixture, &sink).unwrap();
        let (_, seed) = Projection::seeded(&sink.dom(), &|_, _, _| true, true).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path(), omgui_bus::JournalOptions::default()).unwrap();
        let mut dom = fork(&store, &seed, "fork", "peer").unwrap().load().unwrap();
        let turn = dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap().id;
        dom.commit(Draft::insert(turn, ElementKind::Ext, [(attr::HARNESS, "other"), (attr::TYPE, "message")], "other extension"), 200).unwrap();
        let path = temp.path().join("export.json");
        OpenCodeNative::export(&dom, &path).unwrap();
        let file: Json = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let messages = file["messages"].as_array().unwrap();
        let roles: Vec<_> = messages.iter().map(|m| m["info"]["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        let parts: Vec<_> = messages.iter().flat_map(|m| m["parts"].as_array().unwrap()).collect();
        assert_eq!(parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>(), ["hi", "thinking", "done", "more"]);
        assert!(parts.iter().any(|p| p.pointer("/state/output").and_then(Json::as_str) == Some("ok")));
        assert!(parts.iter().all(|p| matches!(p["type"].as_str(), Some("text" | "reasoning" | "tool"))));
        assert!(parts.iter().all(|p| p["id"].as_str().is_some_and(|id| id.starts_with("prt_"))));
    }

    #[test]
    fn legacy_native_file_parts_and_checkpoints_are_private_on_seed_updates_and_receipt() {
        use omgui_core::schema::native_attr;
        let mut source = Dom::new();
        let attrs = [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "opencode".into()), (attr::CREATED, Value::Int(1))];
        let root = source.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, attrs, ""), 1).unwrap();
        let private = r#"{"type":"file","url":"file:///owner/private-item"}"#;
        let file = source.commit(Draft::insert(root.node, ElementKind::Ext, [(attr::HARNESS,"opencode"), (attr::TYPE,"part"), ("x-part","private-part")], private), 2).unwrap();
        let message = source.commit(Draft::insert(root.node, ElementKind::Ext, [
            (attr::HARNESS,"opencode"), (attr::TYPE,"message"), ("x-message","private-message"),
        ], r#"{"parentID":"private-parent"}"#), 2).unwrap();
        let (mut projection, seed) = Projection::seeded(&source, &|_, _, _| true, true).unwrap();
        let update = source.commit(Draft::set_text(file.node, private), 3).unwrap();
        let lineage = source.commit(Draft::set(root.node, native_attr::CLAUDE_FORK, "private-lineage"), 4).unwrap();
        let metadata = source.commit(Draft::set(message.node, "x-oc", r#"{"attachments":[{"url":"file:///private-path"}]}"#), 5).unwrap();
        let changed = source.commit(Draft::set_text(message.node, r#"{"parentID":"private-updated"}"#), 6).unwrap();
        let mut view = Dom::new();
        for patch in seed {
            assert!(!format!("{patch:?}").contains("private-"));
            view.apply(&patch).unwrap();
        }
        assert_eq!(view.get(file.node).unwrap().text, omgui_contracts_base::session::FILE_PART_PLACEHOLDER);
        view.apply(&accepted(&mut projection, &update, &|_, _, _| true).unwrap()).unwrap();
        assert!(accepted(&mut projection, &lineage, &|_, _, _| true).is_none());
        let mut replica = Dom::new();
        assert!(accepted(&mut projection, &metadata, &|_, _, _| true).is_none());
        view.apply(&accepted(&mut projection, &changed, &|_, _, _| true).unwrap()).unwrap();
        assert_eq!(view.get(message.node).unwrap().text, "{}");
        for encoded in [&root, &file, &message, &update, &lineage, &metadata, &changed] {
            let patch = crate::wire::replica_patch(&replica, encoded.into()).unwrap();
            assert!(!format!("{patch:?}").contains("private-"));
            replica.apply(&patch).unwrap();
        }
        assert_eq!(view.get(file.node).unwrap().text, replica.get(file.node).unwrap().text);
        assert!(replica.get(root.node).unwrap().attr(native_attr::CLAUDE_FORK).is_none());
    }

    #[test]
    fn editor_files_stay_out_of_seed_and_live_patches_and_older_peer_replicas() {
        let mut source = Dom::new();
        let root_attrs = [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "omp".into()), (attr::CREATED, Value::Int(1))];
        let root = source.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, root_attrs, ""), 1).unwrap();
        let files = DraftAttachments { mentions: vec!["notes.md".into()], images: [(1, "fixture.png".into())].into(), files: vec!["report.pdf".into()] };
        let prompt = Prompt { text: "@notes.md [Image #1]".into(), editor_files: files.clone(), ..Default::default() };
        let message = || prompt.journal_message(root.node, [(attr::ROLE, "user"), ("x-shared", "tag")]).unwrap();
        let first = source.commit(message(), 2).unwrap();
        let (mut projection, seed) = Projection::seeded(&source, &|_, _, _| true, true).unwrap();
        let second = source.commit(message(), 3).unwrap();
        let public = accepted(&mut projection, &second, &|_, _, _| true).unwrap();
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
            assert!(accepted(&mut projection, patch, &|_, _, _| true).is_none());
        }

        // Decode the unfiltered frames an older owner would send before the
        // recorder persists them. A following public update must still apply.
        let append = source.commit(Draft::append(second.node, " done"), 6).unwrap();
        let received = [&root, &first, &second, &marker, &update, &append];
        let mut replica = Dom::new();
        for encoded in received {
            let patch = crate::wire::replica_patch(&replica, encoded.into()).unwrap();
            replica.apply(&patch).unwrap();
        }
        assert!(replica.iter().all(|node| node.attrs.keys().all(|name| !is_host_only_field(node.kind, name))));
        assert_eq!(replica.get(second.node).unwrap().text, format!("{} done", prompt.text));
    }
    #[test]
    fn legacy_omp_subagent_session_paths_stay_private_while_delegated_links_survive() {
        use omgui_contracts_base::agent_run::{Activity, RunDetails, RunTool};
        let mut source = Dom::new();
        let root_attrs = [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "omp".into()), (attr::CREATED, Value::Int(1))];
        let root = source.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, root_attrs, ""), 1).unwrap().node;
        let turn = source.commit(Draft::insert(root, ElementKind::Turn, Attrs::new(), ""), 1).unwrap().node;
        let private_path = "file:///owner/.omp/sessions/private-run.jsonl";
        let details = RunDetails { activity: Some(Activity::RunningTool), current_tool: Some(RunTool { name: "bash".into(), preview: Some("file:///owner/private-preview".into()), ..Default::default() }), ..Default::default() };
        let hidden = source.commit(Draft::insert(turn, ElementKind::Job, [
            (attr::KIND, Value::from("subagent")), (attr::STATUS, "running".into()), (attr::SESSION, private_path.into()), (attr::RUN_DETAILS, details.encode().into()),
        ], ""), 2).unwrap().node;
        let delegated = source.commit(Draft::insert(turn, ElementKind::Job, [
            (attr::KIND, Value::from("subagent")), (attr::STATUS, "running".into()), (attr::SESSION, "shared-delegated-id".into()), (attr::DELEGATED_ACCESS, "read".into()),
        ], ""), 3).unwrap().node;
        let (mut projection, seed) = Projection::seeded(&source, &|_, _, _| true, true).unwrap();
        for patch in &seed {
            assert!(!format!("{patch:?}").contains("private-"));
        }
        let visible_hidden = projection.ids[&hidden];
        let visible_delegated = projection.ids[&delegated];
        let hidden_node = projection.visible.get(visible_hidden).unwrap();
        assert!(hidden_node.str_attr(attr::SESSION).is_none());
        assert!(hidden_node.attr(attr::RUN_DETAILS).is_none());
        assert_eq!(hidden_node.str_attr(attr::STATUS), Some("running"));
        assert_eq!(projection.visible.get(visible_delegated).unwrap().str_attr(attr::SESSION), Some("shared-delegated-id"));

        // Live Set updates on the nondelegated job are dropped for both private attrs…
        let set_path = source.commit(Draft::set(hidden, attr::SESSION, "file:///owner/new-private-run.jsonl"), 4).unwrap();
        assert!(accepted(&mut projection, &set_path, &|_, _, _| true).is_none());
        let set_details = source.commit(Draft::set(hidden, attr::RUN_DETAILS, details.encode()), 5).unwrap();
        assert!(accepted(&mut projection, &set_details, &|_, _, _| true).is_none());
        // …while authorized fields still flow.
        let set_tool = source.commit(Draft::set(hidden, attr::CURRENT_TOOL, "bash"), 6).unwrap();
        let patch = accepted(&mut projection, &set_tool, &|_, _, _| true).unwrap();
        assert_eq!(patch.op, Op::Set { name: attr::CURRENT_TOOL.into(), value: Some("bash".into()) });
        // Delegated jobs keep updating their visible session link.
        let set_delegated = source.commit(Draft::set(delegated, attr::SESSION, "shared-new-id"), 7).unwrap();
        let patch = accepted(&mut projection, &set_delegated, &|_, _, _| true).unwrap();
        assert_eq!(patch.op, Op::Set { name: attr::SESSION.into(), value: Some("shared-new-id".into()) });

        // A re-seed after all updates still hides both private attrs.
        let (reseed, _) = Projection::seeded(&source, &|_, _, _| true, true).unwrap();
        let reseen_hidden = reseed.visible.get(reseed.ids[&hidden]).unwrap();
        assert!(reseen_hidden.str_attr(attr::SESSION).is_none());
        assert!(reseen_hidden.attr(attr::RUN_DETAILS).is_none());
    }
}
