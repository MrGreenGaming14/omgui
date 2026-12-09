use super::*;
use crate::model::Verdict;
use serde_json::json;

fn old_edit() -> Value {
    let item = json!({"type": "object", "properties": {"line": {"type": "integer"}}, "required": ["line"]});
    let properties = json!({"path": {"type": "string"}, "content": {"type": "string"}, "edits": {"type": "array", "items": item}});
    json!({"type": "object", "properties": properties, "required": ["path"]})
}

#[test]
fn changelog_chunks_split_between_releases() {
    let v = |s: &str| Version::parse(s).unwrap();
    let text = changelog_text(&[(v("1.0.0"), "aaaa"), (v("1.1.0"), "bbbb"), (v("1.2.0"), &"c".repeat(40))]);
    let chunks = changelog_chunks(&text, 35);
    assert_eq!(chunks.concat(), text, "chunks cover the notes exactly once");
    assert_eq!(chunks.iter().map(|c| c.lines().next().unwrap()).collect::<Vec<_>>(), ["## 1.0.0", "## 1.2.0"]);
    assert!(chunks[0].contains("## 1.1.0"), "small releases share a chunk");
    assert_eq!(changelog_chunks(&text, usize::MAX), [text.as_str()]);
}

#[test]
fn tool_schema_diff() {
    const USED: &[(&str, &[&str])] = &[("edit", &["path", "content", "edits.line"])];
    type Change = fn(&mut Value);
    let cases: &[(&str, Change, Verdict, &[&str])] = &[
        ("unchanged", |_| {}, Verdict::Pass, &[]),
        ("field renamed", |s| {
            let path = s["properties"].as_object_mut().unwrap().remove("path").unwrap();
            s["properties"]["file_path"] = path;
            s["required"] = json!(["file_path"]);
        }, Verdict::Harmful, &["- edit.path: field removed, likely renamed path -> file_path", "~ edit.file_path: now required"]),
        ("nested changes", |s| {
            let item = &mut s["properties"]["edits"]["items"];
            item["properties"]["line"] = json!({"type": "string"});
            item["required"] = json!(["line", "end"]);
            item["properties"]["end"] = json!({"type": "integer"});
        }, Verdict::Harmful, &[r#"~ edit.edits.line: type "integer" -> "string""#, "~ edit.edits.end: now required"]),
        ("addition", |s| s["properties"]["dry_run"] = json!({"type": "boolean"}), Verdict::Pass, &["+ edit.dry_run: field added"]),
    ];
    let tool = |input_schema| vec![ToolSchema { name: "edit".into(), input_schema }];
    for (name, change, verdict, details) in cases {
        let mut new = old_edit();
        change(&mut new);
        let result = check_tool_schemas(&tool(old_edit()), &tool(new), USED);
        assert_eq!((result.verdict, result.details.iter().map(String::as_str).collect::<Vec<_>>()), (*verdict, details.to_vec()), "{name}");
    }
    assert_eq!(check_session_format(1, 3, MIGRATIONS).details, ["~ 1 -> 3: migrated via 1 -> 2 -> 3"]);
    assert!(parse_review("```json\n{\"breaking\": [], \"removed\": [\"b\"]}\n```").is_ok_and(|r| r.removed == ["b"]));
    for junk in ["{\"breaking\": [], \"removed\": [], \"notes\": []}", "Here: {}", "[[], []]"] {
        assert!(parse_review(junk).is_err(), "{junk}");
    }
}
