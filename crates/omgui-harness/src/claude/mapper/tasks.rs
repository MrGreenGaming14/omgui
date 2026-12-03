use super::{E, Mapper, NodeId, Result, TodoState, V, Value, attr};
use std::collections::HashSet;

pub(super) enum TaskProjection {
    Create,
    List,
    Update { id: String, status: Option<TodoState>, subject: Option<String> },
    ReplaceTodos(Value),
}

impl TaskProjection {
    pub(super) fn from_call(tool: &str, input: &Value) -> Option<Self> {
        match tool {
            "TodoWrite" => Some(Self::ReplaceTodos(input.clone())),
            "TaskCreate" => Some(Self::Create),
            "TaskList" => Some(Self::List),
            "TaskUpdate" => Some(Self::Update {
                id: input["taskId"].as_str()?.to_owned(),
                status: input["status"].as_str().and_then(task_status),
                subject: input["subject"].as_str().map(str::to_owned),
            }),
            _ => None,
        }
    }

    pub(super) fn succeeded(&self, structured: &Value, text: &str) -> bool {
        let Self::Update { id, .. } = self else { return structured["success"] != false };
        if structured.is_null() {
            let text = text.trim();
            text == "Task updated" || text.strip_prefix("Updated task #")
                .and_then(|suffix| suffix.split_whitespace().next()) == Some(id.as_str())
        } else {
            structured["success"] == true && structured["taskId"].as_str() == Some(id.as_str())
        }
    }
}

fn task_status(status: &str) -> Option<TodoState> {
    match status {
        "completed" => Some(TodoState::Done),
        "deleted" => Some(TodoState::Cancelled),
        "pending" => Some(TodoState::Pending),
        "in_progress" => Some(TodoState::InProgress),
        _ => None,
    }
}

struct ListedTask<'a> {
    id: &'a str,
    subject: &'a str,
    state: TodoState,
}

fn listed_tasks<'a>(structured: &'a Value, text: &'a str) -> Option<Vec<ListedTask<'a>>> {
    if !structured.is_null() {
        return structured["tasks"].as_array()?.iter().map(|task| Some(ListedTask {
            id: task["id"].as_str()?,
            subject: task["subject"].as_str()?,
            state: task_status(task["status"].as_str()?)?,
        })).collect();
    }
    if text.trim() == "No tasks found" { return Some(Vec::new()); }
    if text.trim().is_empty() { return None; }
    text.lines().map(|line| {
        let (id, rest) = line.strip_prefix('#')?.split_once(" [")?;
        let (status, subject) = rest.split_once("] ")?;
        Some(ListedTask { id, subject, state: task_status(status)? })
    }).collect()
}

impl Mapper {
    fn write_todos(&mut self, turn: NodeId, input: &Value) -> Result<()> {
        let Some(todos) = input["todos"].as_array() else { return Ok(()) };
        for (index, item) in todos.iter().enumerate() {
            let text = item["content"].as_str().unwrap_or_default();
            let state = item["status"].as_str().and_then(task_status).unwrap_or(TodoState::Pending);
            if let Some(node) = self.todos.get(index).copied() {
                self.w().set_text(node, text)?;
                self.w().set(node, attr::STATE, state)?;
            } else {
                let node = self.w().insert(turn, E::Todo, [(attr::STATE, state)], text)?;
                self.todos.push(node);
            }
        }
        let remaining = self.todos.len().min(todos.len());
        for node in self.todos.split_off(remaining) {
            self.w().set(node, attr::STATE, TodoState::Cancelled)?;
        }
        Ok(())
    }

    fn store_task(&mut self, turn: NodeId, id: &str, subject: &str, state: TodoState) -> Result<()> {
        if let Some(&node) = self.native.tasks.get(id) {
            self.w().set_text(node, subject)?;
            self.w().set(node, attr::STATE, state)?;
        } else {
            let attrs = [(attr::ID, V::from(id)), (attr::STATE, state.into())];
            let node = self.w().insert(turn, E::Todo, attrs, subject)?;
            self.native.tasks.insert(id.to_owned(), node);
        }
        Ok(())
    }

