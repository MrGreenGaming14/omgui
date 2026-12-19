use omgui_session_view::activity_timeline::*;
use omgui_journal::usage::{USAGE_MODE, UsageMode};
use omgui_core::DomEdit;
use omgui_core_api::{Dom, ElementKind as E, NodeId, attr};
use omgui_core_api::{Draft, IntoAttrs, Value};

const NO_ATTRS: [(&str, Value); 0] = [];

fn insert(dom: &mut Dom, parent: NodeId, kind: E, attrs: impl IntoAttrs, text: &str) -> NodeId {
    dom.commit(Draft::insert(parent, kind, attrs, text), 0).unwrap().node
}

fn session(harness: &str) -> (Dom, NodeId) {
    let mut dom = Dom::new();
    let root = insert(&mut dom, omgui_core_api::DOCUMENT, E::Session, [
        (attr::ID, Value::from("local")), (attr::HARNESS, harness.into()), (attr::NODE, "fixture".into()),
        (attr::CREATED, 1_i64.into()),
    ], "");
    (dom, root)
}

fn row(update: &TimelineUpdate, id: NodeId) -> &ActivityRow {
    update.rows.iter().find(|row| row.id == id.to_string()).unwrap()
}

#[test]
fn canonical_nesting_preserves_parallel_intervals_and_missing_relationships() {
    let (mut dom, root) = session("omp");
    let turn = insert(&mut dom, root, E::Turn, [(attr::STATUS, "cancelled")], "");
    let user = insert(&mut dom, turn, E::Message, [(attr::ROLE, "user")], "prompt not projected");
    let failed = insert(&mut dom, turn, E::Call, [
        (attr::TOOL, Value::from("shell")), (attr::STARTED, 10_i64.into()), (attr::ENDED, 24_i64.into()),
        (attr::TITLE, "command argument secret".into()),
    ], "call payload secret");
    let second = insert(&mut dom, turn, E::Call, [
        (attr::TOOL, Value::from("search")), (attr::STATUS, "cancelled".into()),
        (attr::STARTED, 10_i64.into()), (attr::ENDED, 30_i64.into()),
    ], "");
    insert(&mut dom, failed, E::Result, [(attr::IS_ERROR, true)], "raw output secret");
    let nested = insert(&mut dom, failed, E::Job, [(attr::KIND, "subagent"), (attr::STATUS, "cancelled")], "child transcript secret");
    let linked = insert(&mut dom, turn, E::Job, [
        (attr::KIND, Value::from("subagent")), (attr::CALL, failed.into()),
        (attr::TITLE, "delegated tool argument secret".into()), (attr::SESSION, "native child identifier secret".into()),
    ], "");
    let mirrored = insert(&mut dom, turn, E::Job, [(attr::KIND, Value::from("shell")), (attr::CALL, failed.into())], "");
    let unattached = insert(&mut dom, root, E::Job, [(attr::KIND, "shell")], "");
    let waiting = insert(&mut dom, failed, E::Decision, [(attr::KIND, "approval"), (attr::STATUS, "waiting")], "option secret");
    let other_turn = insert(&mut dom, root, E::Turn, [(attr::STATUS, "running")], "");
    let wrong_turn = insert(&mut dom, other_turn, E::Decision, [(attr::KIND, Value::from("question")), (attr::CALL, failed.into())], "");
    let notice = insert(&mut dom, nested, E::Ext, [(attr::HARNESS, "codex"), (attr::TYPE, "error")], "Quota exceeded");
    let hidden = insert(&mut dom, turn, E::Ext, [(attr::HARNESS, "codex"), (attr::TYPE, "private")], "private extension secret");

    let update = snapshot(&dom);
    assert_eq!(row(&update, turn).chat, Some(user.to_string()));
    assert_eq!(row(&update, turn).status.as_deref(), Some("cancelled"));
    assert_eq!(row(&update, failed).status.as_deref(), Some("error"));
    assert_eq!(row(&update, second).status.as_deref(), Some("cancelled"));
    assert_eq!((row(&update, failed).started, row(&update, failed).duration_ms), (Some(10), Some(14)));
    assert_eq!((row(&update, second).started, row(&update, second).duration_ms), (Some(10), Some(20)));
    assert_eq!(row(&update, waiting).status.as_deref(), Some("waiting"));
    assert_eq!(row(&update, waiting).chat, Some(failed.to_string()));
    assert_eq!(row(&update, waiting).started, None);
    assert_eq!(row(&update, waiting).ended, None);
    assert_eq!(row(&update, wrong_turn).parent, Some(other_turn.to_string()));
    assert_eq!(row(&update, wrong_turn).chat, None);
    assert_eq!(row(&update, nested).ancestors, [failed.to_string(), turn.to_string()]);
    assert_eq!(row(&update, nested).chat, None);
    assert_eq!(row(&update, linked).ancestors, [failed.to_string(), turn.to_string()]);
    assert_eq!(row(&update, linked).chat, Some(linked.to_string()));
    assert_eq!(row(&update, mirrored).chat, None);
    assert_eq!(row(&update, unattached).turn, None);
    assert_eq!(row(&update, unattached).parent, None);
    assert_eq!(row(&update, unattached).chat, Some(unattached.to_string()));
    assert_eq!(row(&update, notice).ancestors, [nested.to_string(), failed.to_string(), turn.to_string()]);
    assert_eq!(row(&update, notice).detail.as_deref(), Some("Quota exceeded"));
    assert!(!update.rows.iter().any(|row| row.id == hidden.to_string()));
    let wire = serde_json::to_string(&update).unwrap();
    assert!(!wire.contains("secret"));
    assert!(!wire.contains("prompt not projected"));
}

