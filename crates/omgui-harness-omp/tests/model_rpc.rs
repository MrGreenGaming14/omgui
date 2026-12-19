use omgui_account_api::rpc::ModelInfo;
use serde_json::json;

#[test]
fn wire_shapes_match_omp() {
    let m: ModelInfo<serde_json::Map<String, serde_json::Value>> = serde_json::from_value(json!({"id":"m1","name":"M","provider":"gw","maxTokens":4096})).unwrap();
    assert_eq!((m.selector().as_str(), &m.extra["maxTokens"]), ("gw/m1", &json!(4096)));
}
