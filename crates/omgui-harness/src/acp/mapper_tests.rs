use super::*;
use crate::kit::insert_root;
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
    mapper.update(&w, json!({"sessionUpdate": "plan", "entries": [
        {"content": "Compile", "status": "completed"}, {"content": "Review", "status": "pending"}
    ]})).unwrap();

    let dom = sink.dom();
    let owned: Vec<_> = dom.children_of_kind(root, E::Todo).filter(|todo| todo.str_attr(attr::ORIGIN) == Some("harness")).collect();
    let [first, second] = owned.as_slice() else { panic!("expected two harness todos, got {}", owned.len()) };
    assert_eq!((first.id, first.str_attr(attr::STATE), first.attr(X_PRIORITY)), (legacy, Some("done"), None));
    assert_eq!(second.text, "Review");

    resume().update(&w, json!({"sessionUpdate": "plan", "entries": []})).unwrap();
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
    assert_eq!(latest_commands(&sink.dom()), None);

    mapper.update(&w, json!({"sessionUpdate": "available_commands_update", "availableCommands": [
        {"name": "modern-web-guidance", "description": "Modern web guidance", "input": {"hint": "url"}},
        {"name": "chrome-extensions"},
        {"description": "an advertisement without a name"}
    ]})).unwrap();
    assert_eq!(latest_commands(&sink.dom()), Some(vec![
        json!({"name": "modern-web-guidance", "description": "Modern web guidance", "input": {"hint": "url"}}),
        json!({"name": "chrome-extensions"}),
    ]));

    mapper.update(&w, json!({"sessionUpdate": "available_commands_update", "availableCommands": [
        {"name": "chrome-extensions", "description": "Chrome extensions"}
    ]})).unwrap();
    assert_eq!(latest_commands(&sink.dom()), Some(vec![json!({"name": "chrome-extensions", "description": "Chrome extensions"})]));

    mapper.update(&w, json!({"sessionUpdate": "available_commands_update", "availableCommands": []})).unwrap();
    assert_eq!(latest_commands(&sink.dom()), Some(Vec::new()), "an empty advertisement removes every earlier command");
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
    assert_eq!(latest_commands(&dom), Some(vec![json!({"name": "resume"})]));
}

fn usage_recorder(temp: &std::path::Path) -> Recorder {
    let conversations = temp.join("conversations");
    std::fs::create_dir_all(&conversations).unwrap();
    // One model call: field 9 holding input 7, output 3 and thinking 1.
    let connection = rusqlite::Connection::open(conversations.join("native-1.db")).unwrap();
    connection
        .execute_batch("CREATE TABLE steps (idx INTEGER PRIMARY KEY, status INTEGER, metadata BLOB); INSERT INTO steps (idx, status, metadata) VALUES (0, 3, x'4a080805100718034801')")
        .unwrap();
    drop(connection);
    std::fs::create_dir_all(temp.join("agent").join("tokenmunchers")).unwrap();
    let mut recorder = Recorder::at(conversations, temp.join("usage-cursor.json"), Some(temp.join("agent")), None);
    recorder.set_version(Some("1.5.25"));
    recorder
}

fn usage_lines(temp: &std::path::Path) -> Vec<Json> {
    std::fs::read_to_string(temp.join("agent").join("tokenmunchers").join("external-usage.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn turn_mapper<'a>(temp: &std::path::Path, w: &'a DomWriter<'_>) -> AcpMapper {
    let root = insert_root(w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let mut mapper = AcpMapper::new(root, Some("gemini-3.1-pro".into()), Host::new(temp).unwrap());
    mapper.load("native-1");
    mapper.attach_usage(Some(usage_recorder(temp)));
    mapper.prompt(w, "p1".into(), &Prompt::default()).unwrap();
    mapper
}

#[test]
fn a_finished_turn_reports_the_usage_its_harness_recorded() {
    let temp = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let mut mapper = turn_mapper(temp.path(), &w);
    mapper.response(&w, "p1", Ok(&json!({ "stopReason": "end_turn" }))).unwrap();
    mapper.usage.as_ref().unwrap().flush();

    let written = usage_lines(temp.path());
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["id"], "native-1:0");
    assert_eq!(written[0]["model"], "gemini-3.1-pro");
    assert_eq!((&written[0]["input_tokens"], &written[0]["output_tokens"], &written[0]["cache_read_tokens"]), (&json!(7), &json!(3), &json!(0)));
}

#[test]
fn a_cancelled_turn_still_reports_its_finished_calls() {
    let temp = tempfile::tempdir().unwrap();
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let mut mapper = turn_mapper(temp.path(), &w);
    mapper.response(&w, "p1", Ok(&json!({ "stopReason": "cancelled" }))).unwrap();
    mapper.usage.as_ref().unwrap().flush();

    let written = usage_lines(temp.path());
    assert_eq!(written.len(), 1, "a cancelled turn's finished model call was still charged");
    assert_eq!(written[0]["id"], "native-1:0");
}
