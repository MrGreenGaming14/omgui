use super::*;
use serde_json::json;
use std::fs;

#[test]
fn project_scopes_filter_to_the_workspace_and_keep_overlapping_scopes() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let project = temp.path().join("project");
    let nested = project.join("packages").join("app");
    let other = temp.path().join("other");
    for dir in [&nested, &other, &project.join(".git"), &temp.path().join(".git")] {
        fs::create_dir_all(dir).unwrap();
    }
    // `project` is a repository; the stray empty `.git` above both projects is not one, so `other` stays out of scope.
    fs::write(project.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    assert_ne!(git_root(&other), Some(temp.path()));
    let plugins = config.join("plugins");
    fs::create_dir_all(&plugins).unwrap();
    let registry = json!({"version": 2, "plugins": {
        "alpha@market": [{"scope": "user", "version": "1.0"}],
        "beta@market": [
            {"scope": "project", "projectPath": project.to_string_lossy(), "version": "1.2"},
            {"scope": "user", "version": "1.1"}
        ],
        "gamma@market": [{"scope": "local", "projectPath": other.to_string_lossy(), "version": "2.0"}],
        "delta@market": [{"scope": "local", "projectPath": nested.to_string_lossy(), "version": "3.0"}],
        "epsilon@market": [{"scope": "local", "version": "9.0"}]
    }});
    fs::write(plugins.join("installed_plugins.json"), serde_json::to_vec(&registry).unwrap()).unwrap();
    let inventory = list_at(&config, &plugins, &nested);
    let rows: Vec<_> = inventory.installed.rows.iter().map(|plugin| (plugin.id.as_str(), plugin.scope.as_deref())).collect();
    assert_eq!(
        rows,
        [
            ("alpha@market", Some("user")),
            ("beta@market", Some("project")),
            ("beta@market", Some("user")),
            ("delta@market", Some("local")),
        ]
    );
}

#[test]
fn missing_catalogs_keep_other_marketplaces_and_installed_rows() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = temp.path().join("custom-plugin-cache");
    let cached = temp.path().join("cached");
    let empty = temp.path().join("empty-cache");
    fs::create_dir_all(&plugins).unwrap();
    fs::create_dir_all(&cached).unwrap();
    fs::create_dir_all(&empty).unwrap();
    let registry = json!({"version": 2, "plugins": {
        "alpha@cached": [{"scope": "user", "version": "1.0"}]
    }});
    fs::write(plugins.join("installed_plugins.json"), serde_json::to_vec(&registry).unwrap()).unwrap();
    let catalog_path = cached.join("custom.json");
    let manifest = json!({"name": "cached", "plugins": [
        {"name": "alpha", "version": "1.0"},
        {"name": "delta", "version": "2.0"},
        {"name": "invalid", "version": 42}
    ]});
    fs::write(&catalog_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let marketplaces = json!({
        "cached": {"installLocation": cached.to_string_lossy(), "source": {"source": "git", "path": "custom.json"}},
        "file": {"installLocation": catalog_path.to_string_lossy(), "source": {"source": "file"}},
        "empty": {"installLocation": empty.to_string_lossy()},
        "hosted": {"source": {"source": "claude.ai"}}
    });
    fs::write(plugins.join("known_marketplaces.json"), serde_json::to_vec(&marketplaces).unwrap()).unwrap();
    let inventory = list_at(&config, &plugins, temp.path());
    let installed: Vec<_> = inventory.installed.rows.iter().map(|plugin| plugin.id.as_str()).collect();
    assert_eq!(installed, ["alpha@cached"]);
    let available: Vec<_> = inventory.available.rows.iter().map(|plugin| plugin.id.as_str()).collect();
    assert_eq!(available, ["delta@cached", "alpha@file", "delta@file"]);
    assert!(inventory.available.notices.iter().any(|notice| notice.contains("Skipped 1 invalid")));
    assert!(inventory.available.notices.iter().any(|notice| notice.contains("catalog for empty")));
    assert!(inventory.available.notices.iter().any(|notice| notice.as_str() == "No local catalog for marketplace hosted."));
}

#[test]
fn legacy_registry_is_read_as_user_scope() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    fs::create_dir_all(&plugins).unwrap();
    let registry = json!({"version": 1, "plugins": {
        "legacy@market": {"version": "0.9", "installedAt": "2025-01-01T00:00:00Z", "installPath": temp.path().join("legacy")}
    }});
    fs::write(plugins.join("installed_plugins.json"), serde_json::to_vec(&registry).unwrap()).unwrap();
    let inventory = list_at(&config, &plugins, temp.path());
    assert_eq!(inventory.installed.rows.len(), 1);
    let plugin = &inventory.installed.rows[0];
    assert_eq!((plugin.id.as_str(), plugin.version.as_deref(), plugin.scope.as_deref()), ("legacy@market", Some("0.9"), Some("user")));
}

