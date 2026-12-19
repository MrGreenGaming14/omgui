use super::*;
use super::super::Mapper;
use omgui_harness_api::Prompt;
use omgui_harness_runtime::SessionConfig;
use omgui_core::MemorySink;
use omgui_core_api::CallStatus;
use serde_json::json;
use std::sync::Arc;

fn tool(mapper: &mut Mapper, id: &str, name: &str, input: Value, text: &str, output: Value) {
    mapper.handle(json!({"type":"assistant","message":{"id":id,"content":[
        {"type":"tool_use","id":id,"name":name,"input":input}
    ]}})).unwrap();
    mapper.handle(json!({"type":"user","message":{"content":[
        {"type":"tool_result","tool_use_id":id,"content":text}
    ]},"tool_use_result":output})).unwrap();
}

#[test]
fn claude_task_update_journals_text_only_and_batched_results_per_call() {
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig { session_id: "batched-task-results".into(), ..Default::default() };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    mapper.open_turn(&Prompt { text: "work".into(), ..Default::default() }, "turn").unwrap();
    tool(&mut mapper, "list", "TaskList", json!({}), "Listed", json!({"tasks":[
        {"id":"1","subject":"First","status":"pending"}, {"id":"2","subject":"Second","status":"pending"}
    ]}));
    let first = mapper.native.lists.tasks["1"].last().unwrap().node;
    let second = mapper.native.lists.tasks["2"].last().unwrap().node;
    tool(&mut mapper, "single", "TaskUpdate", json!({"taskId":"1","status":"completed"}),
        "Task not found", Value::Null);
    assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("pending"));

    mapper.handle(json!({"type":"assistant","message":{"id":"batch","content":[
        {"type":"tool_use","id":"rejected","name":"TaskUpdate","input":{"taskId":"1","status":"completed"}},
        {"type":"tool_use","id":"accepted","name":"TaskUpdate","input":{"taskId":"2","status":"completed"}},
        {"type":"tool_use","id":"unknown","name":"TaskUpdate","input":{"taskId":"1","subject":"Unconfirmed"}},
        {"type":"tool_use","id":"outer-error","name":"TaskUpdate","input":{"taskId":"1","status":"completed"}},
        {"type":"tool_use","id":"read","name":"Read","input":{"file_path":"README.md"}}
    ]}})).unwrap();
    mapper.handle(json!({"type":"user","message":{"content":[
        {"type":"tool_result","tool_use_id":"accepted","content":"Updated task #2 status"},
        {"type":"tool_result","tool_use_id":"read","content":"File contents"},
        {"type":"tool_result","tool_use_id":"unknown","content":"Updated task #1 after review"},
        {"type":"tool_result","tool_use_id":"outer-error","content":"Task updated","is_error":true},
        {"type":"tool_result","tool_use_id":"rejected","content":[{"type":"text","text":"Task not found"}]}
    ]},"tool_use_result":{"success":true,"taskId":"1"}})).unwrap();

    let dom = sink.dom();
    assert_eq!(dom.get(first).unwrap().str_attr(attr::STATE), Some("pending"));
    assert_eq!(dom.get(first).unwrap().text, "First");
    assert_eq!(dom.get(second).unwrap().str_attr(attr::STATE), Some("done"));
    for (id, status, text) in [
        ("single", CallStatus::Error, "Task not found"),
        ("rejected", CallStatus::Error, "Task not found"),
        ("accepted", CallStatus::Done, "Updated task #2 status"),
        ("unknown", CallStatus::Done, "Updated task #1 after review"),
        ("outer-error", CallStatus::Error, "Task updated"),
        ("read", CallStatus::Done, "File contents"),
    ] {
        let call = dom.iter().find(|node| node.str_attr(attr::CALL_ID) == Some(id)).unwrap();
        assert_eq!(call.str_attr(attr::STATUS), Some(status.as_str()), "{id}");
        let result = dom.children_of_kind(call.id, E::Result).next().unwrap();
        assert_eq!(result.bool_attr(attr::IS_ERROR), Some(status == CallStatus::Error), "{id}");
        assert_eq!(result.text, text, "{id}");
    }
}

