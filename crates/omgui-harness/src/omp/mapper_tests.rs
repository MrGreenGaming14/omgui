use super::*;
use omgui_core::{Draft, MemorySink, PatchSink};

fn setup() -> (MemorySink, Mapper) {
    let sink = MemorySink::new();
    let attrs: Vec<(&str, Value)> = vec![(attr::ID, "s1".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "n1".into()), (attr::CREATED, 1_i64.into())];
    let session = sink.commit(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, "")).unwrap().node;
    (sink, Mapper::new(session))
}

#[test]
fn late_text_and_usage_follow_the_message_not_the_content_index() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let update = |id: &str, event: Json| json!({
        "type":"message_update","messageId":id,"message":{"role":"assistant"},"assistantMessageEvent":event
    });
    let end = |id: &str, output: i64| json!({
        "type":"message_end","messageId":id,"message":{"role":"assistant","usage":{"output":output}}
    });
    for frame in [
        update("m", json!({"type":"text_start","contentIndex":0})),
        update("m", json!({"type":"text_delta","contentIndex":0,"delta":"draft"})),
        update("m:2", json!({"type":"text_start","contentIndex":0})),
        end("m", 3),
        update("m:2", json!({"type":"text_delta","contentIndex":0,"delta":"second"})),
        update("m", json!({"type":"text_end","contentIndex":0,"content":"corrected"})),
        update("m:2", json!({"type":"done"})),
        end("m:2", 5),
        update("m", json!({"type":"text_start","contentIndex":0})),
        update("m", json!({"type":"text_end","contentIndex":0,"content":"again"})),
        update("m", json!({"type":"done"})),
        end("m", 7),
    ] {
        mapper.apply(Input::Frame(Incoming::from_json(frame)), &w).unwrap();
    }
    mapper.settle(&w).unwrap();
    let dom = sink.dom();
    for (text, id, output) in [("corrected", "m", 3), ("second", "m:2", 5), ("again", "m", 7)] {
        let node = dom.iter().find(|node| node.kind == K::Message && node.text == text).unwrap();
        assert_eq!(node.str_attr(attr::ID), Some(id));
        assert_eq!(node.str_attr(attr::STATUS), Some("done"));
        let usage = dom.children_of_kind(node.id, K::Usage).next().unwrap();
        assert_eq!(usage.int_attr(attr::OUTPUT_TOKENS), Some(output));
    }
}

#[test]
fn anonymous_start_binds_to_the_first_tagged_continuation() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.assistant(&w, &AssistantEvent::TextStart { content_index: 0 }, None).unwrap();
    for (id, delta) in [(None, "a"), (Some("m"), "b"), (Some("other"), "wrong"), (None, "c")] {
        mapper.assistant(&w, &AssistantEvent::TextDelta { content_index: 0, delta: delta.into() }, id).unwrap();
    }
    assert!(sink.dom().iter().any(|node| node.kind == K::Message && node.text == "abc"));
    mapper.assistant(&w, &AssistantEvent::TextEnd { content_index: 0, content: "corrected".into() }, Some("m")).unwrap();
    mapper.message_end(&w, &json!({"role":"assistant","usage":{"output":3}}), Some("m")).unwrap();
    let dom = sink.dom();
    let node = dom.iter().find(|node| node.kind == K::Message && node.text == "corrected").unwrap();
    assert_eq!(node.str_attr(attr::ID), Some("m"));
    assert_eq!(dom.children_of_kind(node.id, K::Usage).next().unwrap().int_attr(attr::OUTPUT_TOKENS), Some(3));
}

#[test]
fn restarting_a_message_slot_retires_older_late_corrections() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    for delta in ["first", "second", "third"] {
        mapper.assistant(&w, &AssistantEvent::TextStart { content_index: 0 }, Some("m")).unwrap();
        mapper.assistant(&w, &AssistantEvent::TextDelta { content_index: 0, delta: delta.into() }, Some("m")).unwrap();
        mapper.message_end(&w, &json!({"role":"assistant"}), Some("m")).unwrap();
    }
    for content in ["corrected", "duplicate"] {
        mapper.assistant(&w, &AssistantEvent::TextEnd { content_index: 0, content: content.into() }, Some("m")).unwrap();
    }
    let dom = sink.dom();
    for text in ["first", "second", "corrected"] {
        assert!(dom.iter().any(|node| node.kind == K::Message && node.text == text));
    }
}

