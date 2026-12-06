use super::{Installed, Inventory, Listing, Plugin, catalog, read_json};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) fn list(home: &Path, cwd: &Path) -> Inventory {
    let config = crate::kit::native::tool_home("CLAUDE_CONFIG_DIR", home, ".claude");
    let cache = crate::kit::native::tool_home("CLAUDE_CODE_PLUGIN_CACHE_DIR", &config, "plugins");
    list_at(&config, &cache, cwd)
}

fn list_at(config: &Path, plugins: &Path, cwd: &Path) -> Inventory {
    let mut inventory = Inventory::default();
    read_installed(&plugins.join("installed_plugins.json"), config, cwd, &mut inventory.installed);
    if !inventory.installed.notices.is_empty() {
        inventory.available.notices.push("Install state is incomplete; catalog results may include installed plugins.".into());
    }
    if config.join("plugins/synced").read_dir().is_ok_and(|mut entries| entries.next().is_some()) {
        inventory
            .installed
            .notices
            .push("Plugins synced from claude.ai are not listed: Claude keeps no local install records for them.".into());
    }
    read_catalogs(&plugins.join("known_marketplaces.json"), &mut inventory.installed.rows, &mut inventory.available);
    inventory
}

fn read_installed(path: &Path, config: &Path, cwd: &Path, out: &mut Listing) {
    let value = match read_json::<Value>(path) {
        Ok(Some(value)) => value,
        Ok(None) => return,
        Err(err) => return out.notices.push(format!("Could not read Claude's installed plugin registry: {err}")),
    };
    let cwd = omgui_util::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let git = git_root(&cwd);
    match value.get("version").and_then(Value::as_u64) {
        Some(2) => match serde_json::from_value::<Registry>(value) {
            Ok(registry) => {
                for (id, installs) in registry.plugins {
                    if id.ends_with("@builtin") {
                        continue;
                    }
                    for install in installs {
                        if visible(&install, &cwd, git) {
                            let enabled = enabled(&settings_path(config, &install), &id);
                            let mut plugin = Plugin::qualified(id.clone(), install.version, install.scope);
                            plugin.installed_at(install.install_path.and_then(|path| super::proven_dir(&path)));
                            plugin.installed = Installed::Yes { enabled };
                            out.rows.push(plugin);
                        }
                    }
                }
            }
            Err(err) => out.notices.push(format!("Invalid Claude plugin registry: {err}")),
        },
        Some(1) => match serde_json::from_value::<LegacyRegistry>(value) {
            Ok(registry) => {
                out.rows.extend(registry.plugins.into_iter().filter(|(id, _)| !id.ends_with("@builtin")).map(|(id, install)| {
                    let enabled = enabled(&config.join("settings.json"), &id);
                    let mut plugin = Plugin::qualified(id, install.version, Some("user".into()));
                    plugin.installed_at(install.install_path.and_then(|path| super::proven_dir(&path)));
                    plugin.installed = Installed::Yes { enabled };
                    plugin
                }));
            }
            Err(err) => out.notices.push(format!("Invalid Claude plugin registry: {err}")),
        },
        Some(version) => out.notices.push(format!("Claude's installed plugin registry uses unsupported version {version}.")),
        None => out.notices.push("Claude's installed plugin registry has no supported version.".into()),
    }
}

/// The settings file that records `enabledPlugins` for one installed copy.
fn settings_path(config: &Path, install: &Install) -> PathBuf {
    match (install.scope.as_deref(), &install.project_path) {
        (Some("project"), Some(project)) => project.join(".claude").join("settings.json"),
        (Some("local"), Some(project)) => project.join(".claude").join("settings.local.json"),
        _ => config.join("settings.json"),
    }
}

/// `enabledPlugins` decides whether an installed copy is on; only an absent file or key means on.
fn enabled(settings: &Path, id: &str) -> Option<bool> {
    match read_json::<Value>(settings) {
        Ok(None) => Some(true),
        Ok(Some(value)) => match value.get("enabledPlugins") {
            None => Some(true),
            Some(Value::Object(plugins)) => match plugins.get(id) {
                None => Some(true),
                Some(Value::Bool(enabled)) => Some(*enabled),
                Some(_) => None,
            },
            Some(_) => None,
        },
        Err(_) => None,
    }
}

/// `enabledPlugins[id]` for one scope, read through the same settings files `list` uses.
pub(super) fn scope_enabled(scope: &str, cwd: &Path, config: Option<&Path>, id: &str) -> Option<bool> {
    let path = match scope {
        "project" => cwd.join(".claude").join("settings.json"),
        "local" => cwd.join(".claude").join("settings.local.json"),
        _ => config?.join("settings.json"),
    };
    enabled(&path, id)
}

fn read_catalogs(path: &Path, installed: &mut [Plugin], out: &mut Listing) {
    let marketplaces = match read_json::<BTreeMap<String, Value>>(path) {
        Ok(Some(marketplaces)) if !marketplaces.is_empty() => marketplaces,
        Ok(_) => return out.notices.push("No Claude plugin marketplaces are cached.".into()),
        Err(err) => return out.notices.push(format!("Could not read Claude's plugin marketplaces: {err}")),
    };
    for (name, marketplace) in marketplaces {
        let Some(location) = marketplace.get("installLocation").and_then(Value::as_str).map(Path::new).filter(|p| p.is_absolute()) else {
            out.notices.push(format!("No local catalog for marketplace {name}."));
            continue;
        };
        let source = &marketplace["source"];
        let path = if source["source"] == "file" || location.is_file() {
            location.to_owned()
        } else {
            let manifest = Path::new(source["path"].as_str().unwrap_or(".claude-plugin/marketplace.json"));
            if manifest.is_absolute() || manifest.components().any(|component| component == std::path::Component::ParentDir) {
                out.notices.push(format!("Invalid manifest path for marketplace {name}."));
                continue;
            }
            location.join(manifest)
        };
        let root = if location.is_dir() { location.to_owned() } else { path.parent().map_or_else(|| location.to_owned(), Path::to_owned) };
        catalog(out, &path, &name, installed, Some(&root));
        out.rows.retain(|plugin| !plugin.id.ends_with("@builtin"));
    }
}

fn visible(install: &Install, cwd: &Path, git: Option<&Path>) -> bool {
    match (install.scope.as_deref(), &install.project_path) {
        (Some("project" | "local"), Some(project)) => {
            let project = omgui_util::fs::canonicalize(project).unwrap_or_else(|_| project.clone());
            cwd.starts_with(&project) || git.is_some_and(|git| git_root(&project) == Some(git))
        }
        (Some("project" | "local"), None) => false,
        _ => true,
    }
}

/// Nearest ancestor that is a git work tree: `.git` is a repository directory (has `HEAD`) or a worktree/submodule `gitdir:` file. An empty `.git` directory is not a repository.
fn git_root(path: &Path) -> Option<&Path> {
    path.ancestors().find(|dir| {
        let git = dir.join(".git");
        git.join("HEAD").is_file() || git.is_file()
    })
}

#[derive(Deserialize)]
struct Registry {
    plugins: BTreeMap<String, Vec<Install>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Install {
    scope: Option<String>,
    project_path: Option<PathBuf>,
    version: Option<String>,
    #[serde(rename = "installPath", default)]
    install_path: Option<PathBuf>,
}

#[derive(Deserialize)]
struct LegacyRegistry {
    plugins: BTreeMap<String, LegacyInstall>,
}

#[derive(Deserialize)]
struct LegacyInstall {
    version: Option<String>,
    #[serde(rename = "installPath", default)]
    install_path: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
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
}
