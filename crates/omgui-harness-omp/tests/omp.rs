use omgui_session_view::editor_files::MessageAttachments;
use futures::FutureExt;
use omgui_session_view::agent_run::{Activity, RunDetails};
use omgui_base_api::delegation::AccessLevel;
use omgui_tools::{CallCtx, ToolOutput, ToolSpec};
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_harness_api::{Answer, AudioCommand, AudioEvent, AudioResponse, AvailabilityStatus, BtwRecord, DraftAttachments, Feature, LivePhase, LiveRole, Prompt, RewindBinding, RewindOutcome, RewindReceipt, SessionEvent, SessionState};
use omgui_harness_runtime::account::HarnessAccount;
use omgui_account_api::{LoginControl, LoginUpdate, McpServerSpec, McpTransport, ModelSettings, UrlOpener};
use omgui_core::{DomEdit, DomWriter, MemorySink};
use omgui_core_api::{Dom, Draft, ElementKind, Node, PatchSink, attr};
use omgui_core_api::NodeId;
use omgui_harness::kit::NativeCodec;
use omgui_harness_omp::account::{OmpAccount, OmpLaunch, OmpService};
use omgui_harness_omp::history::{delete_project_session, project_history, project_session};
use omgui_harness_omp::mapper::{Input, Mapper};
use omgui_harness_omp::rpc::{Incoming, RpcClient, SpawnOptions};
use omgui_harness_omp::{MEMORY_OFF, OmpAdapter, OmpAdapterConfig, OmpNative, OneShot};
use omgui_harness::testing::{FakeProcess, WatchSink, handshake_v2, round_trip};
use omgui_settings::models::login::OmpProviderAccount;
use omgui_settings::models::rpc::{LoginProvider, LogoutAccount, OmpRpc};
use omgui_util_api::error::Errc;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn feed(mapper: impl FnOnce(NodeId) -> Mapper, lines: &[Value]) -> (Mapper, Dom) {
    let (mapper, sink) = feed_into(mapper, lines);
    (mapper, sink.dom())
}

fn feed_into(mapper: impl FnOnce(NodeId) -> Mapper, lines: &[Value]) -> (Mapper, MemorySink) {
    let sink = MemorySink::new();
    let attrs: Vec<(&str, omgui_core_api::Value)> = vec![(attr::ID, "s".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "owner".into()), (attr::CREATED, 1_i64.into()), (attr::SCHEMA, 1_i64.into())];
    let mut mapper = mapper(sink.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "")).unwrap().node);
    let w = DomWriter::new(&sink);
    for line in lines.iter().cloned() {
        if line["$"] == "send" {
            let id = line["id"].as_str().unwrap();
            let prompt = Prompt { text: line["text"].as_str().unwrap().into(), by: "owner".into(), ..Default::default() };
            mapper.apply(Input::Sent { id: id.into(), prompt }, &w).unwrap();
            mapper.acknowledge_prompt(&w, id, Some(true)).unwrap();
        } else {
            mapper.apply(Input::Frame(Incoming::from_json(line)), &w).unwrap();
        }
    }
    (mapper, sink)
}

fn turn(status: &str) -> Vec<Value> {
    vec![json!({"$": "send", "id": "p", "text": "read a.rs"}), json!({"type": "agent_start"}), json!({"type": "prompt_result", "id": "p", "agentInvoked": true, "status": status})]
}

const RUN_DETAILS: &str = attr::RUN_DETAILS;

fn job<'a>(dom: &'a Dom, id: &str) -> &'a Node {
    dom.iter().find(|n| n.kind == ElementKind::Job && n.str_attr(attr::ID) == Some(id)).expect("job card")
}

fn details<'a>(dom: &'a Dom, id: &str) -> (&'a Node, RunDetails) {
    let node = job(dom, id);
    (node, RunDetails::from_job(node).expect("run details snapshot"))
}

fn lifecycle(id: &str, status: &str, owner: &[(&str, Value)]) -> Value {
    let mut payload = json!({"id": id, "agent": "builder", "index": 0, "status": status});
    for (key, value) in owner {
        payload[key] = value.clone();
    }
    json!({"type": "subagent_lifecycle", "payload": payload})
}

fn progress(index: i64, id: &str, status: &str, owner: &[(&str, Value)], fields: &[(&str, Value)]) -> Value {
    let mut payload = json!({
        "index": index, "agent": "builder", "agentSource": "bundled", "task": "",
        "progress": json!({"id": id, "agent": "builder", "status": status}),
    });
    for (key, value) in owner {
        payload[key] = value.clone();
    }
    let p = payload.get_mut("progress").unwrap();
    for (key, value) in fields {
        p[key] = value.clone();
    }
    json!({"type": "subagent_progress", "payload": payload})
}

#[test]
fn turns_record_their_times_and_only_an_untitled_completed_one_asks_for_a_title_once() {
    let (_, dom) = feed(Mapper::new, &turn("completed")[..2]);
    let turn_node = |dom: &Dom| dom.iter().find(|n| n.kind == ElementKind::Turn).map(|t| (t.int_attr(attr::STARTED).is_some(), t.int_attr(attr::ENDED).is_some()));
    assert_eq!(turn_node(&dom), Some((true, false)));
    assert_eq!(turn_node(&feed(Mapper::new, &turn("completed")).1), Some((true, true)));
    let renames = |mapper: fn(NodeId) -> Mapper, lines: Vec<Value>| {
        let (mut m, _) = feed(mapper, &lines);
        (m.take_rename(), m.take_rename())
    };
    assert_eq!(renames(Mapper::new, turn("completed")), (true, false));
    assert_eq!(renames(Mapper::new, turn("aborted")), (false, false));
    assert_eq!(renames(|root| Mapper::new(root).titled(true), turn("completed")), (false, false));
    let titled = [vec![json!({"type": "session_info_update", "title": "Named", "sessionId": "n"})], turn("completed")].concat();
    assert_eq!(renames(Mapper::new, titled), (false, false));
    let queued = [turn("completed"), vec![json!({"$": "send", "id": "q", "text": "next"})]].concat();
    assert_eq!(renames(Mapper::new, queued), (false, false), "waits until nothing runs");
}

#[test]
fn a_cancelled_turn_keeps_running_subagents_and_late_lifecycles_update_the_same_card() {
    let lifecycle = |id: &str, status: &str| json!({"type": "subagent_lifecycle", "payload": {"id": id, "agent": "code-builder", "status": status, "description": "build it"}});
    let start = vec![
        json!({"$": "send", "id": "p1", "text": "go"}), json!({"type": "agent_start"}),
        lifecycle("sub-a", "started"), lifecycle("sub-b", "started"),
        json!({"type": "subagent_progress", "payload": {"index": 0, "progress": {"id": "sub-a", "currentTool": "grep"}}}),
        json!({"type": "prompt_result", "id": "p1", "agentInvoked": true, "status": "aborted"}),
    ];
    let cards = |dom: &Dom| dom.iter().filter(|n| n.kind == ElementKind::Job && n.str_attr(attr::ID).is_some()).map(|n| (n.str_attr(attr::ID).unwrap_or("").to_owned(), n.str_attr(attr::STATUS).unwrap_or("").to_owned(), n.text.clone())).collect::<Vec<_>>();
    let (_, dom) = feed(Mapper::new, &start);
    assert_eq!(cards(&dom), vec![("sub-a".into(), "running".into(), "build it".into()), ("sub-b".into(), "running".into(), "build it".into())]);
    for (status, expected) in [("completed", "done"), ("failed", "error"), ("aborted", "cancelled")] {
        let lines = [start.clone(), vec![lifecycle("sub-a", status), json!({"type": "session_settled"})]].concat();
        let (_, dom) = feed(Mapper::new, &lines);
        assert_eq!(cards(&dom), vec![("sub-a".into(), expected.into(), "build it".into()), ("sub-b".into(), "running".into(), "build it".into())], "{status}");
        assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Turn).count(), 1, "{status}: a carried-over card opens no turn");
    }
}

#[test]
fn background_subagent_progress_updates_the_original_job() {
    let lifecycle = |status| json!({"type": "subagent_lifecycle", "payload": {"id": "sub-a", "agent": "builder", "status": status}});
    let mut frames = vec![
        json!({"$": "send", "id": "p1", "text": "go"}),
        json!({"type": "agent_start"}),
        lifecycle("started"),
        json!({"type": "session_settled"}),
        json!({"type": "subagent_progress", "payload": {"progress": {"id": "sub-a", "currentTool": "grep"}}}),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    let original = dom.iter().find(|node| node.kind == ElementKind::Job).unwrap();
    assert_eq!(original.str_attr(attr::CURRENT_TOOL), Some("grep"));

    assert_eq!(original.str_attr(attr::STATUS), Some("running"));

    frames.push(json!({"type": "subagent_progress", "payload": {"progress": {"id": "sub-a"}}}));
    let (mapper, dom) = feed(Mapper::new, &frames);
    let job = dom.iter().find(|node| node.kind == ElementKind::Job).unwrap();
    assert_eq!(job.str_attr(attr::CURRENT_TOOL), None);
    assert_eq!(job.str_attr(attr::STATUS), Some("running"));
    assert_eq!(mapper.state(), SessionState::Idle);

    frames.extend([lifecycle("completed"), json!({"type": "session_settled"}), lifecycle("completed")]);
    let (_, dom) = feed(Mapper::new, &frames);
    let jobs: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Job).collect();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id, original.id);
    assert_eq!(jobs[0].parent, original.parent);
    assert_eq!(jobs[0].str_attr(attr::STATUS), Some("done"));
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Turn).count(), 1);
}

#[test]
fn subagent_progress_records_model_tokens_and_context_once_per_change() {
    let lifecycle = |status| json!({"type": "subagent_lifecycle", "payload": {"id": "sub-a", "agent": "builder", "status": status}});
    let progress = |tokens: i64, ctx: i64| json!({"type": "subagent_progress", "payload": {"index": 0, "progress": {"id": "sub-a", "resolvedModel": "anthropic/claude-sonnet-4-5:high", "tokens": tokens, "contextTokens": ctx, "contextWindow": 200000, "cost": 0.042, "durationMs": 1500}}});
    let snapshot = |dom: &Dom| {
        let job = dom.iter().find(|n| n.kind == ElementKind::Job).unwrap();
        let usage: Vec<_> = dom.children_of_kind(job.id, ElementKind::Usage).collect();
        assert_eq!(usage.len(), 1, "exactly one usage child");
        (job.str_attr(attr::MODEL).map(str::to_owned), job.int_attr(attr::CONTEXT_TOKENS), job.int_attr(attr::CONTEXT_WINDOW), usage[0].int_attr(attr::TOTAL_TOKENS), usage[0].attr(attr::COST).and_then(|c| c.as_float()), usage[0].int_attr(attr::DURATION_MS))
    };
    let mut frames = vec![json!({"$": "send", "id": "p1", "text": "go"}), json!({"type": "agent_start"}), lifecycle("started"), progress(1200, 900)];
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(snapshot(&dom), (Some("anthropic/claude-sonnet-4-5:high".into()), Some(900), Some(200000), Some(1200), Some(0.042), Some(1500)));
    let nodes = dom.iter().count();
    frames.push(progress(1200, 900));
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.iter().count(), nodes, "an identical tick adds nothing");
    frames.extend([progress(5000, 170000), lifecycle("completed"), json!({"type": "session_settled"}), progress(9999, 1)]);
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.iter().count(), nodes, "later ticks update in place");
    assert_eq!(snapshot(&dom), (Some("anthropic/claude-sonnet-4-5:high".into()), Some(170000), Some(200000), Some(5000), Some(0.042), Some(1500)), "values persist after completion");
}

#[test]
fn live_tool_calls_shell_jobs_and_subagents_record_start_and_end_times() {
    let lines = vec![
        json!({"$": "send", "id": "p1", "text": "go"}), json!({"type": "agent_start"}),
        json!({"type": "tool_execution_start", "toolCallId": "t1", "toolName": "bash", "args": {"command": "sleep 1"}}),
        json!({"type": "subagent_lifecycle", "payload": {"id": "sub-a", "agent": "builder", "status": "started"}}),
        json!({"type": "tool_execution_end", "toolCallId": "t1", "result": {"content": []}, "isError": false}),
        json!({"type": "subagent_lifecycle", "payload": {"id": "sub-a", "agent": "builder", "status": "completed"}}),
    ];
    let (_, dom) = feed(Mapper::new, &lines);
    let timed: Vec<_> = dom.iter().filter(|n| matches!(n.kind, ElementKind::Call | ElementKind::Job)).map(|n| (n.kind, n.int_attr(attr::STARTED).zip(n.int_attr(attr::ENDED)).is_some_and(|(s, e)| e >= s))).collect();
    assert_eq!(timed, [(ElementKind::Call, true), (ElementKind::Job, true), (ElementKind::Job, true)]);
}

#[test]
fn a_steered_message_lands_in_the_running_turn() {
    let said = |id: &str, text: &str| json!({"type": "message_start", "messageId": id, "message": {"role": "user", "content": text}});
    let lines = vec![
        json!({"$": "send", "id": "p1", "text": "go"}), json!({"type": "agent_start"}), said("m1", "go"),
        json!({"$": "send", "id": "p2", "text": "steer now"}), said("m2", "steer now"),
        json!({"type": "prompt_result", "id": "p2", "agentInvoked": true, "status": "completed"}),
        json!({"type": "prompt_result", "id": "p1", "agentInvoked": true, "status": "completed"}),
    ];
    let (_, dom) = feed(Mapper::new, &lines);
    let turns: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Turn).collect();
    assert_eq!(turns.len(), 1);
    let users: Vec<&str> = dom.children_of_kind(turns[0].id, ElementKind::Message).filter(|m| m.str_attr(attr::ROLE) == Some("user")).map(|m| m.text.as_str()).collect();
    assert_eq!(users, ["go", "steer now"]);
}

#[test]
fn retry_compaction_and_notice_events_map_to_dom_rows() {
    type Case = (&'static str, Vec<Value>, bool, Option<&'static str>, &'static str, &'static str);
    let cases: &[Case] = &[
        ("retry_ok", vec![json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 3, "delayMs": 2000, "errorMessage": "503"}), json!({"type": "auto_retry_end", "success": true, "attempt": 1})], false, None, "done", "Retry succeeded on attempt 1"),
        ("retry_err", vec![json!({"type": "auto_retry_start", "attempt": 2, "maxAttempts": 2, "delayMs": 500, "errorMessage": "503"}), json!({"type": "auto_retry_end", "success": false, "attempt": 2, "finalError": "exhausted"})], false, None, "error", "Retry failed after attempt 2: exhausted"),
        ("fallback_applied", vec![json!({"type": "retry_fallback_applied", "from": "a/m1", "to": "b/m2", "role": "default", "reason": "429"})], false, Some("warning"), "done", "Fallback (default): a/m1 -> b/m2 (429)"),
        ("fallback_ok", vec![json!({"type": "retry_fallback_succeeded", "model": "b/m2", "role": "default"})], false, None, "done", "Fallback (default) succeeded with b/m2"),
        ("ttsr", vec![json!({"type": "ttsr_triggered", "rules": [{"name": "no-eval"}, {"name": "no-todo"}]})], false, None, "done", "TTSR triggered: no-eval, no-todo"),
        ("irc", vec![json!({"type": "irc_message", "message": {"content": "hello from irc"}})], false, None, "done", "hello from irc"),
        ("ext_err", vec![json!({"type": "extension_error", "extensionPath": "ext.ts", "event": "turn_end", "error": "boom"})], false, None, "error", "Extension error (ext.ts on turn_end): boom"),
        ("config_warn", vec![json!({"type": "config_warnings_changed"})], false, Some("warning"), "done", "Configuration warnings updated"),
        ("notice_warn", vec![json!({"type": "notice", "level": "warning", "message": "heads up", "source": "cli"})], false, Some("warning"), "done", "heads up"),
        ("compact_run", vec![json!({"type": "auto_compaction_start", "reason": "threshold", "action": "context-full"})], true, Some("threshold"), "running", ""),
        ("compact_done", vec![json!({"type": "manual_compaction_start", "mode": "handoff"}), json!({"type": "manual_compaction_end", "aborted": false, "result": {"summary": "sum", "tokensBefore": 1000}})], true, Some("handoff"), "done", "sum"),
        ("compact_skip", vec![json!({"type": "manual_compaction_start"}), json!({"type": "manual_compaction_end", "aborted": false, "skipped": true, "errorMessage": "nothing to compact"})], true, Some("skipped"), "done", "nothing to compact"),
        ("compact_err", vec![json!({"type": "auto_compaction_start", "reason": "overflow", "action": "compact"}), json!({"type": "auto_compaction_end", "aborted": false, "errorMessage": "model failed"})], true, Some("overflow"), "error", "model failed"),
        ("compact_shake_ok", vec![json!({"type": "auto_compaction_end", "aborted": false})], true, None, "done", ""),
    ];
    for (name, lines, compact, tag, status, text) in cases {
        let (_, dom) = feed(Mapper::new, lines);
        let elem = if *compact { ElementKind::Compaction } else { ElementKind::Message };
        let nodes: Vec<_> = dom.iter().filter(|n| n.kind == elem).collect();
        assert_eq!(nodes.len(), 1, "{name}: count");
        assert_eq!(nodes[0].str_attr(if *compact { attr::REASON } else { attr::KIND }), *tag, "{name}: tag");
        assert_eq!(nodes[0].str_attr(attr::STATUS), Some(*status), "{name}: status");
        assert_eq!(nodes[0].text, *text, "{name}: text");
    }
}

#[test]
fn settling_before_retry_end_clears_the_active_retry_notice() {
    let (_, dom) = feed(Mapper::new, &[
        json!({"type":"agent_start"}),
        json!({"type":"auto_retry_start","attempt":1,"maxAttempts":3,"delayMs":1000,"errorMessage":"503"}),
        json!({"type":"session_settled"}),
    ]);
    let retry = dom.iter().find(|row| row.str_attr(attr::BY) == Some("retry")).unwrap();
    assert_eq!(retry.str_attr(attr::STATUS), Some("cancelled"));
}

fn todo_rows(dom: &Dom) -> Vec<(&str, Option<&str>, Option<&str>)> {
    dom.children_of_kind(dom.root().unwrap().id, ElementKind::Todo)
        .filter(|node| node.str_attr(attr::ORIGIN) == Some("harness"))
        .map(|node| (node.text.as_str(), node.str_attr(attr::STATE), node.str_attr(attr::PHASE)))
        .collect()
}

fn todo_phase(name: &str, tasks: &[(&str, &str)]) -> Value {
    let tasks: Vec<_> = tasks.iter().map(|(text, state)| json!({"content":text,"status":state})).collect();
    json!({"name":name,"tasks":tasks})
}

fn todo_tool(tool_name: &str, id: &str, op: &str, phases: &[Value], error: bool) -> [Value; 2] {
    [
        json!({"type":"tool_execution_start","toolCallId":id,"toolName":tool_name,"args":{"op":op}}),
        json!({"type":"tool_execution_end","toolCallId":id,"isError":error,"result":{"details":{"op":op,"phases":phases}}}),
    ]
}

#[test]
fn omp_live_todos_replace_the_list_and_ignore_incomplete_or_non_mutating_frames() {
    let phases = [
        todo_phase("Prepare", &[("Build", "completed"), ("Review", "in_progress")]),
        todo_phase("Deploy", &[("Release", "blocked"), ("Rollback", "abandoned")]),
    ];
    let mut frames = todo_tool("todo", "initial", "init", &phases, false).to_vec();
    frames.extend(todo_tool("todo", "view", "view", &[], false));
    frames.extend(todo_tool("todo", "error", "rm", &[], true));
    frames.extend(todo_tool("read", "other-tool", "rm", &[], false));
    frames.extend(todo_tool("todo", "malformed", "rm", &[todo_phase("Prepare", &[("bad", "unknown")])], false));
    frames.extend([
        json!({"type":"todo_reminder","todos":[{"content":"Review","status":"in_progress"}]}),
        json!({"type":"todo_auto_clear"}),
    ]);
    let (mut mapper, sink) = feed_into(Mapper::new, &frames);
    assert_eq!(todo_rows(&sink.dom()), [
        ("Build", Some("done"), Some("Prepare")),
        ("Review", Some("in_progress"), Some("Prepare")),
        ("Release", Some("blocked"), Some("Deploy")),
        ("Rollback", Some("cancelled"), Some("Deploy")),
    ]);

    let root = sink.dom().root().unwrap().id;
    let w = DomWriter::new(&sink);
    let before = sink.with_dom(|dom| dom.children_of_kind(root, ElementKind::Todo).next().unwrap().id);
    for frame in todo_tool("todo", "shorter", "rm", &[todo_phase("Deploy", &[("Release", "pending")])], false) {
        mapper.apply(Input::Frame(Incoming::from_json(frame)), &w).unwrap();
    }
    sink.with_dom(|dom| {
        assert_eq!(todo_rows(dom), [("Release", Some("pending"), Some("Deploy"))]);
        let ids: Vec<_> = dom.children_of_kind(root, ElementKind::Todo).map(|node| node.id).collect();
        assert_eq!(ids, [before]);
    });
    for frame in todo_tool("todo", "clear", "rm", &[], false) {
        mapper.apply(Input::Frame(Incoming::from_json(frame)), &w).unwrap();
    }
    assert!(sink.with_dom(|dom| dom.children_of_kind(root, ElementKind::Todo).next().is_none()));
}

#[test]
fn omp_native_import_projects_the_latest_canonical_todos_on_the_active_branch() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("todos.jsonl");
    let mut entries = vec![
        json!({"type":"session","id":"native","version":3}),
        json!({"type":"message","id":"call","parentId":null,"message":{"role":"assistant","content":[{"type":"toolCall","id":"a","name":"todo","arguments":{"op":"init"}}]}}),
        json!({"type":"message","id":"result","parentId":"call","message":{"role":"toolResult","toolCallId":"a","toolName":"todo","isError":false,"details":{"op":"init","phases":[todo_phase("Initial", &[("Original", "completed")])]}}}),
    ];
    let import = |entries: &[Value]| {
        std::fs::write(&file, entries.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
        let sink = MemorySink::new();
        <OmpNative as NativeCodec>::import(&file, &sink).unwrap();
        sink.dom()
    };
    assert_eq!(todo_rows(&import(&entries)), [("Original", Some("done"), Some("Initial"))]);

    entries.extend([
        json!({"type":"custom","id":"edit","parentId":"result","customType":"user_todo_edit","data":{"phases":[todo_phase("Edited", &[("Replacement", "blocked"), ("Follow-up", "pending")])]}}),
        json!({"type":"custom","id":"abandoned","parentId":"result","customType":"user_todo_edit","data":{"phases":[]}}),
        json!({"type":"message","id":"view","parentId":"edit","message":{"role":"toolResult","toolName":"todo","details":{"op":"view","phases":[]}}}),
        json!({"type":"custom","id":"hud","parentId":"view","customType":"todo_hud_state","data":{"visibility":"dismissed"}}),
    ]);
    assert_eq!(todo_rows(&import(&entries)), [
        ("Replacement", Some("blocked"), Some("Edited")),
        ("Follow-up", Some("pending"), Some("Edited")),
    ]);
}

#[test]
fn native_sessions_round_trip() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../omgui-harness/fixtures/omp/native");
    for fixture in std::fs::read_dir(dir).unwrap() {
        round_trip::<OmpNative>(&fixture.unwrap().path());
    }
}

fn native_calls(path: &Path) -> (Vec<(Option<String>, i64)>, usize) {
    let sink = MemorySink::new();
    <OmpNative as NativeCodec>::import(path, &sink).unwrap();
    let dom = sink.dom();
    let calls = dom.iter().filter(|n| n.kind == ElementKind::Call).map(|n| (n.str_attr(attr::CALL_ID).map(Into::into), n.int_attr(attr::ENDED).unwrap() - n.int_attr(attr::STARTED).unwrap())).collect();
    (calls, dom.iter().filter(|n| n.kind == ElementKind::Ext && n.text.contains("tool_execution_start")).count())
}