#[test]
fn terminal_events_settle_only_still_streaming_blocks() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    for id in ["aborted", "failed", "unfinished"] {
        mapper.assistant(&w, &AssistantEvent::TextStart { content_index: 0 }, Some(id)).unwrap();
        match id {
            "aborted" => mapper.message_end(&w, &json!({"role":"assistant","stopReason":"aborted"}), Some(id)).unwrap(),
            "failed" => mapper.assistant(&w, &AssistantEvent::Error, Some(id)).unwrap(),
            _ => mapper.finish(&w, TurnStatus::Done).unwrap(),
        }
    }
    let dom = sink.dom();
    for (id, status) in [("aborted", "cancelled"), ("failed", "error"), ("unfinished", "done")] {
        let node = dom.iter().find(|node| node.str_attr(attr::ID) == Some(id)).unwrap();
        assert_eq!(node.str_attr(attr::STATUS), Some(status));
    }
}

#[test]
fn only_live_evidence_breaks_a_tie_between_reused_run_ids() {
    let (sink, mut mapper) = setup();
    let mut send = |ts, frame| {
        mapper.apply(Input::Frame(Incoming::from_json(frame)), &DomWriter::new(&sink).at(ts)).unwrap();
    };
    for owner in ["a", "b"] {
        send(1, json!({"type":"subagent_lifecycle","payload":{
            "id":"shared","agent":"worker","index":0,"status":"started","parentToolCallId":owner
        }}));
    }
    let progress = |owner: Option<&str>, status, text| json!({"type":"subagent_progress","payload":{
        "index":0,"parentToolCallId":owner,"progress":{"id":"shared","status":status,"description":text}
    }});
    send(2, progress(Some("a"), "running", "first"));
    send(3, progress(None, "running", "newest"));
    send(4, progress(None, "unknown", "unsupported"));
    send(4, progress(None, "completed", "ambiguous"));
    send(5, json!({"type":"subagent_lifecycle","payload":{"id":"shared","agent":"worker","index":0,"status":"failed"}}));
    let dom = sink.dom();
    let mut cards: Vec<_> = dom.iter().filter(|n| n.kind == K::Job).collect();
    cards.sort_by_key(|n| n.id);
    assert_eq!(cards.len(), 2);
    assert!(cards.iter().all(|n| n.str_attr(attr::STATUS) == Some("running")));
    assert_eq!(RunDetails::from_job(cards[0]).unwrap().description.as_deref(), Some("newest"));
    assert_eq!(RunDetails::from_job(cards[1]).unwrap().description, None);
}

#[test]
fn progress_history_survives_sparse_task_results_until_explicitly_cleared() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "t", "task", None, None).unwrap();
    let tick = |progress: Json| Input::Frame(Incoming::from_json(json!({"type":"subagent_progress","payload":{
        "agent":"worker","parentToolCallId":"t","progress":progress
    }})));
    mapper.apply(tick(json!({"id":"a","status":"pending","recentOutput":["line"],"recentTools":[{"tool":"read"}]})), &w).unwrap();
    let details = || sink.with_dom(|dom| RunDetails::from_job(dom.iter().find(|n| n.kind == K::Job).unwrap()).unwrap());
    assert_eq!(details().pending, Some(true));
    mapper.apply(tick(json!({"id":"a","status":"running","currentTool":"grep"})), &w).unwrap();
    let result = json!({"details":{"results":[{"id":"a","output":"partial"}]}});
    mapper.tool_update(&w, "t", None, Some(&result)).unwrap();
    let d = details();
    assert_eq!(d.current_tool.unwrap().name, "grep");
    assert_eq!(d.result.unwrap().output.as_deref(), Some("partial"));
    assert_eq!(d.recent_output, ["line"]);
    assert_eq!(d.recent_tools[0].name, "read");
    mapper.apply(tick(json!({"id":"a","recentOutput":[],"recentTools":[]})), &w).unwrap();
    let d = details();
    assert!(d.recent_output.is_empty() && d.recent_tools.is_empty());
}

