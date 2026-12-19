use super::*;

fn make(dir: &Path, name: &str, mode: u32) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, "x").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&path, <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(mode)).unwrap();
    #[cfg(not(unix))]
    let _ = mode;
    path
}

#[test]
fn which_searches_path_like_a_shell() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let exe = |name: &str| if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    let first = make(a.path(), &exe("dup"), 0o755);
    let (second, only_b) = (make(b.path(), &exe("dup"), 0o755), make(b.path(), &exe("tool"), 0o755));
    let var = std::env::join_paths([a.path(), b.path()]).unwrap();
    let mut cases: Vec<(&str, Option<&str>, Option<PathBuf>)> =
        vec![("dup", None, Some(first)), ("tool", None, Some(only_b.clone())), ("missing", None, None), ("sub/tool", None, None)];
    #[cfg(unix)]
    cases.extend([("plain", None, { make(a.path(), "plain", 0o644); Some(make(b.path(), "plain", 0o755)) }), ("x", Some(".EXE"), { make(a.path(), "x.exe", 0o755); None })]);
    #[cfg(windows)]
    cases.extend([
        ("t2", Some(".EXE;.CMD"), Some(make(a.path(), "t2.cmd", 0))),
        ("t2", Some(".EXE"), None),
        ("omp-1.2", Some(".EXE"), { make(a.path(), "omp-1.exe", 0); Some(make(a.path(), "omp-1.2.exe", 0)) }),
        ("ff", Some(".EXE"), { make(a.path(), "ff", 0); Some(make(a.path(), "ff.exe", 0)) }),
    ]);
    let norm = |p: Option<PathBuf>| p.map(|p| p.to_string_lossy().to_lowercase());
    for (name, ext, want) in cases {
        assert_eq!(norm(which_in(Path::new(name), Some(&var), ext.map(OsStr::new))), norm(want), "{name}");
    }
    assert_eq!((which_in(Path::new("tool"), None, None), which_in(&only_b, None, None)), (None, Some(only_b)));
    assert_eq!(resolve(Path::new("omgui-no-such-program")), PathBuf::from("omgui-no-such-program"));
    let reversed = std::env::join_paths([b.path(), a.path()]).unwrap();
    assert_eq!(norm(Some(resolve_in(Path::new("dup"), Some(&reversed)))), norm(Some(second)));
}

#[cfg(windows)]
#[test]
fn sh_is_found_in_a_git_root() {
    use crate::platform::program::sh_in_git_root;
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("Git/cmd")).unwrap();
    std::fs::create_dir_all(root.path().join("Git/bin")).unwrap();
    std::fs::write(root.path().join("Git/cmd/git.exe"), "").unwrap();
    std::fs::write(root.path().join("Git/bin/sh.exe"), "").unwrap();
    assert_eq!(sh_in_git_root(&root.path().join("Git")), Some(root.path().join("Git/bin/sh.exe")));
    assert_eq!(sh_in_git_root(&root.path().join("Git/cmd")), None);
}