#[test]
fn native_import_times_calls_from_omp_start_and_result_stamps() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../omgui-harness/fixtures/omp/native/call_timing.jsonl");
    let (calls, starts) = native_calls(&fixture);
    assert_eq!(calls, ["a", "b", "c", "d"].map(|id| (Some(id.to_owned()), 3000)));
    assert_eq!(starts, 2);

    let sink = MemorySink::new();
    let session = sink.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, vec![(attr::ID, omgui_core_api::Value::from("s")), (attr::HARNESS, "omp".into()), (attr::NODE, "n".into()), (attr::CREATED, 1_000_i64.into())], "")).unwrap().node;
    let turn = sink.commit(Draft::insert(session, ElementKind::Turn, vec![(attr::STARTED, omgui_core_api::Value::from(1_000_i64))], "")).unwrap().node;
    sink.commit(Draft::insert(turn, ElementKind::Message, vec![(attr::ROLE, omgui_core_api::Value::from("user"))], "go")).unwrap();
    let call = sink.commit(Draft::insert(turn, ElementKind::Call, vec![(attr::CALL_ID, omgui_core_api::Value::from("x")), (attr::TOOL, "bash".into()), (attr::STARTED, 2_000_i64.into()), (attr::ENDED, 7_000_i64.into())], "")).unwrap().node;
    sink.commit(Draft::insert(call, ElementKind::Result, Vec::<(&str, omgui_core_api::Value)>::new(), "ok")).unwrap();
    let draft = sink.commit(Draft::insert(turn, ElementKind::Call, [(attr::CALL_ID, "draft"), (attr::TOOL, "edit"), (attr::STATUS, "cancelled")], "")).unwrap().node;
    sink.commit(Draft::insert(draft, ElementKind::Input, [(attr::FORMAT, "json")], r#"{"input":"[notes.txt#ABCD]"#)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("fresh.jsonl");
    <OmpNative as NativeCodec>::export(&sink.dom(), &out).unwrap();
    assert_eq!(native_calls(&out), (vec![(Some("x".to_owned()), 5000)], 1));
    round_trip::<OmpNative>(&out);
}

#[test]
fn omp_narration_is_visible_in_place_but_replays_as_signed_thinking() {
    let update = |event: Value| json!({"type":"message_update","messageId":"m",
        "message":{"role":"assistant"},"assistantMessageEvent":event});
    let (mut mapper, sink) = feed_into(Mapper::new, &[
        json!({"$":"send","id":"p","text":"Check the scores"}),
        update(json!({"type":"thinking_start","contentIndex":0})),
        update(json!({"type":"thinking_end","contentIndex":0,"content":"Check the totals.",
            "block":{"type":"thinking","narration":false}})),
        update(json!({"type":"thinking_start","contentIndex":1})),
        update(json!({"type":"thinking_delta","contentIndex":1,"delta":"Wave 3 is done."})),
    ]);
    let id = sink.with_dom(|dom| dom.iter().find(|n| n.text == "Wave 3 is done." && n.is_thinking()).unwrap().id);
    let w = DomWriter::new(&sink);
    let end = update(json!({"type":"thinking_end","contentIndex":1,"content":"Wave 3 is done.",
        "block":{"type":"thinking","narration":true,"thinkingSignature":"signed-update"}}));
    mapper.apply(Input::Frame(Incoming::from_json(end)), &w).unwrap();
    sink.with_dom(|dom| assert!(!dom.get(id).unwrap().is_thinking()));
    for frame in [
        json!({"type":"message_end","messageId":"m","message":{"role":"assistant"}}),
        json!({"type":"tool_execution_start","toolCallId":"run","toolName":"read","args":{}}),
        json!({"type":"tool_execution_end","toolCallId":"run","toolName":"read","result":{"content":[]}}),
        json!({"type":"prompt_result","id":"p","agentInvoked":true,"status":"completed"}),
    ] {
        mapper.apply(Input::Frame(Incoming::from_json(frame)), &w).unwrap();
    }
    let check = |dom: &Dom| {
        let turn = dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap();
        let rows: Vec<_> = dom.children(turn.id).filter(|n| n.str_attr(attr::ROLE) == Some("assistant") || n.kind == ElementKind::Call)
            .map(|n| (n.kind, n.text.as_str(), n.is_thinking())).collect();
        assert_eq!(rows, [(ElementKind::Message, "Check the totals.", true),
            (ElementKind::Message, "Wave 3 is done.", false), (ElementKind::Call, "", false)]);
    };
    let dir = tempfile::tempdir().unwrap();
    let reopened = reopen_journal(&sink, dir.path());
    check(&reopened);
    let path = dir.path().join("live.jsonl");
    OmpNative::export(&reopened, &path).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    let answer = raw.lines().map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|entry| entry["message"]["role"] == "assistant").unwrap();
    assert_eq!(answer["message"]["content"][1], json!({"type":"thinking","thinking":"Wave 3 is done.",
        "narration":true,"thinkingSignature":"signed-update"}));
    let imported = MemorySink::new();
    OmpNative::import(&path, &imported).unwrap();
    imported.with_dom(check);
    OmpNative::export(&imported.dom(), &path).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), raw);
}

#[test]
fn omp_narration_uses_the_matching_full_update_or_unfinished_message_block() {
    let update = |event: Value| json!({"type":"message_update","messageId":"m",
        "message":{"role":"assistant"},"assistantMessageEvent":event});
    let (_, dom) = feed(Mapper::new, &[
        update(json!({"type":"thinking_start","contentIndex":0})),
        update(json!({"type":"thinking_end","contentIndex":0,"content":"Ordinary thought"})),
        update(json!({"type":"thinking_start","contentIndex":1})),
        update(json!({"type":"thinking_end","contentIndex":1,"content":"First update",
            "partial":{"content":[{"type":"thinking"},{"type":"thinking","narration":true}]}})),
        update(json!({"type":"thinking_start","contentIndex":2})),
        update(json!({"type":"thinking_delta","contentIndex":2,"delta":"Second update"})),
        json!({"type":"message_end","messageId":"m","message":{"role":"assistant","content":[
            {"type":"thinking"},{"type":"thinking","narration":true},{"type":"thinking","narration":true}]}}),
    ]);
    for (text, thinking) in [("Ordinary thought", true), ("First update", false), ("Second update", false)] {
        assert_eq!(dom.iter().find(|n| n.text == text).unwrap().is_thinking(), thinking, "{text}");
    }
}

#[test]
fn omp_exported_live_history_keeps_the_response_and_resume_models() {
    let (_, dom) = feed(Mapper::new, &[
        json!({"$":"send", "id":"p", "text":"What is two plus two?"}),
        json!({"type":"agent_start"}),
        json!({"type":"message_start", "messageId":"m", "message":{"role":"assistant"}}),
        json!({"type":"message_update", "messageId":"m", "message":{"role":"assistant"},
            "assistantMessageEvent":{"type":"text_start","contentIndex":0}}),
        json!({"type":"message_update", "messageId":"m", "message":{"role":"assistant"},
            "assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Four."}}),
        json!({"type":"message_end", "messageId":"m", "message":{"role":"assistant",
            "api":"openai-completions", "provider":"original", "model":"route/model", "usage":{"input":12,"output":2}}}),
        json!({"type":"prompt_result", "id":"p", "agentInvoked":true, "status":"completed"}),
        json!({"type":"config_update", "model":{"provider":"selected","id":"next-model"}}),
    ]);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.jsonl");
    <OmpNative as NativeCodec>::export(&dom, &path).unwrap();
    let exported = std::fs::read_to_string(&path).unwrap();
    let entries: Vec<Value> = exported.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let assistant = entries.iter().find(|entry| entry["message"]["role"] == "assistant").unwrap();
    assert_eq!(assistant["message"]["api"], "openai-completions");
    assert_eq!(assistant["message"]["provider"], "original");
    assert_eq!(assistant["message"]["model"], "route/model");
    assert_eq!(assistant["message"]["usage"]["input"], 12);

    let imported = MemorySink::new();
    <OmpNative as NativeCodec>::import(&path, &imported).unwrap();
    imported.with_dom(|dom| {
        assert_eq!(dom.root().unwrap().str_attr(attr::MODEL), Some("selected/next-model"));
        let answer = dom.iter().find(|node| node.text == "Four.").unwrap();
        assert_eq!(answer.str_attr(attr::MODEL), Some("original/route/model"));
    });
}

#[test]
fn omp_reexport_extends_native_history_without_inventing_a_model_selector() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.jsonl");
    let native = concat!(
        "{\"type\":\"session\",\"version\":3,\"id\":\"source\",\"cwd\":\"/fixture\"}\n",
        "{\"type\":\"model_change\",\"id\":\"m\",\"parentId\":null,\"model\":\"old/selected\"}\n",
        "{\"type\":\"message\",\"id\":\"u\",\"parentId\":\"m\",\"message\":{\"role\":\"user\",\"content\":\"Earlier prompt\"}}\n",
    );
    std::fs::write(&path, native).unwrap();
    let imported = MemorySink::new();
    <OmpNative as NativeCodec>::import(&path, &imported).unwrap();
    let root = imported.with_dom(|dom| dom.root().unwrap().id);
    let w = DomWriter::new(&imported);
    let turn = w.insert(root, ElementKind::Turn, [(attr::STARTED, 1_000_i64)], "").unwrap();
    w.insert(turn, ElementKind::Message, [(attr::ROLE, "user")], "Later prompt").unwrap();
    let answer = w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant")], "Later response").unwrap();
    w.insert(answer, ElementKind::Usage, [(attr::MODEL, "observed/model")], "").unwrap();

    for (selector, expected) in [("next/selected", "next/selected"), ("unqualified", "old/selected")] {
        w.set(root, attr::MODEL, selector).unwrap();
        <OmpNative as NativeCodec>::export(&imported.dom(), &path).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().starts_with(native));
        let restored = MemorySink::new();
        <OmpNative as NativeCodec>::import(&path, &restored).unwrap();
        restored.with_dom(|dom| {
            assert_eq!(dom.root().unwrap().str_attr(attr::MODEL), Some(expected));
            let answer = dom.iter().find(|node| node.text == "Later response").unwrap();
            assert_eq!(answer.str_attr(attr::MODEL), Some("observed/model"));
        });
    }
}

#[test]
fn omp_reexport_persists_a_new_selector_without_a_turn() {
    check_omp_selector_switch("fallback", "fixture/a", "fixture/b");
}

#[test]
fn omp_reexport_persists_a_switch_back_to_default_without_a_turn() {
    check_omp_selector_switch("smol", "fixture/b", "fixture/a");
}

fn check_omp_selector_switch(role: &str, initial: &str, selection: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("switched.jsonl");
    let native = [
        r#"{"type":"session","version":3,"id":"source","cwd":"/fixture"}"#,
        r#"{"type":"model_change","id":"a","parentId":null,"model":"fixture/a"}"#,
        r#"{"type":"message","id":"u","parentId":"a","message":{"role":"user","content":"Earlier prompt"}}"#,
        r#"{"type":"message","id":"answer","parentId":"u","message":{"role":"assistant","api":"openai-completions","provider":"fixture","model":"a","content":[{"type":"text","text":"Earlier response"}]}}"#,
        r#"{"type":"model_change","id":"abandoned","parentId":"u","model":"fixture/c"}"#,
        &format!(r#"{{"type":"model_change","id":"leaf","parentId":"answer","role":"{role}","model":"fixture/b"}}"#),
        "",
    ].join("\n");
    let import = || {
        let sink = MemorySink::new();
        <OmpNative as NativeCodec>::import(&path, &sink).unwrap();
        sink
    };
    let export = |sink: &MemorySink| {
        <OmpNative as NativeCodec>::export(&sink.dom(), &path).unwrap();
        std::fs::read_to_string(&path).unwrap()
    };

    std::fs::write(&path, &native).unwrap();
    let imported = import();
    let (root, initial_model) = imported.with_dom(|dom| {
        let root = dom.root().unwrap();
        (root.id, root.str_attr(attr::MODEL).unwrap().to_owned())
    });
    assert_eq!(export(&imported), native, "an untouched export must preserve the active branch and native selection");

    DomWriter::new(&imported).set(root, attr::MODEL, selection).unwrap();
    let switched = export(&imported);
    let appended = switched.strip_prefix(&native).expect("historical response and other native entries must remain byte-identical");
    let change: Value = serde_json::from_str(appended).expect("the pending selection must be appended as a single entry");
    assert_eq!(change["type"], "model_change");
    assert_eq!(change["parentId"], "leaf");
    assert_eq!(change["model"], selection);
    assert_eq!(initial_model, initial);
    let restored = import();
    restored.with_dom(|dom| {
        assert_eq!(dom.root().unwrap().str_attr(attr::MODEL), Some(selection));
        let answer = dom.iter().find(|node| node.text == "Earlier response").unwrap();
        assert_eq!(answer.str_attr(attr::MODEL), Some("fixture/a"));
    });
    assert_eq!(export(&restored), switched, "the appended selection must round-trip without further changes");
}

#[test]
fn project_history_lists_titles_newest_first_once_and_deletes_with_sidecars() {
    let dir = tempfile::tempdir().unwrap();
    let (agent, project, other) = (dir.path().join("agent"), dir.path().join("p"), dir.path().join("o"));
    std::fs::create_dir_all(project.join("sub")).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let write = |rel: &str, lines: &[Value], secs: u64| {
        let path = agent.join("sessions").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
        path
    };
    let header = |id: &str, cwd: &Path| json!({"type": "session", "id": id, "cwd": cwd.join("sub/..").to_string_lossy()});
    let titled = write("a/t.jsonl", &[json!({"type": "title", "title": "Prefix"}), header("t", &project)], 30);
    write("a/dup-old.jsonl", &[header("dup", &project)], 10);
    let dup = write("b/dup-new.jsonl", &[header("dup", &project)], 40);
    std::fs::create_dir_all(dup.with_extension("").join("subagents")).unwrap();
    write("a/foreign.jsonl", &[header("foreign", &other)], 50);
    write("a/bad.jsonl", &[json!({"type": "message"}), header("bad", &project)], 50);
    write("a/relative.jsonl", &[json!({"type": "session", "id": "rel", "cwd": "p"})], 50);
    write("a/nested/deep.jsonl", &[header("deep", &project)], 50);
    let listed = |agent: &Path| project_history(agent, &project).unwrap().into_iter().map(|s| (s.id, s.title)).collect::<Vec<_>>();
    assert_eq!(listed(&agent), [("dup".into(), "dup-new".into()), ("t".into(), "Prefix".into())]);
    assert_eq!(project_session(&titled, &project).unwrap().unwrap().modified, 30_000);
    assert!(project_history(&dir.path().join("none"), &project).unwrap().is_empty());
    delete_project_session(&agent, &project, "dup").unwrap();
    assert!(!dup.exists() && !dup.with_extension("").exists());
    assert_eq!(listed(&agent), [("t".into(), "Prefix".into())]);
    assert_eq!(delete_project_session(&agent, &project, "foreign").unwrap_err().code, Errc::NotFound);
}

#[tokio::test]
async fn one_shot_runs_a_role_without_session_or_memory_and_reports_failures() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "").unwrap();
    std::fs::write(dir.path().join("answer"), "answer").unwrap();
    let omp = OneShot::new(fake.executable().to_owned(), dir.path());
    assert_eq!((omp.summarize())("Summarize: ".into(), "the input".into()).await.unwrap(), "answer");
    let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
    let args = read("args");
    let args: Vec<&str> = args.lines().collect();
    assert!(["-p", "--no-session", "--no-tools", "--no-title"].iter().all(|f| args.contains(f)), "{args:?}");
    assert_eq!(args[args.iter().position(|a| *a == "--model").unwrap() + 1], "@smol");
    assert_eq!((read("overlay"), read("stdin")), (MEMORY_OFF.to_owned(), "Summarize: the input".to_owned()));
    assert_eq!(omp.pick(Some(" a/b ")), "a/b");
    assert!(omp.ask("@smol", "fail").await.unwrap_err().message.contains("no smol model configured"));
    let echoed = (omp.summarize())("".into(), "echo mail@host and @local://x".into()).await.unwrap();
    assert_eq!(read("stdin"), "echo mail@\u{200B}host and @\u{200B}local://x", "omp sees no `@path` mentions in the input");
    assert_eq!(echoed, "echo mail@host and @local://x", "the reply comes back without the guard");
    assert!(OneShot::new(dir.path().join("absent"), dir.path()).ask("@smol", "hi").await.unwrap_err().message.contains("can't run"));
}

#[tokio::test]
async fn an_existing_summarizer_follows_omp_activation_and_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let install = |name: &str| {
        let root = dir.path().join(name);
        std::fs::create_dir(&root).unwrap();
        let fake = FakeProcess::install(&root, "").unwrap();
        std::fs::write(root.join("answer"), name).unwrap();
        fake.executable().to_owned()
    };
    let program = omgui_harness_omp::OmpProgram::from(install("configured"));
    let summarize = OneShot::with_program(program.clone(), dir.path()).summarize();
    let ask = || summarize("Summarize: ".into(), "input".into());
    assert_eq!(ask().await.unwrap(), "configured");
    program.set_managed(Some(install("managed")));
    assert_eq!(ask().await.unwrap(), "managed");
    program.set_managed(None);
    assert_eq!(ask().await.unwrap(), "configured");
}

fn reply(command: &str, data: &str) -> String {
    format!("< {command} {command}\n> {{\"type\":\"response\",\"id\":\"{{{{{command}}}}}\",\"command\":\"{command}\",\"success\":true,\"data\":{data}}}\n")
}

fn failure(command: &str, error: &str) -> String {
    format!("< {command} {command}\n> {{\"type\":\"response\",\"id\":\"{{{{{command}}}}}\",\"command\":\"{command}\",\"success\":false,\"error\":\"{error}\"}}\n")
}

fn session_script(state: &str, audio: bool) -> String {
    let mut script = handshake_v2();
    for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog"] {
        script.push_str(&reply(command, "{}"));
    }
    script.push_str(&reply("get_state", state));
    if audio {
        script.push_str(&reply("live_stop", "null"));
    } else {
        script.push_str(&failure("live_stop", "Unknown command: live_stop"));
    }
    script
}

fn adapter(dir: &Path, fake: &FakeProcess) -> OmpAdapter {
    OmpAdapter::new(OmpAdapterConfig { executable: fake.executable().to_owned(), ..OmpAdapterConfig::new("owner", dir.join("state")) })
}

fn version_counting_wrapper(dir: &Path, fake: &FakeProcess) -> std::path::PathBuf {
    let count = dir.join("version-count");
    let harness = fake.executable().display();
    #[cfg(windows)]
    let wrapper = dir.join("wrap.cmd");
    #[cfg(not(windows))]
    let wrapper = dir.join("wrap");
    #[cfg(windows)]
    std::fs::write(&wrapper, format!("@echo off\r\nif \"%~1\"==\"--version\" echo x>>\"{}\"\r\n\"{}\" %*\r\n", count.display(), harness)).unwrap();
    #[cfg(not(windows))]
    omgui_exec::exec::write_executable(&wrapper, format!("#!/bin/sh\ncase \"$1\" in --version) printf x >> \"{}\" ;; esac\nexec \"{}\" \"$@\"\n", count.display(), harness)).unwrap();
    wrapper
}

fn version_probe_count(dir: &Path) -> usize {
    std::fs::read(dir.join("version-count")).unwrap_or_default().iter().filter(|&&byte| byte == b'x').count()
}

fn native_policy(cwd: &Path, mode: &str, approvals: Value, bash: Value) {
    let policy = json!({
        "tools.approvalMode": {"value": mode},
        "tools.approval": {"value": approvals},
        "bash.patterns": {"value": bash},
    });
    std::fs::write(cwd.join("native-policy.json"), policy.to_string()).unwrap();
}

const DELEGATION_HELP: &str = r#"
  --no-tools    Allow only the built-in tools named in --tools; load no MCP,
                LSP, extensions, custom tools or memory
  --approval-mode=<value>    Override tools.approvalMode for this session (always-ask|always-ask-cached|write|yolo)
  --no-extensions    Disable extension discovery
"#;

#[cfg(unix)]
const SANDBOX_HELP: &str = r#"
  --no-tools    Allow only the built-in tools named in --tools; load no MCP,
                LSP, extensions, custom tools or memory
  --no-extensions    Disable extension discovery
  --no-lsp    Disable language servers
  --no-skills    Disable skills
  --no-prewalk    Disable prewalk
  --no-rules    Disable rules
  --no-context-files    Disable context files
  --no-title    Disable session titles
  --approval-mode=<value>    Override tools.approvalMode for this session (always-ask|always-ask-cached|write|yolo)
"#;

#[cfg(unix)]
fn sandbox_tool(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(), description: "A sandbox tool".into(), input_schema: json!({"type": "object"}),
        read_only: false, destructive: false,
        run: Arc::new(|_: CallCtx, _: Value| async { Ok(ToolOutput::text("")) }.boxed()),
    }
}

#[cfg(unix)]
fn sandbox_script(state: &str) -> String {
    let mut script = handshake_v2();
    for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog", "set_host_tools"] {
        script.push_str(&reply(command, "{}"));
    }
    script.push_str(&reply("get_state", state));
    script.push_str(&failure("live_stop", "Unknown command: live_stop"));
    script
}

#[cfg(unix)]
fn sandbox_config(dir: &Path) -> SessionConfig {
    SessionConfig {
        session_id: "worker".into(), cwd: dir.to_owned(), sandbox_only: true, approval_mode: Some("yolo".into()),
        host_tools: ["sandbox_bash", "sandbox_read", "sandbox_write", "sandbox_list"].map(sandbox_tool).to_vec(),
        ..Default::default()
    }
}

#[tokio::test]
async fn goal_continuation_defaults_to_rpc_without_overriding_explicit_omp_config() {
    let dir = tempfile::tempdir().unwrap();
    let state = json!({"sessionId":"native-1","sessionFile":"native.jsonl","isStreaming":false});
    let fake = FakeProcess::install(dir.path(), &session_script(&state.to_string(), false)).unwrap();
    let program = fake.executable().to_owned();
    std::fs::write(dir.path().join("help"), DELEGATION_HELP).unwrap();
    let adapter = OmpAdapter::new(OmpAdapterConfig::new("owner", dir.path().join("state")));
    let scope = |modes| json!({"goal.continuationModes": {"value": modes}});
    let user_overlays = ["first.yml", "last.yml"];
    for (case, global, project, overlays, delegated, expected) in [
        ("unset", Some(json!({})), json!({}), false, false, json!(["interactive", "rpc"])),
        ("global empty", Some(scope(json!([]))), json!({}), false, false, json!([])),
        ("project interactive", Some(json!({})), scope(json!(["interactive"])), false, true, json!(["interactive"])),
        ("user overlay", Some(json!({})), json!({}), true, false, json!(["interactive"])),
        ("global probe failed", None, json!({}), false, false, json!(["interactive"])),
        ("invalid project probe", Some(json!({})), json!([]), false, false, json!(["interactive"])),
    ] {
        let cwd = tempfile::tempdir_in(dir.path()).unwrap();
        let agent = cwd.path().join("agent");
        std::fs::create_dir(&agent).unwrap();
        if let Some(global) = &global {
            std::fs::write(agent.join("config.json"), global.to_string()).unwrap();
        }
        std::fs::write(cwd.path().join("project.json"), project.to_string()).unwrap();
        let files = if overlays {
            for (file, modes) in user_overlays.into_iter().zip([r#"["rpc"]"#, r#"["interactive"]"#]) {
                std::fs::write(cwd.path().join(file), format!("goal:\n  continuationModes: {modes}\n")).unwrap();
            }
            std::env::join_paths(user_overlays).unwrap().into_string().unwrap()
        } else {
            String::new()
        };
        let config = SessionConfig {
            session_id: "app-1".into(), cwd: cwd.path().to_owned(), executable: Some(program.clone()),
            delegated_access: delegated.then_some(AccessLevel::Full),
            delegation_source_cwd: delegated.then(|| cwd.path().to_owned()),
            env: [
                ("PI_CODING_AGENT_DIR".into(), agent.to_string_lossy().into_owned()),
                ("PI_CONFIG_FILES".into(), files),
            ].into(),
            ..Default::default()
        };
        let sink = Arc::new(WatchSink::default());
        for resume in [false, true] {
            let session = if resume {
                adapter.resume(config.clone(), &sink.inner.dom(), sink.clone()).await
            } else {
                adapter.start(config.clone(), sink.clone()).await
            }.unwrap();
            session.shutdown().await.unwrap();
            let args = fake.args();
            assert_eq!(args.windows(2).any(|pair| pair == ["--resume", "native.jsonl"]), resume);

            let files = fake.env().remove("PI_CONFIG_FILES").unwrap_or_default();
            let paths: Vec<_> = std::env::split_paths(&files).filter(|path| !path.as_os_str().is_empty()).collect();
            if overlays {
                assert!(paths.ends_with(&user_overlays.map(std::path::PathBuf::from)));
            }
            let scoped = |config: &Value| config.get("goal.continuationModes").and_then(|entry| entry.get("value")).cloned();
            let mut modes = scoped(&project).or_else(|| global.as_ref().and_then(scoped)).unwrap_or(json!(["interactive"]));
            for path in paths.iter().map(|path| cwd.path().join(path))
                .chain(args.windows(2).filter(|pair| pair[0] == "--config").map(|pair| cwd.path().join(&pair[1]))) {
                let contents = std::fs::read_to_string(path).unwrap();
                if let Some(modes_json) = contents.lines().find_map(|line| line.strip_prefix("  continuationModes: ")) {
                    modes = serde_json::from_str(modes_json).unwrap();
                }
            }
            assert_eq!(modes, expected, "{case}, resume={resume}");
        }
    }
}

fn delegated_fake(dir: &Path, script: &str) -> (OmpAdapter, FakeProcess) {
    delegated_fake_with_help(dir, script, DELEGATION_HELP)
}

fn delegated_fake_with_help(dir: &Path, script: &str, help: &str) -> (OmpAdapter, FakeProcess) {
    let fake = FakeProcess::install(dir, script).unwrap();
    native_policy(dir, "yolo", json!({}), json!([]));
    std::fs::write(dir.join("help"), help).unwrap();
    std::fs::write(dir.join("version"), "19.4.1\n").unwrap();
    let mut adapter = adapter(dir, &fake);
    adapter.config.approval_mode = Some("yolo".into());
    (adapter, fake)
}

#[tokio::test]
async fn delegated_omp_scopes_native_tools_and_approval_to_the_granted_level() {
    let state = r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"grep"},{"name":"glob"},{"name":"find"}]}"#;
    for (level, mode) in [
        (AccessLevel::ReadOnly, "always-ask"),
        (AccessLevel::Ask, "always-ask"),
        (AccessLevel::Edits, "write"),
        (AccessLevel::Full, "yolo"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut adapter, fake) = delegated_fake(dir.path(), &session_script(state, false));
        if level == AccessLevel::Full {
            adapter.config.approval_mode = Some("always-ask".into());
            native_policy(dir.path(), "always-ask", json!({"edit":"deny"}), json!([]));
        }
        assert!(adapter.delegation_access().is_empty(), "unprobed executable must not advertise delegation");
        assert!(adapter.availability().await.is_ready());
        assert_eq!(adapter.delegation_access(), &AccessLevel::ALL);
        let config = SessionConfig {
            session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(level),
            delegation_source_cwd: Some(dir.path().to_owned()), effort: Some("low".into()), ..Default::default()
        };
        let session = adapter.start(config, Arc::new(WatchSink::default())).await.unwrap();
        session.shutdown().await.unwrap();
        let args = fake.args();
        assert!(!args.iter().any(|arg| arg == "--allow-home"));
        assert_eq!(args.iter().any(|arg| arg == "--no-tools"), level == AccessLevel::ReadOnly);
        assert_eq!(args.iter().any(|arg| arg == "--no-extensions"), level != AccessLevel::Full);
        if level == AccessLevel::Full {
            let overlays: Vec<_> = args.windows(2).filter(|pair| pair[0] == "--config").map(|pair| std::fs::read_to_string(&pair[1]).unwrap()).collect();
            assert_eq!(overlays, [MEMORY_OFF], "Full should not overlay native per-tool policy");
        }
        assert_eq!(args.windows(2).find(|pair| pair[0] == "--approval-mode").map(|pair| pair[1].as_str()), Some(mode));
        assert!(args.iter().any(|arg| arg == "--thinking=low"));
        let tools = args.iter().find_map(|arg| arg.strip_prefix("--tools="));
        assert_eq!(tools, (level == AccessLevel::ReadOnly).then_some("read,grep,glob,find"));
        if level != AccessLevel::ReadOnly {
            assert!(!args.iter().any(|arg| matches!(arg.as_str(), "--no-skills" | "--no-rules" | "--no-context-files")));
        }
    }
}

