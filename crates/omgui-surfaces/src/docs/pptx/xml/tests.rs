use super::*;

#[test]
fn alternate_content_picks_understood_branches_and_marks_skipped_ones() {
    let root = parse(concat!(
        r#"<r xmlns:mc="m" xmlns:r="rel"><mc:AlternateContent><mc:Choice Requires="am3d"><x/></mc:Choice><mc:Fallback><y r:id="rId1" id="5">a &amp; &#66;</y></mc:Fallback></mc:AlternateContent>"#,
        r#"<mc:AlternateContent><mc:Choice Requires="p14"><z/></mc:Choice><mc:Fallback><y/></mc:Fallback></mc:AlternateContent></r>"#
    ))
    .unwrap();
    let names: Vec<_> = root.children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, [UNSUPPORTED, "y", "z"]);
    let y = &root.children[1];
    assert_eq!((y.attr("id"), y.rel_attr("id"), y.text.as_str()), (Some("5"), Some("rId1"), "a & B"));
    assert!(parse("<a><b></a>").is_err());
}

#[test]
fn nesting_is_capped_at_max_depth() {
    let nested = |n: usize| format!("{}{}", "<a>".repeat(n), "</a>".repeat(n));
    // At the cap the tree parses, walks and drops without overflowing the test thread's stack.
    let root = parse(&nested(MAX_DEPTH)).unwrap();
    let mut all = Vec::new();
    root.descendants("a", &mut all);
    assert_eq!(all.len(), MAX_DEPTH - 1);
    assert!(root.find("missing").is_none());
    drop(root);
    let error = parse(&nested(MAX_DEPTH + 1)).unwrap_err();
    assert!(error.contains("nested deeper"), "{error}");
    assert!(parse(&nested(1_000_000)).is_err());
}
