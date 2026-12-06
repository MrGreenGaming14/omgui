use super::{DomWriter, Draft, E, NodeId, Result, TodoState, V, Value, attr};
use omgui_core::Dom;
use std::collections::{HashMap, HashSet};

const TODO_SNAPSHOT: &str = "x-claude-todo-snapshot";
pub(in crate::claude) const STRUCTURED_RESULT: &str = "x-claude-task-result";

#[derive(Clone, Default)]
pub(in crate::claude) struct TaskLists {
    pub(super) tasks: HashMap<String, Vec<TaskRow>>,
    pub(super) todos: Vec<NodeId>,
}

fn todo_attrs(state: TodoState) -> [(&'static str, V); 2] {
    [(attr::ORIGIN, "harness".into()), (attr::STATE, state.into())]
}

pub(super) fn root_todos(dom: &Dom, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    dom.children_of_kind(root, E::Todo)
        .filter(|node| node.str_attr(attr::ORIGIN) == Some("harness")).map(|node| node.id)
}

pub(in crate::claude) fn fork_todos(dom: &Dom, root: NodeId) -> impl Iterator<Item = Draft> + '_ {
    // Root rows describe the source's present, not necessarily the copied checkpoint.
    let snapshot = dom.descendants(root).filter(|node| node.kind == E::Result && node.attr(TODO_SNAPSHOT).is_some())
        .max_by_key(|node| node.id).and_then(|node| node.attr(TODO_SNAPSHOT)?.as_list()).unwrap_or_default();
    root_todos(dom, root).map(Draft::remove).chain(snapshot.chunks_exact(2).filter_map(move |row| {
        Some(Draft::insert(root, E::Todo, todo_attrs(TodoState::parse(row[1].as_str()?)?), row[0].as_str()?))
    }))
}

// Keep the visible row from each turn so a confirmed rewind can restore native task identity.
#[derive(Clone)]
pub(super) struct TaskRow {
    pub(super) turn: NodeId,
    pub(super) node: NodeId,
    pub(super) subject: String,
    pub(super) series: Option<String>,
    pub(super) state: TodoState,
}

pub(in crate::claude) enum TaskProjection {
    Create,
    List,
    Update(Value),
    ReplaceTodos(Value),
}

impl TaskProjection {
    pub(in crate::claude) fn from_call(tool: &str, input: &Value) -> Option<Self> {
        match tool {
            "TodoWrite" => Some(Self::ReplaceTodos(input.clone())),
            "TaskCreate" => Some(Self::Create),
            "TaskList" => Some(Self::List),
            "TaskUpdate" => Some(Self::Update(input.clone())),
            _ => None,
        }
    }
}

pub(in crate::claude) enum TaskOutcome {
    Accepted,
    Rejected,
    Todos(V),
    Unrecognized,
}

