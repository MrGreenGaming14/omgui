use omgui_core::DomEdit;
use super::*;
use omgui_core::MemorySink;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn handles_arbitrary_messages(
        (request, method) in prop_oneof![
            (0..REQUESTS.len()).prop_map(|i| (true, REQUESTS[i].0.to_owned())),
            (0..NOTIFICATIONS.len()).prop_map(|i| (false, NOTIFICATIONS[i].0.to_owned())),
            (any::<bool>(), any::<String>()),
        ],
        params in omgui_harness::testing::arbitrary_json(),
    ) {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink);
        let config = SessionConfig { session_id: "session".into(), ..Default::default() };
        let mut mapper = Mapper::start(&config, "thread", None, &w).unwrap();
        let _ = mapper.handle(request.then(|| json!(1)), &method, &params, &w);
    }
}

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

#[test]
fn retry_notice_updates_until_codex_resumes_output_or_finishes() {
    let sink = MemorySink::new();
    let w = DomWriter::new(&sink);
    let config = SessionConfig { session_id: "session".into(), ..SessionConfig::default() };
    let mut mapper = Mapper::start(&config, "thread", None, &w).unwrap();
    let handle = |mapper: &mut Mapper, method, params: Json| {
        mapper.handle(None, method, &params, &w).unwrap();
    };
    let report_retry = |mapper: &mut Mapper, turn, message| {
        handle(mapper, "error", json!({"turnId":turn,"willRetry":true,"error":{"message":message}}));
    };
    let retries = || sink.dom().iter().filter(|n| n.str_attr(attr::TYPE) == Some("retry"))
        .map(|n| n.text.clone()).collect::<Vec<_>>();

    handle(&mut mapper, "turn/started", json!({"turn":{"id":"turn"}}));
    handle(&mut mapper, "item/started", json!({"turnId":"turn","item":{"id":"reply","type":"agentMessage"}}));
    report_retry(&mut mapper, "turn", "Reconnecting… 1/3");
    report_retry(&mut mapper, "turn", "Reconnecting… 2/3");
    report_retry(&mut mapper, "previous-turn", "Stale error");
    handle(&mut mapper, "thread/tokenUsage/updated", json!({"turnId":"turn","tokenUsage":{"last":{}}}));
    assert_eq!(retries(), ["Reconnecting… 2/3"]);

    handle(&mut mapper, "item/agentMessage/delta", json!({"turnId":"turn","itemId":"reply","delta":"I found it."}));
    assert!(retries().is_empty());

    report_retry(&mut mapper, "turn", "Connection interrupted again");
    handle(&mut mapper, "turn/completed", json!({"turn":{"id":"turn","status":"failed","error":{"message":"Retries exhausted"}}}));
    assert!(retries().is_empty());
    assert!(sink.dom().iter().any(|n| n.str_attr(attr::TYPE) == Some("error") && n.text == "Retries exhausted"));
}

#[test]
fn completed_messages_and_commands_reconcile_content_not_byte_counts() {
    for (delta, final_text, expected) in [
        ("cat", Some("dog"), "dog"), ("é", Some("ø"), "ø"), ("old", Some("longer"), "longer"),
        ("keep", Some("keep"), "keep"), ("keep", None, "keep"), ("clear", Some(""), ""),
    ] {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink);
        let config = SessionConfig { session_id: "s".into(), ..SessionConfig::default() };
        let mut mapper = Mapper::start(&config, "thread", None, &w).unwrap();
        for (kind, method, field) in [
            ("agentMessage", "item/agentMessage/delta", "text"),
            ("commandExecution", "item/commandExecution/outputDelta", "aggregatedOutput"),
        ] {
            let mut item = json!({"id":kind, "type":kind});
            mapper.handle(None, "item/started", &json!({"turnId":"t","item":item}), &w).unwrap();
            mapper.handle(None, method, &json!({"turnId":"t","itemId":kind,"delta":delta}), &w).unwrap();
            if let Some(text) = final_text { item[field] = json!(text); }
            mapper.handle(None, "item/completed", &json!({"turnId":"t","item":item}), &w).unwrap();
        }
        let patches = sink.patches();
        let corrections = patches.iter().filter(|p| matches!(&p.op, omgui_core_api::Op::Set { name, .. } if name == TEXT)).count();
        assert_eq!(corrections, if delta == expected { 0 } else { 2 });
        let mut replay = Dom::new();
        for patch in &patches { replay.apply(patch).unwrap(); }
        assert_eq!(sink.dom(), replay);
        for kind in [E::Message, E::Result] {
            assert_eq!(replay.iter().find(|n| n.kind == kind).unwrap().text, expected);
        }
    }
}
