use super::*;

#[test]
fn aliases_follow_includes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("conf.d")).unwrap();
    std::fs::write(dir.path().join("conf.d/a.conf"), "Host inc-b inc-a\n").unwrap();
    let config = dir.path().join("config");
    std::fs::write(&config, "Host Db web*  !bad\n  HostName x\nInclude conf.d/*.conf\nMatch host y\nHost=db last\n").unwrap();
    assert_eq!(aliases(&config), ["db", "inc-b", "inc-a", "last"]);
    assert!(aliases(&dir.path().join("missing")).is_empty());
}
