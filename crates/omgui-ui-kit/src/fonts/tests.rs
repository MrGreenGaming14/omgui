use super::*;

#[test]
fn load_counter_saturates() {
    assert!(!loading());
    end_load();
    assert!(!loading());
    begin_load();
    begin_load();
    assert!(loading());
    end_load();
    assert!(loading());
    end_load();
    assert!(!loading());
}

#[test]
fn families_are_sorted_and_deduplicated() {
    let f = families();
    let mut sorted = f.clone();
    sorted.sort();
    assert_eq!(f, sorted);
    let mut unique = f.clone();
    unique.dedup();
    assert_eq!(f, unique);
}
