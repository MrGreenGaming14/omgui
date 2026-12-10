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
