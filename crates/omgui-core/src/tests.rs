use omgui_core_api::writer::DomWriter;
use omgui_journal::todo::current_todos;
use crate::*;
use omgui_core_api::{schema::TEXT, *};
use omgui_util_api::error::Errc;

const TURN: NodeId = NodeId(2);
const MSG: NodeId = NodeId(3);

fn seeded() -> Dom {
    let mut dom = Dom::new();
    let session = [(attr::ID, Value::from("s1")), (attr::HARNESS, Value::from("omp")), (attr::NODE, Value::from("k")), (attr::CREATED, Value::from(1i64))];
    dom.commit(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, session, ""), 1).unwrap();
    dom.commit(Draft::insert(NodeId(1), ElementKind::Turn, Attrs::new(), ""), 1).unwrap();
    dom.commit(Draft::insert(TURN, ElementKind::Message, [(attr::ROLE, Value::from(Role::User))], "hi"), 1).unwrap();
    dom
}

fn insert_at(parent: NodeId, index: u32, kind: ElementKind, attrs: Attrs) -> Draft {
    Draft::Insert { parent, index: Some(index), kind, attrs, text: String::new() }
}

#[test]
fn waiting_decisions_keep_document_order_on_reopen_replay_and_subtree_removal() {
    let mut dom = seeded();
    let mut replica = dom.clone();
    let mut apply = |dom: &mut Dom, draft| {
        let patch = dom.commit(draft, 10).unwrap();
        replica.apply(&patch).unwrap();
        assert_eq!(&replica, dom);
        let restored = Dom::from_parts(dom.iter().cloned(), dom.next_id(), dom.seq()).unwrap();
        assert_eq!(&restored, dom);
        patch.node
    };
    let attrs = || [(attr::KIND.to_owned(), Value::from("question")), (attr::STATUS.to_owned(), Value::from("waiting"))].into_iter().collect::<Attrs>();
    let root = NodeId(1);
    let last = apply(&mut dom, Draft::insert(root, ElementKind::Decision, attrs(), ""));
    let call = apply(&mut dom, Draft::insert(TURN, ElementKind::Call, [(attr::TOOL, "ask")], ""));
    let nested = apply(&mut dom, Draft::insert(call, ElementKind::Decision, attrs(), ""));
    let first = apply(&mut dom, insert_at(root, 0, ElementKind::Decision, attrs()));
    let ids = |dom: &Dom| dom.waiting_decisions().map(|node| node.id).collect::<Vec<_>>();
    assert_eq!(ids(&dom), [first, nested, last]);
    apply(&mut dom, Draft::clear(nested, attr::STATUS));
    assert_eq!(ids(&dom), [first, last]);
    apply(&mut dom, Draft::set(nested, attr::STATUS, "waiting"));
    apply(&mut dom, Draft::set(nested, attr::STATUS, "waiting"));
    assert_eq!(ids(&dom), [first, nested, last]);
    apply(&mut dom, Draft::remove(TURN));
    assert_eq!(ids(&dom), [first, last]);
    apply(&mut dom, Draft::remove(root));
    assert!(ids(&dom).is_empty());
}

#[test]
fn open_turns_and_root_shells_are_independent_and_counted() {
    let mut dom = seeded();
    let root = NodeId(1);
    let shell = |parent| Draft::insert(parent, ElementKind::Job, [(attr::KIND, "shell"), (attr::STATUS, "running")], "");
    dom.commit(shell(TURN), 1).unwrap();
    assert!(!dom.has_running_shell());
    let a = dom.commit(shell(root), 2).unwrap().node;
    let b = dom.commit(shell(root), 3).unwrap().node;
    dom.commit(Draft::set(TURN, attr::STATUS, "waiting"), 4).unwrap();
    let turn = dom.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, "running")], ""), 5).unwrap().node;
    dom.commit(Draft::set(a, attr::KIND, "subagent"), 6).unwrap();
    dom.commit(Draft::set(turn, attr::STATUS, "done"), 7).unwrap();
    assert!(dom.has_open_turn() && dom.has_running_shell());
    let mut restored = Dom::from_parts(dom.iter().cloned(), dom.next_id(), dom.seq()).unwrap();
    assert_eq!(restored, dom);
    restored.commit(Draft::clear(b, attr::STATUS), 8).unwrap();
    assert!(restored.has_open_turn() && !restored.has_running_shell());
    restored.commit(Draft::set(a, attr::KIND, "shell"), 9).unwrap();
    restored.commit(Draft::remove(TURN), 10).unwrap();
    assert!(!restored.has_open_turn() && restored.has_running_shell());
    restored.commit(Draft::remove(root), 11).unwrap();
    assert!(!restored.has_running_shell());
}

