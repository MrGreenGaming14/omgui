use super::*;

#[test]
fn edits_keep_order_and_comments_and_refuse_non_container_parents() {
    let mut json = JsonDoc::parse(r#"{"z":1,"nested":{"b":2,"a":"old"},"a":3}"#, "settings").unwrap();
    json.set(&["nested", "a"], Some("new")).unwrap();
    json.set(&["nested", "b"], None).unwrap();
    json.set(&["nested", "c"], Some("last")).unwrap();
    assert_eq!(json.render(), "{\n  \"z\": 1,\n  \"nested\": {\n    \"a\": \"new\",\n    \"c\": \"last\"\n  },\n  \"a\": 3\n}\n");
    assert_eq!(json.set(&["z", "child"], Some("x")).unwrap_err().code, Errc::Unsupported);
    let mut toml = TomlDoc::parse("# header\n[model]\nname = 'old' # note\n", "config").unwrap();
    toml.set(&["model", "name"], Some("new")).unwrap();
    assert_eq!((toml.get(&["model", "name"]).as_deref(), toml.render().as_str()), (Some("new"), "# header\n[model]\nname = \"new\" # note\n"));
}
