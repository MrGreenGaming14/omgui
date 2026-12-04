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
mod tests {
    use super::*;
    use omgui_core::{DomWriter, MemorySink};
    use omgui_session::rewind::truncate_from;

    #[test]
    fn rewind_selects_the_user_message_and_its_suffix() {
        let sink = MemorySink::new();
        let w = DomWriter::new(&sink);
        let root = w.insert(NodeId(0), ElementKind::Session, vec![(attr::ID, omgui_core::Value::from("s1")), (attr::HARNESS, omgui_core::Value::from("omp")), (attr::NODE, omgui_core::Value::from("n1")), (attr::CREATED, omgui_core::Value::from(1i64)), (attr::SCHEMA, omgui_core::Value::from(omgui_core::SCHEMA_VERSION as i64))], "").unwrap();
        let t1 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let _m1 = w.insert(t1, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user"))], "first").unwrap();
        let t2 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let m2a = w.insert(t2, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user"))], "second").unwrap();
        let m2b = w.insert(t2, ElementKind::Message, vec![(attr::ROLE, omgui_core::Value::from("user"))], "steer").unwrap();
        let c2 = w.insert(root, ElementKind::Compaction, [] as [(&str, &str); 0], "summary").unwrap();
        let t3 = w.insert(root, ElementKind::Turn, [] as [(&str, &str); 0], "").unwrap();
        let dom = sink.dom();
        assert_eq!(user_msg_pos(&dom, t1), Some((0, "first".to_owned())));
        assert_eq!(user_msg_pos(&dom, m2a), Some((1, "second".to_owned())));
        assert_eq!(user_msg_pos(&dom, m2b), Some((2, "steer".to_owned())));
        assert_eq!(truncate_from(&dom, m2a), vec![t2, c2, t3]);
        assert_eq!(truncate_from(&dom, m2b), vec![m2b, c2, t3]);
        assert_eq!(truncate_from(&dom, t1), vec![t1, t2, c2, t3]);
    }
}
