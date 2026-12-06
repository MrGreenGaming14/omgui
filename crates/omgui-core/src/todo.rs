use crate::{Dom, ElementKind as K, Node, attr};
use std::collections::HashMap;

/// Whether a todo directly under the session root belongs to its harness.
pub fn is_harness_root_todo(root: &Node, node: &Node) -> bool {
    if root.kind != K::Session || node.parent != root.id || node.kind != K::Todo {
        return false;
    }
    if let Some(origin) = node.attr(attr::ORIGIN) {
        return origin.as_str() == Some("harness");
    }
    // Only adopt older rows with an adapter-specific marker. In particular, an
    // anonymous root todo could be an application's plan-mode step.
    match root.str_attr(attr::HARNESS) {
        Some("omp") => node.attr(attr::TODO_SERIES).is_none()
            && node.str_attr(attr::ID).is_some_and(|id| id.parse::<usize>().is_ok()),
        Some("omp2") => node.int_attr("x-omp2-handle").is_some_and(|handle| handle >= 0),
        Some("acp") => node.str_attr("x-acp-priority").is_some(),
        Some("opencode") => node.str_attr("x-priority").is_some() || node.str_attr("x-status").is_some(),
        _ => false,
    }
}

/// Harness-owned root todos and the latest row of each Claude Task series, in DOM order.
/// This includes terminal rows; unmarked legacy Claude TodoWrite rows remain turn history.
pub fn current_todos(dom: &Dom) -> Vec<&Node> {
    let Some(root) = dom.root() else { return Vec::new() };
    let claude = root.str_attr(attr::HARNESS) == Some("claude-code");
    let mut todos = Vec::new();
    for node in dom.children(root.id) {
        if is_harness_root_todo(root, node) {
            todos.push(node);
        } else if claude && node.kind == K::Turn {
            todos.extend(dom.children_of_kind(node.id, K::Todo).filter(|node| node.str_attr(attr::TODO_SERIES).is_some()));
        }
    }
    if claude {
        retain_latest_series(&mut todos, |node| {
            if node.parent == root.id { None } else { node.str_attr(attr::TODO_SERIES) }
        });
    }
    todos
}

/// Todo rows for consumers that also need historical and application todos, in DOM order.
/// Explicit series collapse to their latest row; todos without a series are independent.
pub fn latest_todos(dom: &Dom) -> Vec<&Node> {
    let mut todos = dom.iter().filter(|node| node.kind == K::Todo).collect();
    retain_latest_series(&mut todos, |node| node.str_attr(attr::TODO_SERIES));
    todos
}

fn retain_latest_series<'a>(todos: &mut Vec<&'a Node>, series_of: impl Fn(&'a Node) -> Option<&'a str>) {
    let latest: HashMap<_, _> = todos.iter().filter_map(|&node| Some((series_of(node)?, node.id))).collect();
    if !latest.is_empty() {
        todos.retain(|node| series_of(node).is_none_or(|series| latest.get(series) == Some(&node.id)));
    }
}
