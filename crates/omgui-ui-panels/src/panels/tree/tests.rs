use super::*;

fn info(id: &str, parent: Option<(&str, u64)>, turns: &[(u64, u64, &str)]) -> Info {
    let turns = turns.iter().map(|&(n, seq, l)| (NodeId(n), seq, l.to_owned())).collect();
    Info { id: id.into(), parent: parent.map(|(p, _)| p.into()), forked_at: parent.map(|(_, at)| at), title: String::new(), harness: None, delegated: false, turns }
}

fn outline(s: &State) -> Vec<String> {
    s.visible.iter().map(|&i| {
        let (depth, slot) = s.layout[i];
        let body = match slot {
            Slot::Session(x) => format!("S {}{}", s.family[x].id, if s.current == Some(x) { "*" } else if s.on_path[x] { "+" } else { "" }),
            Slot::ForkPoint { session, seq, turn } => format!("F {}", turn.map_or_else(|| format!("at #{seq}"), |t| s.family[session].turns[t].2.clone())),
            Slot::Turn { session, turn } => format!("T {}", s.family[session].turns[turn].2),
        };
        format!("{}{body}", "  ".repeat(usize::from(depth)))
    }).collect()
}

#[test]
fn delegated_children_appear_directly_under_the_parent_session() {
    let parent = info("parent", None, &[(10, 1, "first")]);
    let mut child = info("child", Some(("parent", 0)), &[]);
    child.delegated = true;
    let fork = info("fork", Some(("parent", 1)), &[]);
    let mut state = State::default();
    state.set_family(vec![parent, child, fork], "parent");
    assert_eq!(outline(&state), ["S parent*", "  S child", "  T first", "  F first", "    S fork"]);
}

#[test]
fn forks_hang_under_their_turns_and_cycles_become_roots() {
    let root = || info("root", None, &[(10, 1, "one"), (20, 5, "two"), (30, 9, "three")]);
    let cases: [(Vec<Info>, &str, &[&str]); 3] = [
        (vec![info("b", Some(("root", 9)), &[]), root(), info("x", Some(("root", 5)), &[])], "root", &["S root*", "  T one", "  T two", "  F two", "    S x", "  T three", "  F three", "    S b"]),
        (vec![info("root", None, &[(10, 4, "one")]), info("a", Some(("root", 2)), &[])], "root", &["S root*", "  F at #2", "    S a", "  T one"]),
        (vec![info("a", Some(("b", 1)), &[]), info("b", Some(("a", 1)), &[]), info("d", Some(("d", 1)), &[])], "x", &["S a", "S b", "S d"]),
    ];
    for (family, current, want) in cases {
        let mut s = State::default();
        s.set_family(family, current);
        assert_eq!(outline(&s), want);
    }
}