#[test]
fn claude_task_plan_waits_for_a_recognized_result_before_reconciling() {
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig { session_id: "task-result-fallback".into(), ..Default::default() };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    mapper.open_turn(&Prompt { text: "work".into(), ..Default::default() }, "turn").unwrap();
    tool(&mut mapper, "list", "TaskList", json!({}), "Listed", json!({"tasks":[
        {"id":"1","subject":"First","status":"pending"}, {"id":"2","subject":"Second","status":"pending"}
    ]}));
    let first = mapper.native.lists.tasks["1"].last().unwrap().node;
    let second = mapper.native.lists.tasks["2"].last().unwrap().node;

    for (call, reply, structured) in [
        ("translated", "Tâche mise à jour", Value::Null),
        ("malformed", "Task updated", json!({"success":"true","taskId":"1"})),
        ("wrong-id", "Task not found", json!({"success":false,"taskId":"2"})),
        ("unknown-state", "Task updated", json!({"success":true,"taskId":"1","statusChange":{"to":"waiting"}})),
    ] {
        tool(&mut mapper, call, "TaskUpdate", json!({"taskId":"1","status":"completed"}), reply, structured);
        let dom = sink.dom();
        let node = dom.iter().find(|node| node.str_attr(attr::CALL_ID) == Some(call)).unwrap();
        assert_eq!(node.str_attr(attr::STATUS), Some(CallStatus::Done.as_str()));
        let result = dom.children_of_kind(node.id, E::Result).next().unwrap();
        assert_eq!(result.bool_attr(attr::IS_ERROR), Some(false));
        assert_eq!(result.text, reply);
    }
    for (call, fields, expected) in [("nothing", json!([]), "First"), ("subject-only", json!(["subject"]), "Partial")] {
        tool(&mut mapper, call, "TaskUpdate", json!({"taskId":"1","status":"completed","subject":"Partial"}), "Updated",
            json!({"success":true,"taskId":"1","updatedFields":fields}));
        assert_eq!(sink.dom().get(first).unwrap().text, expected);
        assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("pending"));
    }
    tool(&mut mapper, "partial-text", "TaskList", json!({}),
        "#1 [completed] Changed\n#2 [waiting] Second", Value::Null);
    tool(&mut mapper, "partial-data", "TaskList", json!({}), "No tasks found", json!({"tasks":[
        {"id":"1","subject":"Changed","status":"completed"}, {"id":"2","subject":"Second"}
    ]}));
    assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("pending"));
    assert_eq!(sink.dom().get(first).unwrap().text, "Partial");
    assert_eq!(sink.dom().get(second).unwrap().str_attr(attr::STATE), Some("pending"));

    tool(&mut mapper, "refresh", "TaskList", json!({}), "État des tâches", json!({"tasks":[
        {"id":"1","subject":"Renamed","status":"completed"}
    ]}));
    assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("done"));
    assert_eq!(sink.dom().get(first).unwrap().text, "Renamed");
    assert_eq!(sink.dom().get(second).unwrap().str_attr(attr::STATE), Some("cancelled"));
}

