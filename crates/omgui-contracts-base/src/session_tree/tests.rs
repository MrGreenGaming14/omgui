use super::*;

fn info(id: &str, parent: Option<(&str, u64)>, turns: &[(u64, u64, &str)]) -> TreeSessionInfo {
    TreeSessionInfo {
        id: id.into(),
        parent: parent.map(|(p, _)| p.into()),
        forked_at: parent.map(|(_, at)| at),
        title: String::new(),
        harness: None,
        delegated: false,
        turns: turns
            .iter()
            .map(|&(node_id, seq, prompt)| TreeTurn {
                node_id,
                seq,
                prompt: prompt.to_owned(),
            })
            .collect(),
    }
}

fn outline(tree: &TreeLayout) -> Vec<String> {
    tree.layout
        .iter()
        .map(|&(depth, slot)| {
            let body = match slot {
                TreeSlot::Session(x) => format!(
                    "S {}{}",
                    tree.family[x].id,
                    if tree.current == Some(x) {
                        "*"
                    } else if tree.on_path[x] {
                        "+"
                    } else {
                        ""
                    }
                ),
                TreeSlot::ForkPoint { session, seq, turn } => format!(
                    "F {}",
                    turn.map_or_else(
                        || format!("at #{seq}"),
                        |t| tree.family[session].turns[t].prompt.clone()
                    )
                ),
                TreeSlot::Turn { session, turn } => {
                    format!("T {}", tree.family[session].turns[turn].prompt)
                }
            };
            format!("{}{body}", "  ".repeat(usize::from(depth)))
        })
        .collect()
}

#[test]
fn delegated_children_appear_directly_under_the_parent_session() {
    let parent = info("parent", None, &[(10, 1, "first")]);
    let mut child = info("child", Some(("parent", 0)), &[]);
    child.delegated = true;
    let fork = info("fork", Some(("parent", 1)), &[]);
    let tree = build_tree_layout(vec![parent, child, fork], "parent");
    assert_eq!(
        outline(&tree),
        ["S parent*", "  S child", "  T first", "  F first", "    S fork"]
    );
}

#[test]
fn forks_hang_under_their_turns_and_cycles_become_roots() {
    let root = || info("root", None, &[(10, 1, "one"), (20, 5, "two"), (30, 9, "three")]);
    let cases: [(Vec<TreeSessionInfo>, &str, &[&str]); 3] = [
        (
            vec![info("b", Some(("root", 9)), &[]), root(), info("x", Some(("root", 5)), &[])],
            "root",
            &["S root*", "  T one", "  T two", "  F two", "    S x", "  T three", "  F three", "    S b"],
        ),
        (
            vec![info("root", None, &[(10, 4, "one")]), info("a", Some(("root", 2)), &[])],
            "root",
            &["S root*", "  F at #2", "    S a", "  T one"],
        ),
        (
            vec![
                info("a", Some(("b", 1)), &[]),
                info("b", Some(("a", 1)), &[]),
                info("d", Some(("d", 1)), &[]),
            ],
            "x",
            &["S a", "S b", "S d"],
        ),
    ];
    for (family, current, want) in cases {
        let tree = build_tree_layout(family, current);
        assert_eq!(outline(&tree), want);
    }
}

#[test]
fn collect_family_ids_breaks_cycles_and_marks_parents() {
    let links = HashMap::from([
        ("root", (None, None)),
        ("child", (Some("root"), Some(5))),
        ("grandchild", (Some("child"), Some(8))),
        ("other", (None, None)),
    ]);
    let (mut family, parents) = collect_family_ids(&links, "grandchild");
    family.sort();
    assert_eq!(family, ["child", "grandchild", "root"]);
    assert!(parents.contains("root"));
    assert!(parents.contains("child"));
    assert!(!parents.contains("grandchild"));
    assert!(!family.contains(&"other".to_owned()));

    let cycle = HashMap::from([("a", (Some("b"), None)), ("b", (Some("a"), None))]);
    let (mut cyc_family, _) = collect_family_ids(&cycle, "a");
    cyc_family.sort();
    assert_eq!(cyc_family, ["a", "b"]);
}

#[test]
fn project_session_tree_marks_current_path_and_turn_ids() {
    let parent = TreeSessionInfo {
        id: "root".into(),
        parent: None,
        forked_at: None,
        title: "Main chat".into(),
        harness: Some("omp".into()),
        delegated: false,
        turns: vec![TreeTurn { node_id: 10, seq: 1, prompt: "hello".into() }],
    };
    let child = TreeSessionInfo {
        id: "fork".into(),
        parent: Some("root".into()),
        forked_at: Some(1),
        title: "Forked".into(),
        harness: Some("omp".into()),
        delegated: false,
        turns: vec![TreeTurn { node_id: 20, seq: 2, prompt: "branch".into() }],
    };
    let snap = project_session_tree(vec![parent, child], "fork", |id| id.to_owned());
    assert_eq!(snap.current_id, "fork");
    assert_eq!(snap.rows.len(), 4);
    assert!(snap.rows[0].on_path && !snap.rows[0].is_current && snap.rows[0].has_children);
    assert_eq!(snap.rows[1].kind, SessionTreeRowKind::ForkPoint);
    assert!(snap.rows[2].is_current && snap.rows[2].on_path);
    assert_eq!(snap.rows[3].kind, SessionTreeRowKind::Turn);
    assert_eq!(snap.rows[3].turn_node_id, Some(20));
}