impl TaskOutcome {
    pub(in crate::claude) fn record(self, attrs: &mut Vec<(&'static str, V)>) -> bool {
        match self {
            Self::Todos(snapshot) => attrs.push((TODO_SNAPSHOT, snapshot)),
            Self::Rejected => return true,
            _ => {}
        }
        false
    }
}

fn update_outcome(id: &str, input: &Value, structured: &Value, text: &str) -> TaskOutcome {
    if !structured.is_null() {
        if let Some(result_id) = structured.get("taskId") && result_id.as_str() != Some(id) {
            return TaskOutcome::Unrecognized;
        }
        return match structured["success"].as_bool() {
            Some(false) => TaskOutcome::Rejected,
            Some(true) if structured["taskId"] == id => TaskOutcome::Accepted,
            _ => TaskOutcome::Unrecognized,
        };
    }
    let text = text.trim();
    match text {
        "Task not found" => TaskOutcome::Rejected,
        "Task updated" => TaskOutcome::Accepted,
        _ => {
            let Some(rest) = text.strip_prefix("Updated task #") else { return TaskOutcome::Unrecognized };
            if rest == id { return TaskOutcome::Accepted; }
            let Some((task_id, fields)) = rest.split_once(' ') else { return TaskOutcome::Unrecognized };
            let fields = fields.split(", ");
            // The legacy reply names the changed fields. Only project fields it confirms.
            if task_id == id && fields.clone().all(|field| field != "taskId" && input.get(field).is_some())
                && ["status", "subject"].iter().all(|key| input.get(*key).is_none() || fields.clone().any(|f| f == *key)) {
                TaskOutcome::Accepted
            } else {
                TaskOutcome::Unrecognized
            }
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

fn todo_status(status: &str) -> Option<TodoState> {
    match status {
        "blocked" => Some(TodoState::Blocked),
        "cancelled" => Some(TodoState::Cancelled),
        "deleted" => None,
        _ => task_status(status),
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

impl TaskLists {
    fn write_todos(&mut self, w: &DomWriter<'_>, root: NodeId, todos: &[(&str, TodoState)]) -> Result<()> {
        for (index, &(text, state)) in todos.iter().enumerate() {
            if let Some(node) = self.todos.get(index).copied() {
                w.set_text(node, text)?;
                w.set(node, attr::STATE, state)?;
            } else {
                let node = w.insert(root, E::Todo, todo_attrs(state), text)?;
                self.todos.push(node);
            }
        }
        while self.todos.len() > todos.len() {
            w.remove(*self.todos.last().unwrap())?;
            self.todos.pop();
        }
        Ok(())
    }

    fn store_task(&mut self, writer: &DomWriter<'_>, turn: NodeId, id: &str, subject: &str, state: TodoState) -> Result<()> {
        let rows = self.tasks.entry(id.to_owned()).or_default();
        if let Some(row) = rows.last_mut().filter(|row| row.turn == turn) {
            writer.set_text(row.node, subject)?;
            writer.set(row.node, attr::STATE, state)?;
            row.subject = subject.to_owned();
            row.state = state;
        } else {
            let series = match rows.last_mut() {
                Some(row) if row.series.is_some() => row.series.clone().unwrap(),
                previous => {
                    let series = uuid::Uuid::new_v4().to_string();
                    if let Some(row) = previous {
                        // Rows from older journals acquire a series when first revised.
                        writer.set(row.node, attr::TODO_SERIES, series.as_str())?;
                        row.series = Some(series.clone());
                    }
                    series
                }
            };
            let attrs = [(attr::ID, V::from(id)), (attr::STATE, state.into()), (attr::TODO_SERIES, series.as_str().into())];
            let node = writer.insert(turn, E::Todo, attrs, subject)?;
            rows.push(TaskRow { turn, node, subject: subject.to_owned(), state, series: Some(series) });
        }
        Ok(())
    }

    pub(in crate::claude) fn apply(&mut self, w: &DomWriter<'_>, root: NodeId, turn: NodeId, task: TaskProjection, structured: &Value, text: &str) -> Result<TaskOutcome> {
        if !matches!(task, TaskProjection::Update(_)) && let Some(success) = structured.get("success") {
            match success.as_bool() {
                Some(true) => {}
                Some(false) => return Ok(TaskOutcome::Rejected),
                None => return Ok(TaskOutcome::Unrecognized),
            }
        }
        match task {
            TaskProjection::ReplaceTodos(input) => {
                let todos = if let Some(todos) = structured.get("newTodos") {
                    todos
                } else if structured["success"] == true || (structured.is_null() && matches!(text.trim(),
                    "Todos have been modified successfully." | concat!("Todos have been modified successfully. ",
                        "Ensure that you continue to use the todo list to track your progress. ",
                        "Please proceed with the current tasks if applicable"))) {
                    &input["todos"]
                } else {
                    return Ok(TaskOutcome::Unrecognized);
                };
                let Some(todos) = todos.as_array() else { return Ok(TaskOutcome::Unrecognized) };
                let rows: Option<Vec<_>> = todos.iter().map(|todo| {
                    Some((todo["content"].as_str()?, todo_status(todo["status"].as_str()?)?))
                }).collect();
                let Some(rows) = rows else { return Ok(TaskOutcome::Unrecognized) };
                self.write_todos(w, root, &rows)?;
                return Ok(TaskOutcome::Todos(V::List(rows.into_iter().flat_map(|(text, state)| [text.into(), state.into()]).collect())));
            }
            TaskProjection::Create => {
                let created = if structured.is_null() {
                    text.strip_prefix("Task #").and_then(|s| s.split_once(" created successfully: "))
                } else {
                    let task = &structured["task"];
                    task["id"].as_str().zip(task["subject"].as_str())
                };
                let Some((id, subject)) = created.filter(|(id, subject)| {
                    !id.is_empty() && !id.contains(char::is_whitespace) && !subject.trim().is_empty()
                }) else {
                    return Ok(TaskOutcome::Unrecognized);
                };
                self.store_task(w, turn, id, subject, TodoState::Pending)?;
            }
            TaskProjection::List => {
                let Some(tasks) = listed_tasks(structured, text) else { return Ok(TaskOutcome::Unrecognized) };
                let listed: HashSet<_> = tasks.iter().map(|task| task.id).collect();
                if listed.len() != tasks.len() || tasks.iter().any(|task| {
                    task.id.is_empty() || task.id.contains(char::is_whitespace) || task.subject.trim().is_empty()
                }) {
                    return Ok(TaskOutcome::Unrecognized);
                }
                let missing: Vec<_> = self.tasks.iter().filter_map(|(id, rows)| {
                    let row = rows.last()?;
                    (row.state != TodoState::Cancelled && !listed.contains(id.as_str())).then(|| (id.clone(), row.subject.clone()))
                }).collect();
                for (id, subject) in missing {
                    self.store_task(w, turn, &id, &subject, TodoState::Cancelled)?;
                }
                for task in tasks {
                    self.store_task(w, turn, task.id, task.subject, task.state)?;
                }
            }
            TaskProjection::Update(input) => {
                let Some(id) = input["taskId"].as_str() else { return Ok(TaskOutcome::Unrecognized) };
                let outcome = update_outcome(id, &input, structured, text);
                if !matches!(outcome, TaskOutcome::Accepted) { return Ok(outcome); }
                let confirmed = |field| structured.get("updatedFields").is_none_or(|fields|
                    fields.as_array().is_some_and(|fields| fields.iter().any(|value| value.as_str() == Some(field))));
                let subject = input["subject"].as_str().filter(|_| confirmed("subject"));
                let state = if let Some(change) = structured.get("statusChange") {
                    let Some(state) = change["to"].as_str().and_then(task_status) else { return Ok(TaskOutcome::Unrecognized) };
                    Some(state)
                } else {
                    input["status"].as_str().filter(|_| confirmed("status")).and_then(task_status)
                };
                if let Some(row) = self.tasks.get(id).and_then(|rows| rows.last()).filter(|row| row.state != TodoState::Cancelled)
                    && (subject.is_some() || state.is_some()) {
                    let subject = subject.unwrap_or(&row.subject).to_owned();
                    self.store_task(w, turn, id, &subject, state.unwrap_or(row.state))?;
                }
            }
        }
        Ok(TaskOutcome::Accepted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Mapper;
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
        use omgui_bus::{Authorize, JournalOptions, NodeKey, SessionId, Store};
        use omgui_contracts::harness::{RewindBinding, RewindReceipt};
        use omgui_core::{Dom, Draft};
        use omgui_session::{library::Library, rewind};

        struct LocalOnly;
        impl Authorize for LocalOnly {
            fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> {
                omgui_util::error::fail(omgui_util::error::Errc::PermissionDenied, "local only")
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
}