#[test]
fn compaction_covers_exactly_available_turns_and_has_its_own_summary_anchor() {
    let (mut dom, root) = session("codex");
    let a = insert(&mut dom, root, E::Turn, [(attr::STATUS, "done")], "");
    let b = insert(&mut dom, root, E::Turn, [(attr::STATUS, "done")], "");
    let message = insert(&mut dom, a, E::Message, [(attr::ROLE, "assistant")], "reply");
    let compact = insert(&mut dom, root, E::Compaction, [
        (attr::CREATED, Value::Int(40)), (attr::TOKENS_BEFORE, 0_i64.into()),
        (attr::COVERS, Value::List(vec![b.into(), 100_i64.into(), message.into(), a.into(), b.into(), "not canonical".into()])),
    ], "  ");
    let unknown = insert(&mut dom, root, E::Compaction, [(attr::CREATED, 41_i64)], "other summary");
    let before = snapshot(&dom);
    assert_eq!(row(&before, compact).covers.as_deref(), Some([b.to_string(), a.to_string()].as_slice()));
    assert_eq!(row(&before, compact).started, Some(40));
    assert_eq!(row(&before, compact).detail.as_deref(), Some("Tokens before compaction: 0"));
    assert_eq!(row(&before, compact).turn, None);
    assert_eq!(row(&before, compact).chat, None);
    assert_eq!(row(&before, unknown).covers, None);
    assert_eq!(row(&before, unknown).chat, Some(unknown.to_string()));

    let patch = dom.commit(Draft::append(compact, "summary stays in Chat"), 43).unwrap();
    let update = delta(&dom, [Change::from_patch(&patch)]);
    assert_eq!(update.rows.len(), 1);
    assert_eq!(row(&update, compact).chat, Some(compact.to_string()));
    assert!(!serde_json::to_string(&update).unwrap().contains("summary stays in Chat"));

    let patch = dom.commit(Draft::remove(a), 44).unwrap();
    let update = delta(&dom, [Change::from_patch(&patch)]);
    assert!(update.reset);
    assert_eq!(row(&update, compact).covers.as_deref(), Some([b.to_string()].as_slice()));
    assert!(!update.rows.iter().any(|row| row.id == a.to_string() || row.id == message.to_string()));
}

#[test]
fn occupancy_needs_a_paired_reading_and_preserves_zero_and_estimates() {
    let (mut dom, root) = session("omp");
    let used_only = insert(&mut dom, root, E::Job, [(attr::KIND, Value::from("subagent")), (attr::CONTEXT_TOKENS, 0_i64.into())], "");
    let window_only = insert(&mut dom, root, E::Job, [(attr::KIND, Value::from("subagent")), (attr::CONTEXT_WINDOW, 100_i64.into())], "");
    let invalid = insert(&mut dom, root, E::Job, [
        (attr::KIND, Value::from("subagent")), (attr::CONTEXT_TOKENS, 42_i64.into()), (attr::CONTEXT_WINDOW, 0_i64.into()),
    ], "");
    let before = snapshot(&dom);
    for id in [used_only, window_only, invalid] { assert_eq!(row(&before, id).context, None); }

    let window = dom.commit(Draft::set(used_only, attr::CONTEXT_WINDOW, 100_i64), 3).unwrap();
    let estimate = dom.commit(Draft::set(used_only, CONTEXT_ESTIMATED, true), 4).unwrap();
    let live = delta(&dom, [&window, &estimate].into_iter().map(Change::from_patch));
    assert!(!live.reset);
    assert_eq!(live.rows.len(), 1);
    assert_eq!(row(&live, used_only).context, Some(Context { used: 0, window: 100, estimated: Some(true) }));
}

