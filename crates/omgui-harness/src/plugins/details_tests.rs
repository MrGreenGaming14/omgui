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
