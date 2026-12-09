use iced::Task;
use omgui_bus::SessionId;
use omgui_core::{Dom, ElementKind, NodeId, attr};

use omgui_ui_core::app::{App, Message};

/// What a branch spawned from: a tree fork reveals the session tab, a compaction replaces its source.
pub enum Branching { Tree, Compacts(SessionId) }

pub fn fork_at(app: &mut App, id: &str, turn: NodeId) -> Task<Message> { let f = crate::hooks::lifecycle(app).fork_at; f(app, id, turn) }

fn turn_of(dom: &Dom, node: NodeId) -> Option<NodeId> {
    std::iter::once(node).chain(dom.ancestors(node).map(|n| n.id)).find(|n| dom.get(*n).is_some_and(|n| n.kind == ElementKind::Turn))
}

#[doc(hidden)]
pub fn target_user(dom: &Dom, node: NodeId) -> Option<&omgui_core::Node> {
    let is_user = |n: &&omgui_core::Node| n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some("user");
    dom.get(node).filter(is_user).or_else(|| dom.descendants(turn_of(dom, node)?).find(is_user))
}

pub fn user_msg_pos(dom: &Dom, node: NodeId) -> Option<(usize, String)> {
    let target = target_user(dom, node)?.id;
    let root = dom.root()?;
    dom.descendants(root.id)
        .filter(|n| n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some("user"))
        .enumerate().find(|(_, n)| n.id == target).map(|(i, n)| (i, n.text.clone()))
}

#[cfg(test)]
mod tests;