#[test]
fn shutdown_settles_the_worker_and_its_open_delegate_together() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.ensure_turn(&w.at(9)).unwrap();
    mapper.apply(Input::Frame(Incoming::from_json(json!({
        "type":"subagent_progress","payload":{"agent":"worker","progress":{"id":"a","currentTool":"delegate"}}
    }))), &w.at(10)).unwrap();
    mapper.worker_delegate(&w.at(11), &json!({"id":"a","event":{
        "type":"tool_execution_start","toolName":"mcp__loa__delegate","toolCallId":"c","args":{}
    }})).unwrap();
    mapper.settle(&w.at(12)).unwrap();
    let dom = sink.dom();
    for kind in [K::Job, K::Call] {
        let node = dom.iter().find(|n| n.kind == kind).unwrap();
        assert_eq!(node.str_attr(attr::STATUS), Some("cancelled"));
        assert_eq!(node.int_attr(attr::ENDED), Some(12));
        assert_eq!(node.str_attr(attr::CURRENT_TOOL), None);
    }
}

#[test]
fn shell_job_references_its_tool_call() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "run", "bash", None, None).unwrap();
    let dom = sink.dom();
    let call = dom.iter().find(|node| node.kind == K::Call).unwrap();
    let job = dom.iter().find(|node| node.kind == K::Job).unwrap();
    assert_eq!(job.attr(attr::CALL), Some(&Value::from(call.id)));
}

#[test]
fn tool_approval_links_only_an_exact_unique_running_call() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    mapper.tool_start(&w, "first", "delegate", None, None).unwrap();
    let first = mapper.open.calls["first"];
    let approval = |mapper: &mut Mapper, id: &str, title: &str| {
        let event = Incoming::from_json(json!({
            "type": "extension_ui_request", "id": id, "method": "select", "title": title,
            "options": ["Approve", "Deny"],
        }));
        mapper.apply(Input::Frame(event), &w).unwrap();
        sink.with_dom(|dom| dom.get(mapper.open.decisions[id]).unwrap().attr(attr::CALL).cloned())
    };
    assert_eq!(approval(&mut mapper, "exact", "Allow tool: delegate\nArguments: {}"), Some(first.into()));
    assert_eq!(approval(&mut mapper, "wrong", "Allow tool: delegate_extra"), None);
    assert_eq!(approval(&mut mapper, "embedded", "Question\nAllow tool: delegate"), None);
    mapper.tool_start(&w, "second", "delegate", None, None).unwrap();
    assert_eq!(approval(&mut mapper, "ambiguous", "Allow tool: delegate"), None);
    mapper.tool_end(&w, "first", None, false).unwrap();
    mapper.tool_end(&w, "second", None, false).unwrap();
    assert_eq!(approval(&mut mapper, "closed", "Allow tool: delegate"), None);
}