#[test]
fn claude_todo_write_requires_a_recognized_reply_before_replacing_rows() {
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig { session_id: "todo-write-fallback".into(), ..Default::default() };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    let root = sink.dom().root().unwrap().id;
    let foreign = mapper.w().insert(root, E::Todo, [(attr::ORIGIN, "user"), (attr::STATE, "pending")], "User item").unwrap();
    let prompt = Prompt { text: "work".into(), ..Default::default() };
    let first_turn = mapper.open_turn(&prompt, "first-turn").unwrap();
    let todos = json!([{"content":"First","status":"pending"},{"content":"Second","status":"completed"}]);
    tool(&mut mapper, "initial", "TodoWrite", json!({"todos":todos}),
        "Todos have been modified successfully.", Value::Null);
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
    let mut mapper = Mapper::attach(sink.clone(), &sink.dom()).unwrap();
    let turn = mapper.open_turn(&prompt, "second-turn").unwrap();
    let current = |dom: &Dom| dom.children_of_kind(root, E::Todo)
        .filter(|node| node.str_attr(attr::ORIGIN) == Some("harness"))
        .map(|node| (node.text.clone(), node.str_attr(attr::STATE).unwrap().to_owned())).collect::<Vec<_>>();
    let initial = vec![("First".to_owned(), "pending".to_owned()), ("Second".to_owned(), "done".to_owned())];
    tool(&mut mapper, "unknown", "TodoWrite", json!({"todos":[]}), "New acknowledgment", Value::Null);
    tool(&mut mapper, "partial", "TodoWrite", json!({"todos":[]}), "Result",
        json!({"newTodos":[{"content":"Changed","status":"completed"},{}]}));
    tool(&mut mapper, "rejected", "TodoWrite", json!({"todos":[]}), "Todos have been modified successfully.", json!({"success":false,"newTodos":[]}));
    mapper.handle(json!({"type":"assistant","message":{"id":"error","content":[
        {"type":"tool_use","id":"error","name":"TodoWrite","input":{"todos":[]}}
    ]}})).unwrap();
    mapper.handle(json!({"type":"user","message":{"content":[
        {"type":"tool_result","tool_use_id":"error","is_error":true,"content":"Todos have been modified successfully."}
    ]},"tool_use_result":{"newTodos":[]}})).unwrap();
    assert_eq!(current(&sink.dom()), initial);

    tool(&mut mapper, "confirmed", "TodoWrite", json!({"todos":[]}), "Result",
        json!({"newTodos":[{"content":"Waiting on review","status":"blocked"}]}));
    assert_eq!(current(&sink.dom()), vec![("Waiting on review".to_owned(), "blocked".to_owned())]);
    tool(&mut mapper, "clear", "TodoWrite", json!({"todos":[]}), "Result", json!({"newTodos":[]}));
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
    assert!(current(&sink.dom()).is_empty());

    mapper.after_rewind(turn, "earlier".into());
    mapper.w().remove(turn).unwrap();
    let dom = sink.dom();
    assert!(current(&dom).is_empty(), "in-place rewind keeps the session list");
    assert_eq!(dom.get(foreign).unwrap().text, "User item");
    assert!(dom.children_of_kind(first_turn, E::Todo).next().is_none());

    let fork = MemorySink::from_dom(dom.clone());
    for draft in fork_todos(&dom, root) { DomWriter::new(&fork).commit(draft).unwrap(); }
    assert_eq!(current(&fork.dom()), initial, "fork projects only the retained confirmed results");
    assert_eq!(fork.dom().get(foreign).unwrap().text, "User item");
}

