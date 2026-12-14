use super::*;

#[test]
fn migrates_data_dir_once() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    assert!(!migrate_data_dir(base, "old", "new").unwrap());
    std::fs::create_dir(base.join("old")).unwrap();
    std::fs::write(base.join("old/f"), b"x").unwrap();
    assert!(migrate_data_dir(base, "old", "new").unwrap());
    assert_eq!(fs::read(base.join("new/f")).unwrap(), b"x");
    assert!(!base.join("old").exists());
    std::fs::create_dir(base.join("old")).unwrap();
    assert!(!migrate_data_dir(base, "old", "new").unwrap());
    assert!(base.join("old").exists());
}

#[test]
fn writes_snapshots_and_confinement() {
    let dir = tempfile::tempdir().unwrap();
    let (real, link) = (dir.path().join("real"), dir.path().join("link"));
    write_atomic(&real, b"a", Some(0o600)).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut snap = Snapshot::load(&link).unwrap();
    assert!(snap.save(b"b").unwrap());
    assert_eq!(fs::read(&real).unwrap(), b"b");
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    fs::write(&real, b"other").unwrap();
    assert!(!snap.save(b"c").unwrap());
    assert_eq!((read_optional(&real).unwrap(), read_optional(&dir.path().join("none")).unwrap()), (Some(b"other".to_vec()), None));
    std::os::unix::fs::symlink("/", dir.path().join("out")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    for (rel, ok) in [("a/b", Some("a/b")), ("./real", Some("real")), ("../x", None), ("/etc", None), ("out/etc", None), ("link", Some("real"))] {
        assert_eq!(confine(dir.path(), Path::new(rel)).ok(), ok.map(|p| root.join(p)), "{rel}");
    }
}
