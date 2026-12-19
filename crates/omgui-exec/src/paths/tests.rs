#![cfg(unix)]

use super::*;

#[test]
fn migrates_data_dir_once() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    assert!(!migrate_data_dir(base, "old", "new").unwrap());
    std::fs::create_dir(base.join("old")).unwrap();
    std::fs::write(base.join("old/f"), b"x").unwrap();
    assert!(migrate_data_dir(base, "old", "new").unwrap());
    assert!(base.join("new/f").exists() && !base.join("old").exists());
    std::fs::create_dir(base.join("old")).unwrap();
    assert!(!migrate_data_dir(base, "old", "new").unwrap());
    assert!(base.join("old").exists());
}

#[test]
fn confines_paths_and_resolves_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("real"), b"data").unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();
    std::os::unix::fs::symlink("/", dir.path().join("out")).unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    for (rel, ok) in [("a/b", Some("a/b")), ("./real", Some("real")), ("../x", None), ("/etc", None), ("out/etc", None), ("link", Some("real"))] {
        assert_eq!(confine(dir.path(), Path::new(rel)).ok(), ok.map(|p| root.join(p)), "{rel}");
    }
}
