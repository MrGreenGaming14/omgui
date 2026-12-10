use super::*;

#[test]
fn directories_list_lazily_sort_first_and_open_files() {
    let dir = tempfile::tempdir().unwrap();
    for d in ["src/lib", "a", ".git"] { std::fs::create_dir_all(dir.path().join(d)).unwrap() }
    for f in ["b.txt", "Z.md", "src/main.rs", "ignored.log"] { std::fs::write(dir.path().join(f), "").unwrap() }
    std::fs::write(dir.path().join(".gitignore"), "*.log\n").unwrap();
    let mut s = State::new(dir.path().to_owned());
    let click = |s: &mut State, rel: &str| s.click(s.nodes.iter().position(|n| n.rel == Path::new(rel)).unwrap());
    let visible = |s: &State| s.visible().map(|p| p.to_str().unwrap().replace(std::path::MAIN_SEPARATOR, "/")).collect::<Vec<_>>();
    assert_eq!(visible(&s), ["a", "src", ".gitignore", "b.txt", "Z.md"]);
    let steps: [(&str, Option<PathBuf>, &[&str]); 3] = [
        ("src", None, &["a", "src", "src/lib", "src/main.rs", ".gitignore", "b.txt", "Z.md"]),
        ("src", None, &["a", "src", ".gitignore", "b.txt", "Z.md"]),
        ("b.txt", Some(dir.path().join("b.txt")), &["a", "src", ".gitignore", "b.txt", "Z.md"]),
    ];
    for (rel, opened, want) in steps { assert_eq!((click(&mut s, rel), visible(&s)), (opened, want.iter().map(|w| w.to_string()).collect::<Vec<_>>()), "{rel}") }
    std::fs::write(dir.path().join("c.txt"), "").unwrap();
    s.relist();
    assert_eq!((visible(&s).len(), s.selected.map(|i| s.nodes[i].rel.clone())), (6, Some("b.txt".into())), "the selection survives a refresh");
}
