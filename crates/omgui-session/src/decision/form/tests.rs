use super::*;

#[test]
fn forms_validate_and_answer_one_object() {
    let schema = r#"{"properties":{"n":{"type":"integer"},"ok":{"type":"boolean","default":true},"pick":{"enum":["a","b"]}},"required":["n"]}"#;
    let cases: [(&str, Option<&str>); 3] = [("", None), ("x", None), ("4", Some(r#"{"n":4,"ok":true}"#))];
    for (typed, want) in cases {
        let mut form = Form::parse(schema).unwrap();
        form.set(0, FieldValue::Text(typed.to_owned()));
        assert_eq!(form.submit().as_deref(), want, "typed {typed:?}");
    }
    assert!(Form::parse(r#"{"properties":{"x":{"type":"object"}}}"#).unwrap_err().contains("unsupported type"));
}
