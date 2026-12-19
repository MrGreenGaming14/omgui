use super::*;

#[test]
fn delegation_limit_boundaries() {
    let check = |chain: &[&str], child, siblings, total| {
        check_delegation_limits(chain, child, siblings, total, 3, 8, 32)
            .map_err(|error| error.message)
    };
    assert_eq!(check(&["parent", "grandparent", "root"], "child", 7, 31), Ok(()));
    assert_eq!(check(&[], "child", 0, 0), Err("parent_not_active".into()));
    assert_eq!(check(&["parent", "root"], "root", 0, 0), Err("ancestor_loop".into()));
    assert_eq!(check(&["a", "b", "c", "d"], "child", 0, 0), Err("depth_exceeded".into()));
    assert_eq!(check(&["parent"], "child", 8, 31), Err("too_many_children".into()));
    assert_eq!(check(&["parent"], "child", 7, 32), Err("too_many_children".into()));
}

#[test]
fn canonical_access_names_round_trip() {
    for (level, name) in AccessLevel::ALL.into_iter().zip(["read-only", "ask", "edits", "full"]) {
        assert_eq!(level.as_str(), name);
        assert_eq!(AccessLevel::parse(name).unwrap(), level);
    }
}

#[test]
fn delegated_access_obeys_request_target_and_caller() {
    use AccessLevel::{Ask, Full, ReadOnly};
    let levels = AccessLevel::ALL;
    for (caller_index, caller) in levels.into_iter().enumerate() {
        for requested in std::iter::once(None).chain(levels.map(Some)) {
            let limit = requested.unwrap_or(caller);
            for mask in 0..(1 << levels.len()) {
                let target: Vec<_> = levels.into_iter().enumerate()
                    .filter_map(|(index, level)| (mask & (1 << index) != 0).then_some(level)).collect();
                let selected = caller.for_child(requested, &target);
                if limit > caller {
                    assert_eq!(selected.unwrap_err().message, "access_escalation_denied");
                } else {
                    let highest = (0..=caller_index).rev()
                        .find(|index| levels[*index] <= limit && (mask & (1 << index)) != 0);
                    match highest {
                        Some(index) => assert_eq!(selected.unwrap(), levels[index]),
                        None => assert_eq!(selected.unwrap_err().message, "target_access_unsupported"),
                    }
                }
            }
        }
    }
    assert!(!Ask.can_cancel([ReadOnly, Full]));
    assert!(Ask.can_cancel([ReadOnly, Ask]));
    assert_eq!(Full.for_child(None, &[Ask]).unwrap().for_child(None, &levels).unwrap(), Ask);
}