    pub(super) fn apply_task_result(&mut self, turn: NodeId, task: TaskProjection, structured: &Value, text: &str) -> Result<()> {
        match task {
            TaskProjection::ReplaceTodos(input) => self.write_todos(turn, &input)?,
            TaskProjection::Create => {
                let task = &structured["task"];
                let created = task["id"].as_str().zip(task["subject"].as_str())
                    .or_else(|| text.strip_prefix("Task #")?.split_once(" created successfully: "));
                if let Some((id, subject)) = created {
                    self.store_task(turn, id, subject, TodoState::Pending)?;
                }
            }
            TaskProjection::List => {
                let Some(tasks) = listed_tasks(structured, text) else { return Ok(()) };
                let listed: HashSet<_> = tasks.iter().map(|task| task.id).collect();
                for (id, &node) in &self.native.tasks {
                    if !listed.contains(id.as_str()) {
                        self.w().set(node, attr::STATE, TodoState::Cancelled)?;
                    }
                }
                self.native.tasks.retain(|id, _| listed.contains(id.as_str()));
                for task in tasks {
                    self.store_task(turn, task.id, task.subject, task.state)?;
                }
            }
            TaskProjection::Update { id, status, subject } => {
                let Some(&node) = self.native.tasks.get(&id) else { return Ok(()) };
                let state = structured["statusChange"]["to"].as_str().and_then(task_status).or(status);
                if let Some(state) = state {
                    self.w().set(node, attr::STATE, state)?;
                    if state == TodoState::Cancelled { self.native.tasks.remove(&id); }
                }
                if let Some(subject) = subject { self.w().set_text(node, subject)?; }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omgui_contracts::harness::{Prompt, SessionConfig};
    use omgui_core::{CallStatus, MemorySink};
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
        let first = mapper.native.tasks["1"];
        let second = mapper.native.tasks["2"];
        tool(&mut mapper, "single", "TaskUpdate", json!({"taskId":"1","status":"completed"}),
            "Task not found", Value::Null);
        assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("pending"));

        mapper.handle(json!({"type":"assistant","message":{"id":"batch","content":[
            {"type":"tool_use","id":"rejected","name":"TaskUpdate","input":{"taskId":"1","status":"completed"}},
            {"type":"tool_use","id":"accepted","name":"TaskUpdate","input":{"taskId":"2","status":"completed"}},
            {"type":"tool_use","id":"read","name":"Read","input":{"file_path":"README.md"}}
        ]}})).unwrap();
        mapper.handle(json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"accepted","content":"Updated task #2 status"},
            {"type":"tool_result","tool_use_id":"read","content":"File contents"},
            {"type":"tool_result","tool_use_id":"rejected","content":[{"type":"text","text":"Task not found"}]}
        ]},"tool_use_result":{"success":true,"taskId":"1"}})).unwrap();

        let dom = sink.dom();
        assert_eq!(dom.get(first).unwrap().str_attr(attr::STATE), Some("pending"));
        assert_eq!(dom.get(second).unwrap().str_attr(attr::STATE), Some("done"));
        for (id, status, text) in [
            ("single", CallStatus::Error, "Task not found"),
            ("rejected", CallStatus::Error, "Task not found"),
            ("accepted", CallStatus::Done, "Updated task #2 status"),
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
    fn claude_task_list_reconciles_existing_rows_across_turns_and_reattach() {
        let sink = Arc::new(MemorySink::new());
        let config = SessionConfig { session_id: "native-tasks".into(), ..Default::default() };
        let mut mapper = Mapper::create(sink.clone(), &config).unwrap();
        let prompt = Prompt { text: "work".into(), ..Default::default() };
        mapper.open_turn(&prompt, "turn-a").unwrap();
        tool(&mut mapper, "create", "TaskCreate", json!({"subject":"First"}), "Created",
            json!({"task":{"id":"1","subject":"First","description":"One"}}));
        let first = mapper.native.tasks["1"];
        mapper.handle(json!({"type":"result","subtype":"success"})).unwrap();

        mapper.open_turn(&prompt, "turn-b").unwrap();
        tool(&mut mapper, "start", "TaskUpdate", json!({"taskId":"1","status":"in_progress"}), "Started",
            json!({"success":true,"taskId":"1","updatedFields":["status"],"statusChange":{"from":"pending","to":"in_progress"}}));
        assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("in_progress"));
        tool(&mut mapper, "list", "TaskList", json!({}), "Listed", json!({"tasks":[
            {"id":"1","subject":"Renamed","status":"in_progress"}, {"id":"2","subject":"External","status":"pending"}
        ]}));
        let second = mapper.native.tasks["2"];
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
        assert_eq!(sink.dom().get(first).unwrap().str_attr(attr::STATE), Some("done"));
        tool(&mut mapper, "refresh", "TaskList", json!({}), "#1 [completed] Renamed", Value::Null);
        let dom = sink.dom();
        assert_eq!(dom.get(second).unwrap().str_attr(attr::STATE), Some("cancelled"));
        assert_eq!(dom.iter().filter(|node| node.kind == E::Todo).count(), 2);
    }
}
