use omgui_base_api::delegation::AccessLevel;

pub fn mode_access(harness: &str, mode: Option<&str>) -> AccessLevel {
    use AccessLevel::*;
    match (harness, mode) {
        ("omp", Some("yolo")) | ("antigravity", Some("auto"))
        | ("claude-code", Some("bypassPermissions")) | ("codex", Some("full")) => Full,
        ("omp", Some("write")) | ("antigravity", Some("accept-edits"))
        | ("claude-code", Some("acceptEdits" | "auto")) | ("codex", Some("auto")) => Edits,
        ("omp", Some("always-ask" | "always-ask-cached") | None) | ("antigravity", Some("default"))
        | ("claude-code", Some("default" | "dontAsk")) | ("codex", Some("ask")) => Ask,
        _ => ReadOnly,
    }
}

#[cfg(test)]
mod tests;
