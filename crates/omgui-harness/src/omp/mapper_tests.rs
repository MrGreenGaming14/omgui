use super::*;
use omgui_core::{Draft, MemorySink, PatchSink};

fn setup() -> (MemorySink, Mapper) {
    let sink = MemorySink::new();
    let attrs: Vec<(&str, Value)> = vec![(attr::ID, "s1".into()), (attr::HARNESS, "omp".into()), (attr::NODE, "n1".into()), (attr::CREATED, 1_i64.into())];
    let session = sink.commit(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, "")).unwrap().node;
    (sink, Mapper::new(session))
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
fn shell_output_live_results_and_jobs() {
    let preview = "preview\nRead local://99.log for full output";
    let truncation = json!({
        "direction": "middle", "truncatedBy": "middle", "totalLines": 9000, "totalBytes": 70000,
        "outputLines": 1200, "outputBytes": 50000, "elidedBytes": 20000, "artifactId": "0",
    });
    let clipped = Some(true);
    for (tool, details, artifact, truncated) in [
        ("bash", json!({"meta": {"truncation": truncation}}), Some("0"), clipped),
        ("bash", json!({"meta": {"truncation": {"artifactId": "1", "artifactElidedBytes": 100}}}), None, clipped),
        ("bash", json!({"meta": {"truncation": {"artifactId": "01"}}}), None, clipped),
        ("bash", json!({"meta": {"truncation": {"artifactId": "local://1.log"}}}), None, clipped),
        ("bash", json!({"meta": {"truncation": {"direction": "tail"}}}), None, clipped),
        ("bash", json!({"meta": {"artifactError": "write"}}), None, clipped),
        ("bash", json!({"outputIncomplete": true, "meta": {"truncation": {"artifactId": "3"}}}), None, clipped),
        ("bash", json!({"meta": {"limits": {"columnTruncated": {"maxColumn": 512, "unit": "bytes", "artifactId": "4"}}, "truncation": {"artifactId": "5"}}}), Some("4"), clipped),
        ("bash", json!({"meta": {"limits": {"columnTruncated": {"maxColumn": 512, "artifactId": "4", "artifactElidedBytes": 80}}, "truncation": {"artifactId": "5"}}}), None, clipped),
        ("bash", json!({"meta": {"minimized": {"filter": "test", "inputBytes": 2000, "outputBytes": 200, "artifactId": "6"}, "truncation": {"artifactId": "7"}}}), Some("6"), clipped),
        ("bash", json!({}), None, Some(false)),
        ("read", json!({"meta": {"truncation": {"artifactId": "8"}}}), None, None),
    ] {
        let (sink, mut mapper) = setup();
        let w = DomWriter::new(&sink);
        for event in [
            json!({"type": "tool_execution_start", "toolCallId": "run", "toolName": tool, "args": {"command": "example"}}),
            json!({"type": "tool_execution_update", "toolCallId": "run", "partialResult": "streamed excerpt"}),
            json!({"type": "tool_execution_end", "toolCallId": "run", "isError": false, "result": {
                "content": [{"type": "text", "text": preview}], "details": details,
            }}),
        ] {
            mapper.apply(Input::Frame(Incoming::from_json(event)), &w).unwrap();
        }
        let dom = sink.dom();
        let assert_output = |node: &omgui_core::Node| {
            assert_eq!(node.text, preview);
            assert_eq!(node.str_attr(native_attr::OMP_OUTPUT_ARTIFACT), artifact);
            assert_eq!(node.bool_attr(attr::TRUNCATED), truncated);
        };
        assert_output(dom.iter().find(|node| node.kind == K::Result).unwrap());
        if tool == NATIVE_BASH {
            assert_output(dom.iter().find(|node| node.kind == K::Job).unwrap());
        }
    }
}

#[test]
fn shell_job_streamed_preview_needs_a_verified_final_result() {
    let preview = "clipped preview";
    let final_text = "final command output";
    for (tool, has_final_result) in [
        (NATIVE_BASH, false), (NATIVE_BASH, true), ("shell", true), ("exec", true), ("remote_bash", true),
    ] {
        let (sink, mut mapper) = setup();
        let w = DomWriter::new(&sink);
        for event in [
            json!({"type": "tool_execution_start", "toolCallId": "run", "toolName": tool}),
            json!({"type": "tool_execution_update", "toolCallId": "run", "partialResult": {
                "content": [{"type": "text", "text": preview}],
                "details": {"meta": {"truncation": {"artifactId": "9", "direction": "tail"}}},
            }}),
        ] {
            mapper.apply(Input::Frame(Incoming::from_json(event)), &w).unwrap();
        }
        let dom = sink.dom();
        let job = dom.iter().find(|node| node.kind == K::Job).unwrap();
        let job_id = job.id;
        assert_eq!(job.text, preview);
        assert_eq!(job.str_attr(attr::STATUS), Some(JobStatus::Running.as_str()));
        assert_eq!(job.bool_attr(attr::TRUNCATED), Some(true));

        let mut end = json!({"type": "tool_execution_end", "toolCallId": "run"});
        let truncated = tool != NATIVE_BASH;
        if has_final_result {
            // A look-alike details envelope on an alias must not be interpreted as a native spill.
            let details = if truncated { json!({"meta": {"truncation": {"artifactId": "9"}}}) } else { json!({}) };
            end["result"] = json!({"content": [{"type": "text", "text": final_text}], "details": details});
        }
        mapper.apply(Input::Frame(Incoming::from_json(end)), &w).unwrap();
        let dom = sink.dom();
        let job = dom.get(job_id).unwrap();
        let result = dom.iter().find(|node| node.kind == K::Result);
        assert_eq!(job.str_attr(attr::STATUS), Some(JobStatus::Done.as_str()));
        assert_eq!(job.str_attr(native_attr::OMP_OUTPUT_ARTIFACT), None);
        if has_final_result {
            assert_eq!(job.text, final_text);
            assert_eq!(job.bool_attr(attr::TRUNCATED), Some(truncated));
            let result = result.unwrap();
            assert_eq!(result.text, final_text);
            assert_eq!(result.bool_attr(attr::TRUNCATED), Some(truncated));
            assert_eq!(result.attr(native_attr::OMP_OUTPUT_ARTIFACT), None);
        } else {
            assert_eq!(job.text, preview);
            assert_eq!(job.bool_attr(attr::TRUNCATED), Some(true));
            assert!(result.is_none());
        }

        // Consumers can observe the projection after each patch, not just each whole event.
        let mut replay = omgui_core::Dom::new();
        for patch in sink.patches() {
            replay.apply(&patch).unwrap();
            if let Some(job) = replay.get(job_id) {
                if job.text == preview {
                    assert_eq!(job.bool_attr(attr::TRUNCATED), Some(true));
                    assert_eq!(job.attr(native_attr::OMP_OUTPUT_ARTIFACT), None);
                }
                if has_final_result && job.str_attr(attr::STATUS) == Some(JobStatus::Done.as_str()) {
                    assert_eq!(job.text, final_text);
                    assert_eq!(job.bool_attr(attr::TRUNCATED), Some(truncated));
                }
            }
        }
    }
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
