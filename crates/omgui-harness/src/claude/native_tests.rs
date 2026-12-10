use super::*;
use omgui_core::MemorySink;

#[test]
fn claude_native_import_projects_only_confirmed_todo_and_task_results() {
    let prompt = |text| json!({"type":"user","message":{"content":text}});
    let call = |id: &str, name: &str, input: J| json!({"type":"assistant","message":{"content":[
        {"type":"tool_use","id":id,"name":name,"input":input}
    ]}});
    let result = |id: &str, content: &str, output: J, error: bool| json!({
        "type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":content,"is_error":error}]},
        "toolUseResult":output
    });
    let lines = [
        prompt("First turn"),
        call("todo", "TodoWrite", json!({"todos":[{"content":"Unconfirmed input","status":"pending"}]})),
        result("todo", "Updated", json!({"newTodos":[
            {"content":"Confirmed first","status":"completed"},{"content":"Confirmed second","status":"pending"}
        ]}), false),
        call("create", "TaskCreate", json!({"subject":"Original"})),
        result("create", "Created", json!({"task":{"id":"1","subject":"Original"}}), false),
        prompt("Second turn"),
        call("update", "TaskUpdate", json!({"taskId":"1","subject":"Revised","status":"in_progress"})),
        result("update", "Updated task #1 subject, status", J::Null, false),
        call("bad-task", "TaskList", json!({})),
        result("bad-task", "No tasks found", json!({"tasks":[{}]}), false),
        call("bad-todos", "TodoWrite", json!({"todos":[]})),
        result("bad-todos", "Todos have been modified successfully.", json!({"newTodos":[{}]}), false),
        call("denied", "TodoWrite", json!({"todos":[]})),
        result("denied", "Todos have been modified successfully.", json!({"newTodos":[]}), true),
        call("unanswered", "TodoWrite", json!({"todos":[]})),
    ];
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("claude.jsonl");
    let output = dir.path().join("export.jsonl");
    let jsonl = lines.iter().map(J::to_string).collect::<Vec<_>>().join("\n");
    std::fs::write(&input, jsonl).unwrap();
    let sink = MemorySink::new();
    ClaudeNative::import(&input, &sink).unwrap();
    let dom = sink.dom();
    let root = dom.root().unwrap().id;
    let todos: Vec<_> = dom.children_of_kind(root, E::Todo).map(|row| {
        assert_eq!(row.str_attr(attr::ORIGIN), Some("harness"));
        (row.text.as_str(), row.str_attr(attr::STATE).unwrap())
    }).collect();
    assert_eq!(todos, [("Confirmed first", "done"), ("Confirmed second", "pending")]);

    let tasks: Vec<_> = dom.children_of_kind(root, E::Turn)
        .flat_map(|turn| dom.children_of_kind(turn.id, E::Todo)).collect();
    let series = tasks[0].str_attr(attr::TODO_SERIES).unwrap();
    assert_eq!(tasks.iter().map(|row| {
        (row.text.as_str(), row.str_attr(attr::STATE).unwrap(), row.str_attr(attr::TODO_SERIES).unwrap())
    }).collect::<Vec<_>>(), [("Original", "pending", series), ("Revised", "in_progress", series)]);

    ClaudeNative::export(&dom, &output).unwrap();
    let exported = std::fs::read_to_string(output).unwrap();
    let replay = exported.lines().map(|line| serde_json::from_str::<J>(line).unwrap()).collect::<Vec<_>>();
    assert_eq!(replay, lines);
}
