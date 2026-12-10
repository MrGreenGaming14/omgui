use super::*;

#[test]
fn paths_stay_relative() {
    let (project, profile) = (Path::new("/p"), Path::new("/prof"));
    assert_eq!(resolve("a/b.txt", project, profile).unwrap().1, Path::new("/p/a/b.txt"));
    assert_eq!(resolve("profile:notes.md", project, profile).unwrap().1, Path::new("/prof/notes.md"));
    for bad in ["/etc/passwd", "../x", "a/../../x", "profile:../x", "", "profile:"] {
        assert!(resolve(bad, project, profile).is_err(), "{bad} is rejected");
    }
}

#[cfg(unix)]
#[test]
fn reads_are_bounded_and_confined() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("ok.txt"), "hi").unwrap();
    std::fs::write(root.join("big.txt"), vec![b'x'; READ_CAP as usize + 1]).unwrap();
    std::fs::write(dir.path().join("secret"), "no").unwrap();
    std::os::unix::fs::symlink(dir.path().join("secret"), root.join("link")).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let read = |name: &str| runtime.block_on(super::read(root.clone(), root.join(name)));
    assert_eq!(read("ok.txt"), json!({"ok": true, "text": "hi", "error": null}));
    assert_eq!(read("big.txt")["ok"], json!(false));
    assert_eq!(read("link")["ok"], json!(false), "symlink escape");
    assert_eq!(read("missing")["ok"], json!(false));
}

#[cfg(unix)]
#[test]
fn task_reports_code_and_caps_output() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let value = runtime.block_on(task(std::env::temp_dir(), "echo out; echo err >&2; exit 3".into()));
    assert_eq!(value, json!({"ok": false, "code": 3, "stdout": "out\n", "stderr": "err\n"}));
    let value = runtime.block_on(task(std::env::temp_dir(), format!("head -c {} /dev/zero", OUTPUT_CAP * 2)));
    assert_eq!(value["stdout"].as_str().unwrap().len(), OUTPUT_CAP);
    assert_eq!(value["ok"], json!(true));
}