#[tokio::test]
async fn delegated_omp_requires_verified_tool_isolation_and_approval_support() {
    let dir = tempfile::tempdir().unwrap();
    let script = session_script(r#"{"sessionId":"native-1","isStreaming":false}"#, false);
    let (modern, _) = delegated_fake(dir.path(), &script);
    assert!(modern.availability().await.is_ready());
    let legacy = tempfile::tempdir().unwrap();
    let help = "  --no-tools    Disable all built-in tools\n  --approval-mode=<value>    Session approval mode (always-ask|write)";
    let (old, fake) = delegated_fake_with_help(legacy.path(), &script, help);
    assert!(old.availability().await.is_ready());
    assert!(old.delegation_access().is_empty());
    let config = SessionConfig {
        session_id: "child".into(), cwd: dir.path().to_owned(), delegation_source_cwd: Some(dir.path().to_owned()),
        executable: Some(old.config.executable.clone()), ..Default::default()
    };
    for (level, message) in [
        (AccessLevel::ReadOnly, "can't disable native MCP"),
        (AccessLevel::Ask, "lacks session approval overrides"),
        (AccessLevel::Full, "lacks the yolo session approval override"),
    ] {
        let error = modern.start(SessionConfig { delegated_access: Some(level), ..config.clone() }, Arc::new(WatchSink::default())).await.err().unwrap();
        assert_eq!(error.code, Errc::Unsupported);
        assert!(error.message.contains(message), "{}", error.message);
    }
    assert!(fake.args().is_empty(), "the configured default's support must not authorize launching a different executable");
}

#[tokio::test]
async fn delegated_omp_can_fall_back_to_a_verified_no_native_tools_session() {
    let dir = tempfile::tempdir().unwrap();
    let script = session_script(r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[]}"#, false);
    let help = DELEGATION_HELP.replace("Allow only the built-in tools named in --tools;", "Disable all built-in tools;");
    let (adapter, fake) = delegated_fake_with_help(dir.path(), &script, &help);
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.delegation_access().contains(&AccessLevel::ReadOnly));
    let config = SessionConfig {
        session_id: "child".into(), cwd: dir.path().to_owned(), delegation_source_cwd: Some(dir.path().to_owned()),
        delegated_access: Some(AccessLevel::ReadOnly), ..Default::default()
    };
    let session = adapter.start(config, Arc::new(WatchSink::default())).await.unwrap();
    session.shutdown().await.unwrap();
    assert!(fake.args().iter().any(|arg| arg == "--no-tools"));
    assert!(!fake.args().iter().any(|arg| arg.starts_with("--tools=")));
}

#[tokio::test]
async fn delegated_omp_read_only_verifies_its_active_tool_roster() {
    let read_only = |dir: &Path, disabled: &[&str]| SessionConfig {
        session_id: "child".into(), cwd: dir.to_owned(), delegation_source_cwd: Some(dir.to_owned()),
        delegated_access: Some(AccessLevel::ReadOnly),
        disabled_tools: disabled.iter().map(|name| (*name).to_owned()).collect(), ..Default::default()
    };
    let cases: [(&str, &[&str], Errc, &str); 3] = [
        (r#"{"sessionId":"native-1","isStreaming":false}"#, &[], Errc::Unsupported, "read-only"),
        (r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"bash"}]}"#, &[], Errc::PermissionDenied, "bash"),
        (r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"grep"},{"name":"glob"},{"name":"find"}]}"#, &["grep"], Errc::PermissionDenied, "grep"),
    ];
    for (state, disabled, code, needle) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (adapter, _fake) = delegated_fake(dir.path(), &session_script(state, false));
        let error = adapter.start(read_only(dir.path(), disabled), Arc::new(WatchSink::default())).await.err().unwrap();
        assert_eq!(error.code, code, "{}", error.message);
        assert!(error.message.contains(needle), "{}", error.message);
    }
    let dir = tempfile::tempdir().unwrap();
    let state = r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"glob"},{"name":"find"}]}"#;
    let (adapter, fake) = delegated_fake(dir.path(), &session_script(state, false));
    let session = adapter.start(read_only(dir.path(), &["grep"]), Arc::new(WatchSink::default())).await.unwrap();
    session.shutdown().await.unwrap();
    assert!(fake.args().iter().any(|arg| arg == "--tools=read,glob,find"));
}

#[tokio::test]
async fn delegated_omp_read_only_accepts_read_tools_it_could_not_pin() {
    let help = DELEGATION_HELP.replace("Allow only the built-in tools named in --tools;", "Disable all built-in tools;");
    let config = |dir: &Path| SessionConfig {
        session_id: "child".into(), cwd: dir.to_owned(), delegation_source_cwd: Some(dir.to_owned()),
        delegated_access: Some(AccessLevel::ReadOnly), ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let state = r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"grep"}]}"#;
    let (adapter, fake) = delegated_fake_with_help(dir.path(), &session_script(state, false), &help);
    let session = adapter.start(config(dir.path()), Arc::new(WatchSink::default())).await.unwrap();
    session.shutdown().await.unwrap();
    assert!(!fake.args().iter().any(|arg| arg.starts_with("--tools=")), "the roster was not pinned");

    let dir = tempfile::tempdir().unwrap();
    let state = r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"bash"}]}"#;
    let (adapter, _fake) = delegated_fake_with_help(dir.path(), &session_script(state, false), &help);
    let error = adapter.start(config(dir.path()), Arc::new(WatchSink::default())).await.err().unwrap();
    assert_eq!(error.code, Errc::PermissionDenied, "{}", error.message);
    assert!(error.message.contains("`bash`"), "the refusal names the tool that is not a read tool: {}", error.message);
}

#[cfg(unix)]
#[tokio::test]
async fn sandbox_only_omp_launch_offers_only_the_explicit_host_tools() {
    let dir = tempfile::tempdir().unwrap();
    let dumped = json!([
        {"name": "sandbox_bash"}, {"name": "sandbox_read"}, {"name": "sandbox_write"}, {"name": "sandbox_list"},
    ]);
    let state = json!({"sessionId": "native-1", "isStreaming": false, "dumpTools": dumped}).to_string();
    let (adapter, fake) = delegated_fake_with_help(dir.path(), &sandbox_script(&state), SANDBOX_HELP);
    assert!(adapter.capabilities().sandbox_only, "OMP implements the sandbox-only launch");
    let session = adapter.start(sandbox_config(dir.path()), Arc::new(WatchSink::default())).await.unwrap();
    let args = fake.args();
    for flag in ["--no-tools", "--no-extensions", "--no-lsp", "--no-skills", "--no-prewalk", "--no-rules", "--no-context-files", "--no-title"] {
        assert!(args.iter().any(|arg| arg == flag), "missing {flag}: {args:?}");
    }
    assert!(!args.iter().any(|arg| arg.starts_with("--tools=")), "a worker gets no built-in tools: {args:?}");
    assert!(args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "always-ask"), "the parent's yolo must not carry over: {args:?}");
    let policy = args.windows(2).rfind(|pair| pair[0] == "--config").map(|pair| pair[1].clone()).unwrap();
    let overlay: Value = serde_json::from_slice(&std::fs::read(policy).unwrap()).unwrap();
    assert_eq!((overlay["extensions"].clone(), overlay["mcp"]["enableProjectConfig"].clone()), (json!([]), json!(false)), "{overlay}");
    let approvals = overlay["tools"]["approval"].as_object().unwrap();
    let mut names: Vec<_> = approvals.keys().cloned().collect();
    names.sort();
    assert_eq!(names, ["sandbox_bash", "sandbox_list", "sandbox_read", "sandbox_write"], "only registered host tools are pre-approved");
    assert!(approvals.values().all(|value| value == "allow"));
    session.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn sandbox_only_omp_launch_refuses_an_unverified_help_page() {
    let dir = tempfile::tempdir().unwrap();
    let (adapter, fake) = delegated_fake_with_help(dir.path(), "", DELEGATION_HELP);
    let error = adapter.start(sandbox_config(dir.path()), Arc::new(WatchSink::default())).await.err().unwrap();
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.contains("sandbox-only"), "{}", error.message);
    assert!(fake.args().is_empty(), "an unverified OMP must not be spawned");
}

#[cfg(unix)]
#[tokio::test]
async fn sandbox_only_omp_launch_refuses_an_unverifiable_or_wider_tool_roster() {
    for (state, code, needle) in [
        (json!({"sessionId": "native-1", "isStreaming": false}), Errc::Unsupported, "active tools"),
        (json!({"sessionId": "native-1", "isStreaming": false, "dumpTools": [{"name": "sandbox_read"}, {"name": "bash"}]}), Errc::PermissionDenied, "bash"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (adapter, fake) = delegated_fake_with_help(dir.path(), &sandbox_script(&state.to_string()), SANDBOX_HELP);
        let error = adapter.start(sandbox_config(dir.path()), Arc::new(WatchSink::default())).await.err().unwrap();
        assert_eq!(error.code, code, "{}", error.message);
        assert!(error.message.contains(needle), "{}", error.message);
        assert!(!fake.args().is_empty(), "the roster is checked on the running session");
    }
}

#[tokio::test]
async fn omp_mcp_plugin_dirs_follow_the_installed_help() {
    let plugin_help = format!("{DELEGATION_HELP}\n  --plugin-dir <path>        Load plugin from directory");
    for (help, expected) in [(DELEGATION_HELP, false), (plugin_help.as_str(), true)] {
        let dir = tempfile::tempdir().unwrap();
        let (adapter, _fake) = delegated_fake_with_help(dir.path(), "", help);
        assert!(adapter.availability().await.is_ready());
        assert_eq!(adapter.capabilities().has(Feature::McpPluginDirs), expected);
    }
}

#[tokio::test]
async fn omp_picker_availability_skips_help_and_leaves_capabilities_for_launch() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "exit 88\n").unwrap();
    std::fs::write(dir.path().join("version"), "19.5.0\n").unwrap();
    let plugin_help = format!("{DELEGATION_HELP}\n  --plugin-dir <path>        Load plugin from directory\n");
    std::fs::write(dir.path().join("help"), plugin_help).unwrap();
    let count = dir.path().join("help-count");
    std::fs::write(&count, "").unwrap();
    let probes = || std::fs::metadata(&count).unwrap().len();
    let adapter = adapter(dir.path(), &fake);

    let availability = adapter.picker_availability().await;
    assert!(availability.is_ready(), "{availability:?}");
    assert_eq!(probes(), 0, "the picker never reads help");
    assert!(adapter.delegation_access().is_empty(), "picker grants no delegation");
    assert!(!adapter.capabilities().has(Feature::McpPluginDirs), "picker grants no plugin dirs");

    adapter.ensure_capabilities().await;
    assert_eq!(probes(), 1, "launch preparation probes help");
    assert_eq!(adapter.delegation_access(), &AccessLevel::ALL);
    assert!(adapter.capabilities().has(Feature::McpPluginDirs));
}

#[tokio::test]
async fn omp_concurrent_availability_shares_help_and_preserves_instance_capabilities() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "exit 88\n").unwrap();
    std::fs::write(dir.path().join("version"), "19.5.0\n").unwrap();
    let help = dir.path().join("help");
    let plugin_help = format!("{DELEGATION_HELP}\n  --plugin-dir <path>        Load plugin from directory\n");
    std::fs::write(&help, &plugin_help).unwrap();
    let count = dir.path().join("help-count");
    std::fs::write(&count, "").unwrap();
    let probes = || std::fs::metadata(&count).unwrap().len();
    let first = adapter(dir.path(), &fake);
    let second = adapter(dir.path(), &fake);

    let (first_ready, second_ready) = futures::join!(first.availability(), second.availability());
    assert!(first_ready.is_ready() && second_ready.is_ready(), "{first_ready:?} {second_ready:?}");
    assert_eq!(probes(), 1, "independent adapters share one concurrent help probe");
    for instance in [&first, &second] {
        assert_eq!(instance.delegation_access(), &AccessLevel::ALL);
        assert!(instance.capabilities().has(Feature::McpPluginDirs), "each instance records the shared help");
    }

    assert!(first.availability().await.is_ready());
    assert_eq!(probes(), 2, "an explicit probe refreshes after completion");
    assert!(first.availability().await.is_ready());
    assert_eq!(probes(), 3, "completed probes are not cached");

    std::fs::write(&help, DELEGATION_HELP).unwrap();
    assert!(second.availability().await.is_ready());
    assert_eq!(probes(), 4);
    assert!(!second.capabilities().has(Feature::McpPluginDirs), "the second instance refreshes its own capabilities");
    assert!(first.capabilities().has(Feature::McpPluginDirs), "another instance's refresh does not rewrite this one");
}

#[tokio::test]
async fn omp_concurrent_help_failure_shares_and_failed_launches_retry() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "exit 88\n").unwrap();
    std::fs::write(dir.path().join("version"), "19.5.0\n").unwrap();
    std::fs::write(dir.path().join("help"), DELEGATION_HELP).unwrap();
    let failure = dir.path().join("help-stderr");
    std::fs::write(&failure, "probe failed\n").unwrap();
    let count = dir.path().join("help-count");
    std::fs::write(&count, "").unwrap();
    let probes = || std::fs::metadata(&count).unwrap().len();
    let first = adapter(dir.path(), &fake);
    let second = adapter(dir.path(), &fake);

    let (first_probe, second_probe) = futures::join!(first.availability(), second.availability());
    for probe in [&first_probe, &second_probe] {
        assert_eq!(probe.status, AvailabilityStatus::Unknown);
        assert_eq!(probe.detail.as_deref(), Some("probe_failed: --help exit 1"));
    }
    assert_eq!(probes(), 1, "concurrent help failures share one process");
    assert!(first.delegation_access().is_empty() && second.delegation_access().is_empty());

    std::fs::remove_file(&failure).unwrap();
    futures::join!(first.ensure_capabilities(), second.ensure_capabilities());
    assert_eq!(probes(), 2, "failed detection is retried by the next launch");
    assert_eq!(first.delegation_access(), &AccessLevel::ALL);
    assert_eq!(second.delegation_access(), &AccessLevel::ALL);
    futures::join!(first.ensure_capabilities(), second.ensure_capabilities());
    assert_eq!(probes(), 2, "warm launches reuse the successful detection");
}

#[tokio::test]
async fn omp_concurrent_availability_for_different_executables_does_not_share_help() {
    let first_dir = tempfile::tempdir().unwrap();
    let second_dir = tempfile::tempdir().unwrap();
    let mut adapters = Vec::new();
    for dir in [&first_dir, &second_dir] {
        let fake = FakeProcess::install(dir.path(), "exit 88\n").unwrap();
        std::fs::write(dir.path().join("version"), "19.5.0\n").unwrap();
        std::fs::write(dir.path().join("help"), DELEGATION_HELP).unwrap();
        std::fs::write(dir.path().join("help-count"), "").unwrap();
        adapters.push(adapter(dir.path(), &fake));
    }
    let (first, second) = futures::join!(adapters[0].availability(), adapters[1].availability());
    assert!(first.is_ready() && second.is_ready(), "{first:?} {second:?}");
    for dir in [&first_dir, &second_dir] {
        assert_eq!(std::fs::metadata(dir.path().join("help-count")).unwrap().len(), 1);
    }
}

#[tokio::test]
async fn omp_and_omp2_share_concurrent_version_probes() {
    let dir = tempfile::tempdir().unwrap();
    let script = r#"< set_dom_subscription sub
> {"type":"response","id":{{sub}},"success":true}
< get_state st
> {"type":"response","id":{{st}},"success":true,"data":{"sessionId":"native-7"}}
"#;
    let fake = FakeProcess::install(dir.path(), script).unwrap();
    std::fs::write(dir.path().join("help"), DELEGATION_HELP).unwrap();
    std::fs::write(dir.path().join("version"), "19.5.0\n").unwrap();
    let wrapper = version_counting_wrapper(dir.path(), &fake);
    std::fs::write(dir.path().join("version-count"), "").unwrap();
    let omp = OmpAdapter::new(OmpAdapterConfig { executable: wrapper.clone(), ..OmpAdapterConfig::new("owner", dir.path().join("state")) });
    let omp2 = omgui_harness::kit::EngineAdapter::new(&omgui_harness_omp2::DIALECT, wrapper);
    let (omp_ready, omp2_ready) = futures::join!(omp.availability(), omp2.availability());
    assert!(omp_ready.is_ready(), "{omp_ready:?}");
    assert!(omp2_ready.is_ready(), "{omp2_ready:?}");
    assert_eq!(version_probe_count(dir.path()), 1, "OMP and OMP² share one concurrent version probe");
}

#[tokio::test]
async fn omp_interop_probe_retries_failure_and_caches_negative_support() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "exit 88\n").unwrap();
    let help = dir.path().join("help");
    let failure = dir.path().join("help-stderr");
    let count = dir.path().join("help-count");
    std::fs::write(dir.path().join("version"), "19.5.0\n").unwrap();
    std::fs::write(&help, DELEGATION_HELP).unwrap();
    std::fs::write(&failure, "probe failed\n").unwrap();
    std::fs::write(&count, "").unwrap();
    let probes = || std::fs::metadata(&count).unwrap().len();
    let adapter = adapter(dir.path(), &fake);

    futures::join!(adapter.ensure_capabilities(), adapter.ensure_capabilities());
    assert_eq!(probes(), 1, "concurrent launches share one probe");
    assert!(!adapter.capabilities().has(Feature::McpPluginDirs));

    std::fs::remove_file(failure).unwrap();
    adapter.ensure_capabilities().await;
    assert_eq!(probes(), 2, "a failed probe is retried on the next launch");
    assert!(!adapter.delegation_access().is_empty(), "a successful probe records delegation support");
    assert!(!adapter.capabilities().has(Feature::McpPluginDirs), "no plugin support is a successful result");
    adapter.ensure_capabilities().await;
    assert_eq!(probes(), 2, "a warm launch spawns no probe");

    assert!(adapter.availability().await.is_ready());
    assert_eq!(probes(), 3);
    assert!(adapter.availability().await.is_ready());
    assert_eq!(probes(), 4, "an explicit probe always refreshes");
    std::fs::write(help, format!("{DELEGATION_HELP}\n  --plugin-dir <path>        Load plugin from directory\n")).unwrap();
    assert!(adapter.availability().await.is_ready());
    assert!(adapter.capabilities().has(Feature::McpPluginDirs), "plugin support follows the installed help");
    adapter.ensure_capabilities().await;
    assert_eq!(probes(), 5, "a warm launch reuses the refreshed result");
}

#[tokio::test]
async fn delegated_omp_refuses_app_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let (adapter, fake) = delegated_fake(dir.path(), "");
    for level in AccessLevel::ALL {
        let config = SessionConfig {
            delegated_access: Some(level),
            mcp_servers: vec![McpServerSpec { name: "external".into(), transport: McpTransport::Stdio {
                command: "external-mcp".into(), args: Vec::new(), env: Default::default(),
            }}],
            session_id: "child".into(), cwd: dir.path().to_owned(), ..Default::default()
        };
        let error = adapter.start(config, Arc::new(WatchSink::default())).await.err().unwrap();
        assert_eq!((error.code, error.message.as_str()), (Errc::Unsupported, "target_access_unsupported"));
    }
    assert!(fake.args().is_empty(), "must not start RPC with unsupported MCP");
}

