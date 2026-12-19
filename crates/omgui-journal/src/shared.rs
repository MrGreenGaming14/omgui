use omgui_core_api::{ElementKind, attr};

pub const FILE_PART_PLACEHOLDER: &str = r#"{"type":"file"}"#;

pub fn is_opencode_record(kind: ElementKind, attrs: &omgui_core_api::Attrs) -> bool {
    kind == ElementKind::Ext && attrs.get(attr::HARNESS).and_then(|v| v.as_str()) == Some("opencode")
        && matches!(attrs.get(attr::TYPE).and_then(|v| v.as_str()), Some("part" | "message"))
}

pub fn shared_text<'a>(kind: ElementKind, attrs: &omgui_core_api::Attrs, text: &'a str) -> &'a str {
    if !is_opencode_record(kind, attrs) { return text }
    if attrs.get(attr::TYPE).and_then(|v| v.as_str()) == Some("message") { return "{}" }
    #[derive(serde::Deserialize)]
    struct Part<'a> { #[serde(rename = "type")] kind: &'a str }
    match serde_json::from_str::<Part>(text) {
        Ok(part) => match part.kind {
            "file" => FILE_PART_PLACEHOLDER,
            "step-start" => r#"{"type":"step-start"}"#,
            "step-finish" => r#"{"type":"step-finish"}"#,
            "patch" => r#"{"type":"patch"}"#,
            "snapshot" => r#"{"type":"snapshot"}"#,
            _ => "{}",
        },
        Err(_) if text == "{}" => "{}",
        Err(_) => FILE_PART_PLACEHOLDER,
    }
}
