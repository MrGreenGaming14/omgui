#![cfg(all(feature = "ovnfs", unix))]

use super::*;

fn git_output(dir: &Path, args: &[&str]) -> Vec<u8> {
    checkout_output(git(dir).args(args)).unwrap()
}

#[test]
#[ignore = "requires real ovnfs and an unprivileged user able to mount its filesystem"]
fn real_ovnfs_checkout_isolated_patch_and_unmount() {
    assert_eq!(backend_name(), "ovnfs", "ovnfs must be installed on PATH");
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git_output(root, &["init", "-q"]);
    let source = root.join("src");
    fs::create_dir(&source).unwrap();
    let original = source.join("main.txt");
    fs::write(&original, "original\n").unwrap();
    fs::write(root.join(".gitignore"), ".env\n").unwrap();
    git_output(root, &["add", "."]);
    git_output(root, &["-c", "user.name=Test", "-c", "user.email=test@example.org", "commit", "-qm", "baseline"]);
    fs::write(&original, "staged\n").unwrap();
    git_output(root, &["add", "src/main.txt"]);
    fs::write(&original, "dirty\n").unwrap();
    fs::write(source.join(".env"), "host-only secret\n").unwrap();
    fs::write(source.join("draft.txt"), "untracked baseline\n").unwrap();
    let source_config = fs::read(root.join(".git/config")).unwrap();
    let source_index = fs::read(root.join(".git/index")).unwrap();

    let checkout = IsolatedCheckout::create(&source).expect("real ovnfs must mount the checkout");
    let Some(Cleanup::Ovnfs(daemon)) = &checkout.cleanup else { panic!("Git fallback is not ovnfs"); };
    let mounted = daemon.mount.clone();
    let state = daemon.state.clone();
    assert_ne!(native_id(&mounted).unwrap().0, native_id(mounted.parent().unwrap()).unwrap().0, "not a separately mounted filesystem");
    assert_eq!(fs::read_to_string(checkout.path().join("main.txt")).unwrap(), "dirty\n");
    assert_eq!(fs::read_to_string(checkout.path().join("draft.txt")).unwrap(), "untracked baseline\n");
    assert!(!checkout.path().join(".env").exists(), "ignored files must not be exposed to a worker");
    fs::write(checkout.path().join("main.txt"), "worker\n").unwrap();
    fs::write(checkout.path().join("new.txt"), "worker file\n").unwrap();
    let patch = String::from_utf8(checkout.patch().unwrap()).unwrap();
    assert!(patch.contains("-dirty\n") && patch.contains("+worker\n") && patch.contains("+worker file\n"), "{patch}");
    assert!(!patch.contains("draft.txt") && !patch.contains("staged") && !patch.contains(".env"), "{patch}");
    assert_eq!(fs::read_to_string(&original).unwrap(), "dirty\n");
    assert_eq!(fs::read(root.join(".git/config")).unwrap(), source_config);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), source_index);
    checkout.close().expect("remove checkout and stop its daemon");
    assert!(!mounted.exists() && !state.exists(), "the mount and its private state survived teardown");
    assert!(!source.join("new.txt").exists(), "isolated changes reached the original");

    let cancelled = IsolatedCheckout::create(&source).unwrap();
    let Some(Cleanup::Ovnfs(daemon)) = &cancelled.cleanup else { panic!("Git fallback is not ovnfs"); };
    let mounted = daemon.mount.clone();
    fs::write(cancelled.path().join("main.txt"), "aborted\n").unwrap();
    drop(cancelled);
    assert!(!mounted.exists());
    assert_eq!(fs::read_to_string(original).unwrap(), "dirty\n");
}
