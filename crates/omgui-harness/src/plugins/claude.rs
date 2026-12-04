use super::{Inventory, Listing, Plugin, catalog, read_json};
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
    read_installed(&plugins.join("installed_plugins.json"), cwd, &mut inventory.installed);
    if !inventory.installed.notices.is_empty() {
        inventory.available.notices.push("Install state is incomplete; catalog results may include installed plugins.".into());
    }
    if config.join("plugins/synced").read_dir().is_ok_and(|mut entries| entries.next().is_some()) {
        inventory
            .installed
            .notices
            .push("Plugins synced from claude.ai are not listed: Claude keeps no local install records for them.".into());
    }
    read_catalogs(&plugins.join("known_marketplaces.json"), &inventory.installed.rows, &mut inventory.available);
    inventory
}

fn read_installed(path: &Path, cwd: &Path, out: &mut Listing) {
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
                    for install in installs {
                        if visible(&install, &cwd, git) {
                            out.rows.push(Plugin::qualified(id.clone(), install.version, install.scope));
                        }
                    }
                }
            }
            Err(err) => out.notices.push(format!("Invalid Claude plugin registry: {err}")),
        },
        Some(1) => match serde_json::from_value::<LegacyRegistry>(value) {
            Ok(registry) => {
                out.rows.extend(registry.plugins.into_iter().map(|(id, install)| {
                    Plugin::qualified(id, install.version, Some("user".into()))
                }));
            }
            Err(err) => out.notices.push(format!("Invalid Claude plugin registry: {err}")),
        },
        Some(version) => out.notices.push(format!("Claude's installed plugin registry uses unsupported version {version}.")),
        None => out.notices.push("Claude's installed plugin registry has no supported version.".into()),
    }
}

fn read_catalogs(path: &Path, installed: &[Plugin], out: &mut Listing) {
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
        catalog(out, &path, &name, installed);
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
}

#[derive(Deserialize)]
struct LegacyRegistry {
    plugins: BTreeMap<String, LegacyInstall>,
}

#[derive(Deserialize)]
struct LegacyInstall {
    version: Option<String>,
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
}
