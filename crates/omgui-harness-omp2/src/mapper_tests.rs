use super::*;
use omgui_harness_runtime::insert_root;
use omgui_harness_runtime::SessionConfig;
use omgui_core::MemorySink;
use omgui_journal::todo::current_todos;
use serde_json::json;

#[test]
fn current_todos_keep_wire_identity_and_map_blocked_distinctly() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let root = insert_root(&w, HARNESS, &SessionConfig { session_id: "session".into(), ..SessionConfig::default() }).unwrap();
    let legacy = w.insert(root, K::Todo, [(HANDLE_ATTR, 3_i64)], "Before").unwrap();
    let plan = w.insert(root, K::Todo, [(HANDLE_ATTR, Value::Int(4)), (attr::ORIGIN, "plan".into())], "Plan note").unwrap();
    let mut mapper = Omp2Mapper::from_dom(&sink.dom());
    let snapshot = json!({"kind": "snapshot@1", "data": {"high_water": 4, "nodes": [
        {"handle": 1, "parent": null, "node": {"tag": "session", "kids": [2]}},
        {"handle": 2, "parent": 1, "node": {"tag": "todo", "kids": [3, 4]}},
        {"handle": 3, "parent": 2, "node": {"tag": "item", "props": [["label", "Compile"], ["status", "blocked"]]}},
        {"handle": 4, "parent": 2, "node": {"tag": "item", "props": [["label", "Review"], ["status", "pending"]]}}
    ]}});
    mapper.input(&w, Input::Dom(serde_json::from_value(snapshot).unwrap())).unwrap();

    let dom = sink.dom();
    let todos: Vec<_> = current_todos(&dom).into_iter().map(|todo| (todo.text.as_str(), todo.str_attr(attr::STATE), todo.str_attr(attr::ORIGIN))).collect();
    assert_eq!(todos, [("Compile", Some("blocked"), None), ("Review", Some("pending"), Some("harness"))]);
    assert_eq!(dom.get(legacy).unwrap().text, "Compile");
    assert_eq!(dom.get(plan).unwrap().text, "Plan note");
}
