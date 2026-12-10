use super::*;
use omgui_core::{DomWriter, ElementKind, MemorySink, attr};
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
