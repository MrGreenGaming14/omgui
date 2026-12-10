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
#[path = "tasks_tests.rs"]
mod tests;