#[test]
fn token_scopes_and_native_model_blocks_remain_separate() {
    let (mut dom, root) = session("codex");
    let turn = insert(&mut dom, root, E::Turn, NO_ATTRS, "");
    let thinking = insert(&mut dom, turn, E::Message,
        [(attr::ROLE, "assistant"), (attr::KIND, "thinking"), (attr::ID, "native-model-secret")], "private reasoning");
    let reply = insert(&mut dom, turn, E::Message, [(attr::ROLE, "assistant"), (attr::ID, "native-model-secret")], "private answer");
    insert(&mut dom, reply, E::Usage, [(attr::INPUT_TOKENS, 50_i64)], "");
    let same_id_next_turn = insert(&mut dom, root, E::Turn, NO_ATTRS, "");
    let independent = insert(&mut dom, same_id_next_turn, E::Message, [(attr::ROLE, "assistant"), (attr::ID, "native-model-secret")], "");
    let job = insert(&mut dom, turn, E::Job, [(attr::KIND, "subagent")], "");
    insert(&mut dom, job, E::Usage, [(attr::TOTAL_TOKENS, 90_i64)], "");
    insert(&mut dom, turn, E::Usage, [(attr::INPUT_TOKENS, 10_i64), (attr::CACHE_READ_TOKENS, 0_i64)], "");
    insert(&mut dom, turn, E::Usage, [(attr::INPUT_TOKENS, 4_i64)], "");

    let before = snapshot(&dom);
    let usage = row(&before, turn).usage.unwrap();
    assert_eq!((usage.mode, usage.input, usage.cache_read, usage.total), (UsageMode::Step, Some(14), None, None));
    assert_eq!(row(&before, reply).usage.unwrap().input, Some(50));
    assert_eq!(row(&before, reply).usage_group, Some(thinking.to_string()));
    assert_eq!(row(&before, thinking).usage_group, Some(thinking.to_string()));
    assert_eq!(row(&before, independent).usage_group, Some(independent.to_string()));
    assert_eq!(row(&before, job).usage.unwrap().total, Some(90));
    assert!(!serde_json::to_string(&before).unwrap().contains("native-model-secret"));

    for value in [31_i64, 40] {
        insert(&mut dom, turn, E::Usage, [(USAGE_MODE, Value::from(UsageMode::Cumulative.as_str())), (attr::INPUT_TOKENS, value.into())], "");
    }
    let update = snapshot(&dom);
    let usage = row(&update, turn).usage.unwrap();
    assert_eq!((usage.mode, usage.input), (UsageMode::Cumulative, Some(40)));
}

#[test]
fn live_metadata_updates_skip_streamed_payload_and_drop_ineligible_rows() {
    let (mut dom, root) = session("omp");
    let turn = insert(&mut dom, root, E::Turn, NO_ATTRS, "");
    let notice = insert(&mut dom, turn, E::Ext, [(attr::HARNESS, "omp"), (attr::TYPE, "notice")], r#"{"message":"visible","extra":"private"}"#);
    let answer = insert(&mut dom, turn, E::Message, [(attr::ROLE, "assistant")], "answer");
    let initial = snapshot(&dom);
    assert_eq!(row(&initial, notice).detail.as_deref(), Some("visible"));
    let text = dom.commit(Draft::append(answer, " streamed"), 15).unwrap();
    let neutral = delta(&dom, [Change::from_patch(&text)]);
    assert_eq!(neutral.revision, text.seq.to_string());
    assert!(neutral.rows.is_empty() && neutral.removed.is_empty());

    let made_private = dom.commit(Draft::set(notice, attr::TYPE, "raw"), 16).unwrap();
    let closed = dom.commit(Draft::set(answer, attr::STATUS, "done"), 17).unwrap();
    let update = delta(&dom, [&text, &made_private, &closed].into_iter().map(Change::from_patch));
    assert!(!update.reset);
    assert_eq!(update.removed, [notice.to_string()]);
    assert_eq!(update.rows.len(), 1);
    assert_eq!(row(&update, answer), row(&snapshot(&dom), answer));
}

#[test]
fn canonical_ids_and_revisions_are_lossless_decimal_strings() {
    let (mut dom, root) = session("omp");
    let turn = insert(&mut dom, root, E::Turn, NO_ATTRS, "");
    let large_id = NodeId(u64::MAX - 1);
    let mut root = dom.root().unwrap().clone();
    let mut turn = dom.get(turn).unwrap().clone();
    root.children = vec![large_id];
    turn.id = large_id;
    let dom = Dom::from_parts([root, turn], NodeId(u64::MAX), u64::MAX).unwrap();
    let wire = serde_json::to_value(snapshot(&dom)).unwrap();
    assert_eq!(wire["rows"][0]["id"], "18446744073709551614");
    assert_eq!(wire["revision"], "18446744073709551615");
}

#[test]
fn a_late_call_link_reparents_its_job_and_nested_notice() {
    let (mut dom, root) = session("codex");
    let turn = insert(&mut dom, root, E::Turn, NO_ATTRS, "");
    let call = insert(&mut dom, turn, E::Call, [(attr::TOOL, "agent")], "");
    let job = insert(&mut dom, turn, E::Job, [(attr::KIND, "subagent")], "");
    let notice = insert(&mut dom, job, E::Ext, [(attr::HARNESS, "codex"), (attr::TYPE, "error")], "Job failed");
    let before = snapshot(&dom);
    assert_eq!(row(&before, notice).ancestors, [job.to_string(), turn.to_string()]);

    let patch = dom.commit(Draft::set(job, attr::CALL, call), 10).unwrap();
    let live = delta(&dom, [Change::from_patch(&patch)]);
    assert!(!live.reset);
    assert_eq!(row(&live, job).parent, Some(call.to_string()));
    assert_eq!(row(&live, notice).ancestors, [job.to_string(), call.to_string(), turn.to_string()]);
}
