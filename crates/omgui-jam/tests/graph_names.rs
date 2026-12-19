use std::fs;

use omgui_jam::graph::{Roots, load, parse};

#[test]
fn graph_references_require_plain_names_before_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let roots = Roots { global: dir.path().to_owned(), ..Roots::default() };
    let folder = dir.path().join("parent");
    fs::create_dir(&folder).unwrap();
    let folder = omgui_exec::paths::canonicalize(folder).unwrap();
    let parent = folder.join("parent.jam");
    let child = folder.join("child.jam");
    fs::write(&child, "[interface]\noutcomes = ['done']\n").unwrap();
    fs::write(&parent, "[[node]]\nid = 'instance'\ngraph = 'child'\n").unwrap();
    let loaded = load("parent", &roots, Default::default()).unwrap();
    assert_eq!(loaded.top().nodes[0].outcomes, ["done"]);

    let source = "[[node]]\nid = 'instance'\ngraph = './child'\n";
    fs::write(&parent, source).unwrap();
    let errors = parse(&parent, source).unwrap_err();
    let [error] = errors.as_slice() else { panic!("expected one error: {errors:?}") };
    assert_eq!(error.file, parent);
    assert_eq!(error.line, 3);
    assert_eq!(error.node.as_deref(), Some("instance"));
    assert_eq!(load("parent", &roots, Default::default()).unwrap_err(), errors);
    fs::remove_file(child).unwrap();
    assert_eq!(load("parent", &roots, Default::default()).unwrap_err(), errors);

    for name in [r"folder\child", "C:child", ".", "..", "/child"] {
        let source = format!("[[node]]\nid = 'instance'\ngraph = '{name}'\n");
        let errors = parse(&parent, &source).unwrap_err();
        let [error] = errors.as_slice() else { panic!("expected one error: {errors:?}") };
        assert_eq!(error.line, 3);
        assert_eq!(error.node.as_deref(), Some("instance"));
        assert!(error.message.contains("invalid graph name"), "{}", error.message);
    }
}
