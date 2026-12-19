mod platform;
pub mod account_support;
pub mod kit;
#[cfg(any(feature = "acp", feature = "claude", feature = "codex"))]
mod launch_review;
#[cfg(any(feature = "claude", feature = "codex"))]
mod target;
pub mod native;
#[cfg(any(feature = "claude", feature = "codex", feature = "omp"))]
pub mod plugins;
pub mod registry;

#[cfg(feature = "acp")]
pub mod acp;
#[cfg(feature = "acp")]
pub mod antigravity;
#[cfg(feature = "claude")]
pub mod claude;
#[cfg(feature = "codex")]
pub mod codex;
#[cfg(feature = "omp")]
pub mod omp;
#[cfg(feature = "omp2")]
pub mod omp2;
#[cfg(feature = "opencode")]
pub mod opencode;
#[cfg(feature = "testing")]
pub mod testing;

#[cfg(all(test, any(feature = "claude", feature = "codex")))]
fn arbitrary_json() -> impl proptest::strategy::Strategy<Value = serde_json::Value> {
    use proptest::prelude::*;
    use serde_json::Value;

    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        any::<String>().prop_map(Value::String),
    ].prop_recursive(4, 64, 4, |inner| {
        let key = prop_oneof![
            any::<String>(),
            prop::sample::select(vec!["type", "id", "item", "turn", "message", "request", "text", "delta", "itemId", "turnId"])
                .prop_map(str::to_owned),
        ];
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            prop::collection::vec((key, inner), 0..5).prop_map(|pairs| Value::Object(pairs.into_iter().collect())),
        ]
    })
}
