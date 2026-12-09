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
#[path = "claude_tests.rs"]
mod tests;
