use super::*;
use omgui_bus::Store;
use omgui_contracts_harness::{DraftAttachments, Prompt};
use omgui_core::{Value, schema::is_host_only_field};
use omgui_trust::PublicKey;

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
    let (mut live, _) = Projection::seeded(source.clone(), &access, true, &[]).unwrap();
    let job = source.commit(Draft::Insert { parent: turn, index: Some(0), kind: K::Job,
        attrs: [(attr::KIND.into(), Value::from("shell")), (attr::CALL.into(), call.into())].into_iter().collect(),
        text: String::new() }, 1).unwrap();
    accepted(&mut live, &job, &access).unwrap();
    let (seed, _) = Projection::seeded(source.clone(), &access, true, &[]).unwrap();
    for projection in [&live, &seed] {
        let visible_call = projection.ids[&call];
        let visible_job = projection.ids[&job.node];
        assert_eq!(projection.visible.get(visible_job).unwrap().attr(attr::CALL), Some(&visible_call.into()));
        assert_eq!(projection.source_draft(Draft::set(visible_job, attr::CALL, visible_call)), Some(Draft::set(job.node, attr::CALL, call)));
    }
    let update = source.commit(Draft::set(job.node, attr::CALL, hidden), 2).unwrap();
    accepted(&mut live, &update, &access).unwrap();
    assert!(live.visible.get(live.ids[&job.node]).unwrap().attr(attr::CALL).is_none());
    let (seed, _) = Projection::seeded(source, &access, true, &[]).unwrap();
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
    let (mut live, mut history) = Projection::seeded(source.clone(), &access, true, &[Action::Fork]).unwrap();
    let b = source.commit(Draft::insert(root, K::Turn, [(attr::STATUS, "done")], ""), 6).unwrap();
    history.patches.push((&accepted(&mut live, &b, &access).unwrap()).into());
    let revision = source.commit(Draft::insert(b.node, K::Todo, [(attr::TODO_SERIES, "series"), (attr::STATE, "done")], "Renamed"), 7).unwrap();
    history.patches.push((&accepted(&mut live, &revision, &access).unwrap()).into());
    history.source_seq = revision.seq;
    let (_, seed) = Projection::seeded(source, &access, true, &[Action::Fork]).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let store = Store::new(temp.path(), omgui_bus::JournalOptions::default()).unwrap();
    for (name, cut) in [("live", history), ("seed", seed)] {
        let journal = cut.fork(&store, name, PublicKey([1; 32]), PublicKey([2; 32])).unwrap();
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
    let (_, seed) = Projection::seeded(sink.dom(), &|_, _, _| true, true, &[Action::Fork]).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let store = Store::new(temp.path(), omgui_bus::JournalOptions::default()).unwrap();
    let mut dom = seed.fork(&store, "fork", PublicKey([1; 32]), PublicKey([2; 32])).unwrap().load().unwrap();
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
    let (mut projection, seed) = Projection::seeded(source.clone(), &|_, _, _| true, true, &[]).unwrap();
    let update = source.commit(Draft::set_text(file.node, private), 3).unwrap();
    let lineage = source.commit(Draft::set(root.node, native_attr::CLAUDE_FORK, "private-lineage"), 4).unwrap();
    let metadata = source.commit(Draft::set(message.node, "x-oc", r#"{"attachments":[{"url":"file:///private-path"}]}"#), 5).unwrap();
    let changed = source.commit(Draft::set_text(message.node, r#"{"parentID":"private-updated"}"#), 6).unwrap();
    let mut view = Dom::new();
    for patch in seed.patches {
        assert!(!format!("{patch:?}").contains("private-"));
        view.apply(&Patch::try_from(patch).unwrap()).unwrap();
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
fn local_attachments_stay_out_of_seed_and_live_patches_and_older_peer_replicas() {
    use omgui_core::schema::native_attr;
    let mut source = Dom::new();
    let root_attrs = [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "omp".into()), (attr::CREATED, Value::Int(1))];
    let root = source.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, root_attrs, ""), 1).unwrap();
    let files = DraftAttachments { mentions: vec!["notes.md".into()], images: [(1, "fixture.png".into())].into(), files: vec!["report.pdf".into()] };
    let prompt = Prompt { text: "@notes.md [Image #1]".into(), editor_files: files.clone(), sent_images: vec!["private-key".into()], ..Default::default() };
    let message = || prompt.journal_message(root.node, [(attr::ROLE, "user"), ("x-shared", "tag")]).unwrap();
    let first = source.commit(message(), 2).unwrap();
    let (mut projection, mut seed) = Projection::seeded(source.clone(), &|_, _, _| true, true, &[]).unwrap();
    let second = source.commit(message(), 3).unwrap();
    let public = accepted(&mut projection, &second, &|_, _, _| true).unwrap();
    let initial = Patch::try_from(seed.patches.pop().unwrap()).unwrap();
    for patch in [&initial, &public] {
        let Op::Insert { attrs, text, .. } = &patch.op else { panic!("expected a message") };
        assert!(!attrs.contains_key(attr::EDITOR_FILES));
        assert!(!attrs.contains_key(native_attr::SENT_IMAGES));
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
    // fork journals them. A following public update must still apply.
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
    let (mut projection, seed) = Projection::seeded(source.clone(), &|_, _, _| true, true, &[]).unwrap();
    for patch in &seed.patches {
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
    let (reseed, _) = Projection::seeded(source, &|_, _, _| true, true, &[]).unwrap();
    let reseen_hidden = reseed.visible.get(reseed.ids[&hidden]).unwrap();
    assert!(reseen_hidden.str_attr(attr::SESSION).is_none());
    assert!(reseen_hidden.attr(attr::RUN_DETAILS).is_none());
}
