use omgui_core::{CallStatus, Dom, ElementKind, JobKind, JobStatus, MessageStatus, Node, NodeId, Role, TurnStatus, attr};
use serde_json::{Map, Value};

pub(crate) fn project(dom: &Dom) -> Value {
    let root = dom.root();
    let mut latest_turn = None;
    let mut working = false;
    for node in root.into_iter().flat_map(|root| dom.children(root.id)) {
        match node.kind {
            ElementKind::Turn => {
                latest_turn = node.str_attr(attr::STATUS).and_then(TurnStatus::parse);
                working |= node.is_open_turn();
            }
            ElementKind::Job if is_shell(node) => {
                working |= node.str_attr(attr::STATUS).and_then(JobStatus::parse) == Some(JobStatus::Running);
            }
            _ => {}
        }
    }
    let status = match latest_turn {
        Some(TurnStatus::Running) => "Running",
        Some(TurnStatus::Waiting) => "Waiting",
        _ if working => "Running",
        Some(TurnStatus::Cancelled) => "Interrupted",
        Some(TurnStatus::Error) => "Error",
        _ => root.and_then(|root| root.str_attr(attr::STATUS)).unwrap_or_default().trim(),
    };
    let messages = dom.iter().filter_map(|node| project_node(dom, node)).collect();
    Value::Object(Map::from_iter([
        ("messages".into(), Value::Array(messages)),
        ("status".into(), Value::String(status.to_owned())),
        ("working".into(), Value::Bool(working)),
        ("decisions".into(), Value::Array(crate::decisions::pending(dom))),
    ]))
}

fn project_node(dom: &Dom, node: &Node) -> Option<Value> {
    match node.kind {
        ElementKind::Message => project_message(node),
        ElementKind::Call => Some(row(node, "tool", call_text(dom, node))),
        ElementKind::Job if !mirrors_shell_call(dom, node) => Some(row(node, "tool", job_text(node))),
        ElementKind::Ext => project_notice(node),
        _ => None,
    }
}

fn project_message(node: &Node) -> Option<Value> {
    let role = match node.str_attr(attr::ROLE).and_then(Role::parse)? {
        _ if node.is_thinking() => "reasoning",
        Role::User if matches!(node.str_attr(attr::BY), Some("delegate" | "jam")) => Role::System.as_str(),
        role => role.as_str(),
    };
    let text = node.text.as_str();
    let status = node.str_attr(attr::STATUS).and_then(MessageStatus::parse);
    let marker = match status {
        Some(MessageStatus::Error) if role == Role::Assistant.as_str() || text.trim().is_empty() => "Failed",
        Some(MessageStatus::Cancelled) if role == Role::Assistant.as_str() => "[interrupted]",
        _ if text.trim().is_empty() => return None,
        _ => return Some(row(node, role, text)),
    };
    Some(row(node, role, if text.trim().is_empty() { marker.to_owned() } else { format!("{text}\n\n{marker}") }))
}

fn row(node: &Node, role: &str, text: impl Into<String>) -> Value {
    Value::Object(Map::from_iter([
        ("id".into(), Value::String(node.id.to_string())),
        ("role".into(), Value::String(role.into())),
        ("text".into(), Value::String(text.into())),
    ]))
}

fn call_text(dom: &Dom, call: &Node) -> String {
    let tool = call.str_attr(attr::TOOL).unwrap_or("tool");
    let mut text = tool.to_owned();
    if let Some(title) = call.str_attr(attr::TITLE).filter(|title| !title.trim().is_empty() && *title != tool) {
        text.push_str(": ");
        text.push_str(title);
    }
    let mut has_error = false;
    for part in dom.children(call.id).filter(|node| !node.text.trim().is_empty()) {
        let heading = match part.kind {
            ElementKind::Input => "Input",
            ElementKind::Result if part.bool_attr(attr::IS_ERROR) == Some(true) => {
                has_error = true;
                "Error"
            }
            ElementKind::Result => "Result",
            _ => continue,
        };
        text.push_str("\n\n");
        text.push_str(heading);
        text.push_str(":\n");
        text.push_str(&part.text);
    }
    match call.str_attr(attr::STATUS).and_then(CallStatus::parse) {
        Some(CallStatus::Error) if !has_error => text.push_str("\n\nFailed"),
        Some(CallStatus::Cancelled) => text.push_str("\n\n[interrupted]"),
        _ => {}
    }
    text
}

fn is_shell(node: &Node) -> bool { node.str_attr(attr::KIND).and_then(JobKind::parse) == Some(JobKind::Shell) }

// OMP also journals shell progress as a job. Use the call as the transcript row
// rather than showing the invocation twice; older journals only record the native ID.
fn mirrors_shell_call(dom: &Dom, job: &Node) -> bool {
    if !is_shell(job) { return false }
    if let Some(call) = job.int_attr(attr::CALL) {
        return u64::try_from(call).ok().and_then(|id| dom.get(NodeId(id))).is_some_and(|node| node.kind == ElementKind::Call);
    }
    if dom.get(job.parent).is_some_and(|parent| parent.kind == ElementKind::Call) { return true }
    if dom.root().and_then(|root| root.str_attr(attr::HARNESS)) != Some("omp") { return false }
    job.str_attr(attr::ID).is_some_and(|id| dom.children_of_kind(job.parent, ElementKind::Call).any(|call| call.str_attr(attr::CALL_ID) == Some(id)))
}

