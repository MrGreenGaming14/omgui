use super::*;
use omgui_core::{DomWriter, MemorySink, Value};

fn advertised(harness: &str) -> Dom {
    let sink = MemorySink::new();
    let writer = DomWriter::new(&sink);
    let root = writer.insert(NodeId::DOCUMENT, ElementKind::Session, [
        (attr::ID, Value::from("s1")), (attr::HARNESS, Value::from(harness)),
        (attr::NODE, Value::from("n1")), (attr::CREATED, Value::from(1i64)),
        (attr::SCHEMA, Value::from(omgui_core::SCHEMA_VERSION as i64)),
    ], "").unwrap();
    let raw = r#"{"commands":[
            {"name":"frobnicate","aliases":["frob"],"description":"Does a thing"},
            {"name":"skill:docs/write","description":"Writes"}
        ]}"#;
    writer.ext(root, harness, COMMANDS_EXT, raw).unwrap();
    sink.dom()
}

#[test]
fn only_an_omp_command_list_is_advertised_in_the_popup() {
    let omp = advertised(omgui_harness::omp::HARNESS);
    assert_eq!(harness_commands(&omp), vec![("frobnicate".to_owned(), "omp: Does a thing".to_owned()), ("skill:docs/write".to_owned(), "omp: Writes".to_owned())]);
    assert!(harness_commands(&advertised("acp")).is_empty());
}

#[test]
fn native_commands_match_advertised_names_aliases_and_namespaced_skills() {
    let omp = advertised(omgui_harness::omp::HARNESS);
    for text in ["/frobnicate a b", "/frob a b", "/skill:docs/write now"] {
        assert!(native_command(&omp, text), "{text}");
    }
    for text in ["/tmp/x y", "/frobnicatex", "frobnicate", "/"] {
        assert!(!native_command(&omp, text), "{text}");
    }
    assert!(!native_command(&advertised("acp"), "/frobnicate"));
    assert_eq!(native_command_names(&omp), vec!["frobnicate", "frob", "skill:docs/write"]);
}
