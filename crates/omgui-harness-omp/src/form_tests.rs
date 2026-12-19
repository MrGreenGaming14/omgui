use super::*;

#[test]
fn html_form_schema_and_reply() {
    let html = r#"<form><fieldset><legend>Deploy</legend><p>Which tier?</p><label>Env<select name="env" required><option value="dev" disabled>Dev</option><option value="stage">Stage &amp; QA</option><option value="prod">Prod</option></select></label><input type="radio" name="tier" value="s" id="t1"><label for="t1">Small</label><input type="radio" name="tier" value="l" id="t2"><label for="t2">Large</label><label><input type="checkbox" name="dry" value="yes" checked>Dry run</label><label>Notes<textarea name="notes">hi</textarea></label></fieldset></form>"#;
    let parsed = parse(html);
    assert_eq!(parsed.title.as_deref(), Some("Deploy"));
    assert!(parsed.body.contains("Deploy") && parsed.body.contains("Which tier?"));
    let schema: Value = serde_json::from_str(&parsed.schema).unwrap();
    let keys: Vec<&str> = schema["properties"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["env", "tier", "tier__other", "dry", "notes"]);
    assert_eq!(schema["properties"]["env"]["oneOf"][0], json!({"const": "stage", "title": "Stage & QA"}));
    assert_eq!(schema["properties"]["env"]["default"], "stage");
    assert_eq!(schema["properties"]["tier"]["title"], "Deploy");
    assert_eq!(schema["properties"]["dry"]["type"], "boolean");
    assert_eq!(schema["properties"]["notes"]["default"], "hi");
    let reply = parsed.reply(&[json!({"env": "stage", "tier__other": "xl", "dry": true}).to_string()]).unwrap().unwrap();
    assert_eq!(reply["tier"], "xl");
    assert_eq!(reply["dry"], "yes");
    assert!(!reply.contains_key("tier__other"));
}

#[test]
fn html_form_edge_cases() {
    let cases: &[(&str, &[&str], &[&str])] = &[
        (r#"<form><input type="radio" name="lang" value="ja" id="a"><label for="a">日本</label><input type="radio" name="lang" value="en" id="b"><label for="b">English</label></form>"#, &["lang", "lang__other"], &["ja", "en"]),
        (r#"<form><select name="s"><option>A<option>B</select></form>"#, &["s"], &["A", "B"]),
        (r#"<form><select name="x"><option>1</select><select name="x"><option>2</select><select name="y"><option>3</select></form>"#, &["x", "y"], &["1", "2"]),
    ];
    for (html, keys, first_opts) in cases {
        let schema: Value = serde_json::from_str(&parse(html).schema).unwrap();
        let got_keys: Vec<&str> = schema["properties"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(got_keys, *keys);
        let got_opts: Vec<&str> = schema["properties"][keys[0]]["oneOf"].as_array().unwrap().iter().map(|o| o["const"].as_str().unwrap()).collect();
        assert_eq!(got_opts, *first_opts);
    }
}

#[test]
fn required_dropdown_placeholder_is_not_an_answer() {
    for (placeholder, blue_selected) in [
        ("selected", false),
        ("disabled", false),
        ("disabled", true),
    ] {
        let selected = if blue_selected { " selected" } else { "" };
        let html = format!(r#"<select name="color" required><option value="" {placeholder}>Choose…</option><option>Red</option><option{selected}>Blue</option></select>"#);
        let schema: Value = serde_json::from_str(&parse(&html).schema).unwrap();
        let color = &schema["properties"]["color"];
        assert_eq!(schema["required"], json!(["color"]));
        assert_eq!(color["oneOf"], json!([{"const": "Red", "title": "Red"}, {"const": "Blue", "title": "Blue"}]));
        assert_eq!(color.get("default"), blue_selected.then(|| json!("Blue")).as_ref());
    }
}
