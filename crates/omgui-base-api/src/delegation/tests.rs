use super::*;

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
