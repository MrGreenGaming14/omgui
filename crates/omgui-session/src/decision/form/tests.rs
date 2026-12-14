use super::*;

#[test]
fn forms_validate_and_answer_one_object() {
    let schema = r#"{"properties":{"n":{"type":"integer"},"ok":{"type":"boolean","default":true},"pick":{"enum":["a","b"]}},"required":["n"]}"#;
    let mut form = Form::parse(schema).unwrap();
    for (typed, error) in [("", FieldError::Required), ("x", FieldError::NotInteger)] {
        form.set(0, FieldValue::Text(typed.into()));
        assert_eq!(form.submit(), None);
        assert_eq!(form.errors[0], Some(error));
    }
    form.set(0, FieldValue::Text("4".into()));
    assert_eq!(serde_json::from_str::<Json>(&form.submit().unwrap()).unwrap(), serde_json::json!({"n":4,"ok":true}));
    form.set(2, FieldValue::Choice(Some(1)));
    assert_eq!(serde_json::from_str::<Json>(&form.submit().unwrap()).unwrap(), serde_json::json!({"n":4,"ok":true,"pick":"b"}));
    assert!(Form::parse(r#"{"properties":{"x":{"type":"object"}}}"#).unwrap_err().contains("unsupported type"));
}
