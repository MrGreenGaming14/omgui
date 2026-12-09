use super::*;

#[test]
fn only_a_marked_user_message_of_an_agent_request_gets_its_tool_call() {
    let args: Map<String, Value> = [("input".to_owned(), json!("[a.txt#B6C1]\n+BETA\n"))].into_iter().collect();
    let marked = json!([{"type": "text", "text": "<system-reminder/>"}, {"type": "text", "text": call_prompt("c7", "edit", args.clone())}]);
    let tools = json!([{"type": "function", "function": {"name": "edit"}}]);
    for (tools, last, call) in [
        (tools.clone(), json!({"role": "user", "content": marked}), true),
        (tools.clone(), json!({"role": "tool", "tool_call_id": "c7", "content": "ok"}), false),
        (tools, json!({"role": "user", "content": "please edit a.txt"}), false),
        (Value::Null, json!({"role": "user", "content": call_prompt("c1", "edit", Map::new())}), false),
    ] {
        let mut request = json!({"model": "scripted", "messages": [{"role": "system", "content": "p"}, last]});
        if !tools.is_null() {
            request["tools"] = tools;
        }
        let stream = completion(&serde_json::to_vec(&request).unwrap()).unwrap();
        let text = std::str::from_utf8(&stream).unwrap();
        assert!(text.ends_with("data: [DONE]\n\n"));
        let events: Vec<Value> = text.split("\n\n").filter_map(|e| serde_json::from_str(e.strip_prefix("data: ")?).ok()).collect();
        let delta = &events[0]["choices"][0]["delta"];
        if call {
            let sent = &delta["tool_calls"][0];
            assert_eq!((&sent["id"], &sent["function"]["name"]), (&json!("c7"), &json!("edit")));
            assert_eq!(serde_json::from_str::<Map<String, Value>>(sent["function"]["arguments"].as_str().unwrap()).unwrap(), args);
            assert_eq!(events[1]["choices"][0]["finish_reason"], "tool_calls");
        } else {
            assert_eq!((delta.get("tool_calls"), &delta["content"]), (None, &json!(DONE_TEXT)));
        }
    }
}