#[test]
fn claude_task_list_reconciles_existing_rows_across_turns_and_reattach() {
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig { session_id: "native-tasks".into(), ..Default::default() };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    let prompt = Prompt { text: "work".into(), ..Default::default() };
    mapper.open_turn(&prompt, "turn-a").unwrap();
    tool(&mut mapper, "create", "TaskCreate", json!({"subject":"First"}), "Created",
        json!({"task":{"id":"1","subject":"First","description":"One"}}));
    let first = mapper.native.lists.tasks["1"].last().unwrap().node;
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

    let b = mapper.open_turn(&prompt, "turn-b").unwrap();
    tool(&mut mapper, "start", "TaskUpdate", json!({"taskId":"1","status":"in_progress"}), "Started",
        json!({"success":true,"taskId":"1","updatedFields":["status"],"statusChange":{"from":"pending","to":"in_progress"}}));
    assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("pending"));
    let earlier = first;
    let first = mapper.native.lists.tasks["1"].last().unwrap().node;
    let dom = sink.dom();
    let series = dom.get(earlier).unwrap().str_attr(attr::TODO_SERIES).unwrap();
    assert_eq!(dom.get(first).unwrap().str_attr(attr::TODO_SERIES), Some(series));
    tool(&mut mapper, "list", "TaskList", json!({}), "Listed", json!({"tasks":[
        {"id":"1","subject":"Renamed","status":"in_progress"}, {"id":"2","subject":"External","status":"pending"}
    ]}));
    let second = mapper.native.lists.tasks["2"].last().unwrap().node;
    assert_eq!(sink.dom().get(first).unwrap().text, "Renamed");
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

    let mut mapper = Mapper::attach(sink.clone(), &sink.dom()).unwrap();
    mapper.open_turn(&prompt, "turn-c").unwrap();
    tool(&mut mapper, "rejected", "TaskUpdate", json!({"taskId":"1","status":"completed"}), "Hook blocked completion",
        json!({"success":false,"taskId":"1","updatedFields":[],"error":"Hook blocked completion"}));
    assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("in_progress"));
    assert!(sink.dom().iter().any(|node| node.str_attr(attr::CALL_ID) == Some("rejected")
        && node.str_attr(attr::STATUS) == Some(CallStatus::Error.as_str())));
    tool(&mut mapper, "complete", "TaskUpdate", json!({"taskId":"1","status":"completed"}), "Completed",
        json!({"success":true,"taskId":"1","updatedFields":["status"],"statusChange":{"from":"in_progress","to":"completed"}}));
    assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("in_progress"));
    assert_eq!(sink.dom().get(mapper.native.lists.tasks["1"].last().unwrap().node).unwrap().str_attr(attr::STATE), Some("done"));
    tool(&mut mapper, "refresh", "TaskList", json!({}), "#1 [completed] Renamed", Value::Null);
    let dom = sink.dom();
    assert_eq!(dom.get(second).unwrap().str_attr(attr::STATE), Some("pending"));
    assert_eq!(dom.get(mapper.native.lists.tasks["2"].last().unwrap().node).unwrap().str_attr(attr::STATE), Some("cancelled"));
    assert_eq!(dom.iter().filter(|node| node.kind == E::Todo).count(), 5);

    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
    mapper.after_rewind(b, "earlier".into());
    assert_eq!(mapper.native.lists.tasks["1"].last().unwrap().subject, "First");
    assert_eq!(mapper.native.lists.tasks["1"].last().unwrap().state, TodoState::Pending);
    assert!(!mapper.native.lists.tasks.contains_key("2"));
}

#[test]
fn claude_links_legacy_rows_when_they_are_first_revised() {
    let sink = Arc::new(MemorySink::new());
    let config = SessionConfig { session_id: "legacy".into(), ..Default::default() };
    let prompt = Prompt { text: "work".into(), ..Default::default() };
    let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
    let a = mapper.open_turn(&prompt, "A").unwrap();
    let old = mapper.w().insert(a, E::Todo, [(attr::ID, "1"), (attr::STATE, "pending")], "Old").unwrap();
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
    let mut resumed = Mapper::attach(sink.clone(), &sink.dom()).unwrap();
    let b = resumed.open_turn(&prompt, "B").unwrap();
    tool(&mut resumed, "update", "TaskUpdate", json!({"taskId":"1","subject":"Renamed"}), "Task updated", Value::Null);
    let dom = sink.dom();
    let earlier = dom.get(old).unwrap();
    assert_eq!(earlier.text, "Old");
    let series = earlier.str_attr(attr::TODO_SERIES).unwrap();
    assert!(uuid::Uuid::parse_str(series).is_ok());
    let latest = dom.children_of_kind(b, E::Todo).next().unwrap();
    assert_eq!(latest.str_attr(attr::TODO_SERIES), Some(series));
    assert_eq!(latest.text, "Renamed");
}

