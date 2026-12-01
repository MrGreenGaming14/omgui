use crate::schema::TEXT;
use crate::*;
use omgui_util::error::Errc;

const TURN: NodeId = NodeId(2);
const MSG: NodeId = NodeId(3);

fn seeded() -> Dom {
    let mut dom = Dom::new();
    let session = [(attr::ID, Value::from("s1")), (attr::HARNESS, Value::from("omp")), (attr::NODE, Value::from("k")), (attr::CREATED, Value::from(1i64))];
    dom.commit(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, session, ""), 1).unwrap();
    dom.commit(Draft::insert(NodeId(1), ElementKind::Turn, Attrs::new(), ""), 1).unwrap();
    dom.commit(Draft::insert(TURN, ElementKind::Message, [(attr::ROLE, Value::from(Role::User))], "hi"), 1).unwrap();
    dom
}

fn insert_at(parent: NodeId, index: u32, kind: ElementKind, attrs: Attrs) -> Draft {
    Draft::Insert { parent, index: Some(index), kind, attrs, text: String::new() }
}

#[test]
fn apply_cases() {
    #[rustfmt::skip]
    let cases: &[(&str, fn(&Dom) -> Patch, Option<Errc>)] = &[
        ("append", |d| d.prepare(Draft::append(MSG, " there"), 0), None),
        ("set text", |d| d.prepare(Draft::set_text(MSG, "new"), 0), None),
        ("clear text", |d| d.prepare(Draft::clear(MSG, TEXT), 0), None),
        ("insert at 0", |d| d.prepare(insert_at(TURN, 0, ElementKind::Message, [(attr::ROLE, Value::from(Role::System))].into_attrs()), 0), None),
        ("x- attribute", |d| d.prepare(Draft::set(MSG, "x-uuid", "abc"), 0), None),
        ("ext keeps any attr", |d| d.prepare(Draft::insert(MSG, ElementKind::Ext, [(attr::HARNESS, Value::from("c")), ("any", Value::from(vec![1u8]))], "{}"), 0), None),
        ("remove subtree", |d| d.prepare(Draft::remove(TURN), 0), None),
        ("index past end", |d| d.prepare(insert_at(TURN, 9, ElementKind::Message, [(attr::ROLE, Value::from(Role::User))].into_attrs()), 0), Some(Errc::InvalidArgument)),
        ("seq gap", |d| Patch { seq: d.seq() + 2, node: TURN, ts: 0, op: Op::Remove }, Some(Errc::Conflict)),
        ("missing node", |d| d.prepare(Draft::append(NodeId(99), "x"), 0), Some(Errc::NotFound)),
        ("second root", |d| d.prepare(Draft::insert(NodeId::DOCUMENT, ElementKind::Session, Attrs::new(), ""), 0), Some(Errc::AlreadyExists)),
        ("id reused", |d| Patch { node: MSG, ..d.prepare(Draft::insert(TURN, ElementKind::Todo, Attrs::new(), ""), 0) }, Some(Errc::Conflict)),
        ("bad parent", |d| d.prepare(Draft::insert(NodeId(1), ElementKind::Input, Attrs::new(), ""), 0), Some(Errc::InvalidArgument)),
        ("missing required", |d| d.prepare(Draft::insert(TURN, ElementKind::Message, Attrs::new(), ""), 0), Some(Errc::InvalidArgument)),
        ("bad enum", |d| d.prepare(Draft::set(MSG, attr::ROLE, "robot"), 0), Some(Errc::InvalidArgument)),
        ("bad type", |d| d.prepare(Draft::set(TURN, attr::STARTED, "yesterday"), 0), Some(Errc::InvalidArgument)),
        ("unknown attr", |d| d.prepare(Draft::set(TURN, "colour", "red"), 0), Some(Errc::InvalidArgument)),
        ("clear required", |d| d.prepare(Draft::clear(MSG, attr::ROLE), 0), Some(Errc::InvalidArgument)),
        ("text takes a string", |d| d.prepare(Draft::set(MSG, TEXT, 1i64), 0), Some(Errc::InvalidArgument)),
    ];
    for (name, patch, expected) in cases {
        let mut dom = seeded();
        let before = dom.clone();
        let patch = patch(&dom);
        let checked = dom.check(&patch);
        let applied = dom.apply(&patch);
        assert_eq!(checked, applied, "{name}");
        match (expected, applied) {
            (None, Ok(())) => assert_eq!(dom.seq(), before.seq() + 1, "{name}"),
            (Some(want), Err(e)) => {
                assert_eq!(e.code, *want, "{name}: {e}");
                assert_eq!(dom, before, "{name}: a rejected patch changed the DOM");
            }
            (want, got) => panic!("{name}: expected {want:?}, got {got:?}"),
        }
    }
    let mut dom = seeded();
    dom.commit(Draft::remove(TURN), 0).unwrap();
    assert_eq!((dom.len(), dom.contains(MSG)), (1, false));
    assert!(dom.prepare(Draft::insert(NodeId(1), ElementKind::Turn, Attrs::new(), ""), 0).node > MSG);
}

