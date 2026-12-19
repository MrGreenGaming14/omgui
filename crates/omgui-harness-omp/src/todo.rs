use omgui_harness_api::OmpRewindTodo;
use omgui_journal::todo::omp_root_todos;
use omgui_core_api::writer::DomWriter;
use omgui_core_api::{Dom, ElementKind, TodoState, Value, attr};
use omgui_core_api::NodeId;
use omgui_util_api::error::Result;
use serde_json::{Map, Value as Json};

pub(super) fn phases(value: &Json) -> Option<Vec<OmpRewindTodo>> {
    let mut rows = Vec::new();
    for phase in value.as_array()? {
        let name = phase["name"].as_str()?;
        for task in phase["tasks"].as_array()? {
            let text = task["content"].as_str()?;
            let state = match task["status"].as_str()? {
                "pending" => TodoState::Pending,
                "in_progress" => TodoState::InProgress,
                "blocked" => TodoState::Blocked,
                "completed" => TodoState::Done,
                "abandoned" => TodoState::Cancelled,
                _ => return None,
            };
            rows.push(OmpRewindTodo(text.to_owned(), state, Some(name.to_owned())));
        }
    }
    Some(rows)
}

pub(super) fn tool_snapshot(result: &Json, is_error: bool) -> Option<Vec<OmpRewindTodo>> {
    if is_error || result["isError"] == true || result["details"]["op"] == "view" {
        return None;
    }
    phases(&result["details"]["phases"])
}

pub(super) fn entry_snapshot(entry: &Map<String, Json>) -> Option<Vec<OmpRewindTodo>> {
    match entry.get("type")?.as_str()? {
        "custom" if entry.get("customType")?.as_str()? == "user_todo_edit" => phases(&entry.get("data")?["phases"]),
        "message" => {
            let message = entry.get("message")?;
            if message["role"] != "toolResult" || message["toolName"] != "todo" {
                return None;
            }
            tool_snapshot(message, false)
        }
        _ => None,
    }
}

pub(super) fn matches_projection(dom: &Dom, rows: &[OmpRewindTodo]) -> bool {
    let mut nodes = omp_root_todos(dom);
    rows.iter().all(|OmpRewindTodo(text, state, phase)| {
        nodes.next().is_some_and(|node| {
            node.text == *text && node.str_attr(attr::STATE) == Some(state.as_str()) && node.str_attr(attr::PHASE) == phase.as_deref()
        })
    }) && nodes.next().is_none()
}

#[derive(Debug)]
struct CurrentTodo {
    node: NodeId,
    canonical: bool,
    text: String,
    state: Option<TodoState>,
    phase: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct CurrentTodos(Vec<CurrentTodo>);

impl CurrentTodos {
    pub(super) fn adopt(dom: &Dom) -> Self {
        Self(omp_root_todos(dom).enumerate().map(|(i, node)| CurrentTodo {
            node: node.id,
            canonical: node.str_attr(attr::ORIGIN) == Some("harness") && node.str_attr(attr::ID) == Some(i.to_string().as_str()),
            text: node.text.clone(),
            state: node.str_attr(attr::STATE).and_then(TodoState::parse),
            phase: node.str_attr(attr::PHASE).map(str::to_owned),
        }).collect())
    }

    pub(super) fn replace(&mut self, w: &DomWriter, root: NodeId, rows: Vec<OmpRewindTodo>) -> Result<()> {
        while self.0.len() > rows.len() {
            w.remove(self.0.last().expect("surplus todo").node)?;
            self.0.pop();
        }
        for (i, OmpRewindTodo(text, state, phase)) in rows.into_iter().enumerate() {
            if let Some(row) = self.0.get_mut(i) {
                if !row.canonical {
                    w.set(row.node, attr::ID, i.to_string())?;
                    w.set(row.node, attr::ORIGIN, "harness")?;
                    row.canonical = true;
                }
                if row.text != text {
                    w.set_text(row.node, text.as_str())?;
                    row.text = text;
                }
                if row.state != Some(state) {
                    w.set(row.node, attr::STATE, state)?;
                    row.state = Some(state);
                }
                if row.phase != phase {
                    match phase.as_deref() {
                        Some(phase) => w.set(row.node, attr::PHASE, phase)?,
                        None => w.clear(row.node, attr::PHASE)?,
                    }
                    row.phase = phase;
                }
            } else {
                let mut attrs: Vec<(&str, Value)> = vec![(attr::ID, i.to_string().into()), (attr::ORIGIN, "harness".into()), (attr::STATE, state.into())];
                attrs.extend(phase.as_deref().map(|name| (attr::PHASE, name.into())));
                let node = w.insert(root, ElementKind::Todo, attrs, text.as_str())?;
                self.0.push(CurrentTodo { node, canonical: true, text, state: Some(state), phase });
            }
        }
        Ok(())
    }
}
