use super::*;

#[cfg(unix)]
#[test]
fn publication_keeps_the_writer_while_a_child_holds_its_descriptor() {
    use std::process::{Command, Stdio};

    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path(), JournalOptions::default()).unwrap();
    let staged = store.stage("child").unwrap();
    let inherited = staged.journal().inner.locked().files.as_ref().unwrap().1.try_clone().unwrap();
    let mut child = Command::new("/bin/sh").args(["-c", "read release"])
        .stdin(Stdio::piped()).stdout(inherited).spawn().unwrap();
    let published = staged.publish();
    child.stdin.take().unwrap().write_all(b"release\n").unwrap();
    assert!(child.wait().unwrap().success());

    let writer = published.unwrap();
    assert_eq!(store.open("child").err().unwrap().code, Errc::Locked);
    writer.close().unwrap();
    assert_eq!(store.open("child").unwrap().last_seq(), 0);
}

#[test]
fn legacy_store_reserves_a_name_on_its_first_writer_operation() {
    let fixture = tempfile::tempdir().unwrap();
    let source = Store::new(fixture.path(), JournalOptions::default()).unwrap();
    for delete_first in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = source.with_root(root.path()).unwrap();
        source.create("child").unwrap().close().unwrap();
        fs::rename(fixture.path().join("child"), root.path().join("child")).unwrap();
        store.inspect("child").unwrap();
        assert!(!root.path().join(PUBLICATION_LOCK).exists());

        if delete_first {
            store.delete("child").unwrap();
        } else {
            let writer = store.open("child").unwrap();
            assert!(root.path().join(PUBLICATION_LOCK).is_file());
            assert_eq!(store.delete("child").unwrap_err().code, Errc::Locked);
            writer.close().unwrap();
            store.delete("child").unwrap();
        }
        assert!(root.path().join(PUBLICATION_LOCK).is_file());
        let replacement = store.create("child").unwrap();
        assert_eq!(store.delete("child").unwrap_err().code, Errc::Locked);
        assert_eq!(replacement.load().unwrap().seq(), 0);
    }
}

#[test]
fn reservation_covers_visible_child_until_its_writer_owns_the_journal() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path(), JournalOptions::default()).unwrap();
    let staging = tempfile::tempdir_in(root.path()).unwrap();
    let staging_store = store.with_root(staging.path()).unwrap();
    staging_store.create("child").unwrap().close().unwrap();
    let staged = staging.path().join("child");
    let dir = root.path().join("child");
    let probe = || {
        assert_eq!(store.inspect("child").unwrap().last_seq, 0);
        let gate = File::open(root.path().join(PUBLICATION_LOCK)).unwrap();
        assert!(matches!(gate.try_lock_shared(), Err(fs::TryLockError::WouldBlock)));
    };

    let failed = publish_directory(&staged, &dir, || {
        probe();
        fail(Errc::Io, "could not acquire child files")
    });
    assert_eq!(failed.err().unwrap().code, Errc::Io);
    assert!(!dir.exists());
    assert!(staging_store.open("child").is_ok());

    let owned = publish_directory(&staged, &dir, || {
        probe();
        Journal::open(&dir, JournalOptions::default(), lock(&dir)?)
    }).unwrap();
    assert_eq!(store.open("child").err().unwrap().code, Errc::Locked);
    assert_eq!(store.delete("child").unwrap_err().code, Errc::Locked);
    owned.close().unwrap();
    assert!(store.open("child").is_ok());
}

#[test]
fn failed_new_publication_preserves_the_journal_that_took_the_name() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::new(root.path(), JournalOptions::default()).unwrap();
    let abandoned = store.stage("child").unwrap();
    let sink = abandoned.journal().clone();
    let staging_dir = abandoned.staging.path().to_owned();

    let existing = store.create("child").unwrap();
    let mut dom = Dom::new();
    let attrs = [(attr::ID, Value::from("child")), (attr::HARNESS, "omp".into()),
        (attr::NODE, "owner".into()), (attr::CREATED, 1i64.into())];
    let patch = dom.commit(Draft::insert(omgui_core_api::DOCUMENT, omgui_core_api::ElementKind::Session, attrs, ""), 0).unwrap();
    existing.append_applied(&patch, &dom).unwrap();

    assert_eq!(abandoned.publish().err().unwrap().code, Errc::AlreadyExists);
    assert!(!staging_dir.exists());
    assert_eq!(sink.append_applied(&patch, &dom).unwrap_err().code, Errc::Closed);
    assert_eq!(store.read("child").unwrap().root().unwrap().str_attr(attr::ID), Some("child"));
    existing.append_applied(&dom.commit(Draft::set(patch.node, attr::TITLE, "Existing history"), 1).unwrap(), &dom).unwrap();
    assert_eq!(store.read("child").unwrap().root().unwrap().str_attr(attr::TITLE), Some("Existing history"));
}