fn job_text(job: &Node) -> String {
    let name = [attr::TITLE, attr::AGENT, attr::COMMAND].into_iter().find_map(|attr| job.str_attr(attr).filter(|text| !text.trim().is_empty()))
        .or_else(|| job.str_attr(attr::KIND)).unwrap_or("job");
    let status = match job.str_attr(attr::STATUS).and_then(JobStatus::parse) {
        Some(JobStatus::Error) => " · Failed",
        Some(JobStatus::Cancelled) => " · Interrupted",
        Some(JobStatus::Running) => " · Running",
        _ => "",
    };
    if job.text.trim().is_empty() || job.text == name {
        format!("{name}{status}")
    } else {
        format!("{name}{status}\n\n{}", job.text)
    }
}

// These OMP extension records carry live user-facing notices, not transcript text
// in the usual Message node. Do not expose unknown/raw extension payloads.
fn project_notice(node: &Node) -> Option<Value> {
    if node.str_attr(attr::HARNESS) != Some("omp") { return None }
    let field = match node.str_attr(attr::TYPE)? {
        "prompt_error" | "notice" => "message",
        "command_output" => "text",
        "open_url" => "url",
        _ => return None,
    };
    let raw = if node.text.is_empty() { node.str_attr(attr::RAW)? } else { &node.text };
    let data: Value = serde_json::from_str(raw).ok()?;
    let text = data.get(field)?.as_str()?.trim();
    (!text.is_empty()).then(|| row(node, "system", text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_core::{DomWriter, Draft, MemorySink, Value as Attr};
    use serde_json::json;

    #[test]
    fn projects_journal_order_and_in_place_stream_updates() {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink).at(1);
        let root = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Attr::from("local")), (attr::HARNESS, "omp".into()), (attr::NODE, "fixture".into()), (attr::CREATED, 1i64.into()),
        ], "").unwrap();
        let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "").unwrap();
        let user = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User)], "Check the result").unwrap();
        let thought = w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant"), (attr::KIND, "thinking")], "I should inspect it.").unwrap();
        let call = w.insert(turn, ElementKind::Call, [(attr::TOOL, "bash"), (attr::STATUS, "error")], "").unwrap();
        w.insert(call, ElementKind::Input, [(attr::FORMAT, "text")], "inspect").unwrap();
        w.insert(call, ElementKind::Result, [(attr::IS_ERROR, true)], "permission denied").unwrap();
        w.insert(turn, ElementKind::Job, [(attr::KIND, Attr::from("shell")), (attr::CALL, call.into())], "permission denied").unwrap();
        let assistant = w.insert(turn, ElementKind::Message, [(attr::ROLE, "assistant"), (attr::STATUS, "streaming")], "").unwrap();
        // A notice inserted at index zero must precede the conversation even with a later ID.
        let mut notice = Draft::insert(root, ElementKind::Message, [(attr::ROLE, Role::System)], "Restored session");
        if let Draft::Insert { index, .. } = &mut notice { *index = Some(0); }
        let notice = w.commit(notice).unwrap();
        let before = sink.with_dom(project);
        assert_eq!(before, json!({
            "messages": [
                {"id":notice.to_string(), "role":"system", "text":"Restored session"},
                {"id":user.to_string(), "role":"user", "text":"Check the result"},
                {"id":thought.to_string(), "role":"reasoning", "text":"I should inspect it."},
                {"id":call.to_string(), "role":"tool", "text":"bash\n\nInput:\ninspect\n\nError:\npermission denied"},
            ],
            "status": "Running", "working": true, "decisions": [],
        }));

        w.append(assistant, "Partial ").unwrap();
        w.append(assistant, "answer\n").unwrap();
        let live = sink.with_dom(project);
        assert_eq!(live["messages"][4], json!({"id":assistant.to_string(), "role":"assistant", "text":"Partial answer\n"}));

        w.set(assistant, attr::STATUS, MessageStatus::Error).unwrap();
        w.set(turn, attr::STATUS, TurnStatus::Error).unwrap();
        let error = w.ext(root, "omp", "prompt_error", r#"{"message":"Provider rejected the request","provider":"internal detail"}"#).unwrap();
        w.ext(root, "omp", "commands", r#"{"commands":["hidden"]}"#).unwrap();
        let finished = sink.with_dom(project);
        assert_eq!(finished["status"], "Error");
        assert_eq!(finished["working"], false);
        assert_eq!(finished["messages"][4], json!({"id":assistant.to_string(), "role":"assistant", "text":"Partial answer\n\n\nFailed"}));
        assert_eq!(&finished["messages"].as_array().unwrap()[5..], &[json!({"id":error.to_string(), "role":"system", "text":"Provider rejected the request"})]);
    }

    #[test]
    fn empty_journal_has_no_live_state() {
        assert_eq!(project(&Dom::new()), json!({"messages": [], "status": "", "working": false, "decisions": []}));
    }
}
