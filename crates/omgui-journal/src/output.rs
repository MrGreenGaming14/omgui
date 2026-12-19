pub const MAX_FULL_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

pub fn omp_bash_spill(result: &serde_json::Value) -> Option<String> {
    let truncation = result.pointer("/details/meta/truncation")?.as_object()?;
    let id = truncation.get("artifactId").and_then(serde_json::Value::as_str);
    let bytes = truncation.get("totalBytes").and_then(serde_json::Value::as_u64);
    let Some((id, bytes)) = id.zip(bytes).filter(|(id, bytes)| {
        (1..=MAX_FULL_OUTPUT_BYTES).contains(bytes)
            && id.parse::<u64>().is_ok_and(|n| n.to_string() == *id)
            && truncation.get("artifactError").is_none_or(serde_json::Value::is_null)
            && truncation.get("artifactElidedBytes").is_none_or(|value| value.as_u64() == Some(0))
    }) else { return Some(String::new()); };
    Some(format!("{id}:{bytes}"))
}
