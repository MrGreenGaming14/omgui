use super::*;
use omgui_core::MemorySink;

#[test]
fn current_todos_promote_retained_legacy_opencode_rows_without_touching_plan_rows() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let config = SessionConfig { session_id: "session".into(), ..SessionConfig::default() };
    let root = Mapper::start(&w, &config, json!({"id": "native"})).unwrap().root();
    let plan = w.insert(root, K::Todo, [(attr::ORIGIN, "plan"), (X_PRIORITY, "high")], "Plan note").unwrap();
    let ambiguous = w.insert(root, K::Todo, [(attr::STATE, "pending")], "Anonymous note").unwrap();
    let legacy = w.insert(root, K::Todo, [(X_STATUS, "blocked"), (attr::STATE, "pending")], "Compile").unwrap();
    let update = |mapper: &mut Mapper, todos: Json| {
        let event = serde_json::from_value(json!({"type": "todo.updated", "properties": {"sessionID": "native", "todos": todos}})).unwrap();
        mapper.apply_event(&w, event).unwrap();
    };
    let mut mapper = Mapper::from_dom(&sink.dom()).unwrap();
    update(&mut mapper, json!([{"content": "Compile", "status": "blocked"}, {"content": "Review", "status": "pending"}]));

    let dom = sink.dom();
    let owned: Vec<_> = dom.children_of_kind(root, K::Todo).filter(|todo| todo.str_attr(attr::ORIGIN) == Some("harness")).collect();
    let [first, second] = owned.as_slice() else { panic!("expected two harness todos, got {}", owned.len()) };
    assert_eq!((first.id, first.str_attr(attr::STATE), first.attr(X_STATUS)), (legacy, Some("blocked"), None));
    assert_eq!(second.text, "Review");

    update(&mut Mapper::from_dom(&dom).unwrap(), json!([]));
    let dom = sink.dom();
    let remaining: Vec<_> = dom.children_of_kind(root, K::Todo).map(|todo| (todo.id, todo.text.as_str())).collect();
    assert_eq!(remaining, [(plan, "Plan note"), (ambiguous, "Anonymous note")]);
}

#[test]
fn resumed_tool_updates_reconcile_existing_input_and_result_in_place() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let config = SessionConfig { session_id: "s".into(), ..SessionConfig::default() };
    let mut mapper = Mapper::start(&w, &config, json!({"id":"native"})).unwrap();
    mapper.message_updated(&w, &json!({"id":"u","role":"user"})).unwrap();
    mapper.message_updated(&w, &json!({"id":"m","role":"assistant","parentID":"u"})).unwrap();
    let part = |input, output| json!({"type":"tool","id":"p","messageID":"m","tool":"lookup","callID":"c",
        "state":{"status":"completed","input":{"key":input},"output":output,"time":{"start":1,"end":2}}});
    mapper.part_updated(&w, &part("a", "one")).unwrap();
    let before = sink.dom();
    let id = |kind| before.iter().find(|n| n.kind == kind).unwrap().id;
    let (input, result) = (id(K::Input), id(K::Result));
    let mut mapper = Mapper::from_dom(&before).unwrap();
    mapper.part_updated(&w, &part("a", "one")).unwrap();
    assert_eq!(sink.with_dom(Dom::seq), before.seq());
    mapper.part_updated(&w, &part("b", "one more")).unwrap();
    let dom = sink.dom();
    assert_eq!(dom.get(input).unwrap().text, r#"{"key":"b"}"#);
    assert_eq!(dom.get(result).unwrap().text, "one more");
    assert!(sink.patches().iter().any(|p| p.node == result && matches!(&p.op, omgui_core_api::Op::Append { text } if text == " more")));
}