#[tokio::test]
async fn delegated_edits_keep_operator_denies_and_downgrade_grants_without_rewriting_bash() {
    let dir = tempfile::tempdir().unwrap();
    let (adapter, fake) = delegated_fake(dir.path(), &session_script(r#"{"sessionId":"native-1","isStreaming":false}"#, false));
    let cwd = dir.path().to_owned();
    let config = SessionConfig {
        session_id: "child".into(), cwd: cwd.clone(), delegation_source_cwd: Some(cwd.clone()), delegated_access: Some(AccessLevel::Edits),
        disabled_tools: vec!["debug".into()], ..Default::default()
    };
    let bash = json!([
        {"match":"git status*", "approval":"prompt"},
        {"match":"git *", "approval":"deny"}
    ]);
    native_policy(&cwd, "always-ask", json!({"write":"deny", "edit":"prompt", "eval":" ALLOW "}), bash);
    let session = adapter.start(config, Arc::new(WatchSink::default())).await.unwrap();
    let args = fake.args();
    assert!(args.windows(2).any(|pair| pair[0] == "--approval-mode" && pair[1] == "always-ask"), "Edits must retain the lead's stricter mode");
    let overlay = args.windows(2).rfind(|pair| pair[0] == "--config").unwrap();
    let overlay: Value = serde_json::from_slice(&std::fs::read(&overlay[1]).unwrap()).unwrap();
    let approvals = overlay["tools"]["approval"].as_object().unwrap();
    assert!(!approvals.contains_key("write"), "must not replace an inherited deny");
    assert!(!approvals.contains_key("edit"), "must not replace an inherited prompt");
    assert_eq!(approvals.get("eval"), Some(&Value::Null), "an inherited eval grant must fall back to exec-tier approval");
    assert_eq!(approvals.get("debug"), Some(&json!("deny")), "disabled tools must not be callable even if OMP adds them");
    assert!(overlay.get("bash").is_none(), "OMP must evaluate the original ordered restrictions");
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn delegated_omp_refuses_a_bash_grant_and_missing_source_restrictions_in_a_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let (adapter, fake) = delegated_fake(dir.path(), "");
    let cwd = dir.path().to_owned();
    let mut config = SessionConfig {
        session_id: "child".into(), cwd: cwd.clone(), delegation_source_cwd: Some(cwd.clone()),
        delegated_access: Some(AccessLevel::Ask), ..Default::default()
    };
    native_policy(&cwd, "yolo", json!({}), json!([
        {"match":"git status*", "approval":"allow"},
        {"match":"git *", "approval":"deny"},
    ]));
    let error = adapter.start(config.clone(), Arc::new(WatchSink::default())).await.err().unwrap();
    assert_eq!(error.code, Errc::Unsupported);
    assert!(error.message.contains("Bash allow patterns") && !error.message.contains("use Full"));
    assert!(fake.args().is_empty());

    let checkout = cwd.join("worktree");
    std::fs::create_dir(&checkout).unwrap();
    config.cwd = checkout.clone();
    let settings_file = |path: &Path| path.join("native-policy.json");
    let baseline = json!({
        "tools.approvalMode": {"value":"yolo"},
        "tools.approval": {"value":{"write":"deny"}, "source":"project"},
        "tools.restrictedFolders": {"value":["private"]},
        "bash.patterns": {"value":[{"match":"git *","approval":"deny"}]},
        "disabledExtensions": {"value":["unsafe-extension"]},
        "mcp.enableProjectConfig": {"value":false},
    });
    std::fs::write(settings_file(&cwd), baseline.to_string()).unwrap();
    for (key, value) in [
        ("tools.approval", json!({})),
        ("tools.restrictedFolders", json!([])),
        ("bash.patterns", json!([])),
        ("disabledExtensions", json!([])),
        ("mcp.enableProjectConfig", json!(true)),
    ] {
        let mut target = baseline.clone();
        target[key]["value"] = value;
        std::fs::write(settings_file(&checkout), target.to_string()).unwrap();
        for level in [AccessLevel::Ask, AccessLevel::Full] {
            let error = adapter.start(SessionConfig { delegated_access: Some(level), ..config.clone() }, Arc::new(WatchSink::default())).await.err().unwrap();
            assert_eq!(error.code, Errc::Unsupported, "{key} at {level:?}");
            assert!(error.message.contains("lead's settings"), "{key}: {}", error.message);
        }
    }
    assert!(fake.args().is_empty(), "must not start RPC with a weaker checkout policy");
}

#[tokio::test]
async fn delegated_omp_ignores_harmless_worktree_differences_but_keeps_read_limits() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path();
    let checkout = source.join("worktree");
    std::fs::create_dir(&checkout).unwrap();
    let (adapter, fake) = delegated_fake(source, &session_script(r#"{"sessionId":"native-1","isStreaming":false,"dumpTools":[]}"#, false));
    let settings = |model: &str, theme: &str, provenance: &str, folders: Value| json!({
        "defaultModel": {"value":model},
        "theme": {"value":theme},
        "tools.outputMaxColumns": {"value":theme.len()},
        "tools.approvalMode": {"value":"yolo"},
        "tools.approval": {"value":{"read":"prompt", "write":"deny"}, "source":provenance},
        "tools.restrictedFolders": {"value":folders},
        "bash.patterns": {"value":[]},
    }).to_string();
    std::fs::write(source.join("native-policy.json"), settings("lead/model", "dark", "global", json!(["private"]))).unwrap();
    let config = SessionConfig {
        session_id: "child".into(), cwd: checkout.clone(), delegation_source_cwd: Some(source.to_owned()), ..Default::default()
    };
    for (level, folders, native_reads) in [
        (AccessLevel::ReadOnly, json!(["private"]), true),
        (AccessLevel::ReadOnly, json!([]), false),
        (AccessLevel::Edits, json!(["private"]), false),
        (AccessLevel::Full, json!(["private"]), false),
    ] {
        std::fs::write(checkout.join("native-policy.json"), settings("child/model", "light", "local", folders)).unwrap();
        let state = if native_reads {
            json!({"sessionId":"native-1","isStreaming":false,"dumpTools":[{"name":"read"},{"name":"grep"},{"name":"glob"},{"name":"find"}]}).to_string()
        } else {
            json!({"sessionId":"native-1","isStreaming":false,"dumpTools":[]}).to_string()
        };
        std::fs::write(source.join("script"), session_script(&state, false)).unwrap();
        let session = adapter.start(SessionConfig { delegated_access: Some(level), ..config.clone() }, Arc::new(WatchSink::default())).await.unwrap();
        session.shutdown().await.unwrap();
        assert_eq!(fake.args().iter().any(|arg| arg == "--tools=read,grep,glob,find"), native_reads, "{level:?}");
    }
}

#[tokio::test]
async fn delegated_omp_ask_surfaces_and_replies_to_native_write_approval() {
    let dir = tempfile::tempdir().unwrap();
    let mut script = session_script(r#"{"sessionId":"native-1","isStreaming":false}"#, false);
    script.push_str(&reply("prompt", r#"{"agentInvoked":true}"#));
    script.push_str(r#"> {"type":"agent_start"}
> {"type":"tool_execution_start","toolCallId":"write-1","toolName":"write","args":{"path":"note.txt","content":"note"}}
> {"type":"extension_ui_request","id":"write-approval","method":"select","title":"Allow tool: write\nPath: note.txt","options":["Approve","Deny"]}
< extension_ui_response
> {"type":"tool_execution_end","toolCallId":"write-1","toolName":"write","result":"denied","isError":true}
> {"type":"prompt_result","status":"completed","agentInvoked":true}
"#);
    let (adapter, fake) = delegated_fake(dir.path(), &script);
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig {
        session_id: "child".into(), cwd: dir.path().to_owned(), delegated_access: Some(AccessLevel::Ask),
        delegation_source_cwd: Some(dir.path().to_owned()), named: true, ..Default::default()
    };
    let session = adapter.start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Write a note".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    let approval = |dom: &Dom| dom.iter().find(|node| node.kind == ElementKind::Decision).map(|node| node.id);
    sink.until("native write approval", |dom| approval(dom).is_some()).await;
    let decision = sink.inner.with_dom(|dom| {
        let decision = approval(dom).unwrap();
        let call = dom.iter().find(|node| node.kind == ElementKind::Call).unwrap();
        assert_eq!(dom.get(decision).unwrap().attr(attr::CALL), Some(&call.id.into()));
        decision
    });
    session.answer(decision, Answer { values: vec!["deny".into()], by: "owner".into(), reason: None }).await.unwrap();
    session.shutdown().await.unwrap();
    let frames = fake.received();
    assert_eq!(frames.iter().find(|frame| frame["id"] == "write-approval").unwrap()["value"], "Deny");
}

const REWIND_TREE: &str = r#"[{"entry":{"id":"e1","parentId":null,"type":"message","message":{"role":"user","content":"target"}},"children":[]}]"#;

fn rewind_tree(leaf: Value) -> String {
    json!({"leafId":leaf, "tree":serde_json::from_str::<Value>(REWIND_TREE).unwrap()}).to_string()
}

fn rewind_todo_tree(leaf: Value) -> String {
    let mut target = serde_json::from_str::<Value>(REWIND_TREE).unwrap()[0].clone();
    target["entry"]["parentId"] = json!("prior-edit");
    json!({"leafId":leaf,"tree":[{
        "entry":{"id":"prior-edit","parentId":null,"type":"custom","customType":"user_todo_edit",
            "data":{"phases":[todo_phase("Earlier", &[("Prior task", "blocked")])]}},
        "children":[target]
    }]}).to_string()
}

#[tokio::test]
async fn omp_rewind_requires_a_matched_tree_entry_and_verified_destination() {
    for (response, leaf, error) in [
        (r#"{"cancelled":false,"editorText":"wrong draft"}"#, Some(json!("prior-edit")), None),
        (r#"{"cancelled":true}"#, Some(json!("e1")), Some(Errc::Cancelled)),
        (r#"{"cancelled":false}"#, Some(json!("wrong-leaf")), Some(Errc::Protocol)),
        (r#"{}"#, None, Some(Errc::Protocol)),
    ] {
        let mut script = session_script(r#"{"sessionId":"native-1","isStreaming":false}"#, false);
        script.push_str(&reply("get_tree", &rewind_todo_tree(json!("e1"))));
        script.push_str(&reply("navigate_tree", response));
        if let Some(leaf) = leaf {
            script.push_str(&reply("get_tree", &rewind_todo_tree(leaf)));
        }
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let sink = Arc::new(WatchSink::default());
        let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
        let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
        let writer = DomWriter::new(&sink.inner);
        let root = sink.inner.dom().root().unwrap().id;
        let turn = writer.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let target = writer.insert(turn, ElementKind::Message, [(attr::ROLE, "user"), ("x-omp-entry", r#"{"id":"e1"}"#)], "target").unwrap();
        writer.insert(root, ElementKind::Todo, [(attr::ID, "0"), (attr::STATE, "done"), (attr::ORIGIN, "harness")], "Later task").unwrap();
        let source = sink.inner.dom();
        let binding = RewindBinding { session_id: "app-1".into(), operation_id: "fixture".into(), target };
        let bound = binding.clone();
        let record_sink = sink.clone();
        let record = move |receipt: &RewindReceipt| {
            assert!(error.is_none());
            assert_eq!(receipt.binding, bound);
            assert_eq!(receipt.root_attrs, vec![
                ("x-rewind-entry".to_owned(), Some("e1".to_owned())),
                ("x-omp-rewind-todos".to_owned(), Some(r#"[["Prior task","blocked","Earlier"]]"#.to_owned())),
            ]);
            assert!(record_sink.inner.with_dom(|dom| dom.root().unwrap().str_attr("x-rewind-entry").is_none()));
            assert_eq!(todo_rows(&record_sink.inner.dom()), [("Later task", Some("done"), None)]);
            Ok(())
        };
        let wrong = session.rewind_in_place(&binding, &source, 0, "wrong prompt", &record).await;
        assert!(matches!(wrong, RewindOutcome::Unchanged(error) if error.code == Errc::InvalidArgument));
        let outcome = session.rewind_in_place(&binding, &source, 0, "target", &record).await;
        match error {
            None => assert!(matches!(outcome, RewindOutcome::Confirmed(receipt) if receipt.editor_text == "target")),
            Some(Errc::Cancelled) => assert!(matches!(outcome, RewindOutcome::Unchanged(error) if error.code == Errc::Cancelled)),
            Some(code) => assert!(matches!(outcome, RewindOutcome::Unknown(error) if error.code == code)),
        }
        assert!(sink.inner.with_dom(|dom| dom.root().unwrap().str_attr("x-rewind-entry").is_none()));
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn omp_rewind_matches_background_file_mentions_and_context_without_restoring_them_as_text() {
    let mut script = session_script(r#"{"sessionId":"native-1","isStreaming":false}"#, false);
    let tree = |leaf| rewind_tree(leaf).replace(r#""target""#, r#""target\n\n<app-context source=\"omgui\">\nBoard digest\n</app-context>\n\n@notes.txt @\"my report.pdf\"""#);
    script.push_str(&reply("get_tree", &tree(json!("e1"))));
    script.push_str(&reply("navigate_tree", r#"{"cancelled":false}"#));
    script.push_str(&reply("get_tree", &tree(Value::Null)));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    let writer = DomWriter::new(&sink.inner);
    let root = sink.inner.dom().root().unwrap().id;
    let turn = writer.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
    let target = writer.insert(turn, ElementKind::Message, [
        (attr::ROLE, "user"),
        (attr::EDITOR_FILES, r#"{"mentions":[],"images":{},"files":["notes.txt","my report.pdf"]}"#),
        (attr::APP_CONTEXT, "Board digest"),
    ], "target").unwrap();
    let source = sink.inner.dom();
    let binding = RewindBinding { session_id: "app-1".into(), operation_id: "fixture".into(), target };
    let outcome = session.rewind_in_place(&binding, &source, 0, "target", &|_| Ok(())).await;
    assert!(matches!(outcome, RewindOutcome::Confirmed(receipt) if receipt.editor_text == "target"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn omp_reopen_checks_that_the_saved_rewind_reaches_the_expected_leaf() {
    for (initial_leaf, restored_leaf, verified) in [
        (json!("e1"), Some(Value::Null), true),
        (json!("e1"), Some(json!("different-leaf")), false),
        (Value::Null, None, true),
    ] {
        let mut script = session_script(r#"{"sessionId":"native-1","isStreaming":false}"#, false);
        script.push_str(&reply("get_tree", &rewind_tree(initial_leaf)));
        let should_navigate = restored_leaf.is_some();
        if let Some(leaf) = restored_leaf {
            script.push_str(&reply("navigate_tree", r#"{"cancelled":false}"#));
            script.push_str(&reply("get_tree", &rewind_tree(leaf)));
        }
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let sink = Arc::new(WatchSink::default());
        let writer = DomWriter::new(&sink.inner);
        let cfg = SessionConfig { session_id: "app-1".into(), node: "owner".into(), cwd: dir.path().to_owned(), ..Default::default() };
        let attrs: Vec<(&str, omgui_core_api::Value)> = vec![
            (attr::ID, "app-1".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "owner".into()),
            (attr::CREATED, 1_i64.into()), (attr::SCHEMA, 1_i64.into()),
            ("x-rewind-entry", "e1".into()), ("x-omp-session-file", "native.jsonl".into()),
        ];
        writer.insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "").unwrap();
        let dom = sink.inner.dom();
        match adapter(dir.path(), &fake).resume(cfg, &dom, sink.clone()).await {
            Ok(session) if verified => session.shutdown().await.unwrap(),
            Err(error) if !verified => assert_eq!(error.code, Errc::Protocol),
            _ => panic!("unexpected reopen result for verified={verified}"),
        }
        assert_eq!(fake.received().iter().any(|frame| frame["type"] == "navigate_tree" && frame["entryId"] == "e1"), should_navigate);
        assert!(!fake.received().iter().any(|frame| frame["type"] == "prompt"), "reopening never prompts");
        if verified {
            sink.inner.with_dom(|dom| assert_eq!(dom.root().unwrap().str_attr(attr::NATIVE_ID), Some("native-1")));
        }
    }
}

#[tokio::test]
async fn omp_reopens_pending_calls_for_inspection_and_accepts_an_explicit_new_turn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("native.jsonl");
    std::fs::write(&path, concat!(
        "{\"type\":\"session\",\"version\":3,\"id\":\"native-1\"}\n",
        "{\"type\":\"message\",\"id\":\"u\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":\"Earlier prompt\"}}\n",
        "{\"type\":\"message\",\"id\":\"a\",\"parentId\":\"u\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"toolCall\",\"id\":\"stale\",\"name\":\"fixture_tool\",\"arguments\":{\"path\":\"/private/fixture-stale\"}}]}}\n",
        "{\"type\":\"custom\",\"id\":\"started\",\"parentId\":\"a\",\"customType\":\"tool_execution_start\",\"data\":{\"toolCallId\":\"stale\",\"toolName\":\"fixture_tool\",\"startedAt\":\"2026-01-01T00:00:00Z\"}}\n",
    )).unwrap();
    let mut script = String::from("stderr Previous session ended while 1 tool call remained pending: fixture_tool stale path `/private/fixture-stale`. The prior OMP process exited before recording tool result(s).\n");
    script.push_str(&handshake_v2());
    for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog"] {
        script.push_str(&reply(command, "{}"));
    }
    script.push_str(r#"< set_host_tools tools
> {"type":"host_tool_call","id":"stale","toolName":"fixture_tool","arguments":{"path":"/private/fixture-stale"}}
< host_tool_result
> {"type":"response","id":"{{tools}}","command":"set_host_tools","success":true,"data":{}}
"#);
    script.push_str(&reply("get_state", r#"{"sessionId":"native-1","sessionFile":"native.jsonl","isStreaming":false}"#));
    script.push_str(&failure("live_stop", "Unknown command: live_stop"));
    script.push_str(r#"< prompt fresh
> {"type":"response","id":"{{fresh}}","command":"prompt","success":true,"data":{"agentInvoked":true}}
> {"type":"host_tool_call","id":"fresh-tool","toolName":"fixture_tool","arguments":{"path":"new-work"}}
< host_tool_result
> {"type":"prompt_result","id":"{{fresh}}","status":"completed","agentInvoked":true}
"#);

    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    DomWriter::new(&sink.inner).insert(omgui_core_api::DOCUMENT, ElementKind::Session, vec![
        (attr::ID, omgui_core_api::Value::from("app-1")), (attr::HARNESS, "omp".into()), (attr::NODE, "owner".into()),
        (attr::CREATED, 1_i64.into()), (attr::TITLE, "Named".into()), ("x-omp-session-file", "native.jsonl".into()),
    ], "").unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let tool = ToolSpec {
        name: "fixture_tool".into(), description: "Record an explicit tool request".into(),
        input_schema: json!({"type":"object"}), read_only: false, destructive: false,
        run: Arc::new({
            let calls = calls.clone();
            move |_: CallCtx, args: Value| {
                let calls = calls.clone();
                async move {
                    calls.lock().unwrap().push(args);
                    Ok(ToolOutput::text("fresh tool ran"))
                }.boxed()
            }
        }),
    };
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), host_tools: vec![tool], ..Default::default() };
    let session = tokio::time::timeout(
        Duration::from_secs(5), adapter(dir.path(), &fake).resume(config, &sink.inner.dom(), sink.clone()),
    ).await.expect("reopening must not wait for a stale tool to run").unwrap();
    assert!(fake.args().windows(2).any(|args| args[0] == "--resume" && args[1] == "native.jsonl"));
    let before = fake.received();
    let rejected = before.iter().find(|frame| frame["type"] == "host_tool_result" && frame["id"] == "stale").unwrap();
    assert_eq!(rejected["isError"], true);
    let reason = rejected["result"]["content"][0]["text"].as_str().unwrap();
    assert!(reason.contains("while reopening a session") && !reason.contains("fixture-stale"), "{reason}");
    assert!(calls.lock().unwrap().is_empty(), "reopening ran the previously pending tool");
    assert!(!before.iter().any(|frame| matches!(frame["type"].as_str(), Some("prompt" | "resume"))));

    sink.until("a safe pending-call recovery notice", |dom| dom.iter().any(|node| {
        node.str_attr(attr::BY) == Some("recovery") && node.text.contains("OMGUI did not resubmit them")
            && node.text.contains("Check the transcript and any changes before retrying")
    })).await;
    sink.inner.with_dom(|dom| assert!(!omgui_core::xml::to_string(dom).contains("/private/fixture-stale")));
    tokio::time::timeout(Duration::from_secs(3), session.send(Prompt { text: "New work".into(), by: "owner".into(), ..Default::default() }))
        .await.expect("the explicit prompt should be acknowledged").unwrap();
    sink.until("the new turn to finish", |dom| dom.iter().any(|node| node.kind == ElementKind::Turn && node.int_attr(attr::ENDED).is_some())).await;
    session.shutdown().await.unwrap();
    assert_eq!(*calls.lock().unwrap(), [json!({"path":"new-work"})]);
    let frames = fake.received();
    let prompts: Vec<_> = frames.iter().filter(|frame| frame["type"] == "prompt").collect();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0]["message"], "New work");
    assert!(frames.iter().any(|frame| frame["id"] == "fresh-tool"
        && frame["result"]["content"][0]["text"] == "fresh tool ran" && frame["isError"].is_null()));
}

#[tokio::test]
async fn omp_pending_call_warning_is_redacted_from_an_exit_before_ready() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), concat!(
        "stderr earlier diagnostic\n",
        "stderr \x1b[33mPrevious session ended while 1 tool call remained pending: bash old command `private-first-line\x1b[39m\n",
        "stderr \x1b[33mThe prior OMP process exited before recording tool result(s).\x1b[39m\n",
        "stderr \x1b[33mprivate-continuation`. The prior OMP process exited before recording tool result(s).\x1b[39m\n",
        "exit 7\n",
    )).unwrap();
    let mut options = SpawnOptions::new(fake.executable());
    options.cwd = Some(dir.path().to_owned());
    options.args.extend(["--resume".into(), "native.jsonl".into()]);
    let result = tokio::time::timeout(Duration::from_secs(3), RpcClient::start(options)).await
        .expect("the child exit should complete startup without waiting for ready");
    let Err(failure) = result else { panic!("fixture never sends ready") };
    assert_eq!(failure.stage, "ready");
    let omgui_harness::kit::RpcError::Exited { status, stderr, .. } = failure.error else {
        panic!("expected the child exit diagnostic");
    };
    assert_eq!(status.and_then(|status| status.code()), Some(7));
    assert_eq!(stderr, "earlier diagnostic");
}

#[tokio::test]
async fn omp_reopen_todos_restore_and_reuse_legacy_nodes_without_adopting_app_todos() {
    for state_has_todos in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("native.jsonl");
        let phase = todo_phase("Restored", &[("Current", "blocked"), ("Carry", "completed")]);
        let mut state = json!({"sessionId":"native-1","sessionFile":path,"isStreaming":false});
        if state_has_todos {
            state["todoPhases"] = json!([phase]);
        } else {
            let header = json!({"type":"session","version":3,"id":"native-1"});
            let edit = json!({"type":"custom","id":"edit","parentId":null,"customType":"user_todo_edit","data":{"phases":[phase]}});
            std::fs::write(&path, format!("{header}\n{edit}\n")).unwrap();
        }
        let mut script = session_script(&state.to_string(), false);
        script.push_str(&reply("prompt", r#"{"agentInvoked":true}"#));
        for frame in todo_tool("todo", "next-call", "rm", &[todo_phase("Live", &[("Next", "in_progress")])], false) {
            script.push_str(&format!("> {frame}\n"));
        }
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let sink = Arc::new(WatchSink::default());
        let w = DomWriter::new(&sink.inner);
        let root = w.insert(omgui_core_api::DOCUMENT, ElementKind::Session, vec![
            (attr::ID, omgui_core_api::Value::from("app-1")), (attr::HARNESS, "omp".into()), (attr::NODE, "owner".into()),
            (attr::CREATED, 1_i64.into()), (attr::TITLE, "Named".into()), ("x-omp-session-file", path.to_string_lossy().into_owned().into()),
        ], "").unwrap();
        let app_todo = w.insert(root, ElementKind::Todo, [(attr::ID, "0"), (attr::ORIGIN, "app"), (attr::STATE, "in_progress")], "Plan mode").unwrap();
        let legacy = w.insert(root, ElementKind::Todo, [(attr::ID, "0"), (attr::STATE, "cancelled")], "Stale").unwrap();
        let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
        let session = adapter(dir.path(), &fake).resume(config, &sink.inner.dom(), sink.clone()).await.unwrap();
        assert_eq!(todo_rows(&sink.inner.dom()), [("Current", Some("blocked"), Some("Restored")), ("Carry", Some("done"), Some("Restored"))]);
        session.send(Prompt { text: "Continue".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
        sink.until("current todo replacement", |dom| todo_rows(dom) == [("Next", Some("in_progress"), Some("Live"))]).await;
        sink.inner.with_dom(|dom| {
            assert_eq!(dom.get(legacy).unwrap().text, "Next");
            assert_eq!(dom.get(app_todo).unwrap().text, "Plan mode");
            assert_eq!(dom.get(app_todo).unwrap().str_attr(attr::STATE), Some("in_progress"));
            assert_eq!(dom.children_of_kind(root, ElementKind::Todo).count(), 2);
        });
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn omp_reopen_todos_after_rewind_come_from_the_verified_branch_not_startup_state() {
    let wrong = todo_phase("Wrong branch", &[("Later task", "completed")]);
    let mut script = session_script(&json!({"sessionId":"native-1","todoPhases":[wrong]}).to_string(), false);
    script.push_str(&reply("get_tree", &rewind_todo_tree(json!("e1"))));
    script.push_str(&reply("navigate_tree", r#"{"cancelled":false}"#));
    script.push_str(&reply("get_tree", &rewind_todo_tree(json!("prior-edit"))));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let w = DomWriter::new(&sink.inner);
    w.insert(omgui_core_api::DOCUMENT, ElementKind::Session, vec![
        (attr::ID, omgui_core_api::Value::from("app-1")), (attr::HARNESS, "omp".into()), (attr::NODE, "owner".into()),
        (attr::CREATED, 1_i64.into()), ("x-rewind-entry", "e1".into()), ("x-omp-session-file", "native.jsonl".into()),
    ], "").unwrap();
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).resume(config, &sink.inner.dom(), sink.clone()).await.unwrap();
    assert_eq!(todo_rows(&sink.inner.dom()), [("Prior task", Some("blocked"), Some("Earlier"))]);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn startup_errors_name_the_stage_and_hide_omp_output() {
    let rejected = {
        let mut script = handshake_v2();
        for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog"] {
            script.push_str(&reply(command, "{}"));
        }
        script.push_str(&failure("get_state", "private-startup-value"));
        script
    };
    let cases = [
        ("spawn", String::new(), Errc::NotFound, true),
        ("ready", "stderr private-startup-value\nexit 3\n".to_owned(), Errc::Closed, false),
        ("get_state", rejected, Errc::Rejected, false),
    ];
    for (stage, script, code, missing) in cases {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let mut config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
        if missing {
            config.executable = Some(dir.path().join("no-such-omp"));
        }
        let error = adapter(dir.path(), &fake).start(config, Arc::new(WatchSink::default())).await.err().unwrap();
        assert_eq!(error.code, code, "{stage}");
        assert!(error.message.contains(stage), "{stage}: {error}");
        assert!(!error.message.contains("private-startup-value"), "{stage}: {error}");
    }
}

#[tokio::test]
async fn rejected_startup_shuts_down_with_a_full_event_queue() {
    let mut script = handshake_v2();
    for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog"] {
        script.push_str(&reply(command, "{}"));
    }
    let notification = "> {\"type\":\"future_event\"}\n";
    script.push_str(&notification.repeat(1024));
    script.push_str(&failure("get_state", "private-startup-value"));
    script.push_str(notification);
    script.push_str("> ");
    script.extend(std::iter::repeat_n(' ', 256 * 1024));
    script.push('\n');

    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let adapter = OmpAdapter::new(OmpAdapterConfig {
        executable: fake.executable().to_owned(),
        shutdown_grace: Duration::from_millis(180),
        ..OmpAdapterConfig::new("owner", dir.path().join("state"))
    });
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let result = tokio::time::timeout(Duration::from_secs(3), adapter.start(config, Arc::new(WatchSink::default())))
        .await.expect("startup rejection should shut down the child even with a full notification queue");
    let error = result.err().expect("the fake rejected startup");
    assert_eq!(error.code, Errc::Rejected);
    assert!(error.message.contains("get_state"), "{error}");
    assert!(!error.message.contains("private-startup-value"), "{error}");
}

#[tokio::test]
async fn dormant_omp_rewind_checks_the_native_identity_and_only_navigates_the_requested_target() {
    for actual_id in ["native-1", "wrong-session"] {
        let matches = actual_id == "native-1";
        let state = json!({"sessionId":actual_id, "sessionFile":"native.jsonl", "isStreaming":false});
        let mut script = session_script(&state.to_string(), false);
        if matches {
            script.push_str(&reply("get_tree", &rewind_tree(json!("e1"))));
            script.push_str(&reply("navigate_tree", r#"{"cancelled":false}"#));
            script.push_str(&reply("get_tree", &rewind_tree(Value::Null)));
        }
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let sink = Arc::new(WatchSink::default());
        let writer = DomWriter::new(&sink.inner);
        let config = SessionConfig { session_id: "app-1".into(), node: "owner".into(), cwd: dir.path().to_owned(), ..Default::default() };
        let attrs: Vec<(&str, omgui_core_api::Value)> = vec![
            (attr::ID, "app-1".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "owner".into()),
            (attr::CREATED, 1_i64.into()), (attr::SCHEMA, 1_i64.into()), (attr::NATIVE_ID, "native-1".into()),
            ("x-rewind-entry", "prior-rewind-entry".into()), ("x-omp-session-file", "native.jsonl".into()),
        ];
        let root = writer.insert(omgui_core_api::DOCUMENT, ElementKind::Session, attrs, "").unwrap();
        let turn = writer.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let target = writer.insert(turn, ElementKind::Message, [(attr::ROLE, "user"), ("x-omp-entry", "e1")], "target").unwrap();
        let source = sink.inner.dom();
        let reopened = adapter(dir.path(), &fake).resume_for_rewind(config, &source, sink.clone()).await;
        if matches {
            let reopened = reopened.expect("the native session matches the journal");
            assert!(!fake.received().iter().any(|frame| frame["type"] == "navigate_tree"));
            let binding = RewindBinding { session_id: "app-1".into(), operation_id: "dormant".into(), target };
            let record = |_: &RewindReceipt| Ok(());
            let outcome = reopened.rewind_in_place(&binding, &source, 0, "target", &record).await;
            assert!(matches!(outcome, RewindOutcome::Confirmed(receipt) if receipt.binding == binding));
            reopened.shutdown().await.unwrap();
        } else {
            let error = reopened.err().expect("a different native session must fail before rewinding");
            assert_eq!(error.code, Errc::Conflict);
            assert_eq!(sink.inner.dom().seq(), source.seq());
        }
        let received = fake.received();
        let navigated: Vec<_> = received.iter().filter(|frame| frame["type"] == "navigate_tree")
            .map(|frame| frame["entryId"].as_str().unwrap()).collect();
        assert_eq!(navigated, if matches { vec!["e1"] } else { Vec::new() });
    }
}

#[tokio::test]
async fn a_session_streams_asks_and_settles_against_a_fake_omp() {
    let mut script = session_script(r#"{"sessionId":"native-1","sessionFile":"/tmp/native-1.jsonl","isStreaming":false}"#, false);
    script.push_str(&reply("prompt", r#"{"agentInvoked":true}"#));
    let update = |event: &str| format!("> {{\"type\":\"message_update\",\"messageId\":\"m1\",\"message\":{{\"role\":\"assistant\"}},\"assistantMessageEvent\":{event}}}\n");
    script.push_str("> {\"type\":\"agent_start\"}\n");
    script.push_str(&update(r#"{"type":"text_start","contentIndex":0}"#));
    script.push_str(&update(r#"{"type":"text_delta","contentIndex":0,"delta":"Working"}"#));
    script.push_str("> {\"type\":\"tool_execution_start\",\"toolCallId\":\"call-1\",\"toolName\":\"read\",\"args\":{\"path\":\"a.rs\"}}\n");
    script.push_str("> {\"type\":\"tool_execution_end\",\"toolCallId\":\"call-1\",\"toolName\":\"read\",\"result\":\"file text\"}\n");
    script.push_str("> {\"type\":\"extension_ui_request\",\"id\":\"approval\",\"method\":\"confirm\",\"title\":\"Run?\",\"message\":\"write files\",\"timeout\":1000}\n< extension_ui_response\n");
    script.push_str(&update(r#"{"type":"text_end","contentIndex":0,"content":"Working"}"#));
    script.push_str("> {\"type\":\"prompt_result\",\"status\":\"completed\",\"agentInvoked\":true}\n");
    script.push_str("< prompt rename\n> {\"type\":\"response\",\"id\":\"{{rename}}\",\"command\":\"prompt\",\"success\":true,\"data\":{\"agentInvoked\":false}}\n");
    script.push_str("> {\"type\":\"session_info_update\",\"title\":\"Read a file\",\"sessionId\":\"native-1\"}\n");
    script.push_str("> {\"type\":\"command_output\",\"text\":\"Session renamed to Read a file.\"}\n");
    script.push_str("> {\"type\":\"thinking_level_changed\",\"thinkingLevel\":\"low\"}\n");
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let start = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), context: Some("Digest".into()), instructions: Some("Role".into()), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(start, sink.clone()).await.unwrap();
    assert!(!session.supports_live_voice());
    assert!(matches!(session.audio_request(AudioCommand::StartLive), Err(error) if error.code == Errc::Unsupported));
    let editor_files = DraftAttachments { files: vec!["a.rs".into(), "my notes.txt".into()], ..Default::default() };
    session.send(Prompt { text: "Please read".into(), by: "owner".into(), editor_files: editor_files.clone(), ..Default::default() }).await.unwrap();
    let waiting = |dom: &Dom| dom.iter().find(|n| n.kind == ElementKind::Decision).map(|n| n.id);
    sink.until("the approval", |dom| waiting(dom).is_some()).await;
    assert_eq!(session.state(), SessionState::Waiting);
    let decision = sink.inner.with_dom(waiting).unwrap();
    sink.inner.with_dom(|dom| {
        let card = dom.get(decision).unwrap();
        assert_eq!(card.int_attr(attr::TIMEOUT_MS), Some(1000));
        assert!(card.attr(attr::DEFAULT).is_none(), "OMP confirm has no provider-selected timeout answer");
    });
    session.answer(decision, Answer { values: vec!["allow_once".into()], by: "owner".into(), reason: None }).await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), session.wait_idle()).await.unwrap().unwrap();
    sink.until("the effort", |dom| dom.root().and_then(|r| r.str_attr(attr::EFFORT)) == Some("low")).await;
    let dom = sink.inner.dom();
    let root = dom.root().unwrap();
    assert_eq!((root.str_attr(attr::TITLE), root.str_attr(attr::NATIVE_ID)), (Some("Read a file"), Some("native-1")));
    assert!(!dom.iter().any(|n| n.text.contains("Session renamed") || n.text == "/rename"), "the rename stays out of the transcript");
    let user = dom.iter().find(|n| n.is_user_message()).unwrap();
    assert_eq!(user.text, "Please read");
    assert_eq!(DraftAttachments::from_message(user).unwrap(), editor_files);
    assert!(dom.iter().any(|n| n.kind == ElementKind::Message && n.text == "Working"));
    assert!(dom.iter().any(|n| n.kind == ElementKind::Result && n.text == "file text"));
    assert!(dom.iter().any(|n| n.kind == ElementKind::Turn && n.str_attr(attr::STATUS) == Some("done")));
    session.shutdown().await.unwrap();
    let frames = fake.received();
    assert_eq!(frames.iter().find(|frame| frame["id"] == "approval").unwrap()["confirmed"], json!(true));
    let prompts: Vec<_> = frames.iter().filter(|frame| frame["type"] == "prompt").map(|frame| frame["message"].as_str().unwrap()).collect();
    assert_eq!(prompts, ["Please read\n\n@a.rs @\"my notes.txt\"", "/rename"]);
    let args = fake.args();
    let file = |flag: &str| std::fs::read_to_string(&args[args.iter().position(|arg| arg == flag).unwrap() + 1]).unwrap();
    assert_eq!((&args[..2], file("--config"), file("--append-system-prompt")), (&["--mode".to_owned(), "rpc-ui".to_owned()][..], MEMORY_OFF.to_owned(), "Digest\n\nRole".to_owned()));
}

#[tokio::test]
async fn acknowledged_image_prompts_are_journaled_without_assistant_events() {
    use base64::Engine as _;
    use omgui_harness_api::Attachment;
    use omgui_core_api::schema::native_attr;

    let mut script = session_script(r#"{"sessionId":"native-1","isStreaming":false}"#, false);
    for _ in 0..2 {
        script.push_str(&reply("prompt", r#"{"agentInvoked":false}"#));
    }
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let pngs = [
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==",
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYPj/HwADAgH/5ncLrgAAAABJRU5ErkJggg==",
    ];
    let attachments = pngs.iter().enumerate().map(|(index, encoded)| {
        let path = dir.path().join(format!("{index}.png"));
        std::fs::write(&path, base64::engine::general_purpose::STANDARD.decode(encoded).unwrap()).unwrap();
        Attachment { path, mime: Some("image/png".into()) }
    }).collect::<Vec<_>>();
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig { session_id: "app-1".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();

    let image_only = vec!["a".repeat(24) + "1", "a".repeat(24) + "2"];
    let mixed = vec!["b".repeat(24) + "1"];
    session.send(Prompt { attachments: attachments.clone(), sent_images: image_only.clone(), ..Default::default() }).await.unwrap();
    session.send(Prompt { text: "Check the second image".into(), attachments: vec![attachments[1].clone()], sent_images: mixed.clone(), ..Default::default() }).await.unwrap();

    let dom = sink.dom();
    let messages = dom.iter().filter(|n| n.kind == ElementKind::Message).collect::<Vec<_>>();
    assert!(messages.iter().all(|m| m.is_user_message()));
    assert_eq!(messages.iter().map(|m| (m.text.as_str(), m.attr(native_attr::SENT_IMAGES).cloned())).collect::<Vec<_>>(),
        [("", Some(image_only.into())), ("Check the second image", Some(mixed.into()))]);

    session.shutdown().await.unwrap();
    let frames = fake.received();
    let wire = frames.iter().filter(|f| f["type"] == "prompt").collect::<Vec<_>>();
    assert_eq!(wire.len(), 2);
    assert_eq!(wire[0]["message"], "");
    assert_eq!(wire[0]["images"], json!(pngs.map(|data| json!({"type":"image","data":data,"mimeType":"image/png"}))));
    assert_eq!(wire[1]["images"], json!([{"type":"image","data":pngs[1],"mimeType":"image/png"}]));
}

async fn wait_for_omp_command(fake: &FakeProcess, command: &str, count: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while fake.received().iter().filter(|frame| frame["type"] == command).count() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap_or_else(|_| panic!("OMP did not read {count} {command} frame(s)"));
}

#[tokio::test]
async fn cancelled_prompt_waiter_keeps_one_unacknowledged_submission() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str("< prompt detached\n> {\"type\":\"command_output\",\"text\":\"command output before ACK\"}\nawait-file acknowledge\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{detached}}\",\"command\":\"prompt\",\"success\":true,\"data\":{\"agentInvoked\":false}}\n");
    script.push_str("< prompt latest\n");
    script.push_str("> {\"type\":\"agent_start\"}\nawait-file complete-turn\n");
    script.push_str("> {\"type\":\"prompt_result\",\"id\":\"{{latest}}\",\"status\":\"completed\",\"agentInvoked\":true}\n");
    script.push_str("< prompt after\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{latest}}\",\"command\":\"prompt\",\"success\":true,\"data\":{\"agentInvoked\":true}}\n");
    script.push_str("> {\"type\":\"thinking_level_changed\",\"thinkingLevel\":\"low\"}\nawait-file acknowledge-third\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{after}}\",\"command\":\"prompt\",\"success\":true,\"data\":{\"agentInvoked\":false}}\n");
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    let detached = String::from("/test ") + &"x".repeat(256 * 1024);
    let editor_files = DraftAttachments { files: vec!["notes.txt".into()], ..Default::default() };
    let mut waiter = Box::pin(session.send(Prompt {
        text: detached.clone(), by: "original author".into(), editor_files: editor_files.clone(), ..Default::default()
    }));
    tokio::select! {
        result = &mut waiter => panic!("detached prompt settled before its ACK: {result:?}"),
        () = wait_for_omp_command(&fake, "prompt", 1) => {}
    }
    drop(waiter);

    for _ in 1..8 {
        let error = tokio::time::timeout(Duration::from_secs(1), session.send(Prompt {
            text: "y".repeat(256 * 1024), ..Default::default()
        })).await.expect("overlap should be rejected without waiting for the missing ACK").unwrap_err();
        assert_eq!(error.code, Errc::Busy);
    }
    std::fs::write(dir.path().join("acknowledge"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    let mut waiter = Box::pin(session.send(Prompt { text: "latest prompt".into(), by: "new author".into(), ..Default::default() }));
    tokio::select! {
        result = &mut waiter => panic!("an anonymous agent_start cannot acknowledge the send: {result:?}"),
        () = sink.until("the actual turn", |dom| dom.iter().any(|n| n.kind == ElementKind::Turn && n.str_attr(attr::STATUS) == Some("running"))) => {}
    }
    assert!(sink.inner.with_dom(|dom| dom.iter().all(|n| n.text != "latest prompt")));
    drop(waiter);
    let overlap = tokio::time::timeout(Duration::from_secs(1), session.send(Prompt { text: "overlap".into(), ..Default::default() })).await.unwrap().unwrap_err();
    assert_eq!(overlap.code, Errc::Busy);
    std::fs::write(dir.path().join("complete-turn"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    let mut waiter = Box::pin(session.send(Prompt { text: "after identified result".into(), by: "third author".into(), ..Default::default() }));
    tokio::select! {
        biased;
        result = &mut waiter => panic!("the late ACK settled a different request: {result:?}"),
        () = sink.until("the frame after the late ACK", |dom| dom.root().and_then(|r| r.str_attr(attr::EFFORT)) == Some("low")) => {}
    }
    std::fs::write(dir.path().join("acknowledge-third"), "").unwrap();
    waiter.await.unwrap();
    session.shutdown().await.unwrap();

    sink.inner.with_dom(|dom| {
        let messages: Vec<_> = dom.iter().filter(|n| n.is_user_message()).collect();
        assert_eq!(messages.iter().map(|n| (n.text.as_str(), n.str_attr(attr::BY))).collect::<Vec<_>>(),
            [(detached.as_str(), Some("original author")), ("latest prompt", Some("new author")), ("after identified result", Some("third author"))]);
        assert_eq!(DraftAttachments::from_message(messages[0]).unwrap(), editor_files);
        let local_turn = messages[0].parent;
        let output = dom.iter().find(|n| n.text == "command output before ACK").unwrap();
        assert_eq!(output.parent, local_turn);
        assert_eq!(dom.children_of_kind(local_turn, ElementKind::Message).next().unwrap().id, messages[0].id);
        let turns: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Turn).collect();
        assert_eq!(turns.len(), 3);
        assert!(turns.iter().all(|n| n.str_attr(attr::STATUS) == Some("done")));
    });
    let frames = fake.received();
    let prompts: Vec<_> = frames.iter().filter(|f| f["type"] == "prompt").collect();
    assert_eq!(prompts.len(), 3);
    assert_eq!(prompts[1]["message"], "latest prompt");
}

#[tokio::test]
async fn cancelled_prompt_rejected_after_unrelated_anonymous_start_is_not_journaled() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(r#"< prompt rejected
await-file start-unrelated
> {"type":"agent_start"}
> {"type":"message_update","messageId":"unrelated","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"unrelated","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Unrelated work"}}
await-file reject
> {"type":"response","id":"{{rejected}}","command":"prompt","success":false,"error":"not accepted"}
> {"type":"thinking_level_changed","thinkingLevel":"low"}
await-file settle-unrelated
> {"type":"session_settled"}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    let mut waiter = Box::pin(session.send(Prompt {
        text: "rejected text".into(), by: "rejected author".into(),
        editor_files: DraftAttachments { files: vec!["rejected.txt".into()], ..Default::default() },
        ..Default::default()
    }));
    tokio::select! {
        result = &mut waiter => panic!("prompt settled before rejection: {result:?}"),
        () = wait_for_omp_command(&fake, "prompt", 1) => {}
    }
    drop(waiter);

    std::fs::write(dir.path().join("start-unrelated"), "").unwrap();
    sink.until("the unrelated reply", |dom| dom.iter().any(|n| n.text == "Unrelated work")).await;
    assert!(sink.inner.with_dom(|dom| dom.iter().all(|n| !n.is_user_message())));
    std::fs::write(dir.path().join("reject"), "").unwrap();
    sink.until("the frame after rejection", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("low")).await;
    assert_eq!(session.state(), SessionState::Running);
    std::fs::write(dir.path().join("settle-unrelated"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    session.shutdown().await.unwrap();

    sink.inner.with_dom(|dom| {
        let turns: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Turn).collect();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].str_attr(attr::STATUS), Some("done"));
        let rows: Vec<_> = dom.children_of_kind(turns[0].id, ElementKind::Message).collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "Unrelated work");
        assert_eq!(rows[0].str_attr(attr::ROLE), Some("assistant"));
        assert!(dom.iter().all(|n| !n.is_user_message() && n.str_attr(attr::BY) != Some("rejected author") && n.attr(attr::EDITOR_FILES).is_none()));
    });
}

#[tokio::test]
async fn cancelled_prompt_result_targets_the_turn_after_unrelated_named_result() {
    check_cancelled_prompt_result_target(UnrelatedResultTiming::SettlesTurn).await;
}

#[tokio::test]
async fn cancelled_prompt_result_targets_the_next_turn_when_the_unrelated_turn_settles_first() {
    check_cancelled_prompt_result_target(UnrelatedResultTiming::AfterSettlement).await;
}

#[tokio::test]
async fn cancelled_prompt_result_targets_the_next_turn_when_the_unrelated_result_arrives_late() {
    check_cancelled_prompt_result_target(UnrelatedResultTiming::AfterDetachedReply).await;
}

enum UnrelatedResultTiming {
    SettlesTurn,
    AfterSettlement,
    AfterDetachedReply,
}

async fn check_cancelled_prompt_result_target(timing: UnrelatedResultTiming) {
    let other_result = r#"> {"type":"prompt_result","id":"other-request","status":"completed","agentInvoked":true}
"#;
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(r#"< prompt detached
await-file start-turns
> {"type":"agent_start"}
> {"type":"message_update","messageId":"other","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"other","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Unrelated reply"}}
"#);
    if !matches!(timing, UnrelatedResultTiming::SettlesTurn) {
        script.push_str("> {\"type\":\"session_settled\"}\n");
    }
    if !matches!(timing, UnrelatedResultTiming::AfterDetachedReply) {
        script.push_str(other_result);
    }
    script.push_str(r#"> {"type":"agent_start"}
> {"type":"message_update","messageId":"actual","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"actual","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Detached reply"}}
await-file complete-detached
"#);
    if matches!(timing, UnrelatedResultTiming::AfterDetachedReply) {
        script.push_str(other_result);
    }
    script.push_str(r#"> {"type":"prompt_result","id":"{{detached}}","status":"completed","agentInvoked":true}
> {"type":"thinking_level_changed","thinkingLevel":"low"}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    let editor_files = DraftAttachments { files: vec!["detached.txt".into()], ..Default::default() };
    detach_omp_prompt(session.as_ref(), &fake, Prompt {
        text: "detached text".into(), by: "detached author".into(), editor_files: editor_files.clone(),
        ..Default::default()
    }, 1).await;

    std::fs::write(dir.path().join("start-turns"), "").unwrap();
    sink.until("second turn output", |dom| dom.iter().any(|n| n.text == "Detached reply")).await;
    assert!(sink.inner.with_dom(|dom| dom.iter().all(|n| !n.is_user_message())));
    std::fs::write(dir.path().join("complete-detached"), "").unwrap();
    sink.until("frame after the detached result", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("low")).await;

    sink.inner.with_dom(|dom| {
        let turns: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Turn).collect();
        let [other, actual] = turns.as_slice() else { panic!("expected two turns") };
        let mut rows = dom.children_of_kind(other.id, ElementKind::Message);
        let reply = rows.next().unwrap();
        assert_eq!((reply.str_attr(attr::ROLE), reply.text.as_str()), (Some("assistant"), "Unrelated reply"));
        assert!(rows.next().is_none(), "the unrelated turn must not acquire the detached prompt");
        let mut rows = dom.children_of_kind(actual.id, ElementKind::Message);
        let prompt = rows.next().unwrap();
        assert!(prompt.is_user_message());
        assert_eq!(prompt.text, "detached text");
        assert_eq!(prompt.str_attr(attr::BY), Some("detached author"));
        assert_eq!(DraftAttachments::from_message(prompt).unwrap(), editor_files);
        let reply = rows.next().unwrap();
        assert_eq!((reply.str_attr(attr::ROLE), reply.text.as_str()), (Some("assistant"), "Detached reply"));
        assert!(rows.next().is_none());
        assert_eq!(other.str_attr(attr::STATUS), Some("done"));
        assert_eq!(actual.str_attr(attr::STATUS), Some("done"));
    });
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    session.shutdown().await.unwrap();
}

async fn detach_omp_prompt(session: &dyn HarnessSession, fake: &FakeProcess, prompt: Prompt, count: usize) {
    let mut waiter = Box::pin(session.send(prompt));
    tokio::select! {
        result = &mut waiter => panic!("prompt returned before detachment: {result:?}"),
        () = wait_for_omp_command(fake, "prompt", count) => {}
    }
}

#[tokio::test]
async fn cancelled_slash_command_without_agent_invoked_ack_keeps_its_early_output() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(r#"< prompt detached
await-file emit-command-output
> {"type":"command_output","text":"Early command output"}
await-file acknowledge-command
> {"type":"response","id":"{{detached}}","command":"prompt","success":true,"data":{}}
> {"type":"thinking_level_changed","thinkingLevel":"low"}
await-file complete-command
> {"type":"prompt_result","id":"{{detached}}","status":"completed","agentInvoked":false}
> {"type":"thinking_level_changed","thinkingLevel":"high"}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    let editor_files = DraftAttachments { files: vec!["notes.txt".into()], ..Default::default() };
    detach_omp_prompt(session.as_ref(), &fake, Prompt {
        text: "/test".into(), by: "command author".into(), editor_files: editor_files.clone(), ..Default::default()
    }, 1).await;

    std::fs::write(dir.path().join("emit-command-output"), "").unwrap();
    sink.until("early command output", |dom| dom.iter().any(|n| n.text == "Early command output")).await;
    std::fs::write(dir.path().join("acknowledge-command"), "").unwrap();
    sink.until("the frame after the command ACK", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("low")).await;
    std::fs::write(dir.path().join("complete-command"), "").unwrap();
    sink.until("the frame after the command result", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("high")).await;

    sink.inner.with_dom(|dom| {
        let turns: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Turn).collect();
        let [turn] = turns.as_slice() else { panic!("the command and its output must share one turn") };
        assert_eq!(turn.str_attr(attr::STATUS), Some("done"));
        let rows: Vec<_> = dom.children_of_kind(turn.id, ElementKind::Message).collect();
        let [prompt, output] = rows.as_slice() else { panic!("expected the command followed by its output") };
        assert!(prompt.is_user_message());
        assert_eq!((prompt.text.as_str(), prompt.str_attr(attr::BY)), ("/test", Some("command author")));
        assert_eq!(DraftAttachments::from_message(prompt).unwrap(), editor_files);
        assert_eq!((output.str_attr(attr::ROLE), output.text.as_str()), (Some("assistant"), "Early command output"));
    });
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_prompt_keeps_running_after_prior_turns_late_result() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(r#"< prompt prior
> {"type":"response","id":"{{prior}}","command":"prompt","success":true,"data":{"agentInvoked":true}}
> {"type":"agent_start"}
> {"type":"session_settled"}
< prompt detached
await-file start-detached
> {"type":"agent_start"}
> {"type":"message_update","messageId":"detached-reply","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"detached-reply","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Detached reply"}}
await-file complete-prior
> {"type":"prompt_result","id":"{{prior}}","agentInvoked":true,"status":"completed"}
> {"type":"thinking_level_changed","thinkingLevel":"low"}
await-file complete-detached
> {"type":"prompt_result","id":"{{detached}}","agentInvoked":true,"status":"completed"}
> {"type":"thinking_level_changed","thinkingLevel":"high"}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Prior prompt".into(), ..Default::default() }).await.unwrap();
    sink.until("the prior turn to settle", |dom| dom.iter().any(|n| n.kind == ElementKind::Turn && n.str_attr(attr::STATUS) == Some("done"))).await;
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();

    let editor_files = DraftAttachments { files: vec!["detached.txt".into()], ..Default::default() };
    detach_omp_prompt(session.as_ref(), &fake, Prompt {
        text: "Detached prompt".into(), by: "detached author".into(), editor_files: editor_files.clone(), ..Default::default()
    }, 2).await;
    let frames = fake.received();
    let ids: Vec<_> = frames.iter().filter(|frame| frame["type"] == "prompt").map(|frame| frame["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);

    std::fs::write(dir.path().join("start-detached"), "").unwrap();
    sink.until("the detached reply", |dom| dom.iter().any(|n| n.text == "Detached reply")).await;
    let actual = sink.inner.with_dom(|dom| dom.iter().find(|n| n.text == "Detached reply").unwrap().parent);
    std::fs::write(dir.path().join("complete-prior"), "").unwrap();
    sink.until("the frame after the prior result", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("low")).await;
    assert_eq!(session.state(), SessionState::Running);
    sink.inner.with_dom(|dom| assert_eq!(dom.get(actual).unwrap().str_attr(attr::STATUS), Some("running")));

    std::fs::write(dir.path().join("complete-detached"), "").unwrap();
    sink.until("the frame after the detached result", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("high")).await;
    sink.inner.with_dom(|dom| {
        let turns: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Turn).collect();
        let [prior, detached] = turns.as_slice() else { panic!("expected exactly two turns") };
        assert_eq!(detached.id, actual);
        assert_eq!(prior.str_attr(attr::STATUS), Some("done"));
        assert_eq!(detached.str_attr(attr::STATUS), Some("done"));
        let prior_rows: Vec<_> = dom.children_of_kind(prior.id, ElementKind::Message).map(|n| n.text.as_str()).collect();
        assert_eq!(prior_rows, ["Prior prompt"]);
        let rows: Vec<_> = dom.children_of_kind(detached.id, ElementKind::Message).collect();
        let [prompt, reply] = rows.as_slice() else { panic!("expected the detached prompt and reply together") };
        assert!(prompt.is_user_message());
        assert_eq!((prompt.text.as_str(), prompt.str_attr(attr::BY)), ("Detached prompt", Some("detached author")));
        assert_eq!(DraftAttachments::from_message(prompt).unwrap(), editor_files);
        assert_eq!((reply.str_attr(attr::ROLE), reply.text.as_str()), (Some("assistant"), "Detached reply"));
    });
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_steer_keeps_its_echo_position_when_ack_precedes_result() {
    check_cancelled_steer_echo_position(true).await;
}

#[tokio::test]
async fn cancelled_steer_keeps_its_echo_position_when_result_precedes_ack() {
    check_cancelled_steer_echo_position(false).await;
}

async fn check_cancelled_steer_echo_position(ack_first: bool) {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    let steer_ack = "> {\"type\":\"response\",\"id\":\"{{steer}}\",\"command\":\"prompt\",\"success\":true,\"data\":{\"agentInvoked\":true}}\n";
    let steer_result = "> {\"type\":\"prompt_result\",\"id\":\"{{steer}}\",\"agentInvoked\":true,\"status\":\"completed\"}\n";
    script.push_str(r#"< prompt primary
> {"type":"response","id":"{{primary}}","command":"prompt","success":true,"data":{"agentInvoked":true}}
> {"type":"agent_start"}
> {"type":"message_start","messageId":"primary-echo","message":{"role":"user","content":"Inspect the project"}}
> {"type":"message_update","messageId":"before-steer","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"before-steer","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Before steering"}}
< prompt steer
await-file echo-steer
> {"type":"message_start","messageId":"steer-echo","message":{"role":"user","content":"Use the parser\n\n@parser.rs"}}
> {"type":"message_update","messageId":"after-steer","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"after-steer","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"After steering"}}
await-file complete-primary
> {"type":"prompt_result","id":"{{primary}}","agentInvoked":true,"status":"completed"}
> {"type":"thinking_level_changed","thinkingLevel":"low"}
await-file settle-steer
"#);
    script.push_str(if ack_first { steer_ack } else { steer_result });
    script.push_str(r#"> {"type":"thinking_level_changed","thinkingLevel":"medium"}
< prompt following
> {"type":"response","id":"{{following}}","command":"prompt","success":true,"data":{"agentInvoked":true}}
> {"type":"agent_start"}
> {"type":"message_update","messageId":"following-reply","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"following-reply","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Next reply"}}
await-file send-late-steer-frame
"#);
    script.push_str(if ack_first { steer_result } else { steer_ack });
    script.push_str(r#"> {"type":"thinking_level_changed","thinkingLevel":"high"}
await-file complete-following
> {"type":"prompt_result","id":"{{following}}","agentInvoked":true,"status":"completed"}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "Inspect the project".into(), ..Default::default() }).await.unwrap();
    sink.until("the reply before the steer", |dom| dom.iter().any(|n| n.text == "Before steering")).await;

    let editor_files = DraftAttachments { files: vec!["parser.rs".into()], ..Default::default() };
    let target = sink.inner.with_dom(|dom| dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap().id);
    {
        let steer = session.steer_with_delivery(target, Prompt {
            text: "Use the parser".into(), by: "steering author".into(), editor_files: editor_files.clone(), ..Default::default()
        });
        tokio::select! {
            result = steer => panic!("steer returned before detachment: {result:?}"),
            () = wait_for_omp_command(&fake, "prompt", 2) => {}
        }
    }
    std::fs::write(dir.path().join("echo-steer"), "").unwrap();
    sink.until("the reply after the steer echo", |dom| dom.iter().any(|n| n.text == "After steering")).await;
    std::fs::write(dir.path().join("complete-primary"), "").unwrap();
    sink.until("the frame after the primary result", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("low")).await;
    std::fs::write(dir.path().join("settle-steer"), "").unwrap();
    sink.until("the frame after the first steer outcome", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("medium")).await;
    let primary = sink.inner.with_dom(|dom| {
        let turns: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Turn).collect();
        let [turn] = turns.as_slice() else { panic!("the steer must share the primary turn") };
        assert_eq!(turn.str_attr(attr::STATUS), Some("done"));
        let rows: Vec<_> = dom.children_of_kind(turn.id, ElementKind::Message).collect();
        assert_eq!(rows.iter().map(|n| (n.str_attr(attr::ROLE), n.text.as_str())).collect::<Vec<_>>(),
            [(Some("user"), "Inspect the project"), (Some("assistant"), "Before steering"),
             (Some("user"), "Use the parser"), (Some("assistant"), "After steering")]);
        assert_eq!(rows[2].str_attr(attr::BY), Some("steering author"));
        assert_eq!(DraftAttachments::from_message(rows[2]).unwrap(), editor_files);
        turn.id
    });
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    let stale = || session.steer_with_delivery(primary, Prompt { text: "Stale guidance".into(), ..Default::default() });
    assert_eq!(stale().await.unwrap_err().into_error().code, Errc::Busy);

    session.send(Prompt { text: "Next prompt".into(), ..Default::default() }).await.unwrap();
    sink.until("the reply in the next turn", |dom| dom.iter().any(|n| n.text == "Next reply")).await;
    assert_eq!(stale().await.unwrap_err().into_error().code, Errc::Busy);
    let frames = fake.received();
    let prompts: Vec<_> = frames.iter().filter(|frame| frame["type"] == "prompt").collect();
    let [first, steer, following] = prompts.as_slice() else { panic!("expected exactly three prompt requests") };
    let [first_id, steer_id, following_id] = [first, steer, following].map(|frame| frame["id"].as_str().unwrap());
    assert!(first_id != steer_id && first_id != following_id && steer_id != following_id);
    assert_eq!(steer["streamingBehavior"], "steer");
    std::fs::write(dir.path().join("send-late-steer-frame"), "").unwrap();
    sink.until("the frame after the late steer outcome", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("high")).await;
    assert_eq!(session.state(), SessionState::Running);
    let following = sink.inner.with_dom(|dom| {
        let following = dom.iter().find(|n| n.text == "Next reply").unwrap().parent;
        assert_ne!(following, primary);
        assert_eq!(dom.get(following).unwrap().str_attr(attr::STATUS), Some("running"));
        following
    });

    std::fs::write(dir.path().join("complete-following"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    sink.inner.with_dom(|dom| {
        assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Turn).count(), 2);
        assert_eq!(dom.iter().filter(|n| n.is_user_message() && n.text == "Use the parser").map(|n| n.parent).collect::<Vec<_>>(), [primary]);
        let rows: Vec<_> = dom.children_of_kind(following, ElementKind::Message).map(|n| (n.str_attr(attr::ROLE), n.text.as_str())).collect();
        assert_eq!(rows, [(Some("user"), "Next prompt"), (Some("assistant"), "Next reply")]);
        assert_eq!(dom.get(following).unwrap().str_attr(attr::STATUS), Some("done"));
    });
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_prompt_records_aborted_result_after_anonymous_settlement() {
    check_cancelled_prompt_result_after_settlement("aborted", "cancelled").await;
}

#[tokio::test]
async fn cancelled_prompt_records_error_result_after_anonymous_settlement() {
    check_cancelled_prompt_result_after_settlement("error", "error").await;
}

async fn check_cancelled_prompt_result_after_settlement(wire_status: &str, journal_status: &str) {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(r#"< prompt detached
await-file run-detached
> {"type":"agent_start"}
> {"type":"message_update","messageId":"partial","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"partial","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Partial reply"}}
> {"type":"session_settled"}
await-file send-result
"#);
    script.push_str(&format!("> {}\n", json!({"type": "prompt_result", "id": "{{detached}}", "agentInvoked": true, "status": wire_status})));
    script.push_str("> {\"type\":\"thinking_level_changed\",\"thinkingLevel\":\"low\"}\n");
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    detach_omp_prompt(session.as_ref(), &fake, Prompt { text: "Detached prompt".into(), ..Default::default() }, 1).await;
    std::fs::write(dir.path().join("run-detached"), "").unwrap();
    sink.until("the anonymous settlement", |dom| dom.iter().any(|n| n.kind == ElementKind::Turn && n.str_attr(attr::STATUS) == Some("done"))).await;
    let settled = sink.inner.with_dom(|dom| dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap().id);

    std::fs::write(dir.path().join("send-result"), "").unwrap();
    sink.until("the frame after the named result", |dom| dom.root().and_then(|root| root.str_attr(attr::EFFORT)) == Some("low")).await;
    sink.inner.with_dom(|dom| {
        let turns: Vec<_> = dom.iter().filter(|n| n.kind == ElementKind::Turn).collect();
        let [turn] = turns.as_slice() else { panic!("the named result must update the already settled turn") };
        assert_eq!(turn.id, settled);
        assert_eq!(turn.str_attr(attr::STATUS), Some(journal_status));
        let rows: Vec<_> = dom.children_of_kind(turn.id, ElementKind::Message).map(|n| (n.str_attr(attr::ROLE), n.text.as_str())).collect();
        assert_eq!(rows, [(Some("user"), "Detached prompt"), (Some("assistant"), "Partial reply")]);
    });
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn prompt_ack_places_the_message_before_early_assistant_output() {
    check_prompt_ack_places_the_message(false).await;
}

#[tokio::test]
async fn prompt_ack_places_the_message_in_the_settled_turn() {
    check_prompt_ack_places_the_message(true).await;
}

async fn check_prompt_ack_places_the_message(settled_first: bool) {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(r#"< prompt accepted
> {"type":"agent_start"}
> {"type":"message_start","messageId":"echo","message":{"role":"user","content":"original"}}
> {"type":"message_update","messageId":"answer","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_start","contentIndex":0}}
> {"type":"message_update","messageId":"answer","message":{"role":"assistant"},"assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"answer before ACK"}}
"#);
    if settled_first {
        script.push_str("> {\"type\":\"session_settled\"}\n");
    }
    script.push_str(r#"await-file acknowledge
> {"type":"response","id":"{{accepted}}","command":"prompt","success":true,"data":{"agentInvoked":true}}
> {"type":"prompt_result","status":"completed","agentInvoked":true}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    let mut waiter = Box::pin(session.send(Prompt { text: "original".into(), by: "owner".into(), ..Default::default() }));
    tokio::select! {
        result = &mut waiter => panic!("anonymous events settled the send: {result:?}"),
        () = sink.until("assistant output before ACK", |dom| dom.iter().any(|n| n.text == "answer before ACK")) => {}
    }
    assert!(sink.inner.with_dom(|dom| dom.iter().all(|n| !n.is_user_message())));
    std::fs::write(dir.path().join("acknowledge"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(3), waiter).await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
    sink.inner.with_dom(|dom| {
        let turn = dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap();
        let rows = dom.children_of_kind(turn.id, ElementKind::Message)
            .map(|n| (n.str_attr(attr::ROLE), n.text.as_str(), n.str_attr(attr::BY))).collect::<Vec<_>>();
        assert_eq!(rows, [(Some("user"), "original", Some("owner")), (Some("assistant"), "answer before ACK", None)]);
        assert_eq!(turn.str_attr(attr::STATUS), Some("done"));
    });
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn live_voice_events_stay_ephemeral() {
    let mut script = session_script(r#"{"sessionId":"audio","isStreaming":false}"#, true);
    script.push_str(&reply("live_start", r#"{"voice":"sol"}"#));
    script.push_str(r#"> {"type":"live_phase","phase":"listening"}
> {"type":"live_levels","input":0.5,"output":0.25}
> {"type":"live_transcript","role":"assistant","turn":2,"text":"private live speech","final":true}
> {"type":"live_transcript","role":"future-role","turn":3,"text":"private unknown audio","final":true}
"#);
    script.push_str(&reply("live_mute", r#"{"muted":true}"#));
    script.push_str(r#"> {"type":"live_phase","phase":"muted"}
< live_stop stop
> {"type":"live_end"}
> {"id":"{{stop}}","type":"response","command":"live_stop","success":true}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig { session_id: "audio".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    assert!(session.supports_live_voice());
    let mut events = session.audio_events().unwrap();
    let seen = tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = Vec::new();
        assert_eq!(session.audio_request(AudioCommand::StartLive).unwrap().await.unwrap(), AudioResponse::LiveStarted { voice: "sol".into() });
        assert_eq!(session.audio_request(AudioCommand::MuteLive(true)).unwrap().await.unwrap(), AudioResponse::LiveMuted { muted: true });
        assert_eq!(session.audio_request(AudioCommand::StopLive).unwrap().await.unwrap(), AudioResponse::LiveStopped);

        loop {
            let event = events.recv().await.unwrap();
            let terminal = matches!(&event, AudioEvent::LiveEnd { .. });
            seen.push(event);
            if terminal { break }
        }
        seen
    }).await.unwrap();
    assert_eq!(seen, [
        AudioEvent::LivePhase { phase: LivePhase::Listening },
        AudioEvent::LiveLevels { input: 0.5, output: 0.25 },
        AudioEvent::LiveTranscript { role: LiveRole::Assistant, turn: 2, text: "private live speech".into(), is_final: true },
        AudioEvent::LivePhase { phase: LivePhase::Muted },
        AudioEvent::LiveEnd { error: None },
    ]);
    session.shutdown().await.unwrap();
    assert!(sink.dom().iter().all(|node| !node.text.contains("private")));
    let frames = fake.received();
    assert!(frames.iter().any(|frame| frame["type"] == "live_mute" && frame["muted"] == true));
    assert!(frames.iter().all(|frame| frame["type"] != "prompt"));
}

#[tokio::test]
async fn closing_omp_persists_unfinished_work_without_overwriting_completed_work() {
    use omgui_bus::{Authorize, JournalOptions, SessionId, Store};
    use omgui_bus_api::NodeKey;
    use omgui_session::library::Library;

    struct LocalOnly;
    impl Authorize for LocalOnly {
        fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> omgui_util_api::error::Result<()> {
            Err(omgui_util_api::error::err(Errc::PermissionDenied, "local only"))
        }
    }

    for child_exits in [false, true] {
        let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
        script.push_str(&reply("prompt", r#"{"agentInvoked":true}"#));
        script.push_str("> {\"type\":\"agent_start\"}\n");
        for id in ["alpha", "beta"] {
            script.push_str(&format!("> {}\n", lifecycle(id, "started", &[])));
        }
        script.push_str(&format!("> {}\n", progress(0, "alpha", "running", &[], &[("currentTool", json!("read"))])));
        script.push_str("> {\"type\":\"prompt_result\",\"status\":\"completed\",\"agentInvoked\":true}\n");
        script.push_str(&reply("prompt", r#"{"agentInvoked":true}"#));
        script.push_str("> {\"type\":\"agent_start\"}\n");
        script.push_str("> {\"type\":\"tool_execution_start\",\"toolCallId\":\"shell\",\"toolName\":\"bash\",\"args\":{\"command\":\"pwd\"}}\n");
        script.push_str(&format!("> {}\n", lifecycle("beta", "completed", &[])));
        script.push_str("< get_session_stats\nexit 7\n");

        let dir = tempfile::tempdir().unwrap();
        let fake = FakeProcess::install(dir.path(), &script).unwrap();
        let store = Store::new(dir.path().join("journal"), JournalOptions::default()).unwrap();
        let library = Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly));
        let live = library.create("app").unwrap();
        let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), named: true, ..Default::default() };
        let session = adapter(dir.path(), &fake).start(config, live.writer.clone()).await.unwrap();
        let send = |text: &str| session.send(Prompt { text: text.to_owned(), ..Default::default() });
        send("completed turn").await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().unwrap();
        send("incomplete turn").await.unwrap();
        if child_exits {
            assert!(session.stats().await.is_err());
            assert!(tokio::time::timeout(Duration::from_secs(3), session.wait_idle()).await.unwrap().is_err());
        } else {
            session.shutdown().await.unwrap();
        }
        library.close("app").unwrap();

        let dom = library.store().read("app").unwrap();
        let turns: Vec<_> = dom.iter().filter(|node| node.kind == ElementKind::Turn)
            .map(|turn| (turn.str_attr(attr::STATUS), turn.int_attr(attr::ENDED).is_some())).collect();
        assert_eq!(turns, [(Some("done"), true), (Some("cancelled"), true)], "child_exits={child_exits}");
        for (id, expected) in [("alpha", "cancelled"), ("beta", "done"), ("shell", "cancelled")] {
            let job = job(&dom, id);
            assert_eq!((job.str_attr(attr::STATUS), job.int_attr(attr::ENDED).is_some()), (Some(expected), true), "{id}, child_exits={child_exits}");
        }
        assert!(RunDetails::from_job(job(&dom, "alpha")).unwrap().current_tool.is_none());
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn closing_omp_settles_an_in_flight_shell_job() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(&reply("bash", r#"{"output":"finished","exitCode":0,"cancelled":false}"#));
    script.push_str("< bash\n");
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    session.shell("first".into(), false).await.unwrap();
    let (interrupted, ()) = tokio::join!(session.shell("second".into(), false), async {
        sink.until("a pending shell job", |dom| dom.iter().any(|node| node.str_attr(attr::COMMAND) == Some("second"))).await;
        session.shutdown().await.unwrap();
        sink.inner.with_dom(|dom| {
            for (command, status, text) in [("first", "done", "finished"), ("second", "cancelled", "")] {
                let row = dom.iter().find(|node| node.str_attr(attr::COMMAND) == Some(command)).unwrap();
                assert_eq!((row.str_attr(attr::STATUS), row.text.as_str()), (Some(status), text));
                assert!(row.int_attr(attr::ENDED).is_some());
            }
        });
    });
    assert_eq!(interrupted.unwrap_err().code, Errc::Closed);
}

#[tokio::test]
async fn cancelled_shell_waiter_preserves_result_and_deduplicates_interrupt() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str("< bash running\n");
    script.push_str("< abort_bash abort\nawait-file finish-bash\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{abort}}\",\"command\":\"abort_bash\",\"success\":true,\"data\":null}\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{running}}\",\"command\":\"bash\",\"success\":true,\"data\":{\"output\":\"actual output\",\"exitCode\":17,\"cancelled\":false}}\n");
    script.push_str("< bash no_response\n");
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();

    let mut waiter = Box::pin(session.shell("running".into(), false));
    tokio::select! {
        result = &mut waiter => panic!("bash settled before its result: {result:?}"),
        () = wait_for_omp_command(&fake, "bash", 1) => {}
    }
    drop(waiter);
    let status = |command: &str, expected: &str| sink.inner.with_dom(|dom| {
        let row = dom.iter().find(|n| n.str_attr(attr::COMMAND) == Some(command)).unwrap();
        assert_eq!(row.str_attr(attr::STATUS), Some(expected));
        assert_eq!(row.int_attr(attr::ENDED).is_some(), expected != "running");
    });
    status("running", "running");
    let overlap = tokio::time::timeout(Duration::from_secs(1), session.shell("overlap".into(), false)).await.unwrap().unwrap_err();
    assert_eq!(overlap.code, Errc::Busy);
    let mut interrupt = Box::pin(session.interrupt());
    tokio::select! {
        result = &mut interrupt => panic!("interrupt settled before its ACK: {result:?}"),
        () = wait_for_omp_command(&fake, "abort_bash", 1) => {}
    }
    drop(interrupt);
    for _ in 0..3 {
        tokio::time::timeout(Duration::from_secs(1), session.interrupt()).await.unwrap().unwrap();
    }
    std::fs::write(dir.path().join("finish-bash"), "").unwrap();
    sink.until("the real bash result", |dom| dom.iter().any(|row| row.str_attr(attr::COMMAND) == Some("running") && row.int_attr(attr::ENDED).is_some())).await;
    status("running", "error");
    sink.inner.with_dom(|dom| {
        let row = dom.iter().find(|n| n.str_attr(attr::COMMAND) == Some("running")).unwrap();
        assert_eq!((row.text.as_str(), row.int_attr("exit_code")), ("actual output", Some(17)));
    });

    let mut waiter = Box::pin(session.shell("no response".into(), false));
    tokio::select! {
        result = &mut waiter => panic!("bash settled despite no result: {result:?}"),
        () = wait_for_omp_command(&fake, "bash", 2) => {}
    }
    drop(waiter);
    status("no response", "running");
    session.shutdown().await.unwrap();
    status("no response", "cancelled");
    status("running", "error");
    let frames = fake.received();
    assert_eq!(frames.iter().filter(|f| f["type"] == "abort_bash").count(), 1);
}

#[tokio::test]
async fn shell_abort_rejection_after_dropped_waiter_can_be_retried() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(r#"< bash running
< abort_bash rejected
await-file reject-abort
> {"type":"response","id":"{{rejected}}","command":"abort_bash","success":false,"error":"could not interrupt bash"}
< abort_bash retry
> {"type":"response","id":"{{retry}}","command":"abort_bash","success":true,"data":null}
await-file finish-bash
> {"type":"response","id":"{{running}}","command":"bash","success":true,"data":{"output":"partial output","cancelled":true}}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();

    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(session.shell("running".into(), false), async {
            wait_for_omp_command(&fake, "bash", 1).await;
            let mut interrupt = Box::pin(session.interrupt());
            tokio::select! {
                result = &mut interrupt => panic!("interrupt settled before rejection: {result:?}"),
                () = wait_for_omp_command(&fake, "abort_bash", 1) => {}
            }
            drop(interrupt);
            session.interrupt().await.unwrap();
            std::fs::write(dir.path().join("reject-abort"), "").unwrap();

            loop {
                session.interrupt().await.unwrap();
                if fake.received().iter().filter(|frame| frame["type"] == "abort_bash").count() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            session.interrupt().await.unwrap();
            std::fs::write(dir.path().join("finish-bash"), "").unwrap();
        })
    }).await.expect("the rejected abort should be retried and the shell should finish");
    result.unwrap();
    session.shutdown().await.unwrap();
    sink.inner.with_dom(|dom| {
        let row = dom.iter().find(|node| node.str_attr(attr::COMMAND) == Some("running")).unwrap();
        assert_eq!((row.str_attr(attr::STATUS), row.text.as_str()), (Some("cancelled"), "partial output"));
        assert!(row.int_attr(attr::ENDED).is_some());
    });
    assert_eq!(fake.received().iter().filter(|frame| frame["type"] == "abort_bash").count(), 2);
}

#[tokio::test]
async fn stale_shell_abort_rejection_does_not_reset_the_newer_shell() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    script.push_str(r#"< bash first
< abort_bash stale
> {"type":"response","id":"{{first}}","command":"bash","success":true,"data":{"output":"finished naturally","exitCode":0,"cancelled":false}}
< bash second
< abort_bash current
> {"type":"response","id":"{{current}}","command":"abort_bash","success":true,"data":null}
await-file reject-stale-abort
> {"type":"response","id":"{{stale}}","command":"abort_bash","success":false,"error":"original shell already finished"}
await-file finish-bash
> {"type":"response","id":"{{second}}","command":"bash","success":true,"data":{"output":"partial output","cancelled":true}}
"#);
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        let mut stale = Box::pin(session.interrupt());
        let (first, ()) = tokio::join!(session.shell("first".into(), false), async {
            wait_for_omp_command(&fake, "bash", 1).await;
            tokio::select! {
                result = &mut stale => panic!("the old abort answered before the newer shell started: {result:?}"),
                () = wait_for_omp_command(&fake, "abort_bash", 1) => {}
            }
        });
        first.unwrap();

        let (second, ()) = tokio::join!(session.shell("second".into(), false), async {
            wait_for_omp_command(&fake, "bash", 2).await;
            session.interrupt().await.unwrap();
            std::fs::write(dir.path().join("reject-stale-abort"), "").unwrap();
            assert_eq!((&mut stale).await.unwrap_err().code, Errc::Rejected);
            session.interrupt().await.unwrap();
            std::fs::write(dir.path().join("finish-bash"), "").unwrap();
        });
        second.unwrap();
        session.interrupt().await.unwrap();
    }).await.expect("a stale rejection should not block or repeat the newer abort");
    session.shutdown().await.unwrap();
    sink.inner.with_dom(|dom| {
        for (command, status, output) in [("first", "done", "finished naturally"), ("second", "cancelled", "partial output")] {
            let row = dom.iter().find(|node| node.str_attr(attr::COMMAND) == Some(command)).unwrap();
            assert_eq!((row.str_attr(attr::STATUS), row.text.as_str()), (Some(status), output));
            assert!(row.int_attr(attr::ENDED).is_some());
        }
    });
    assert_eq!(fake.received().iter().filter(|frame| frame["type"] == "abort_bash").count(), 2);
}

#[tokio::test]
async fn interrupt_closes_a_turn_that_omp_already_settled() {
    let mut script = session_script(r#"{"sessionId":"native-2","isStreaming":false}"#, false);
    script.push_str(&reply("prompt", r#"{"agentInvoked":true}"#));
    script.push_str("> {\"type\":\"agent_start\"}\n");
    script.push_str(&reply("abort_and_restore_queue", r#"{"steering":[],"followUp":[]}"#));
    script.push_str(&reply("get_state", r#"{"sessionId":"native-2","isStreaming":false}"#));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let sink = Arc::new(WatchSink::default());
    let config = SessionConfig { session_id: "app-2".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    session.send(Prompt { text: "go".into(), by: "owner".into(), ..Default::default() }).await.unwrap();
    sink.until("the turn opens", |dom| dom.iter().any(|node| node.kind == ElementKind::Turn && node.is_open_turn())).await;
    session.interrupt().await.unwrap();
    let dom = sink.inner.dom();
    let turn = dom.iter().find(|node| node.kind == ElementKind::Turn).expect("a turn");
    assert_eq!((turn.str_attr(attr::STATUS), turn.is_open_turn()), (Some("cancelled"), false));
    assert_eq!(session.state(), SessionState::Idle);
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn subagent_transcripts_and_messages_use_the_parent_rpc() {
    let mut script = session_script(r#"{"sessionId":"parent","isStreaming":false}"#, false);
    let header = json!({"type":"session","version":3,"id":"child"});
    let message = json!({"type":"message","id":"5de0cb6e","parentId":null,"timestamp":"2026-11-26T04:18:15.732Z","message":{"role":"user","content":[{"type":"text","text":"PINEAPPLE-307"}]}});
    let second = json!({"type":"message","id":"second","parentId":"5de0cb6e","message":{"role":"user","content":[{"type":"text","text":"SECOND"}]}});
    for (agents, entries, next, reset) in [
        (json!([{"id":"alpha","status":"running"}]), json!([header, message]), 100, false),
        (json!([{"id":"alpha","status":"running"}]), json!([second]), 200, false),
        (json!([]), json!([header, message]), 80, true),
    ] {
        script.push_str(&reply("get_subagents", &json!({"subagents":agents}).to_string()));
        script.push_str(&reply("get_subagent_messages", &json!({"nextByte":next,"reset":reset,"entries":entries}).to_string()));
    }
    script.push_str(&reply("steer_subagent", r#"{"success":true}"#));
    script.push_str(&failure("steer_subagent", "Subagent not running: alpha"));
    script.push_str(&failure("steer_subagent", "Subagent refused the message: busy"));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let config = SessionConfig { session_id: "parent".into(), cwd: dir.path().to_owned(), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, Arc::new(MemorySink::new())).await.unwrap();
    let has = |dom: &Dom, text: &str| dom.iter().any(|node| node.kind == ElementKind::Message && node.text == text);
    let first = session.subagent_transcript("alpha").await.unwrap();
    assert!(first.addressable && has(&first.dom, "PINEAPPLE-307"));
    assert!(has(&session.subagent_transcript("alpha").await.unwrap().dom, "SECOND"));
    let reset = session.subagent_transcript("alpha").await.unwrap();
    assert!(!reset.addressable && !has(&reset.dom, "SECOND"));
    session.message_subagent("alpha", "hello".into()).await.unwrap();
    for (code, msg) in [(Errc::Closed, "alpha has finished, so omp no longer accepts messages for it"), (Errc::Rejected, "alpha refused the message: busy")] {
        let error = session.message_subagent("alpha", "again".into()).await.unwrap_err();
        assert_eq!((error.code, error.message.as_str()), (code, msg));
    }
    assert_eq!(session.message_subagent("alpha", "  ".into()).await.unwrap_err().code, Errc::InvalidArgument);
    session.shutdown().await.unwrap();
    let frames = fake.received();
    let reads: Vec<_> = frames.iter().filter(|frame| frame["type"] == "get_subagent_messages").map(|frame| frame["fromByte"].as_u64().unwrap()).collect();
    assert_eq!(reads, [0, 100, 200]);
    let steer = frames.iter().find(|frame| frame["type"] == "steer_subagent").unwrap();
    assert_eq!((&steer["subagentId"], &steer["message"]), (&json!("alpha"), &json!("hello")));
}

#[tokio::test]
async fn queued_messages_stream_to_the_host_and_can_be_promoted_against_a_fake_omp() {
    let mut script = session_script(r#"{"sessionId":"native-q","isStreaming":false}"#, false);
    script.push_str("> {\"type\":\"queue_update\",\"steering\":[\"steer\"],\"followUp\":[\"next\"]}\n");
    script.push_str(&reply("promote_queued_message", r#"{"promoted":true}"#));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let config = SessionConfig { session_id: "app-q".into(), cwd: dir.path().to_owned(), session_events: Some(tx), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, Arc::new(MemorySink::new())).await.unwrap();
    let update = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
    assert_eq!(update, SessionEvent::QueueUpdate { steering: vec!["steer".into()], follow_up: vec!["next".into()] });
    assert!(session.promote_queued("next".into()).await.unwrap());
    session.shutdown().await.unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().is_none(), "the harness releases the event stream on shutdown");
    assert!(fake.received().iter().any(|frame| frame["type"] == "promote_queued_message" && frame["message"] == "next"));
}

#[tokio::test]
async fn dictation_frames_reach_the_host_and_stop_returns_the_text() {
    let mut script = session_script(r#"{"sessionId":"native-d","isStreaming":false}"#, false);
    script.push_str("< dictation_start ds\n");
    script.push_str("> {\"type\":\"dictation_state\",\"captureId\":\"cap-1\",\"state\":\"starting\"}\n");
    script.push_str("> {\"type\":\"dictation_transcript\",\"captureId\":\"cap-1\",\"text\":\"hello there\"}\n");
    script.push_str("> {\"type\":\"dictation_end\",\"captureId\":\"cap-1\",\"text\":\"hello there\"}\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{ds}}\",\"command\":\"dictation_start\",\"success\":true,\"data\":{}}\n");
    script.push_str("< dictation_stop stop\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{stop}}\",\"command\":\"dictation_stop\",\"success\":true,\"data\":{\"text\":\"hello there\"}}\n");
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let config = SessionConfig { session_id: "app-d".into(), cwd: dir.path().to_owned(), session_events: Some(tx), ..Default::default() };
    let session = adapter(dir.path(), &fake).start(config, Arc::new(MemorySink::new())).await.unwrap();
    session.dictation_start("cap-1".into()).await.unwrap();
    let state = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
    assert_eq!(state, SessionEvent::DictationState { capture_id: "cap-1".into(), state: "starting".into() });
    let transcript = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
    assert_eq!(transcript, SessionEvent::DictationTranscript { capture_id: "cap-1".into(), text: "hello there".into() });
    let end = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
    assert_eq!(end, SessionEvent::DictationEnd { capture_id: "cap-1".into(), text: "hello there".into(), error: None });
    assert_eq!(session.dictation_stop().await.unwrap(), "hello there");
    session.shutdown().await.unwrap();
    let frames = fake.received();
    assert!(frames.iter().any(|frame| frame["type"] == "dictation_start" && frame["captureId"] == "cap-1"));
    assert!(frames.iter().any(|frame| frame["type"] == "dictation_stop"));
}

#[tokio::test]
async fn side_questions_stream_records_and_deltas_against_a_fake_omp() {
    let started = r#"{"id":"r1","leafId":null,"question":"why","answer":"","status":"running","updatedAt":1}"#;
    let done = r#"{"id":"r1","leafId":null,"question":"why","answer":"Two ","status":"complete","updatedAt":3}"#;
    let mut script = session_script(r#"{"sessionId":"native-btw","isStreaming":false}"#, false);
    script.push_str("< btw btw\n");
    script.push_str(&format!("> {{\"type\":\"btw_record\",\"record\":{started}}}\n"));
    script.push_str(&format!("> {{\"type\":\"response\",\"id\":\"{{{{btw}}}}\",\"command\":\"btw\",\"success\":true,\"data\":{{\"record\":{started}}}}}\n"));
    script.push_str("> {\"type\":\"btw_delta\",\"recordId\":\"r1\",\"delta\":\"Two \"}\n");
    script.push_str(&format!("> {{\"type\":\"btw_record\",\"record\":{done}}}\n"));
    script.push_str("> {\"type\":\"notice\",\"level\":\"error\",\"source\":\"btw-history\",\"message\":\"side question answer was lost\"}\n");
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let config = SessionConfig { session_id: "app-btw".into(), cwd: dir.path().to_owned(), session_events: Some(tx), ..Default::default() };
    let sink = Arc::new(MemorySink::new());
    let session = adapter(dir.path(), &fake).start(config, sink.clone()).await.unwrap();
    let asked = session.btw("why".into(), None).await.unwrap();
    assert_eq!(asked, BtwRecord { id: "r1".into(), question: "why".into(), status: "running".into(), updated_at: 1.0, ..BtwRecord::default() });
    let first = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
    assert_eq!(first, SessionEvent::BtwRecord(asked.clone()));
    let second = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
    assert_eq!(second, SessionEvent::BtwDelta { record_id: "r1".into(), delta: "Two ".into() });
    let third = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
    assert_eq!(third, SessionEvent::BtwRecord(BtwRecord { answer: "Two ".into(), status: "complete".into(), updated_at: 3.0, ..asked.clone() }));
    let fourth = tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.unwrap().unwrap();
    assert_eq!(fourth, SessionEvent::Notice("side question answer was lost".into()));
    assert!(!sink.dom().iter().any(|node| node.text.contains("answer was lost")), "the notice stays out of the transcript");
    session.shutdown().await.unwrap();
    assert!(fake.received().iter().any(|frame| frame["type"] == "btw" && frame["question"] == "why"));
}

#[derive(Default)]
struct Opener(Mutex<Vec<String>>);

impl UrlOpener for Opener {
    fn open_url(&self, url: &str) -> omgui_util_api::error::Result<()> {
        self.0.lock().unwrap().push(url.to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn the_service_logs_in_lists_models_logs_out_and_dismisses_stray_dialogs() {
    let mut script = handshake_v2();
    script.push_str("< login login\n");
    script.push_str("> {\"type\":\"extension_ui_request\",\"id\":\"u1\",\"method\":\"open_url\",\"url\":\"https://auth.example/authorize\",\"launchUrl\":\"http://127.0.0.1:9/l\"}\n");
    script.push_str("> {\"type\":\"extension_ui_request\",\"id\":\"u2\",\"method\":\"input\",\"title\":\"Paste the callback URL\"}\n< extension_ui_response\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{login}}\",\"command\":\"login\",\"success\":true}\n");
    script.push_str("< get_available_models gm\n> {\"type\":\"extension_ui_request\",\"id\":\"d1\",\"method\":\"confirm\",\"title\":\"Trust?\"}\n< extension_ui_response\n");
    script.push_str("> {\"type\":\"response\",\"id\":\"{{gm}}\",\"command\":\"get_available_models\",\"success\":true,\"data\":{\"models\":[{\"id\":\"m1\",\"name\":\"M One\",\"provider\":\"gw\"}]}}\n");
    let accounts = r#"{"accounts":[{"credentialId":7,"provider":"anthropic","label":"me@example.com","detail":"Claude Max","type":"oauth","active":true}]}"#;
    script.push_str(&reply("get_logout_accounts", accounts));
    script.push_str(&reply("logout", r#"{"remainingSource":"ANTHROPIC_API_KEY"}"#));
    script.push_str(&reply("logout", "{}"));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let launch = OmpLaunch { executable: fake.executable().to_owned().into(), ..OmpLaunch::default() };
    let service = Arc::new(OmpService::new(launch.clone()));
    let opener = Arc::new(Opener::default());
    let account = OmpAccount { rpc: service.clone(), opener: opener.clone(), launch };
    let provider = LoginProvider { id: "anthropic".into(), name: "Anthropic".into(), available: true, authenticated: false };
    let (control_tx, control_rx) = tokio::sync::mpsc::channel(16);
    let (state_tx, mut state_rx) = tokio::sync::mpsc::channel(16);
    let answer = async {
        let mut updates = Vec::new();
        while let Some(update) = state_rx.recv().await {
            if matches!(update, LoginUpdate::Prompt { .. }) {
                control_tx.send(LoginControl::SubmitInput("http://127.0.0.1:9/cb?code=1".into())).await.unwrap();
            }
            updates.push(update);
        }
        updates
    };
    let (_, updates) = tokio::join!(account.login_provider(provider).unwrap().run(control_rx, state_tx), answer);
    assert_eq!(updates.last(), Some(&LoginUpdate::Succeeded { account: None }));
    assert_eq!(*opener.0.lock().unwrap(), ["https://auth.example/authorize"]);
    assert_eq!(service.get_available_models().await.unwrap()[0].id, "m1");
    let account = |credential_id, label: &str| LogoutAccount { credential_id, provider: "anthropic".into(), label: label.into(), detail: "Claude Max".into(), kind: "oauth".into(), active: true };
    assert_eq!(service.get_logout_accounts("anthropic").await.unwrap(), [account(7, "me@example.com")]);
    assert_eq!(service.logout("anthropic", 7).await.unwrap().as_deref(), Some("ANTHROPIC_API_KEY"));
    assert_eq!(service.logout("anthropic", 9).await.unwrap(), None);
    let sent = fake.received();
    assert!(sent.iter().any(|f| f["type"] == "extension_ui_response" && f["id"] == "u2" && f["value"] == "http://127.0.0.1:9/cb?code=1"));
    assert!(sent.iter().any(|f| f["type"] == "extension_ui_response" && f["id"] == "d1" && f["cancelled"] == true));
    assert!(sent.iter().any(|f| f["type"] == "logout" && f["credentialId"] == 9));
}

#[test]
fn the_account_edits_the_default_role_without_losing_other_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "exit 64\n").unwrap();
    let config = dir.path().join("config.yml");
    std::fs::write(&config, "# keep\nmodelRoles:\n  default: old/model:low,other/model\n").unwrap();
    let launch = OmpLaunch { executable: fake.executable().to_owned().into(), cwd: None, env: vec![("PI_CODING_AGENT_DIR".into(), dir.path().as_os_str().into())] };
    let account = OmpAccount { rpc: Arc::new(OmpService::new(launch.clone())), opener: Arc::new(Opener::default()), launch };
    assert_eq!(account.read_model().unwrap(), ModelSettings { model: Some("old/model".into()), effort: Some("low".into()) });
    let after = ModelSettings { model: Some("new/model".into()), effort: Some("high".into()) };
    account.write_model(&after).unwrap();
    assert_eq!(account.read_model().unwrap(), after);
    let text = std::fs::read_to_string(config).unwrap();
    assert!(text.contains("# keep") && text.contains("new/model:high,other/model"));
}

#[tokio::test]
async fn the_validator_runs_omp_in_a_temporary_agent_dir_and_reports_refusals() {
    use omgui_settings::models::files::SettingsValidator;
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), "").unwrap();
    std::fs::write(dir.path().join("config-response"), r#"{"modelRoles":{"value":{"smol":"openai/gpt"}}}"#).unwrap();
    let validator = omgui_harness_omp::account::OmpSettingsValidator::new(fake.executable().to_owned().into());
    let roles = |smol: &str| [("modelRoles".to_owned(), json!({"smol": smol}))];
    validator.check_config("modelRoles:\n  smol: openai/gpt\n", &roles("openai/gpt")).await.unwrap();
    assert_eq!(validator.check_config("", &roles("x/y")).await.unwrap_err().code, Errc::Rejected);
    assert!(validator.check_config("bad: 1\n", &roles("openai/gpt")).await.unwrap_err().message.contains("bad key"));
}

#[tokio::test]
async fn a_launch_missing_some_built_in_tools_retries_with_the_rest_and_never_prompts() {
    let state = r#"{"sessionId":"native-1","isStreaming":false}"#;
    let script = format!("stderr Built-in tool wait is unavailable in this session: wait, todo.\nexit 3\n{}", session_script(state, false));
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), &script).unwrap();
    let config = SessionConfig { session_id: "app-retry".into(), cwd: dir.path().to_owned(), disabled_tools: vec!["web_search".into()], ..Default::default() };
    let error = adapter(dir.path(), &fake).start(config, Arc::new(WatchSink::default())).await.err().unwrap();
    assert_eq!(error.code, Errc::Closed);
    let tools = fake.args().iter().find_map(|arg| arg.strip_prefix("--tools=").map(str::to_owned)).unwrap();
    assert!(tools.split(',').any(|tool| tool == "read"), "{tools}");
    assert!(!tools.split(',').any(|tool| tool == "wait" || tool == "todo"), "{tools}");
    assert!(!fake.received().iter().any(|frame| frame["type"] == "prompt"));
}

#[test]
fn run_details_sparse_snapshot_preserves_real_zeros_and_omits_absent_fields() {
    let old_style = json!({"type": "subagent_progress", "payload": {
        "index": 0,
        "progress": {"id": "sub-a", "agent": "builder", "status": "running",
            "description": "build it", "tokens": 0, "cost": 0.0,
            "requests": 0, "toolCount": 0, "completionPercent": 0},
    }});
    let frames = vec![lifecycle("sub-a", "started", &[]), old_style];
    let (_, dom) = feed(Mapper::new, &frames);
    let (node, d) = details(&dom, "sub-a");
    let raw: Value = serde_json::from_str(node.str_attr(RUN_DETAILS).unwrap()).unwrap();
    assert_eq!(d.index, Some(0), "batch position is real");
    assert_eq!(d.description.as_deref(), Some("build it"));
    assert_eq!(d.requests, Some(0), "reported zero requests stay a zero");
    assert_eq!(d.tool_count, Some(0), "reported zero tool count stays a zero");
    assert_eq!(d.completion_percent, Some(0), "reported zero completion stays a zero");
    assert!(d.task.is_none(), "older payloads omit task instead of faking an empty one");
    assert!(d.assignment.is_none());
    assert!(d.source.is_none());
    assert!(d.model_role.is_none());
    assert!(d.thinking_level.is_none());
    assert!(d.model_route.is_none());
    assert!(d.stage.is_none());
    assert!(d.last_intent.is_none());
    assert!(d.background.is_none(), "detached was never reported");
    assert!(!d.transcript_available.unwrap_or(false), "no session file was reported");
    assert!(d.activity.is_none());
    assert!(d.current_tool.is_none());
    assert!(d.retry.is_none());
    assert!(d.retry_failure.is_none());
    assert!(d.result.is_none());
    assert_eq!(d.pending, Some(false));
    for key in ["modelOverride", "recentTools", "recentOutput"] {
        assert!(raw.get(key).is_none(), "{key} must be omitted when absent");
    }
    let usage: Vec<_> = dom.children_of_kind(node.id, ElementKind::Usage).collect();
    assert_eq!(usage.len(), 1, "a usage child exists for the reported zeros");
    assert_eq!(usage[0].int_attr(attr::TOTAL_TOKENS), Some(0), "zero total tokens is stored, not dropped");
    assert_eq!(usage[0].attr(attr::COST).and_then(|c| c.as_float()), Some(0.0));
}

#[test]
fn run_details_rich_snapshot_maps_status_model_usage_and_activity() {
    let frames = vec![
        lifecycle("sub-a", "started", &[("index", json!(3)), ("parentToolCallId", json!("task-9")), ("sessionFile", json!("sessions/A.jsonl")), ("detached", json!(true))]),
        progress(3, "sub-a", "pending", &[
            ("task", json!("refactor bench")),
            ("assignment", json!("Rewrite the bench harness")),
            ("agentSource", json!("project")),
            ("parentToolCallId", json!("task-9")),
            ("detached", json!(true)),
            ("sessionFile", json!("sessions/A.jsonl")),
        ], &[
            ("description", json!("bench builder")),
            ("agentSource", json!("project")),
            ("lastIntent", json!("tune hyperfine")),
            ("stage", json!("editing cargo-bench")),
            ("completionPercent", json!(42)),
            ("resolvedModel", json!("anthropic/claude-sonnet-4-5:high")),
            ("modelRole", json!("default")),
            ("resolvedThinkingLevel", json!("medium")),
            ("resolvedModelRoute", json!("pool:fallback")),
            ("resolvedModelIsFallback", json!(true)),
            ("advisor", json!(true)),
            ("modelOverride", json!(["a/m1", "b/m2"])),
            ("requests", json!(3)),
            ("toolCount", json!(5)),
            ("tokens", json!(1200)),
            ("contextTokens", json!(900)),
            ("contextWindow", json!(200000)),
            ("cost", json!(0.042)),
            ("durationMs", json!(1500)),
        ]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    let (node, d) = details(&dom, "sub-a");
    assert_eq!(d.index, Some(3));
    assert_eq!(d.task.as_deref(), Some("refactor bench"));
    assert_eq!(d.assignment.as_deref(), Some("Rewrite the bench harness"));
    assert_eq!(d.source.as_deref(), Some("project"));
    assert_eq!(d.description.as_deref(), Some("bench builder"));
    assert_eq!(d.last_intent.as_deref(), Some("tune hyperfine"));
    assert_eq!(d.stage.as_deref(), Some("editing cargo-bench"));
    assert_eq!(d.completion_percent, Some(42));
    assert_eq!(d.model_role.as_deref(), Some("default"));
    assert_eq!(d.thinking_level.as_deref(), Some("medium"));
    assert_eq!(d.model_route.as_deref(), Some("pool:fallback"));
    assert_eq!(d.model_fallback, Some(true));
    assert_eq!(d.advisor, Some(true));
    assert_eq!(d.model_override, ["a/m1", "b/m2"]);
    assert_eq!(d.background, Some(true));
    assert_eq!(d.transcript_available, Some(true));
    assert_eq!(d.requests, Some(3));
    assert_eq!(d.tool_count, Some(5));
    assert_eq!(d.pending, Some(true));
    assert_eq!(node.str_attr(attr::MODEL), Some("anthropic/claude-sonnet-4-5:high"));
    assert_eq!(node.int_attr(attr::CONTEXT_TOKENS), Some(900));
    assert_eq!(node.int_attr(attr::CONTEXT_WINDOW), Some(200000));
    let usage: Vec<_> = dom.children_of_kind(node.id, ElementKind::Usage).collect();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].int_attr(attr::TOTAL_TOKENS), Some(1200));
    assert_eq!(usage[0].attr(attr::COST).and_then(|c| c.as_float()), Some(0.042));
    assert_eq!(usage[0].int_attr(attr::DURATION_MS), Some(1500));
    let raw = node.str_attr(RUN_DETAILS).unwrap();
    assert!(!raw.contains("sessions/A.jsonl"), "session file path never enters the snapshot");
}

#[test]
fn run_details_unchanged_and_duration_only_ticks_add_no_journal_entries() {
    let tick = |duration: i64, tokens: i64| progress(0, "sub-a", "running", &[], &[
        ("requests", json!(0)), ("tokens", json!(tokens)), ("cost", json!(0.042)), ("durationMs", json!(duration)),
    ]);
    let mut frames = vec![lifecycle("sub-a", "started", &[]), tick(1000, 1200)];
    let (_, dom) = feed(Mapper::new, &frames);
    let base = dom.seq();
    let nodes = dom.iter().count();
    let usage = |dom: &Dom| {
        let job = job(dom, "sub-a");
        let mut rows = dom.children_of_kind(job.id, ElementKind::Usage);
        let row = rows.next().expect("usage row");
        assert!(rows.next().is_none());
        (row.int_attr(attr::DURATION_MS), row.int_attr(attr::TOTAL_TOKENS))
    };
    assert_eq!(usage(&dom), (Some(1000), Some(1200)));
    frames.push(tick(1000, 1200));
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.seq(), base, "identical tick journals nothing");
    assert_eq!(dom.iter().count(), nodes);
    assert_eq!(usage(&dom), (Some(1000), Some(1200)));
    frames.push(tick(2000, 1200));
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.seq(), base, "duration-only heartbeat journals nothing");
    assert_eq!(usage(&dom), (Some(1000), Some(1200)));
    frames.push(tick(3000, 5000));
    let (_, dom) = feed(Mapper::new, &frames);
    assert!(dom.seq() > base, "a changed tick journals");
    assert_eq!(dom.iter().count(), nodes, "updates happen in place, no new nodes");
    assert_eq!(usage(&dom), (Some(3000), Some(5000)));
}

#[test]
fn run_details_tool_starts_and_clears_with_a_bounded_preview() {
    let big = "x".repeat(10_000);
    let mut frames = vec![lifecycle("sub-a", "started", &[])];
    frames.push(progress(0, "sub-a", "running", &[], &[
        ("streaming", json!({"kind": "call", "tool": "grep", "args": "TODO", "argsKey": "pattern", "intent": "find TODO"})),
    ]));
    let (_, dom) = feed(Mapper::new, &frames);
    let (_, d) = details(&dom, "sub-a");
    assert_eq!(d.activity, Some(Activity::WritingCall), "writing a call is its own activity");
    let writing = d.current_tool.expect("tool being written");
    assert_eq!(writing.name, "grep");
    assert_eq!(writing.started_ms, None);
    frames.push(progress(0, "sub-a", "running", &[], &[
        ("currentTool", json!("grep")),
        ("currentToolIntent", json!("find TODO")),
        ("currentToolStartMs", json!(1234)),
        ("currentToolArgs", json!(big)),
        ("currentToolArgsKey", json!("pattern")),
    ]));
    let (_, dom) = feed(Mapper::new, &frames);
    let (node, d) = details(&dom, "sub-a");
    assert_eq!(d.activity, Some(Activity::RunningTool));
    let tool = d.current_tool.as_ref().expect("current tool");
    assert_eq!(tool.name, "grep");
    assert_eq!(tool.intent.as_deref(), Some("find TODO"));
    assert_eq!(tool.started_ms, Some(1234));
    let preview = tool.preview.as_deref().expect("bounded preview");
    assert!(preview.len() < big.len(), "argument preview is bounded, not a raw copy");
    assert_eq!(node.str_attr(attr::CURRENT_TOOL), Some("grep"));
    frames.push(progress(0, "sub-a", "running", &[], &[
        ("streaming", json!({"kind": "text"})),
    ]));
    let (_, dom) = feed(Mapper::new, &frames);
    let (node, d) = details(&dom, "sub-a");
    assert_eq!(d.activity, Some(Activity::WritingResponse));
    assert!(d.current_tool.is_none(), "tool clears when the run moves on");
    assert_eq!(node.str_attr(attr::CURRENT_TOOL), None);
}

#[test]
fn run_details_retry_backoff_and_failure_are_reported_then_cleared() {
    let mut frames = vec![lifecycle("sub-a", "started", &[])];
    frames.push(progress(0, "sub-a", "running", &[], &[
        ("retryState", json!({"attempt": 2, "maxAttempts": 3, "delayMs": 2000, "errorMessage": "503 rate limited", "startedAtMs": 99000})),
    ]));
    let (_, dom) = feed(Mapper::new, &frames);
    let (_, d) = details(&dom, "sub-a");
    assert_eq!(d.activity, Some(Activity::Retrying));
    let retry = d.retry.unwrap();
    assert_eq!(retry.attempt, Some(2));
    assert_eq!(retry.max_attempts, Some(3));
    assert_eq!(retry.delay_ms, Some(2000));
    assert_eq!(retry.reason.as_deref(), Some("503 rate limited"));
    assert!(d.retry_failure.is_none());
    frames.push(progress(0, "sub-a", "running", &[], &[
        ("streaming", json!({"kind": "text"})),
    ]));
    let (_, dom) = feed(Mapper::new, &frames);
    let (_, d) = details(&dom, "sub-a");
    assert_eq!(d.activity, Some(Activity::WritingResponse), "backoff clears when the retry resolves");
    assert!(d.retry.is_none(), "transient retry state does not linger");
    frames.push(progress(0, "sub-a", "failed", &[], &[
        ("retryFailure", json!({"attempt": 3, "errorMessage": "exhausted"})),
    ]));
    let (_, dom) = feed(Mapper::new, &frames);
    let (_, d) = details(&dom, "sub-a");
    let failure = d.retry_failure.as_ref().expect("retry failure");
    assert_eq!(failure.attempt, Some(3));
    assert_eq!(failure.reason.as_deref(), Some("exhausted"));
}

#[test]
fn run_details_terminal_lifecycles_close_the_card_and_clear_transient_activity() {
    let start = || vec![
        lifecycle("sub-a", "started", &[]),
        progress(0, "sub-a", "running", &[], &[
            ("currentTool", json!("grep")),
            ("tokens", json!(500)),
            ("retryState", json!({"attempt": 1, "maxAttempts": 2, "delayMs": 500, "errorMessage": "429"})),
        ]),
    ];
    for (end, expected) in [("completed", "done"), ("failed", "error"), ("aborted", "cancelled")] {
        let mut frames = start();
        frames.push(lifecycle("sub-a", end, &[]));
        let (_, dom) = feed(Mapper::new, &frames);
        let (node, d) = details(&dom, "sub-a");
        assert_eq!(node.str_attr(attr::STATUS), Some(expected), "{end}");
        assert!(node.int_attr(attr::ENDED).is_some(), "{end}: terminal cards are stamped");
        assert!(d.activity.is_none(), "{end}: transient activity clears on the terminal transition");
        assert!(d.current_tool.is_none(), "{end}: current tool clears on the terminal transition");
        assert!(d.retry.is_none(), "{end}: retry state clears on the terminal transition");
        assert!(d.pending != Some(true), "{end}: a closed card is never pending");
        frames.push(progress(0, "sub-a", end, &[], &[("tokens", json!(999))]));
        let (_, dom) = feed(Mapper::new, &frames);
        let (node, d) = details(&dom, "sub-a");
        assert_eq!(node.str_attr(attr::STATUS), Some(expected), "{end}: terminal totals do not revive the card");
        assert!(d.activity.is_none() && d.current_tool.is_none() && d.retry.is_none(), "{end}: terminal progress re-introduces no transients");
        let usage: Vec<_> = dom.children_of_kind(node.id, ElementKind::Usage).collect();
        assert_eq!(usage[0].int_attr(attr::TOTAL_TOKENS), Some(999), "{end}: final totals land on the closed card");
        assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 1, "{end}: one card");
    }
}

#[test]
fn run_details_concurrent_runs_share_the_parent_call_and_keep_distinct_index() {
    let frames = vec![
        json!({"type": "tool_execution_start", "toolCallId": "task-1", "toolName": "task", "args": {"items": [{"id": "sub-a"}, {"id": "sub-b"}]}}),
        lifecycle("sub-a", "started", &[("index", json!(0)), ("parentToolCallId", json!("task-1"))]),
        lifecycle("sub-b", "started", &[("index", json!(1)), ("parentToolCallId", json!("task-1"))]),
        progress(0, "sub-a", "running", &[("parentToolCallId", json!("task-1"))], &[("description", json!("left")), ("tokens", json!(100))]),
        progress(1, "sub-b", "running", &[("parentToolCallId", json!("task-1"))], &[("description", json!("right")), ("tokens", json!(200))]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    let call = dom.iter().find(|n| n.kind == ElementKind::Call && n.str_attr(attr::CALL_ID) == Some("task-1")).expect("parent call");
    let (ja, a) = details(&dom, "sub-a");
    let (jb, b) = details(&dom, "sub-b");
    assert_eq!(ja.attr(attr::CALL), Some(&call.id.into()));
    assert_eq!(jb.attr(attr::CALL), Some(&call.id.into()));
    assert_eq!(a.index, Some(0));
    assert_eq!(b.index, Some(1));
    assert_eq!(a.description.as_deref(), Some("left"));
    assert_eq!(b.description.as_deref(), Some("right"));
    let ua: Vec<_> = dom.children_of_kind(ja.id, ElementKind::Usage).collect();
    let ub: Vec<_> = dom.children_of_kind(jb.id, ElementKind::Usage).collect();
    assert_eq!(ua[0].int_attr(attr::TOTAL_TOKENS), Some(100));
    assert_eq!(ub[0].int_attr(attr::TOTAL_TOKENS), Some(200));
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 2);
}

#[test]
fn run_details_a_restarted_id_with_a_new_owner_blocks_late_progress_and_old_results() {
    fn card<'a>(dom: &'a Dom, status: &str) -> &'a Node {
        dom.iter().find(|n| n.kind == ElementKind::Job && n.str_attr(attr::ID) == Some("sub-a") && n.str_attr(attr::STATUS) == Some(status)).unwrap()
    }
    let mut frames = vec![
        json!({"type":"tool_execution_start","toolCallId":"t1","toolName":"task"}),
        lifecycle("sub-a", "started", &[("sessionFile", json!("sessions/A.jsonl")), ("parentToolCallId", json!("t1"))]),
        progress(0, "sub-a", "running", &[("sessionFile", json!("sessions/A.jsonl")), ("parentToolCallId", json!("t1"))], &[("tokens", json!(100))]),
        lifecycle("sub-a", "completed", &[("sessionFile", json!("sessions/A.jsonl")), ("parentToolCallId", json!("t1"))]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 1);
    assert!(card(&dom, "done").int_attr(attr::ENDED).is_some());
    frames.push(json!({"type":"tool_execution_start","toolCallId":"t2","toolName":"task"}));
    frames.push(lifecycle("sub-a", "started", &[("sessionFile", json!("sessions/B.jsonl")), ("parentToolCallId", json!("t2"))]));
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 2, "a restart opens a second card");
    let restarted = card(&dom, "running").clone();
    frames.extend([
        progress(0, "sub-a", "running", &[("sessionFile", json!("sessions/A.jsonl")), ("parentToolCallId", json!("t1"))], &[("tokens", json!(999)), ("description", json!("old run"))]),
        lifecycle("sub-a", "completed", &[("sessionFile", json!("sessions/A.jsonl")), ("parentToolCallId", json!("t1"))]),
        json!({"type":"tool_execution_end","toolCallId":"t1","result":{
            "content":[{"type":"text","text":"Old run finished"}],
            "details":{"projectAgentsDir":null,"totalDurationMs":1000,"results":[
                {"id":"sub-a","index":0,"agent":"builder","agentSource":"bundled","task":"old task","exitCode":0,"output":"Old run finished","stderr":"","truncated":false,"durationMs":1000,"tokens":777,"requests":1}
            ]}
        }}),
    ]);
    let (_, dom) = feed(Mapper::new, &frames);
    let newer = card(&dom, "running");
    assert_eq!(newer.id, restarted.id);
    assert_eq!(RunDetails::from_job(newer).and_then(|d| d.description), RunDetails::from_job(&restarted).and_then(|d| d.description));
    assert!(RunDetails::from_job(newer).and_then(|d| d.result).is_none());
    assert_eq!(dom.children_of_kind(newer.id, ElementKind::Usage).count(), 0);
    frames.push(progress(0, "sub-a", "running", &[("sessionFile", json!("sessions/B.jsonl")), ("parentToolCallId", json!("t2"))], &[("tokens", json!(50)), ("description", json!("new run"))]));
    let (_, dom) = feed(Mapper::new, &frames);
    let restarted = card(&dom, "running");
    let raw = restarted.str_attr(RUN_DETAILS).expect("new run snapshot");
    let d: RunDetails = serde_json::from_str(raw).unwrap();
    assert_eq!(d.description.as_deref(), Some("new run"));
    let usage: Vec<_> = dom.children_of_kind(restarted.id, ElementKind::Usage).collect();
    assert_eq!(usage[0].int_attr(attr::TOTAL_TOKENS), Some(50));
    assert_eq!(card(&dom, "done").str_attr(attr::STATUS), Some("done"), "the original card keeps its terminal lifecycle");
}

#[test]
fn run_details_matched_final_result_enriches_a_terminated_run_without_changing_lifecycle() {
    let frames = [
        json!({"type": "tool_execution_start", "toolCallId": "task-1", "toolName": "task"}),
        lifecycle("sub-a", "started", &[("parentToolCallId", json!("task-1")), ("sessionFile", json!("sessions/A.jsonl"))]),
        progress(0, "sub-a", "running", &[("parentToolCallId", json!("task-1")), ("sessionFile", json!("sessions/A.jsonl"))], &[
            ("resolvedModel", json!("anthropic/claude-sonnet-4-5:high")),
            ("tokens", json!(500)),
            ("contextTokens", json!(400)),
            ("contextWindow", json!(200000)),
        ]),
        lifecycle("sub-a", "completed", &[("parentToolCallId", json!("task-1")), ("sessionFile", json!("sessions/A.jsonl"))]),
    ];
    let (mut mapper, sink) = feed_into(Mapper::new, &frames);
    let before = sink.dom();
    let original = job(&before, "sub-a");
    let result = json!({"type": "tool_execution_end", "toolCallId": "task-1", "result": {
        "content": [{"type":"text","text":"Batch finished"}],
        "details": {
        "projectAgentsDir": "/home/u/.omp/agent/agents",
        "totalDurationMs": 123000,
        "results": [{
            "index": 0, "id": "sub-a", "agent": "builder", "agentSource": "bundled",
            "task": "refactor bench", "exitCode": 0,
            "output": "done ok\n", "stderr": "", "truncated": false,
            "structuredOutput": {"source": "caller", "mode": "strict", "status": "valid", "data":{"secretSchemaField":"example"}},
            "durationMs": 120000, "tokens": 1500, "requests": 4,
            "usage": {"input":1200,"output":300,"cacheRead":0,"cacheWrite":0,"totalTokens":1500,"cost":{"total":0.025}},
            "contextTokens": 800, "contextWindow": 200000,
            "resolvedModel": "anthropic/claude-sonnet-4-5:high",
            "aborted": false, "isolated": true,
            "branchName": "agent/sub-a", "patchPath": "/tmp/omp/patch.diff",
            "outputPath": "/tmp/omp/out.txt",
            "nestedPatches": [{"relativePath":"nested","patch":"private-patch-body"}],
        }],
        "progress": [],
        }
    }});
    mapper.apply(Input::Frame(Incoming::from_json(result)), &DomWriter::new(&sink)).unwrap();
    let dom = sink.dom();
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 1, "enrichment reuses the card");
    let (node, d) = details(&dom, "sub-a");
    assert_eq!(node.str_attr(attr::STATUS), Some("done"), "lifecycle is unchanged");
    assert_eq!(node.id, original.id);
    assert_eq!(node.int_attr(attr::STARTED), original.int_attr(attr::STARTED));
    assert_eq!(node.int_attr(attr::ENDED), original.int_attr(attr::ENDED));
    assert_eq!(node.int_attr(attr::EXIT_CODE), Some(0));
    let usage: Vec<_> = dom.children_of_kind(node.id, ElementKind::Usage).collect();
    assert_eq!(usage[0].int_attr(attr::TOTAL_TOKENS), Some(1500), "final totals merge into the usage child");
    let r = d.result.as_ref().expect("terminal outcome");
    assert_eq!(r.structured_status.as_deref(), Some("valid"));
    assert!(r.output.as_deref().is_some_and(|s| s.contains("done ok")));
    assert_eq!(r.aborted, Some(false));
    assert_eq!(r.truncated, Some(false));
    assert_eq!(r.isolated, Some(true));
    assert_eq!(r.branch_available, Some(true));
    assert_eq!(r.patch_available, Some(true));
    assert_eq!(usage[0].int_attr(attr::INPUT_TOKENS), Some(1200));
    assert_eq!(usage[0].int_attr(attr::OUTPUT_TOKENS), Some(300));
    assert_eq!(usage[0].int_attr(attr::CACHE_READ_TOKENS), Some(0));
    assert_eq!(usage[0].int_attr(attr::CACHE_WRITE_TOKENS), Some(0));
    assert!(d.activity.is_none() && d.current_tool.is_none(), "transients stay cleared on terminal cards");
    let raw = node.str_attr(RUN_DETAILS).unwrap();
    for needle in ["/home/u/", "/tmp/omp/", "patch.diff", "sessions/A.jsonl", "secretSchemaField", "private-patch-body"] {
        assert!(!raw.contains(needle), "{needle} must not leak into the snapshot");
    }
}

#[test]
fn run_details_privacy_keeps_paths_credentials_and_unknown_payloads_out() {
    let secret = "sk-ant-0123456789abcdef";
    let host_path = "/home/test/.omp/agent/sessions/priv/p.jsonl";
    let patch_body = format!("diff --git a/src/lib.rs b/src/lib.rs\n{}\n+let x = {secret};\n", "context line repeated to pad well past any preview cap\n".repeat(1000));
    let frames = vec![
        lifecycle("sub-a", "started", &[("sessionFile", json!(host_path))]),
        progress(0, "sub-a", "running", &[
            ("sessionFile", json!(host_path)),
            ("assignment", json!("fix secrets")),
            ("debugPayload", json!({"rawBody": secret})),
        ], &[
            ("currentTool", json!("apply_patch")),
            ("currentToolIntent", json!("patch")),
            ("currentToolArgs", json!(patch_body)),
            ("currentToolArgsKey", json!("patch")),
            ("recentTools", json!([{"tool":"apply_patch","args":patch_body,"argsKey":"patch","added":12,"removed":0,"endMs":4500,"isError":false}])),
            ("recentOutput", json!(["line one", format!("OPENAI_API_KEY={secret}"), "/private/etc/passwd"])),
            ("extractedToolData", json!({"task": [{"schema": {"type": "object"}, "data": secret}]})),
            ("internalSchema", json!({"schemaRef": "https://private.example/schema.json"})),
            ("apiKey", json!(secret)),
            ("tokens", json!(500)),
        ]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    let (node, d) = details(&dom, "sub-a");
    assert_eq!(d.transcript_available, Some(true), "availability is shown, not a path");
    let raw = node.str_attr(RUN_DETAILS).unwrap();
    for needle in [secret, host_path, "/private/etc/passwd", "https://private.example", "internalSchema", "apiKey", "debugPayload", "diff --git", "context line repeated"] {
        assert!(!raw.contains(needle), "{needle} must not appear in the run details snapshot");
    }
    assert_eq!(d.recent_tools.len(), 1);
    let tool = &d.recent_tools[0];
    assert_eq!(tool.preview, None);
    assert_eq!(tool.added, Some(12));
    assert_eq!(tool.removed, Some(0));
    assert_eq!(tool.error, Some(false));
    assert_eq!(tool.end_ms, Some(4500));
    for n in dom.iter() {
        assert!(!n.text.contains(secret), "credentials never enter journal text");
        assert!(!n.text.contains(host_path), "host session paths never enter journal text");
    }
}

#[test]
fn run_details_restarted_id_without_parent_call_blocks_stale_transcript_progress_and_lifecycle() {
    fn card<'a>(dom: &'a Dom, status: &str) -> &'a Node {
        dom.iter().find(|n| n.kind == ElementKind::Job && n.str_attr(attr::ID) == Some("sub-a") && n.str_attr(attr::STATUS) == Some(status)).unwrap()
    }
    let frames = vec![
        lifecycle("sub-a", "started", &[("sessionFile", json!("sessions/A.jsonl"))]),
        progress(0, "sub-a", "running", &[("sessionFile", json!("sessions/A.jsonl"))], &[
            ("description", json!("old run")), ("tokens", json!(100)),
        ]),
        lifecycle("sub-a", "completed", &[("sessionFile", json!("sessions/A.jsonl"))]),
        lifecycle("sub-a", "started", &[("sessionFile", json!("sessions/B.jsonl"))]),
        progress(0, "sub-a", "running", &[("sessionFile", json!("sessions/A.jsonl"))], &[
            ("description", json!("old revised")), ("stage", json!("stale edit")),
            ("completionPercent", json!(99)), ("currentTool", json!("grep")), ("tokens", json!(999)),
        ]),
        lifecycle("sub-a", "failed", &[("sessionFile", json!("sessions/A.jsonl"))]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 2, "the restart keeps its own card");
    let older = card(&dom, "done");
    let old_d = RunDetails::from_job(older).expect("old snapshot");
    assert_eq!(old_d.description.as_deref(), Some("old run"));
    assert_eq!(dom.children_of_kind(older.id, ElementKind::Usage).next().expect("old usage").int_attr(attr::TOTAL_TOKENS), Some(100));
    let restarted = card(&dom, "running");
    let d = RunDetails::from_job(restarted).expect("restarted snapshot");
    assert!(d.description.is_none(), "stale old-path progress does not retitle the restarted card");
    assert!(d.stage.is_none() && d.completion_percent.is_none() && d.current_tool.is_none(), "stale rich progress is not applied to the new path");
    assert_eq!(restarted.str_attr(attr::CURRENT_TOOL), None);
    assert!(restarted.int_attr(attr::ENDED).is_none(), "stale old-path lifecycle does not close the restarted card");
    assert_eq!(dom.children_of_kind(restarted.id, ElementKind::Usage).count(), 0, "stale totals never land on the restarted card");
}

#[test]
fn run_details_stray_progress_with_a_mismatched_owner_after_start_opens_no_second_row() {
    let frames = vec![
        json!({"type": "tool_execution_start", "toolCallId": "task-1", "toolName": "task"}),
        lifecycle("sub-a", "started", &[("parentToolCallId", json!("task-1"))]),
        progress(0, "sub-a", "running", &[("parentToolCallId", json!("task-9"))], &[
            ("description", json!("intruder")), ("tokens", json!(9)),
        ]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 1, "a contradictory owner never spawns a duplicate row");
    let (node, d) = details(&dom, "sub-a");
    assert!(d.description.is_none(), "the stray progress does not enrich the known run");
    assert_eq!(dom.children_of_kind(node.id, ElementKind::Usage).count(), 0);
    assert_eq!(node.str_attr(attr::STATUS), Some("running"));
}

#[test]
fn run_details_contradictory_call_batch_index_progress_does_not_retarget_the_card() {
    let frames = vec![
        json!({"type": "tool_execution_start", "toolCallId": "task-1", "toolName": "task"}),
        lifecycle("sub-a", "started", &[("index", json!(3)), ("parentToolCallId", json!("task-1")), ("sessionFile", json!("sessions/A.jsonl"))]),
        progress(3, "sub-a", "running", &[("parentToolCallId", json!("task-1")), ("sessionFile", json!("sessions/A.jsonl"))], &[
            ("description", json!("real run")), ("tokens", json!(500)),
        ]),
        progress(0, "sub-a", "running", &[("parentToolCallId", json!("task-1")), ("sessionFile", json!("sessions/A.jsonl"))], &[
            ("description", json!("impostor")), ("tokens", json!(1)),
        ]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 1);
    let (node, d) = details(&dom, "sub-a");
    assert_eq!(d.index, Some(3), "a contradictory batch index does not rewrite the established position");
    assert_eq!(d.description.as_deref(), Some("real run"));
    let call = dom.iter().find(|n| n.kind == ElementKind::Call && n.str_attr(attr::CALL_ID) == Some("task-1")).expect("parent call");
    assert_eq!(node.attr(attr::CALL), Some(&call.id.into()), "the card stays linked to its original call");
    let usage: Vec<_> = dom.children_of_kind(node.id, ElementKind::Usage).collect();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].int_attr(attr::TOTAL_TOKENS), Some(500));
}

#[test]
fn run_details_progress_learns_transcript_availability_without_leaking_the_path_as_session() {
    let host_path = "/home/u/.omp/agent/sessions/A.jsonl";
    let frames = vec![
        lifecycle("sub-a", "started", &[]),
        progress(0, "sub-a", "running", &[("sessionFile", json!(host_path))], &[("tokens", json!(10))]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    let (node, d) = details(&dom, "sub-a");
    assert_eq!(d.transcript_available, Some(true), "progress teaches the availability");
    assert!(node.str_attr(attr::SESSION).is_none(), "the host transcript path never becomes the legacy session attribute");
    let raw = node.str_attr(RUN_DETAILS).unwrap();
    assert!(!raw.contains(host_path), "the path stays out of the snapshot");
}

#[test]
fn run_details_settle_clears_the_node_current_tool_attr() {
    let frames = vec![
        lifecycle("sub-a", "started", &[]),
        progress(0, "sub-a", "running", &[], &[
            ("currentTool", json!("grep")), ("currentToolIntent", json!("find TODO")), ("tokens", json!(5)),
        ]),
        lifecycle("sub-a", "completed", &[]),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    let (node, d) = details(&dom, "sub-a");
    assert_eq!(node.str_attr(attr::STATUS), Some("done"));
    assert!(d.current_tool.is_none() && d.activity.is_none());
    assert_eq!(node.str_attr(attr::CURRENT_TOOL), None, "settling clears the DOM tool attr, not just the snapshot");
}

#[test]
fn run_details_unrelated_tool_end_enriches_nothing_and_opens_no_turn() {
    let frames = vec![
        json!({"type": "tool_execution_end", "toolCallId": "ghost", "result": {
            "content": [{"type": "text", "text": "Ghost finished"}],
            "details": {"results": [
                {"id": "sub-a", "index": 0, "agent": "builder", "agentSource": "bundled", "exitCode": 0, "output": "done ok", "tokens": 15},
            ]},
        }}),
    ];
    let (_, dom) = feed(Mapper::new, &frames);
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Job).count(), 0, "no run matches, so nothing to enrich");
    assert_eq!(dom.iter().filter(|n| n.kind == ElementKind::Turn).count(), 0, "an unrelated result must not synthesize a blank turn");
}

fn reopen_journal(sink: &MemorySink, path: &Path) -> Dom {
    use omgui_bus::{JournalOptions, Store};
    let store = Store::new(path, JournalOptions { snapshot_every: 2, keep_snapshots: 2 }).unwrap();
    let journal = store.create("s").unwrap();
    let mut saved = Dom::new();
    for patch in sink.patches() {
        saved.apply(&patch).unwrap();
        journal.append_applied(&patch, &saved).unwrap();
    }
    journal.close().unwrap();
    store.open("s").unwrap().load().unwrap()
}

#[test]
fn run_details_and_sparse_final_usage_reopen_from_the_gui_journal() {
    let frames = [
        lifecycle("observed", "started", &[]),
        progress(0, "observed", "running", &[], &[("currentTool", json!("read"))]),
        progress(0, "observed", "completed", &[("assignment", json!("Check reported totals"))],
            &[("tokens", json!(0)), ("durationMs", json!(0))]),
    ];
    let (mapper, sink) = feed_into(Mapper::new, &frames);
    sink.commit(Draft::insert(mapper.session(), ElementKind::Job,
        [(attr::KIND, "subagent"), (attr::ID, "legacy"), (attr::STATUS, "done")], "")).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let dom = reopen_journal(&sink, temp.path());
    let (observed, detail) = details(&dom, "observed");
    assert_eq!(observed.str_attr(attr::STATUS), Some("done"));
    assert_eq!(detail.assignment.as_deref(), Some("Check reported totals"));
    assert!(detail.current_tool.is_none() && detail.activity.is_none());
    let usage = dom.children_of_kind(observed.id, ElementKind::Usage).next().unwrap();
    assert_eq!(usage.int_attr(attr::TOTAL_TOKENS), Some(0));
    assert_eq!(usage.int_attr(attr::DURATION_MS), Some(0));
    assert_eq!(usage.int_attr(attr::INPUT_TOKENS), None);
    let legacy = job(&dom, "legacy");
    assert!(RunDetails::from_job(legacy).is_none());
    assert!(dom.children_of_kind(legacy.id, ElementKind::Usage).next().is_none());
}