#[test]
fn claude_task_history_survives_confirmed_rewind_reopen_and_fork() {
    use omgui_bus::{Authorize, JournalOptions, SessionId, Store};
    use omgui_bus_api::NodeKey;
    use omgui_harness_api::{RewindBinding, RewindReceipt};
    use omgui_core_api::{Dom, Draft};
    use omgui_session::{library::Library, rewind};

    struct LocalOnly;
    impl Authorize for LocalOnly {
        fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
            omgui_util_api::error::fail(omgui_util_api::error::Errc::PermissionDenied, "local only")
        }
    }
    let prompt = |text: &str| Prompt { text: text.into(), by: "me".into(), ..Default::default() };

    fn assert_task(dom: &Dom, turn: NodeId, subject: &str, state: &str) {
        let tasks: Vec<_> = dom.children_of_kind(turn, E::Todo).collect();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].str_attr(attr::ID), Some("1"));
        assert_eq!(tasks[0].text, subject);
        assert_eq!(tasks[0].str_attr(attr::STATE), Some(state));
    }

    let temp = tempfile::tempdir().unwrap();
    let store = Store::new(temp.path(), JournalOptions::default()).unwrap();
    let lib = Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly));
    let live = lib.create("s1").unwrap();
    let mut mapper = Mapper::create(live.writer.clone(), &SessionConfig { session_id: "s1".into(), node: "me".into(), ..Default::default() }).unwrap();
    let a = mapper.open_turn(&prompt("A"), "A").unwrap();
    tool(&mut mapper, "create", "TaskCreate", json!({"subject":"First"}), "Created",
        json!({"task":{"id":"1","subject":"First"}}));
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
    let fork = lib.fork("s1", live.writer.seq(), "branch").unwrap();
    let b = mapper.open_turn(&prompt("B"), "B").unwrap();
    for (id, status, expected) in [("complete","completed","done"), ("delete","deleted","cancelled")] {
        tool(&mut mapper, id, "TaskUpdate", json!({"taskId":"1","status":status,"subject":"Later"}), "Updated",
            json!({"success":true,"taskId":"1","updatedFields":["status","subject"]}));
        live.writer.with_dom(|dom| {
            assert_task(dom, a, "First", "pending");
            assert_task(dom, b, "Later", expected);
        });
    }
    mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();
    assert_task(&lib.before_turn("s1", b).unwrap(), a, "First", "pending");
    let target = live.writer.with_dom(|dom| dom.get(b).unwrap().children[0]);
    let operation = rewind::begin(&live, live.writer.seq(), target, "B").unwrap();
    let receipt = RewindReceipt {
        binding: RewindBinding { session_id: "s1".into(), operation_id: operation.to_string(), target },
        editor_text: "B".into(), root_attrs: vec![],
    };
    rewind::confirm(&live, operation, &receipt).unwrap();
    rewind::recover(&live).unwrap();
    drop(mapper);
    drop(live);
    lib.close("s1").unwrap();

    for branch in [lib.open("s1").unwrap(), fork] {
        let dom = branch.writer.with_dom(Clone::clone);
        assert!(!dom.contains(b));
        assert_task(&dom, a, "First", "pending");
        let mut mapper = Mapper::attach(branch.writer.clone(), &dom).unwrap();
        let next = mapper.open_turn(&prompt("Continue"), "next").unwrap();
        tool(&mut mapper, "resume", "TaskUpdate", json!({"taskId":"1","status":"in_progress"}), "Updated",
            json!({"success":true,"taskId":"1"}));
        branch.writer.with_dom(|dom| assert_task(dom, next, "First", "in_progress"));
        tool(&mut mapper, "list", "TaskList", json!({}), "Listed", json!({"tasks":[
            {"id":"1","subject":"Authoritative","status":"pending"}
        ]}));
        branch.writer.with_dom(|dom| {
            assert_task(dom, a, "First", "pending");
            assert_task(dom, next, "Authoritative", "pending");
        });
    }
}
