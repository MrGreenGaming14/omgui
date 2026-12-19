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