fn current_todo_texts(dom: &Dom) -> Vec<&str> {
    current_todos(dom).into_iter().map(|node| node.text.as_str()).collect()
}

#[test]
fn current_todos_preserve_dom_order_and_leave_other_root_rows_inline() {
    let mut dom = seeded();
    let root = NodeId(1);
    dom.commit(Draft::insert(root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Write and review a plan"), 0).unwrap();
    dom.commit(Draft::insert(root, ElementKind::Todo, [(attr::ID, "9"), (attr::ORIGIN, "app")], "Not owned"), 0).unwrap();
    dom.commit(Draft::insert(root, ElementKind::Todo, [(attr::ID, "0")], "Legacy OMP"), 0).unwrap();
    dom.commit(Draft::insert(root, ElementKind::Todo, [(attr::ID, "1"), (attr::TODO_SERIES, "historical")], "Not a legacy OMP row"), 0).unwrap();
    dom.commit(Draft::insert(TURN, ElementKind::Todo, [(attr::ID, "1")], "Turn history"), 0).unwrap();
    dom.commit(Draft::Insert {
        parent: root,
        index: Some(0),
        kind: ElementKind::Todo,
        attrs: [(attr::ORIGIN, "harness"), (attr::STATE, TodoState::Blocked.as_str())].into_attrs(),
        text: "Blocked".into(),
    }, 0).unwrap();
    assert_eq!(current_todo_texts(&dom), ["Blocked", "Legacy OMP"]);
    dom.commit(Draft::set(root, attr::HARNESS, "codex"), 0).unwrap();
    assert_eq!(current_todo_texts(&dom), ["Blocked"]);
}

#[test]
fn current_todos_keep_terminal_task_revisions_and_restore_the_predecessor() {
    let mut dom = seeded();
    let root = NodeId(1);
    dom.commit(Draft::set(root, attr::HARNESS, "claude-code"), 0).unwrap();
    dom.commit(Draft::insert(TURN, ElementKind::Todo, [(attr::TODO_SERIES, "task-a")], "Original"), 0).unwrap();
    dom.commit(Draft::insert(TURN, ElementKind::Todo, Attrs::new(), "Ambiguous old TodoWrite"), 0).unwrap();
    dom.commit(Draft::insert(root, ElementKind::Todo, [(attr::ORIGIN, "harness")], "TodoWrite"), 0).unwrap();
    let turn = dom.commit(Draft::insert(root, ElementKind::Turn, Attrs::new(), ""), 0).unwrap().node;
    dom.commit(Draft::insert(turn, ElementKind::Todo, [(attr::TODO_SERIES, "task-b")], "Second task"), 0).unwrap();
    dom.commit(Draft::insert(turn, ElementKind::Todo, [(attr::TODO_SERIES, "task-a"), (attr::STATE, "done")], "Revised"), 0).unwrap();
    assert_eq!(current_todo_texts(&dom), ["TodoWrite", "Second task", "Revised"]);
    dom.commit(Draft::remove(turn), 0).unwrap();
    assert_eq!(current_todo_texts(&dom), ["Original", "TodoWrite"]);
}

#[test]
fn current_todos_recognize_legacy_adapter_markers_only_on_the_matching_harness() {
    let mut dom = seeded();
    let root = NodeId(1);
    for (harness, marker, value) in [
        ("omp2", "x-omp2-handle", Value::Int(5)),
        ("acp", "x-acp-priority", Value::from("medium")),
        ("opencode", "x-status", Value::from("paused")),
        ("opencode", "x-priority", Value::from("low")),
    ] {
        dom.commit(Draft::insert(root, ElementKind::Todo, [(marker, value)], harness), 0).unwrap();
    }
    for (harness, expected) in [("omp2", 1), ("acp", 1), ("opencode", 2), ("codex", 0)] {
        dom.commit(Draft::set(root, attr::HARNESS, harness), 0).unwrap();
        assert_eq!(current_todo_texts(&dom), vec![harness; expected]);
    }
}

#[test]
fn apply_cases() {
    type Prepare = fn(&Dom) -> Patch;
    #[rustfmt::skip]
    let cases: &[(&str, Prepare, Option<Errc>)] = &[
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
        ("second root", |d| d.prepare(Draft::insert(omgui_core_api::DOCUMENT, ElementKind::Session, Attrs::new(), ""), 0), Some(Errc::AlreadyExists)),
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
    let s = w.insert(omgui_core_api::DOCUMENT, ElementKind::Session, [(attr::ID, Value::from("s")), (attr::HARNESS, Value::from("h")), (attr::NODE, Value::from("k")), (attr::CREATED, Value::from(1i64))], "");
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
