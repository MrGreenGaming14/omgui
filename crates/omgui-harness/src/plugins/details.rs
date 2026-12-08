//! Bounded, read-only inspection of an installed plugin bundle.

use super::{Component, ComponentKind, COMPONENT_KINDS, Details, Plugin, read_json};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const UNKNOWN: &str = "Unknown until installed: the bundle is not on this computer.";
const LIMIT: usize = 1000;

pub async fn details(_harness: &str, plugin: &Plugin) -> Details {
    if let Some(details) = &plugin.native_details { return details.clone() }
    let plugin = plugin.clone();
    tokio::task::spawn_blocking(move || inspect(&plugin)).await.unwrap_or_default()
}

fn inspect(plugin: &Plugin) -> Details {
    let Some(root) = plugin.local.as_deref().filter(|path| path.is_dir()) else {
        return Details { components: Err(UNKNOWN.into()), ..Details::default() };
    };
    let mut details = Details::default();
    let mut components: BTreeMap<ComponentKind, BTreeSet<String>> = BTreeMap::new();
    let mut problems = Vec::new();

    // Claude-format and Codex-format bundles each carry their own manifest; read whichever exist.
    for relative in [".claude-plugin/plugin.json", ".codex-plugin/plugin.json"] {
        match object(root, relative) {
            Ok(Some(manifest)) => {
                for (label, value) in [("License", text(&manifest, "license")), ("Repository", repository(&manifest)), ("Keywords", keywords(&manifest))] {
                    if let Some(value) = value && !details.facts.iter().any(|(known, _)| *known == label) { details.facts.push((label, value)) }
                }
                for name in named(&manifest, "lspServers") {
                    components.entry(ComponentKind::Lsp).or_default().insert(name);
                }
            }
            Ok(None) => {}
            Err(problem) => problems.push(problem),
        }
    }
    // Codex connector plugins name hosted apps the plugin signs in to and calls.
    match object(root, ".app.json") {
        Ok(Some(apps)) => {
            let apps = named(&apps, "apps");
            if !apps.is_empty() {
                details.warnings.push(format!("Connects to hosted apps: {}. Codex asks you to sign in to them.", listed(&apps)));
                details.facts.push(("Hosted apps", apps.join(", ")));
            }
        }
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    match children(root, "skills") {
        Ok(items) => items.into_iter().filter(|(path, _)| is_file(&path.join("SKILL.md"))).for_each(|(_, name)| {
            components.entry(ComponentKind::Skill).or_default().insert(name);
        }),
        Err(problem) => problems.push(problem),
    }
    for (kind, relative) in [(ComponentKind::Command, "commands"), (ComponentKind::Agent, "agents")] {
        match children(root, relative) {
            Ok(items) => items.into_iter()
                .filter(|(path, _)| is_file(path) && path.extension().is_some_and(|extension| extension == "md"))
                .filter_map(|(path, _)| path.file_stem().map(|stem| stem.to_string_lossy().into_owned()))
                .for_each(|name| { components.entry(kind).or_default().insert(name); }),
            Err(problem) => problems.push(problem),
        }
    }
    match object(root, "hooks/hooks.json") {
        Ok(Some(hooks)) => {
            let events = hooks.get("hooks").and_then(Value::as_object).or_else(|| hooks.as_object());
            for event in events.into_iter().flat_map(|events| events.keys()).filter(|event| !event.is_empty()) {
                components.entry(ComponentKind::Hook).or_default().insert(event.clone());
            }
            details.warnings.push("Runs hooks: commands execute on harness events.".into());
        }
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    match object(root, ".mcp.json") {
        Ok(Some(mcp)) => {
            let servers = mcp.get("mcpServers").and_then(Value::as_object).or_else(|| mcp.as_object());
            let mut shown = Vec::new();
            for (name, server) in servers.into_iter().flat_map(|servers| servers.iter()).filter(|(name, _)| !name.is_empty()) {
                components.entry(ComponentKind::McpServer).or_default().insert(name.clone());
                shown.push(command_line(name, server));
            }
            if !shown.is_empty() { details.warnings.push(format!("Starts MCP servers: {}.", listed(&shown))) }
        }
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    match object(root, "package.json") {
        Ok(Some(package)) => {
            let extensions = package.get("omp").and_then(|omp| omp.get("extensions")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
            for extension in extensions.iter().filter_map(extension_name) {
                components.entry(ComponentKind::Extension).or_default().insert(extension);
            }
            if !extensions.is_empty() { details.warnings.push("Loads executable extensions.".into()) }
        }
        Ok(None) => {}
        Err(problem) => problems.push(problem),
    }
    let components: Vec<_> = COMPONENT_KINDS.into_iter()
        .flat_map(|kind| components.remove(&kind).unwrap_or_default().into_iter().map(move |name| Component { kind, name }))
        .collect();
    details.components = if problems.is_empty() { Ok(components) } else { Err(format!("Could not fully inspect the bundle: {}", problems.join("; "))) };
    details
}

/// Whether `path` is a regular file reached without following a final symlink.
fn is_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

/// One bounded regular JSON object under the bundle root; absent is `Ok(None)`, anything malformed is an error.
fn object(root: &Path, relative: &str) -> Result<Option<Value>, String> {
    let path = omgui_util::fs::confine(root, Path::new(relative)).map_err(|err| format!("{relative}: {err}"))?;
    match std::fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{relative}: {err}")),
        Ok(meta) if meta.file_type().is_symlink() => return Err(format!("{relative} is a symlink")),
        Ok(meta) if !meta.file_type().is_file() => return Err(format!("{relative} is not a regular file")),
        Ok(_) => {}
    }
    match read_json::<Value>(&path) {
        Ok(Some(value)) if value.is_object() => Ok(Some(value)),
        Ok(Some(_)) => Err(format!("{relative} is not a JSON object")),
        Ok(None) => Ok(None),
        Err(err) => Err(format!("{relative}: {err}")),
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

fn repository(manifest: &Value) -> Option<String> {
    let repository = manifest.get("repository")?;
    repository.as_str().map(str::to_owned).or_else(|| text(repository, "url"))
}

fn keywords(manifest: &Value) -> Option<String> {
    let keywords: Vec<_> = manifest.get("keywords")?.as_array()?.iter().filter_map(Value::as_str).map(str::trim).filter(|word| !word.is_empty()).collect();
    (!keywords.is_empty()).then(|| keywords.join(", "))
}

fn extension_name(extension: &Value) -> Option<String> {
    extension.as_str().map(str::to_owned).or_else(|| text(extension, "name")).or_else(|| text(extension, "id"))
}

/// Server names from an object map, an array of names, or an array of `{name}` objects.
fn named(value: &Value, key: &str) -> Vec<String> {
    let Some(servers) = value.get(key) else { return Vec::new() };
    match servers {
        Value::Object(fields) => fields.keys().filter(|name| !name.is_empty()).cloned().collect(),
        Value::Array(items) => items.iter().filter_map(|item| item.as_str().map(str::to_owned).or_else(|| text(item, "name"))).collect(),
        _ => Vec::new(),
    }
}

fn command_line(name: &str, server: &Value) -> String {
    let Some(command) = text(server, "command") else { return name.to_owned() };
    let args: Vec<_> = server.get("args").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let line = std::iter::once(command).chain(args.into_iter().map(str::to_owned)).collect::<Vec<_>>().join(" ");
    format!("{name} ({line})")
}

fn listed(items: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut text = items.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
    if items.len() > SHOWN { text.push_str(&format!(", and {} more", items.len() - SHOWN)) }
    text
}

/// Direct children of a directory inside the bundle: symlinks are skipped, and an oversized listing is an error.
fn children(root: &Path, relative: &str) -> Result<Vec<(PathBuf, String)>, String> {
    let dir = omgui_util::fs::confine(root, Path::new(relative)).map_err(|err| format!("{relative}: {err}"))?;
    match std::fs::symlink_metadata(&dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("{relative}: {err}")),
        Ok(meta) if meta.file_type().is_symlink() => return Err(format!("{relative} is a symlink")),
        Ok(meta) if !meta.file_type().is_dir() => return Err(format!("{relative} is not a directory")),
        Ok(_) => {}
    }
    let entries = std::fs::read_dir(dir).map_err(|err| format!("{relative}: {err}"))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("{relative}: {err}"))?;
        if names.len() >= LIMIT { return Err(format!("{relative} lists more than {LIMIT} entries")) }
        if entry.file_type().is_ok_and(|kind| kind.is_symlink()) { continue }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') { continue }
        names.push((entry.path(), name));
    }
    names.sort_by(|left, right| left.1.cmp(&right.1));
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn bundle() -> (tempfile::TempDir, Plugin) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bundle");
        write(&root.join(".claude-plugin/plugin.json"), r#"{"name":"alpha","license":"MIT","repository":"https://example.com/repo","keywords":["a","b"],"lspServers":{"rust":{}}}"#);
        write(&root.join("skills/review/SKILL.md"), "---\nname: review\n---\n");
        write(&root.join("skills/notes.md"), "not a skill\n");
        write(&root.join("commands/plan.md"), "plan\n");
        write(&root.join("agents/helper.md"), "agent\n");
        write(&root.join("hooks/hooks.json"), r#"{"hooks":{"PreToolUse":[{"matcher":"x","hooks":[]}],"Stop":[]}}"#);
        write(&root.join(".mcp.json"), r#"{"files":{"command":"npx","args":["-y","server-files"]}}"#);
        let plugin = Plugin { id: "alpha@market".into(), name: "alpha".into(), catalog: Some("market".into()), local: Some(root), ..Plugin::default() };
        (dir, plugin)
    }

    #[tokio::test]
    async fn inspects_a_local_bundle_and_warns_about_what_it_runs() {
        let (_dir, plugin) = bundle();
        let details = details("claude", &plugin).await;
        let components = details.components.as_ref().unwrap();
        let listed: Vec<_> = components.iter().map(|component| (component.kind, component.name.as_str())).collect();
        assert_eq!(listed, [
            (ComponentKind::Skill, "review"),
            (ComponentKind::Command, "plan"),
            (ComponentKind::Agent, "helper"),
            (ComponentKind::McpServer, "files"),
            (ComponentKind::Hook, "PreToolUse"),
            (ComponentKind::Hook, "Stop"),
            (ComponentKind::Lsp, "rust"),
        ]);
        assert_eq!(details.facts, vec![("License", "MIT".to_owned()), ("Repository", "https://example.com/repo".to_owned()), ("Keywords", "a, b".to_owned())]);
        assert!(details.warnings.iter().any(|warning| warning.starts_with("Starts MCP servers: files (npx -y server-files).")));
        assert!(details.warnings.iter().any(|warning| warning == "Runs hooks: commands execute on harness events."));
    }

    #[tokio::test]
    async fn reads_both_mcp_manifest_shapes_and_omp_extensions() {
        let (_dir, plugin) = bundle();
        let root = plugin.local.clone().unwrap();
        write(&root.join(".mcp.json"), r#"{"mcpServers":{"remote":{"url":"https://example.com"}}}"#);
        write(&root.join("package.json"), r#"{"name":"alpha","omp":{"extensions":["dist/index.js",{"name":"tools"}]}}"#);
        let details = details("omp", &plugin).await;
        let components = details.components.as_ref().unwrap();
        assert!(components.iter().any(|component| component.kind == ComponentKind::McpServer && component.name == "remote"));
        assert_eq!(components.iter().filter(|component| component.kind == ComponentKind::Extension).map(|component| component.name.as_str()).collect::<Vec<_>>(), ["dist/index.js", "tools"]);
        assert!(details.warnings.iter().any(|warning| warning == "Loads executable extensions."));
    }

    #[tokio::test]
    async fn reads_a_codex_connector_bundle() {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join(".codex-plugin/plugin.json"), r#"{"name":"github","license":"MIT","repository":"https://github.com/openai/plugins","apps":"./.app.json"}"#);
        write(&dir.path().join(".app.json"), r#"{"apps":{"github":{"id":"connector_1","required":true}}}"#);
        let plugin = Plugin { id: "github@remote".into(), name: "github".into(), local: Some(dir.path().to_owned()), ..Plugin::default() };
        let details = details("codex", &plugin).await;
        assert_eq!(details.components, Ok(Vec::new()), "an inspected connector bundle is known, not unknown");
        assert_eq!(details.facts, vec![("License", "MIT".to_owned()), ("Repository", "https://github.com/openai/plugins".to_owned()), ("Hosted apps", "github".to_owned())]);
        assert_eq!(details.warnings, ["Connects to hosted apps: github. Codex asks you to sign in to them."]);
    }

    #[tokio::test]
    async fn a_missing_bundle_is_unknown_not_empty() {
        let not_local = details("claude", &Plugin::default()).await;
        assert_eq!(not_local.components.unwrap_err(), UNKNOWN);
        let installed = Plugin { local: Some(PathBuf::from("/definitely/absent")), ..Plugin::default() };
        assert_eq!(details("claude", &installed).await.components.unwrap_err(), UNKNOWN);
    }

    #[tokio::test]
    async fn a_malformed_manifest_fails_the_inspection_instead_of_listing_a_partial_bundle() {
        let (_dir, plugin) = bundle();
        write(&plugin.local.clone().unwrap().join("hooks/hooks.json"), "{not json");
        let details = details("claude", &plugin).await;
        let problem = details.components.unwrap_err();
        assert!(problem.starts_with("Could not fully inspect the bundle:"), "{problem}");
        assert!(problem.contains("hooks/hooks.json"), "{problem}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinks_are_not_followed() {
        use std::os::unix::fs::symlink;
        let (dir, plugin) = bundle();
        let root = plugin.local.clone().unwrap();
        let outside = dir.path().join("outside");
        write(&outside.join("SKILL.md"), "---\nname: escaped\n---\n");
        std::fs::create_dir_all(root.join("skills")).unwrap();
        symlink(&outside, root.join("skills/escaped")).unwrap();
        symlink(&outside.join("SKILL.md"), root.join("commands/link.md")).unwrap();
        let details = details("claude", &plugin).await;
        let components = details.components.unwrap();
        assert!(!components.iter().any(|component| component.name == "escaped" || component.name == "link"), "{components:?}");
    }
}
