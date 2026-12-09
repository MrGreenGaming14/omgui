use super::create_profile;

#[test]
fn first_launch_creates_independent_profiles_under_the_configured_root() {
    let state = tempfile::tempdir().unwrap();
    let root = state.path().join("surfaces").join("browser");
    let first = create_profile(Some(&root)).unwrap();
    let second = create_profile(Some(&root)).unwrap();
    assert_eq!(first.path().parent(), Some(root.as_path()));
    assert_eq!(second.path().parent(), Some(root.as_path()));
    assert_ne!(first.path(), second.path());
    drop(first);
    assert!(second.path().is_dir());
    drop(second);
    assert_eq!(root.read_dir().unwrap().count(), 0);
}

#[test]
fn a_file_at_the_configured_profile_root_returns_an_error() {
    let state = tempfile::tempdir().unwrap();
    let root = state.path().join("browser");
    std::fs::write(&root, b"existing file").unwrap();
    assert!(create_profile(Some(&root)).is_err());
    assert_eq!(std::fs::read(root).unwrap(), b"existing file");
}