#[test]
fn unsupported_registry_version_and_synced_plugins_are_reported() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    fs::create_dir_all(plugins.join("synced").join("example")).unwrap();
    fs::write(plugins.join("installed_plugins.json"), br#"{"version":3,"plugins":{}}"#).unwrap();
    let inventory = list_at(&config, &plugins, temp.path());
    assert!(inventory.installed.rows.is_empty());
    assert!(inventory.installed.notices.iter().any(|notice| notice.contains("unsupported version 3")));
    assert!(inventory.installed.notices.iter().any(|notice| notice.contains("synced from claude.ai")));
}

#[test]
fn catalog_entries_carry_metadata_and_resolve_sources_inside_the_checkout() {
    use crate::plugins::Source;
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    let checkout = temp.path().join("checkout");
    fs::create_dir_all(&plugins).unwrap();
    fs::create_dir_all(checkout.join("plugins").join("good")).unwrap();
    fs::create_dir_all(checkout.join(".claude-plugin")).unwrap();
    let manifest = json!({"name": "market", "plugins": [
        {"name": "good", "version": "1.0", "description": "Nice", "author": {"name": "Ada"},
         "category": "review", "homepage": "https://example.com/good", "source": "./plugins/good"},
        {"name": "escape", "source": "../escape"}
    ]});
    fs::write(checkout.join(".claude-plugin/marketplace.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
    let marketplaces = json!({"market": {
        "installLocation": checkout.to_string_lossy(),
        "source": {"source": "git", "path": ".claude-plugin/marketplace.json"}
    }});
    fs::write(plugins.join("known_marketplaces.json"), serde_json::to_vec(&marketplaces).unwrap()).unwrap();

    let inventory = list_at(&config, &plugins, temp.path());
    let row = |name: &str| inventory.available.rows.iter().find(|plugin| plugin.name == name).unwrap();
    let good = row("good");
    assert_eq!(
        (good.description.as_deref(), good.publisher.as_deref(), good.category.as_deref(), good.homepage.as_deref()),
        (Some("Nice"), Some("Ada"), Some("review"), Some("https://example.com/good"))
    );
    assert_eq!(good.source, Some(Source::Path("./plugins/good".into())));
    assert_eq!(good.local, Some(omgui_util::fs::canonicalize(checkout.join("plugins/good")).unwrap()));
    assert_eq!(row("escape").local, None);
}

#[test]
fn absolute_catalog_sources_are_shown_but_never_local() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    let checkout = temp.path().join("checkout");
    let outside = temp.path().join("outside");
    fs::create_dir_all(checkout.join(".claude-plugin")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    let manifest = json!({"plugins": [{"name": "outside", "source": outside.to_string_lossy()}]});
    fs::write(checkout.join(".claude-plugin/marketplace.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
    let marketplaces = json!({"market": {"installLocation": checkout.to_string_lossy(), "source": {"source": "git"}}});
    fs::write(plugins.join("known_marketplaces.json"), serde_json::to_vec(&marketplaces).unwrap()).unwrap();

    let inventory = list_at(&config, &plugins, temp.path());
    let row = &inventory.available.rows[0];
    assert_eq!(row.source, Some(crate::plugins::Source::Path(outside.clone())));
    assert_eq!(row.local, None);
}

#[test]
fn catalog_metadata_enriches_every_scope_of_an_installed_plugin() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    let checkout = temp.path().join("checkout");
    fs::create_dir_all(checkout.join(".claude-plugin")).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let registry = json!({"version": 2, "plugins": {
        "alpha@market": [
            {"scope": "user", "version": "1.0"},
            {"scope": "project", "projectPath": project.to_string_lossy(), "version": "1.0"}
        ]
    }});
    fs::write(plugins.join("installed_plugins.json"), serde_json::to_vec(&registry).unwrap()).unwrap();
    let manifest = json!({"plugins": [{"name": "alpha", "description": "Nice"}]});
    fs::write(checkout.join(".claude-plugin/marketplace.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
    let marketplaces = json!({"market": {"installLocation": checkout.to_string_lossy(), "source": {"source": "git"}}});
    fs::write(plugins.join("known_marketplaces.json"), serde_json::to_vec(&marketplaces).unwrap()).unwrap();

    let inventory = list_at(&config, &plugins, &project);
    assert_eq!(inventory.installed.rows.len(), 2);
    assert!(inventory.installed.rows.iter().all(|plugin| plugin.description.as_deref() == Some("Nice")));
    assert!(inventory.available.rows.is_empty());
}

#[test]
fn the_same_name_in_two_catalogs_stays_two_plugins() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    fs::create_dir_all(&plugins).unwrap();
    let mut marketplaces = serde_json::Map::new();
    for name in ["one", "two"] {
        let checkout = temp.path().join(name);
        fs::create_dir_all(checkout.join(".claude-plugin")).unwrap();
        fs::write(checkout.join(".claude-plugin/marketplace.json"), br#"{"plugins":[{"name":"dup","source":"./dup"}]}"#).unwrap();
        marketplaces.insert(name.into(), json!({"installLocation": checkout.to_string_lossy(), "source": {"source": "git"}}));
    }
    fs::write(plugins.join("known_marketplaces.json"), serde_json::to_vec(&marketplaces).unwrap()).unwrap();

    let inventory = list_at(&config, &plugins, temp.path());
    let ids: Vec<_> = inventory.available.rows.iter().map(|plugin| plugin.id.as_str()).collect();
    assert_eq!(ids, ["dup@one", "dup@two"]);
}

#[test]
fn enabled_state_comes_from_the_scope_settings() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    let project = temp.path().join("project");
    fs::create_dir_all(project.join(".claude")).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    let registry = json!({"version": 2, "plugins": {
        "alpha@market": [{"scope": "user", "version": "1.0"}],
        "beta@market": [{"scope": "project", "projectPath": project.to_string_lossy(), "version": "2.0"}],
        "delta@market": [{"scope": "project", "projectPath": project.to_string_lossy(), "version": "4.0"}],
        "epsilon@market": [{"scope": "project", "projectPath": project.to_string_lossy(), "version": "5.0"}],
        "gamma@market": [{"scope": "local", "projectPath": project.to_string_lossy(), "version": "3.0"}],
        "tool@builtin": [{"scope": "user", "version": "unknown"}]
    }});
    fs::write(plugins.join("installed_plugins.json"), serde_json::to_vec(&registry).unwrap()).unwrap();
    fs::write(config.join("settings.json"), br#"{"enabledPlugins":{"alpha@market":false}}"#).unwrap();
    fs::write(project.join(".claude/settings.json"), br#"{"enabledPlugins":{"beta@market":true,"delta@market":false}}"#).unwrap();
    fs::write(project.join(".claude/settings.local.json"), br#"{"enabledPlugins":{"gamma@market":false}}"#).unwrap();
    let inventory = list_at(&config, &plugins, &project);
    let enabled: Vec<_> = inventory.installed.rows.iter().map(|plugin| (plugin.id.as_str(), plugin.installed)).collect();
    assert_eq!(
        enabled,
        [
            ("alpha@market", Installed::Yes { enabled: Some(false) }),
            ("beta@market", Installed::Yes { enabled: Some(true) }),
            ("delta@market", Installed::Yes { enabled: Some(false) }),
            ("epsilon@market", Installed::Yes { enabled: Some(true) }),
            ("gamma@market", Installed::Yes { enabled: Some(false) }),
        ]
    );
}

#[test]
fn unreadable_or_ill_typed_settings_leave_the_enable_state_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    let project = temp.path().join("project");
    fs::create_dir_all(project.join(".claude")).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    let registry = json!({"version": 2, "plugins": {
        "alpha@market": [{"scope": "user", "version": "1.0"}],
        "beta@market": [{"scope": "project", "projectPath": project.to_string_lossy(), "version": "2.0"}],
        "gamma@market": [{"scope": "project", "projectPath": project.to_string_lossy(), "version": "3.0"}]
    }});
    fs::write(plugins.join("installed_plugins.json"), serde_json::to_vec(&registry).unwrap()).unwrap();
    fs::write(config.join("settings.json"), b"{not json").unwrap();
    fs::write(project.join(".claude/settings.json"), br#"{"enabledPlugins":{"beta@market":"yes","gamma@market":true}}"#).unwrap();
    let inventory = list_at(&config, &plugins, &project);
    let enabled: Vec<_> = inventory.installed.rows.iter().map(|plugin| (plugin.id.as_str(), plugin.installed)).collect();
    assert_eq!(
        enabled,
        [
            ("alpha@market", Installed::Yes { enabled: None }),
            ("beta@market", Installed::Yes { enabled: None }),
            ("gamma@market", Installed::Yes { enabled: Some(true) }),
        ]
    );
}

#[test]
fn builtin_catalog_rows_are_excluded() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let plugins = config.join("plugins");
    let checkout = temp.path().join("checkout");
    fs::create_dir_all(checkout.join(".claude-plugin")).unwrap();
    fs::create_dir_all(&plugins).unwrap();
    fs::write(checkout.join(".claude-plugin/marketplace.json"), br#"{"plugins":[{"name":"tool","source":"./tool"}]}"#).unwrap();
    let marketplaces = json!({"builtin": {"installLocation": checkout.to_string_lossy(), "source": {"source": "git"}}});
    fs::write(plugins.join("known_marketplaces.json"), serde_json::to_vec(&marketplaces).unwrap()).unwrap();
    let inventory = list_at(&config, &plugins, temp.path());
    assert!(inventory.available.rows.is_empty());
}
