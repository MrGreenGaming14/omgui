use super::*;
use omgui_core::MemorySink;

#[test]
fn current_todos_replace_only_codex_owned_rows_after_attach() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let config = SessionConfig { session_id: "session".into(), ..SessionConfig::default() };
    let mut mapper = Mapper::start(&config, "thread", None, &w).unwrap();
    let root = mapper.root();
    let plan = w.insert(root, E::Todo, [(attr::ORIGIN, "plan")], "Plan note").unwrap();
    let ambiguous = w.insert(root, E::Todo, [(attr::STATE, "pending")], "Anonymous note").unwrap();
    let update = |mapper: &mut Mapper, plan: Json| {
        mapper.handle(None, "turn/plan/updated", &plan, &w).unwrap();
    };
    update(&mut mapper, json!({"plan": [
        {"step": "Compile", "status": "inProgress"}, {"step": "Review", "status": "pending"}
    ]}));
    let dom = sink.dom();
    let [first, surplus] = dom.children_of_kind(root, E::Todo)
        .filter(|todo| todo.str_attr(attr::ORIGIN) == Some("harness"))
        .map(|todo| todo.id).collect::<Vec<_>>().try_into().unwrap();

    let mut mapper = Mapper::attach(&dom, &w).unwrap();
    update(&mut mapper, json!({"plan": [{"step": "Compile", "status": "completed"}]}));
    update(&mut mapper, json!({}));
    let dom = sink.dom();
    assert_eq!(dom.get(first).unwrap().str_attr(attr::STATE), Some("done"));
    assert!(!dom.contains(surplus));
    update(&mut mapper, json!({"plan": []}));
    let dom = sink.dom();
    let remaining: Vec<_> = dom.children_of_kind(root, E::Todo).map(|todo| (todo.id, todo.text.as_str())).collect();
    assert_eq!(remaining, [(plan, "Plan note"), (ambiguous, "Anonymous note")]);
}