#[test]
fn file_approvals_name_the_target_only_when_uniquely_linked() {
    use omgui_session::decision::Decision;

    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let apply = |mapper: &mut Mapper, value: Json| mapper.apply(Input::Frame(Incoming::from_json(value)), &w).unwrap();
    let decision = |mapper: &Mapper, id: &str| {
        let node_id = mapper.open.decisions[id];
        sink.with_dom(|dom| Decision::from_node(dom, dom.get(node_id).unwrap()).unwrap())
    };

    apply(
        &mut mapper,
        json!({"type":"tool_execution_start","toolCallId":"r1","toolName":"read","args":{"path":"/workspace/proj/src/main.rs","sel":"L10-L40"}}),
    );
    apply(
        &mut mapper,
        json!({"type":"extension_ui_request","id":"d-read-1","method":"select","title":"Allow tool: read\nPath: /workspace/proj","options":["Approve Once","Approve read for this session","Deny"]}),
    );
    let d1 = decision(&mapper, "d-read-1");
    assert_eq!(d1.tool.as_deref(), Some("read"));
    assert_eq!(d1.target.as_deref(), Some("/workspace/proj/src/main.rs"));
    assert_eq!(d1.summary(), "read: /workspace/proj/src/main.rs", "the notification names the file, not the folder");

    // Arguments that arrive only in an update still name the target.
    apply(&mut mapper, json!({"type":"tool_execution_end","toolCallId":"r1","result":"ok","isError":false}));
    apply(&mut mapper, json!({"type":"tool_execution_start","toolCallId":"r2","toolName":"read"}));
    apply(
        &mut mapper,
        json!({"type":"tool_execution_update","toolCallId":"r2","args":{"path":"/workspace/proj/Cargo.toml","offset":1,"limit":20}}),
    );
    apply(
        &mut mapper,
        json!({"type":"extension_ui_request","id":"d-read-2","method":"select","title":"Allow tool: read\nFolder: /workspace/proj","options":["Approve","Deny"]}),
    );
    let d2 = decision(&mapper, "d-read-2");
    assert_eq!(d2.target.as_deref(), Some("/workspace/proj/Cargo.toml"));

    // An unrelated open `read` must not block linking a unique `surface_open_file` call.
    apply(
        &mut mapper,
        json!({"type":"tool_execution_start","toolCallId":"s1","toolName":"surface_open_file","args":{"path":"/workspace/proj/out.pdf"}}),
    );
    apply(
        &mut mapper,
        json!({"type":"extension_ui_request","id":"d-surface","method":"select","title":"Allow tool: surface_open_file","options":["Approve Once","Deny"]}),
    );
    let ds = decision(&mapper, "d-surface");
    assert_eq!(ds.tool.as_deref(), Some("surface_open_file"));
    assert_eq!(ds.target.as_deref(), Some("/workspace/proj/out.pdf"));

    // Two concurrent open `read` calls are ambiguous: link neither and expose no target.
    apply(
        &mut mapper,
        json!({"type":"tool_execution_start","toolCallId":"r3","toolName":"read","args":{"path":"/workspace/proj/secret.rs"}}),
    );
    apply(
        &mut mapper,
        json!({"type":"extension_ui_request","id":"d-ambiguous","method":"select","title":"Allow tool: read\nPath: /workspace/proj","options":["Approve","Deny"]}),
    );
    let d_amb = decision(&mapper, "d-ambiguous");
    assert_eq!((d_amb.tool, d_amb.target), (None, None));

    // Closed `surface_open_file` is unlinked: expose no target.
    apply(&mut mapper, json!({"type":"tool_execution_end","toolCallId":"s1","result":"shown","isError":false}));
    apply(
        &mut mapper,
        json!({"type":"extension_ui_request","id":"d-unlinked","method":"select","title":"Allow tool: surface_open_file","options":["Approve","Deny"]}),
    );
    let d_unlinked = decision(&mapper, "d-unlinked");
    assert_eq!((d_unlinked.tool, d_unlinked.target), (None, None));
}

#[test]
fn cached_file_approvals_offer_a_remembered_session_choice() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let ask = |mapper: &mut Mapper, id: &str, title: &str, options: Vec<&str>| {
        let event = Incoming::from_json(json!({
            "type": "extension_ui_request", "id": id, "method": "select", "title": title,
            "options": options,
        }));
        mapper.apply(Input::Frame(event), &w).unwrap();
        let node = mapper.open.decisions[id];
        sink.with_dom(|dom| {
            let card = dom.get(node).unwrap();
            let options = card.attr(attr::OPTIONS).unwrap().str_items().map(str::to_owned).collect::<Vec<_>>();
            (options, card.str_attr(attr::SESSION_SCOPE).map(str::to_owned))
        })
    };
    let value = |mapper: &Mapper, id: &str| -> UiResponse {
        let answer = Answer { values: vec![answer::ALLOW_SESSION.into()], ..Answer::default() };
        mapper.reply(mapper.open.decisions[id], &answer).unwrap().response
    };

    // `Approve Once` is the one-shot choice; omp's cached mode remembers `Approve File` for the session.
    let remembered = ask(&mut mapper, "cached", "Allow tool: read\nPath: /workspace/proj", vec![
        "Approve Directory: /workspace/proj", "Always Approve Directory: /workspace/proj",
        "Approve File", "Always Approve File", "Approve Once", "Deny",
    ]);
    assert_eq!(remembered.0, [answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY], "the card offers the session grant");
    assert_eq!(remembered.1.as_deref(), Some("file"), "the narrower file grant is what would be remembered");
    assert_eq!(value(&mapper, "cached"), UiResponse::Value { id: "cached".into(), value: "Approve File".into() },
        "the reply is omp's session-scoped grant label, not its global one");

    // A folder-only grant still answers as the session choice when no file label is offered.
    let folder = ask(&mut mapper, "folder", "Allow tool: read\nPath: /workspace/proj", vec![
        "Approve Directory: /workspace/proj", "Always Approve Directory: /workspace/proj", "Approve Once", "Deny",
    ]);
    assert_eq!(folder.0, [answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY]);
    assert_eq!(folder.1.as_deref(), Some("directory: /workspace/proj"), "the card names the folder it would remember");
    assert_eq!(value(&mapper, "folder"), UiResponse::Value { id: "folder".into(), value: "Approve Directory: /workspace/proj".into() });

    // omp's session-wide form remembers the tool, not a file.
    let tool = ask(&mut mapper, "tool", "Allow tool: bash\nCommand: pwd", vec!["Approve Once", "Approve bash for this session", "Deny"]);
    assert_eq!(tool.0, [answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY]);
    assert_eq!(tool.1.as_deref(), Some("tool"));

    // A global-only remembered choice is not a session grant.
    let global = ask(&mut mapper, "global", "Allow tool: read", vec!["Approve Once", "Always Approve File", "Deny"]);
    assert_eq!(global, (vec![answer::ALLOW_ONCE.to_owned(), answer::DENY.to_owned()], None));

    // An unrecognized `Approve …` label is never guessed into a session grant.
    let unknown = ask(&mut mapper, "unknown", "Allow tool: read", vec!["Approve Document", "Approve Once", "Deny"]);
    assert_eq!((unknown.0, unknown.1), (vec![answer::ALLOW_ONCE.to_owned(), answer::DENY.to_owned()], None));
}

