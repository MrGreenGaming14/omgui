use omgui_core::{CallStatus, Dom, ElementKind, JobKind, JobStatus, MessageStatus, Node, NodeId, Role, TurnStatus, attr};
use omgui_contracts_harness::DraftAttachments;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::sent_images;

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
    let mut view = Map::from_iter([
        ("messages".into(), Value::Array(messages)),
        ("status".into(), Value::String(status.to_owned())),
        ("working".into(), Value::Bool(working)),
        ("decisions".into(), Value::Array(crate::decisions::pending(dom))),
    ]);
    if let Some(root) = root {
        for (name, attr) in [("cwd", attr::CWD), ("mode", attr::MODE)] {
            if let Some(value) = root.str_attr(attr) {
                view.insert(name.into(), Value::String(value.to_owned()));
            }
        }
    }
    Value::Object(view)
}

fn project_node(dom: &Dom, node: &Node) -> Option<Value> {
    match node.kind {
        ElementKind::Message => project_message(node),
        ElementKind::Call => Some(project_call(dom, node)),
        ElementKind::Job if !mirrors_shell_call(dom, node) => Some(project_job(node)),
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
    let images = if role == Role::User.as_str() { project_images(node) } else { Vec::new() };
    let marker = match status {
        Some(MessageStatus::Error) if role == Role::Assistant.as_str() || text.trim().is_empty() => Some("Failed"),
        Some(MessageStatus::Cancelled) if role == Role::Assistant.as_str() => Some("[interrupted]"),
        _ => None,
    };
    let mut projected = match marker {
        Some(marker) if text.trim().is_empty() => row(node, role, marker),
        Some(marker) => row(node, role, format!("{text}\n\n{marker}")),
        None if text.trim().is_empty() && images.is_empty() => return None,
        None => row(node, role, text),
    };
    if !images.is_empty() {
        projected["images"] = Value::Array(images);
    }
    if role == "reasoning" {
        let label = if status == Some(MessageStatus::Streaming) { "Thinking…" } else { "Thought" };
        projected["activity"] = activity("thought", label, status.map(MessageStatus::as_str), None);
    }
    Some(projected)
}

fn project_images(node: &Node) -> Vec<Value> {
    if let Some(keys) = sent_images::keys(node) {
        return keys.iter().enumerate().map(|(index, key)| {
            let key = key.as_str().filter(|key| sent_images::split_key(key).is_some());
            serde_json::json!({ "key": key, "label": format!("Image {}", index + 1) })
        }).collect();
    }
    // Legacy journals can establish that an image was sent, but a raw editor
    // path isn't authority to read a file for the renderer.
    if node.str_attr(attr::EDITOR_FILES).is_some()
        && let Ok(files) = DraftAttachments::from_message(node)
        && !files.images.is_empty()
    {
        return files.images.into_keys().map(unavailable_image).collect();
    }
    (1..=imported_omp_image_count(node)).map(unavailable_image).collect()
}

fn unavailable_image(ordinal: u32) -> Value {
    serde_json::json!({ "key": null, "label": format!("Image {ordinal}") })
}

fn imported_omp_image_count(node: &Node) -> u32 {
    // Some imported OMP journals retain a native user entry for round-trip
    // export. Detect images from its types; never load or re-export their data here.
    #[derive(Deserialize)]
    struct Entry { message: Message }
    #[derive(Deserialize)]
    struct Message { content: Vec<Part> }
    #[derive(Deserialize)]
    struct Part { #[serde(rename = "type")] kind: String }

    let raw = node.str_attr(omgui_core::schema::native_attr::OMP_ENTRY).unwrap_or_default();
    if !raw.trim_start().starts_with('{') {
        return 0; // On live journals this attribute may be just an entry ID.
    }
    serde_json::from_str::<Entry>(raw).map_or(0, |entry| {
        entry.message.content.iter().filter(|part| part.kind == "image").count() as u32
    })
}

fn row(node: &Node, role: &str, text: impl Into<String>) -> Value {
    Value::Object(Map::from_iter([
        ("id".into(), Value::String(node.id.to_string())),
        ("role".into(), Value::String(role.into())),
        ("text".into(), Value::String(text.into())),
    ]))
}

fn activity(kind: &str, label: &str, status: Option<&str>, duration_ms: Option<i64>) -> Value {
    serde_json::json!({ "kind": kind, "label": label, "status": status, "durationMs": duration_ms })
}

fn duration(node: &Node, status: Option<&str>) -> Option<i64> {
    if matches!(status, Some("pending" | "running")) { return None; }
    node.int_attr(attr::ENDED)?.checked_sub(node.int_attr(attr::STARTED)?).filter(|ms| *ms >= 0)
}

fn call_operation(tool: &str) -> (&str, &str, &str) {
    const OPERATIONS: &[(&[&str], &str, &str, &str)] = &[
        (&["read", "read_file", "view"], "file", "Read", "1 file"),
        (&["edit", "multiedit", "apply_patch", "ast_edit"], "file", "Edited", "1 file"),
        (&["write", "write_file"], "file", "Wrote", "1 file"),
        (&["bash", "shell", "exec", "exec_command", "remote_bash"], "command", "Ran", "1 command"),
        (&["grep", "search"], "search", "Searched", "1 pattern"),
        (&["glob", "find", "ls"], "search", "Listed", "1 pattern"),
        (&["fetch", "webfetch", "web_fetch"], "file", "Fetched", "1 page"),
        (&["websearch", "web_search"], "search", "Searched the web for", "1 query"),
        (&["task", "agent"], "agent", "Ran", "1 agent"),
    ];
    OPERATIONS.iter().find_map(|&(names, kind, verb, count)| {
        names.iter().any(|name| tool.eq_ignore_ascii_case(name)).then_some((kind, verb, count))
    }).unwrap_or(("tool", "", tool))
}

fn command_summary(input: &str) -> Option<String> {
    let args: Value = serde_json::from_str(input).ok()?;
    let command = args.get("command").or_else(|| args.get("cmd"))?.as_str()?;
    let line = summary_line(command)?;
    Some(format!("Ran {line}"))
}

fn summary_line(text: &str) -> Option<&str> {
    text.trim().lines().next().map(str::trim_end)
}

fn project_call(dom: &Dom, call: &Node) -> Value {
    let tool = call.str_attr(attr::TOOL).unwrap_or("tool");
    let mut text = tool.to_owned();
    let title = call.str_attr(attr::TITLE).filter(|title| !title.trim().is_empty() && *title != tool);
    if let Some(title) = title {
        text.push_str(": ");
        text.push_str(title);
    }
    let (kind, verb, count) = call_operation(tool);
    let mut command = None;
    let mut has_error_text = false;
    let mut result_error = false;
    for part in dom.children(call.id) {
        let is_error = part.kind == ElementKind::Result && part.bool_attr(attr::IS_ERROR) == Some(true);
        result_error |= is_error;
        if part.text.trim().is_empty() { continue; }
        let heading = match part.kind {
            ElementKind::Input => {
                if kind == "command" && title.is_none() && command.is_none() {
                    command = command_summary(&part.text);
                }
                "Input"
            }
            ElementKind::Result if is_error => {
                has_error_text = true;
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
    let status = call.str_attr(attr::STATUS).and_then(CallStatus::parse);
    match status {
        Some(CallStatus::Error) if !has_error_text => text.push_str("\n\nFailed"),
        Some(CallStatus::Cancelled) => text.push_str("\n\n[interrupted]"),
        _ => {}
    }
    let label = command.unwrap_or_else(|| {
        let target = title.and_then(summary_line).unwrap_or(count);
        if verb.is_empty() { target.to_owned() } else { format!("{verb} {target}") }
    });
    let status = if result_error { Some("error") } else { status.map(CallStatus::as_str) };
    let mut projected = row(call, "tool", text);
    projected["activity"] = activity(kind, &label, status, duration(call, status));
    projected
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

fn project_job(job: &Node) -> Value {
    let name = [attr::TITLE, attr::AGENT, attr::COMMAND].into_iter().find_map(|attr| job.str_attr(attr).filter(|text| !text.trim().is_empty()))
        .or_else(|| job.str_attr(attr::KIND)).unwrap_or("job");
    let status = job.str_attr(attr::STATUS).and_then(JobStatus::parse);
    let marker = match status {
        Some(JobStatus::Error) => " · Failed",
        Some(JobStatus::Cancelled) => " · Interrupted",
        Some(JobStatus::Running) => " · Running",
        _ => "",
    };
    let text = if job.text.trim().is_empty() || job.text == name {
        format!("{name}{marker}")
    } else {
        format!("{name}{marker}\n\n{}", job.text)
    };
    let (kind, noun) = if is_shell(job) { ("command", "Shell") } else { ("agent", "Agent") };
    let label = summary_line(name).filter(|name| Some(*name) != job.str_attr(attr::KIND))
        .map_or_else(|| format!("{noun} job"), |name| format!("{noun}: {name}"));
    let status = status.map(JobStatus::as_str);
    let mut projected = row(job, "tool", text);
    projected["activity"] = activity(kind, &label, status, duration(job, status));
    projected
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
                {"id":thought.to_string(), "role":"reasoning", "text":"I should inspect it.",
                    "activity":{"kind":"thought","label":"Thought","status":null,"durationMs":null}},
                {"id":call.to_string(), "role":"tool", "text":"bash\n\nInput:\ninspect\n\nError:\npermission denied",
                    "activity":{"kind":"command","label":"Ran 1 command","status":"error","durationMs":null}},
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
    fn activity_summary_uses_journal_status_and_timing_not_payload_text() {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink).at(1);
        let root = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Attr::from("local")), (attr::HARNESS, "omp".into()), (attr::NODE, "fixture".into()), (attr::CREATED, 1i64.into()),
        ], "").unwrap();
        let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "").unwrap();
        let read = w.insert(turn, ElementKind::Call, [(attr::TOOL, "read")], "").unwrap();
        w.set(read, attr::STARTED, 20i64).unwrap();
        w.set(read, attr::STATUS, CallStatus::Running).unwrap();
        w.insert(read, ElementKind::Result, [(attr::IS_ERROR, false)], "Error:\n[interrupted]").unwrap();
        let command = w.insert(turn, ElementKind::Call, [(attr::TOOL, "bash")], "").unwrap();
        w.insert(command, ElementKind::Input, [(attr::FORMAT, "json")], r#"{"cmd":"wc -l orchard.txt\npwd"}"#).unwrap();
        w.insert(command, ElementKind::Result, [(attr::IS_ERROR, true)], "").unwrap();
        let live = sink.with_dom(project);
        assert_eq!(live["messages"][0]["activity"], json!({"kind":"file","label":"Read 1 file","status":"running","durationMs":null}));
        assert_eq!(live["messages"][1]["activity"], json!({"kind":"command","label":"Ran wc -l orchard.txt","status":"error","durationMs":null}));
        w.set(read, attr::ENDED, 24i64).unwrap();
        w.set(read, attr::STATUS, CallStatus::Done).unwrap();
        let done = sink.with_dom(project);
        assert_eq!(done["messages"][0]["activity"], json!({"kind":"file","label":"Read 1 file","status":"done","durationMs":4}));
        assert_eq!(done["messages"][0]["text"], "read\n\nResult:\nError:\n[interrupted]");
    }

    #[test]
    fn historical_images_keep_their_labels_without_exposing_paths() {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink).at(1);
        let root = w.insert(NodeId::DOCUMENT, ElementKind::Session, [
            (attr::ID, Attr::from("local")), (attr::HARNESS, "omp".into()), (attr::NODE, "fixture".into()), (attr::CREATED, 1i64.into()),
        ], "").unwrap();
        let turn = w.insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "").unwrap();
        let legacy = omgui_contracts_harness::Prompt {
            editor_files: DraftAttachments { images: [(7, "/private/image.png".into())].into(), ..Default::default() },
            ..Default::default()
        };
        let user = w.commit(legacy.journal_message(turn, [(attr::ROLE, Role::User)]).unwrap()).unwrap();
        let literal = w.insert(turn, ElementKind::Message, [(attr::ROLE, Role::User)], "Type [Image #8] literally").unwrap();
        let imported = w.insert(turn, ElementKind::Message, [
            (attr::ROLE, Attr::from(Role::User.as_str())),
            (omgui_core::schema::native_attr::OMP_ENTRY,
                r#"{"message":{"content":[{"type":"image","data":"private"},{"type":"image","url":"https://example.invalid/"}]}}"#.into()),
        ], "").unwrap();
        assert_eq!(sink.with_dom(project)["messages"], json!([
            {"id":user.to_string(), "role":"user", "text":"", "images":[{"key":null,"label":"Image 7"}]},
            {"id":literal.to_string(), "role":"user", "text":"Type [Image #8] literally"},
            {"id":imported.to_string(), "role":"user", "text":"", "images":[{"key":null,"label":"Image 1"},{"key":null,"label":"Image 2"}]},
        ]));
    }

    #[test]
    fn empty_journal_has_no_live_state() {
        assert_eq!(project(&Dom::new()), json!({"messages": [], "status": "", "working": false, "decisions": []}));
    }
}
