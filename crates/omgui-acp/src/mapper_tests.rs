use omgui_contracts_harness::commands::latest_acp_commands;
use super::*;
use omgui_harness::kit::insert_root;
use omgui_contracts_harness::SessionConfig;
use omgui_core::MemorySink;

#[test]
fn current_todos_promote_retained_legacy_acp_rows_without_touching_plan_rows() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let plan = w.insert(root, E::Todo, [(attr::ORIGIN, "plan"), (X_PRIORITY, "high")], "Plan note").unwrap();
    let ambiguous = w.insert(root, E::Todo, [(attr::STATE, "pending")], "Anonymous note").unwrap();
    let legacy = w.insert(root, E::Todo, [(X_PRIORITY, "high")], "Compile").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let resume = || {
        let mut mapper = AcpMapper::new(root, None, Host::new(temp.path()).unwrap());
        mapper.adopt(&sink.dom());
        mapper
    };
    let mut mapper = resume();
    mapper.update(&w, &json!({"sessionUpdate": "plan", "entries": [
        {"content": "Compile", "status": "completed"}, {"content": "Review", "status": "pending"}
    ]})).unwrap();

    let dom = sink.dom();
    let owned: Vec<_> = dom.children_of_kind(root, E::Todo).filter(|todo| todo.str_attr(attr::ORIGIN) == Some("harness")).collect();
    let [first, second] = owned.as_slice() else { panic!("expected two harness todos, got {}", owned.len()) };
    assert_eq!((first.id, first.str_attr(attr::STATE), first.attr(X_PRIORITY)), (legacy, Some("done"), None));
    assert_eq!(second.text, "Review");

    resume().update(&w, &json!({"sessionUpdate": "plan", "entries": []})).unwrap();
    let dom = sink.dom();
    let remaining: Vec<_> = dom.children_of_kind(root, E::Todo).map(|todo| (todo.id, todo.text.as_str())).collect();
    assert_eq!(remaining, [(plan, "Plan note"), (ambiguous, "Anonymous note")]);
}

#[test]
fn advertised_commands_are_read_and_later_updates_remove_them() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut mapper = AcpMapper::new(root, None, Host::new(temp.path()).unwrap());
    assert_eq!(latest_acp_commands(&sink.dom()), None);

    mapper.update(&w, &json!({"sessionUpdate": "available_commands_update", "availableCommands": [
        {"name": "modern-web-guidance", "description": "Modern web guidance", "input": {"hint": "url"}},
        {"name": "chrome-extensions"},
        {"description": "an advertisement without a name"}
    ]})).unwrap();
    assert_eq!(latest_acp_commands(&sink.dom()), Some(vec![
        json!({"name": "modern-web-guidance", "description": "Modern web guidance", "input": {"hint": "url"}}),
        json!({"name": "chrome-extensions"}),
    ]));

    mapper.update(&w, &json!({"sessionUpdate": "available_commands_update", "availableCommands": [
        {"name": "chrome-extensions", "description": "Chrome extensions"}
    ]})).unwrap();
    assert_eq!(latest_acp_commands(&sink.dom()), Some(vec![json!({"name": "chrome-extensions", "description": "Chrome extensions"})]));

    mapper.update(&w, &json!({"sessionUpdate": "available_commands_update", "availableCommands": []})).unwrap();
    assert_eq!(latest_acp_commands(&sink.dom()), Some(Vec::new()), "an empty advertisement removes every earlier command");
}

#[test]
fn a_replayed_command_advertisement_survives_session_load_but_history_does_not() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let mut mapper = AcpMapper::new(root, None, Host::new(temp.path()).unwrap());
    mapper.load("native-1");
    mapper.session_update(&w, &json!({"sessionId": "native-1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "history"}}})).unwrap();
    mapper.session_update(&w, &json!({"sessionId": "native-1", "update": {"sessionUpdate": "available_commands_update", "availableCommands": [{"name": "resume"}]}})).unwrap();

    let dom = sink.dom();
    let added: Vec<_> = dom.children(root).map(|node| (node.kind, node.str_attr(attr::TYPE))).collect();
    assert_eq!(added, [(E::Ext, Some(COMMANDS))], "the replay only retains the command inventory");
    assert_eq!(latest_acp_commands(&dom), Some(vec![json!({"name": "resume"})]));
}