#[test]
fn a_bare_approve_is_the_target_grant_only_when_approve_once_is_offered() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let ask = |mapper: &mut Mapper, id: &str, title: &str, options: Vec<&str>| {
        let event = Incoming::from_json(json!({
            "type": "extension_ui_request", "id": id, "method": "select", "title": title,
            "options": options,
        }));
        mapper.apply(Input::Frame(event), &w).unwrap();
        let node = mapper.open.decisions[id];
        sink.with_dom(|dom| {
            let card = dom.get(node).unwrap();
            let options = card.attr(attr::OPTIONS).unwrap().str_items().map(str::to_owned).collect::<Vec<_>>();
            (options, card.str_attr(attr::SESSION_SCOPE).map(str::to_owned))
        })
    };
    let reply = |mapper: &Mapper, id: &str, choice: &str| -> UiResponse {
        let answer = Answer { values: vec![choice.into()], ..Answer::default() };
        mapper.reply(mapper.open.decisions[id], &answer).unwrap().response
    };

    // omp's full grant list for a file: `Approve Once` is the one-shot, `Approve File` the session grant.
    let full = ask(&mut mapper, "full", "Allow tool: read\nPath: /workspace/proj", vec![
        "Approve File", "Approve Directory: src",
        "Always Approve File", "Always Approve Directory: src",
        "Approve Once", "Deny",
    ]);
    assert_eq!(full.0, [answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY]);
    assert_eq!(full.1.as_deref(), Some("file"));
    assert_eq!(reply(&mapper, "full", answer::ALLOW_ONCE), UiResponse::Value { id: "full".into(), value: "Approve Once".into() },
        "Allow once never sends a grant label");
    assert_eq!(reply(&mapper, "full", answer::ALLOW_SESSION), UiResponse::Value { id: "full".into(), value: "Approve File".into() });

    // Targets that aren't all plain files use the bare `Approve` grant; `Approve Once` stays the one-shot.
    let target = ask(&mut mapper, "target", "Allow tool: read", vec!["Approve", "Always Approve", "Approve Once", "Deny"]);
    assert_eq!(target.0, [answer::ALLOW_ONCE, answer::ALLOW_SESSION, answer::DENY]);
    assert_eq!(target.1.as_deref(), Some("target"));
    assert_eq!(reply(&mapper, "target", answer::ALLOW_ONCE), UiResponse::Value { id: "target".into(), value: "Approve Once".into() },
        "the one-shot answer is `Approve Once`, not the bare grant label");
    assert_eq!(reply(&mapper, "target", answer::ALLOW_SESSION), UiResponse::Value { id: "target".into(), value: "Approve".into() });

    // Without `Approve Once`, the bare label is the one-shot and no session choice is offered.
    let plain = ask(&mut mapper, "plain", "Allow tool: bash", vec!["Approve", "Deny"]);
    assert_eq!((plain.0, plain.1), (vec![answer::ALLOW_ONCE.to_owned(), answer::DENY.to_owned()], None));
    assert_eq!(reply(&mapper, "plain", answer::ALLOW_ONCE), UiResponse::Value { id: "plain".into(), value: "Approve".into() });
}

