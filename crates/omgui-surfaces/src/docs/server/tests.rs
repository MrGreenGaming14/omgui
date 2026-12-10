use super::*;
use serde_json::json;

#[test]
fn source_queries_list_parts_and_answer_text_by_part_or_page() {
    let query: DataQuery = serde_json::from_value(json!({ "kind": "source", "page": 0 })).unwrap();
    assert_eq!(query, DataQuery::Source { part: None, page: Some(0) });
    let pdf = source::tests::tiny_pdf();
    let listed = source_answer(Format::Pdf, &pdf, None, None).unwrap();
    assert_eq!(listed, json!([{ "name": "page 1", "language": "pdf", "page": 0 }, { "name": "objects", "language": "pdf", "page": null }]));
    let by_page = source_answer(Format::Pdf, &pdf, None, Some(0)).unwrap();
    assert_eq!((&by_page["part"], &by_page["language"], &by_page["page"]), (&json!("page 1"), &json!("pdf"), &json!(0)));
    assert!(by_page["text"].as_str().unwrap().contains("(Hello) Tj"));
    let objects = source_answer(Format::Pdf, &pdf, Some("objects".into()), None).unwrap();
    assert_eq!(objects["page"], Value::Null);
    assert_eq!(source_answer(Format::Pdf, &pdf, None, Some(4)).unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(source_answer(Format::Png, b"", None, None).unwrap_err().code, Errc::InvalidArgument);
}
