use super::*;

const CONFIG: &str = "# omp settings\ntheme:\n  dark: titanium   # favourite\n\nmodelRoles:\n  default: anthropic/a # main model\n  # smol: openai/b\n  slow: \"anthropic/c:high\"\n\nenabledModels:\n  - a\n  - path: ~/work\n    models:\n      - anthropic/c\n\n# trailing note\n";

#[test]
fn edits_preserve_layout() {
    let cases: Vec<(&str, &[&str], Option<Yaml>, String)> = vec![
        (CONFIG, &["modelRoles", "default"], Some(ystr("openai/g")), CONFIG.replace("default: anthropic/a #", "default: openai/g #")),
        (CONFIG, &["modelRoles", "plan"], Some(ystr("@slow")), CONFIG.replace(":high\"\n", ":high\"\n  plan: \"@slow\"\n")),
        (CONFIG, &["enabledModels"], Some(ystrs(["g"])), CONFIG.replace("  - a\n  - path: ~/work\n    models:\n      - anthropic/c\n", "  - g\n")),
        (CONFIG, &["retry", "chains", "default"], Some(ystrs(["x", "@smol"])), CONFIG.replace("\n# trailing", "retry:\n  chains:\n    default:\n      - x\n      - \"@smol\"\n\n# trailing")),
        (CONFIG, &["modelRoles", "slow"], None, CONFIG.replace("  slow: \"anthropic/c:high\"\n", "")),
        ("a: 1\nretry:\n  chains:\n    smol: [x]\nb: 2\n", &["retry", "chains", "smol"], None, "a: 1\nb: 2\n".into()),
        ("providers:\n   gw:\n      baseUrl: http://x\n", &["providers", "gw", "mo", "m1", "name"], Some(ystr("M One")), "providers:\n   gw:\n      baseUrl: http://x\n      mo:\n         m1:\n            name: M One\n".into()),
        ("modelRoles:\nother: 1\n", &["modelRoles", "default"], Some(ystr("a/b")), "modelRoles:\n  default: a/b\nother: 1\n".into()),
        ("# nothing yet", &["a"], Some(ystr("b")), "# nothing yet\na: b\n".into()),
        ("a: 1\r\nb:\r\n  c: 2\r\n", &["b", "d"], Some(ystr("x")), "a: 1\r\nb:\r\n  c: 2\r\n  d: x\r\n".into()),
        ("note: |\n  # not a comment\n  text\nkeep: 1\n", &["note"], Some(ystr("short")), "note: short\nkeep: 1\n".into()),
        ("a:\n  b: 1", &["a", "b"], Some(Yaml::Integer(2)), "a:\n  b: 2".into()),
        ("mo:\n  \"q:8b\":\n    name: Q\n  'it''s': 1\n", &["mo", "it's"], Some(Yaml::Integer(2)), "mo:\n  \"q:8b\":\n    name: Q\n  'it''s': 2\n".into()),
        ("", &["e"], Some(Yaml::Array(vec![ystr("x"), ymap([("path", ystr("~/w")), ("models", ystrs(["a/b"]))])])), "e:\n  - x\n  - path: ~/w\n    models:\n      - a/b\n".into()),
    ];
    for (input, path, value, expected) in cases {
        let mut d = YamlDocument::parse(input, "x").unwrap();
        d.put(path, value.clone()).unwrap();
        assert_eq!(d.text(), expected, "{path:?}");
        assert_eq!(d.get(path), value.as_ref());
    }
}

#[test]
fn misreadable_values_are_quoted_and_odd_files_refused() {
    let mut d = YamlDocument::parse("", "x").unwrap();
    for (k, v) in [("a", "yes"), ("b", "1.5"), ("c", "@smol"), ("d", "x: y"), ("e", "!op read")] {
        d.set(&[k], ystr(v)).unwrap();
        assert_eq!(d.get(&[k]), Some(&ystr(v)));
    }
    assert!(d.text().contains("e: \"!op read\""));
    for (text, code) in [("{a: 1}", Errc::Unsupported), ("a: 1\n---\nb: 2\n", Errc::Unsupported), ("a: [1", Errc::Parse)] {
        assert_eq!(YamlDocument::parse(text, "x").unwrap_err().code, code, "{text}");
    }
}