#[test]
fn stopping_omp_settles_a_waiting_approval_with_a_reason() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let args = json!({"path": "/workspace/proj/README.md"});
    mapper.tool_start(&w, "r1", "read", Some(&args), None).unwrap();
    let event = json!({
        "type": "extension_ui_request", "id": "d1", "method": "select",
        "title": "Allow tool: read\nPath: /workspace/proj", "options": ["Approve Once", "Deny"],
    });
    mapper.apply(Input::Frame(Incoming::from_json(event)), &w).unwrap();
    let decision = mapper.open.decisions["d1"];

    mapper.settle(&w).unwrap();

    let node = sink.with_dom(|dom| dom.get(decision).unwrap().clone());
    assert_eq!(node.str_attr(attr::STATUS), Some("cancelled"));
    assert_eq!(node.str_attr(attr::REASON), Some("omp stopped before this was answered"));
}

#[test]
fn a_dropped_goal_clears_the_projection() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    for event in [
        json!({"type": "goal_updated", "goal": {"id": "g1", "objective": "ship it", "status": "active", "tokensUsed": 12, "tokenBudget": 100}}),
        json!({"type": "goal_updated", "goal": {"id": "g1", "objective": "ship it", "status": "dropped", "tokensUsed": 12, "tokenBudget": 100}}),
    ] {
        mapper.apply(Input::Frame(Incoming::from_json(event)), &w).unwrap();
    }
    let dom = sink.dom();
    let root = dom.root().unwrap();
    assert_eq!(root.str_attr(native_attr::OMP_GOAL_OBJECTIVE), Some(""));
    assert_eq!(root.str_attr(native_attr::OMP_GOAL_STATUS), Some("dropped"));
    assert_eq!(root.int_attr(native_attr::OMP_GOAL_TOKENS), Some(0));
}

#[test]
fn form_and_status_requests() {
    let (sink, mut mapper) = setup();
    let w = DomWriter::new(&sink);
    let html = r#"<form><legend>Setup</legend><p>Pick a database.</p><label><input type="radio" name="db" value="pg" checked> PG</label><label><input type="radio" name="db" value="sqlite"> SQLite</label><label><input type="checkbox" name="agree" value="yes"> Agree</label></form>"#;
    mapper.apply(Input::Frame(Incoming::from_json(json!({"type": "extension_ui_request", "id": "f1", "method": "form", "html": html}))), &w).unwrap();
    let node = sink.dom().iter().find(|n| n.kind == K::Decision).unwrap().id;
    let ok = Answer { values: vec![json!({"db__other": "mysql", "agree": true}).to_string()], by: "user".into(), reason: None };
    match mapper.reply(node, &ok).unwrap().response {
        UiResponse::Data { id, data } => assert_eq!((id.as_str(), data["db"].as_str(), data["agree"].as_str()), ("f1", Some("mysql"), Some("yes"))),
        other => panic!("expected Data, got {other:?}"),
    }
    assert_eq!(mapper.reply(node, &Answer { values: vec![], by: "user".into(), reason: None }).unwrap().response, UiResponse::Cancelled { id: "f1".into() });
    assert_eq!(mapper.reply(node, &Answer { values: vec![], by: "timeout".into(), reason: None }).unwrap().response, UiResponse::TimedOut { id: "f1".into() });

    for f in [
        json!({"type": "extension_ui_request", "id": "p1", "method": "setStatus", "statusKey": "k1", "statusText": "Indexing"}),
        json!({"type": "extension_ui_request", "id": "p2", "method": "setWidget", "widgetKey": "w1", "widgetLines": ["L1", "L2"]}),
    ] { mapper.apply(Input::Frame(Incoming::from_json(f)), &w).unwrap(); }
    assert_eq!(sink.dom().root().unwrap().str_attr(attr::STATUS), Some("Indexing · L1 · L2"));
    for f in [
        json!({"type": "extension_ui_request", "id": "p4", "method": "setStatus", "statusKey": "k1"}),
        json!({"type": "extension_ui_request", "id": "p5", "method": "setWidget", "widgetKey": "w1"}),
    ] { mapper.apply(Input::Frame(Incoming::from_json(f)), &w).unwrap(); }
    assert_eq!(sink.dom().root().unwrap().str_attr(attr::STATUS), None);
}
