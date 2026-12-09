use super::*;

fn system(reduced: bool) { update(|state| state.system = Some(reduced)) }

#[test]
fn follows_the_system_until_a_preference_overrides_it() {
    set_preference(None);
    system(false);
    assert!(!reduced());
    system(true);
    assert!(reduced(), "the cached OS setting applies on System");
    set_preference(Some(false));
    assert!(!reduced(), "Off beats a reducing OS");
    system(false);
    set_preference(Some(true));
    assert!(reduced(), "On beats an animating OS");
    set_preference(None);
    assert!(!reduced(), "System follows the OS again");
}

#[test]
fn the_system_value_is_cached_until_refreshed() {
    set_preference(None);
    system(true);
    assert!(reduced());
    refresh_system();
    assert!(!reduced(), "a refresh re-reads the OS (tests read `false`)");
}
