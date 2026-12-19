use super::*;

#[test]
fn selectors_and_model_refs_round_trip() {
    for text in ["@slow", "provider/model:high", "provider/vendor/model"] {
        assert_eq!(Selector::parse(text).unwrap().to_string(), text);
    }
    for bad in ["", "a/b c", "@", "@a b", "a,b"] {
        assert!(Selector::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(ModelRef::parse("openrouter/vendor/model"), Some(ModelRef::new("openrouter", "vendor/model")));
    assert!(["model", "/model", "provider/"].iter().all(|s| ModelRef::split(s).is_none()));
}
