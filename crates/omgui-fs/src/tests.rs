#![cfg(unix)]

use super::*;

#[test]
fn writes_snapshots_through_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let (real, link) = (dir.path().join("real"), dir.path().join("link"));
    write_atomic(&real, b"a", Some(0o600)).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut snap = Snapshot::load(&link).unwrap();
    assert!(snap.save(b"b").unwrap());
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    fs::write(&real, b"other").unwrap();
    assert!(!snap.save(b"c").unwrap());
    assert_eq!((read_optional(&real).unwrap(), read_optional(&dir.path().join("none")).unwrap()), (Some(b"other".to_vec()), None));
}