#[test]
fn from_parts_and_memory_sink_round_trip() {
    let dom = seeded();
    let nodes: Vec<Node> = dom.iter().cloned().collect();
    assert_eq!(Dom::from_parts(nodes.clone(), dom.next_id(), dom.seq()).unwrap(), dom);
    assert_eq!(Dom::from_parts(nodes.clone(), MSG, 0).unwrap_err().code, Errc::Corrupt);
    let mut detached = nodes.clone();
    detached[1].children.clear();
    assert_eq!(Dom::from_parts(detached, dom.next_id(), 0).unwrap_err().code, Errc::Corrupt);

    let sink = MemorySink::new();
    let w = DomWriter::new(&sink).at(7);
    let s = w.insert(NodeId::DOCUMENT, ElementKind::Session, [(attr::ID, Value::from("s")), (attr::HARNESS, Value::from("h")), (attr::NODE, Value::from("k")), (attr::CREATED, Value::from(1i64))], "");
    let turn = w.insert(s.unwrap(), ElementKind::Turn, [(attr::STATUS, Value::from(TurnStatus::Running))], "").unwrap();
    w.close(turn, TurnStatus::Done).unwrap();
    assert!(w.append(NodeId(77), "x").is_err());
    let mut replayed = Dom::new();
    sink.patches().iter().for_each(|p| replayed.apply(p).unwrap());
    assert_eq!(replayed, sink.dom());
    assert_eq!(sink.dom().get(turn).unwrap().int_attr(attr::ENDED), Some(7));
}

#[test]
fn xml_golden() {
    let sink = MemorySink::from_dom(seeded());
    let w = DomWriter::new(&sink);
    let call = w.insert(TURN, ElementKind::Call, [(attr::TOOL, Value::from("bash")), ("x-n", Value::from(1.0))], "").unwrap();
    let d = w.insert(call, ElementKind::Decision, [(attr::KIND, Value::from(DecisionKind::Question))], "").unwrap();
    w.set(d, attr::OPTIONS, vec!["Yes".to_owned(), "It's \\ fine".to_owned()]).unwrap();
    let raw = [(attr::HARNESS, Value::from("c")), ("raw", Value::from(b"\x00\xffhi".to_vec())), ("weird name", Value::from("a")), ("_xA", Value::from("b")), ("x-l", Value::from(vec![Value::Int(1), Value::Bytes(vec![1, 2])]))];
    w.insert(NodeId(1), ElementKind::Ext, raw, "a < b && \"d\"\r").unwrap();
    let expected = r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- omgui session dom: schema 1, seq 7, next nid 7 -->
<session nid="1" created.int="1" harness="omp" id="s1" node="k">
  <turn nid="2">
    <message nid="3" role="user">hi</message>
    <call nid="4" tool="bash" x-n.float="1.0">
      <decision nid="5" kind="question" options.list="['Yes', 'It\'s \\ fine']"/>
    </call>
  </turn>
  <ext nid="6" _x005F_xA="b" harness="c" raw.bytes="AP9oaQ==" weird_x0020_name="a" x-l.list="[1, bytes(AQI=)]">a &lt; b &amp;&amp; "d"&#x0D;</ext>
</session>
"#;
    assert_eq!(xml::to_string(&sink.dom()), expected);
}
