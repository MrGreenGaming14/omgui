//! Read omp's native plugin metadata without launching the harness or migrating its configuration.

use super::{Installed, Inventory, Listing, Plugin, Source, catalog, proven_dir, read_json};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct InstalledRegistry {
    version: serde_json::Value,
    plugins: BTreeMap<String, Vec<InstalledEntry>>,
}

#[derive(Deserialize)]
struct InstalledEntry {
    scope: Option<String>,
    version: Option<String>,
    #[serde(rename = "installPath", default)]
    install_path: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RuntimeConfig {
    plugins: Option<BTreeMap<String, LockEntry>>,
}

#[derive(Deserialize, Default)]
struct LockEntry {
    enabled: Option<bool>,
}

#[derive(Deserialize, Default)]
struct Package {
    name: Option<String>,
    version: Option<String>,
    #[serde(default)]
    dependencies: BTreeMap<String, serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct Marketplaces {
    version: serde_json::Value,
    marketplaces: Vec<Marketplace>,
}

#[derive(Deserialize)]
struct Marketplace {
    #[serde(default)]
    name: String,
    #[serde(rename = "catalogPath", default)]
    catalog_path: Option<String>,
}

pub(super) fn list(home: &Path, cwd: &Path) -> Inventory {
    let config = config_dir();
    let paths = match marketplace_paths(home) {
        Ok(paths) => paths,
        Err(message) => return Inventory::unavailable(message),
    };
    list_at(home, cwd, &config, &paths.base, &paths.root)
}

/// The omp profile directories that hold `marketplaces.json`; shared by listing and the marketplace action.
#[derive(Clone, Debug)]
pub(super) struct MarketplacePaths {
    pub base: PathBuf,
    pub root: PathBuf,
}

pub(super) fn marketplace_paths(home: &Path) -> Result<MarketplacePaths, String> {
    let profile = std::env::var("OMP_PROFILE").or_else(|_| std::env::var("PI_PROFILE")).unwrap_or_default();
    let profile = profile_name(&profile).map_err(|()| "Invalid omp profile name.".to_owned())?;
    let base = profiled(home.join(config_dir()), profile);
    let root = xdg_root(&base, profile).unwrap_or_else(|| base.clone());
    Ok(MarketplacePaths { base, root })
}

/// The registered marketplace names, read without letting omp migrate the legacy registry.
pub(super) fn marketplace_names(paths: &MarketplacePaths) -> Result<BTreeSet<String>, String> {
    let mut result = read_json::<Marketplaces>(&paths.root.join("marketplaces.json"));
    if matches!(result, Ok(None)) && paths.root != paths.base {
        result = read_json(&paths.base.join("marketplaces.json"));
    }
    match result {
        Ok(None) => Ok(BTreeSet::new()),
        Ok(Some(registry)) if registry.version.as_u64() == Some(1) => {
            Ok(registry.marketplaces.into_iter().map(|marketplace| marketplace.name).filter(|name| !name.is_empty()).collect())
        }
        Ok(Some(registry)) => Err(format!("omp's marketplace registry has unsupported version {}.", registry.version)),
        Err(err) => Err(format!("Could not read omp's marketplace registry: {err}")),
    }
}

fn list_at(home: &Path, cwd: &Path, config: &Path, base: &Path, root: &Path) -> Inventory {
    let plugins = root.join("plugins");
    let mut inventory = Inventory::default();
    let installs = read_installed(&mut inventory.installed, &plugins, "user");
    read_runtime(&mut inventory.installed, &plugins, &installs);
    if let Some(project) = project_plugins(cwd, home, &home.join(config), config) {
        read_installed(&mut inventory.installed, &project, "project");
    }
    if !inventory.installed.notices.is_empty() {
        inventory.available.notices.push("Install state is incomplete; catalog results may include installed plugins.".into());
    }
    read_marketplaces(&mut inventory, home, base, root);
    inventory
}

fn read_installed(out: &mut Listing, plugins: &Path, fallback_scope: &str) -> Vec<PathBuf> {
    let mut installs = Vec::new();
    let path = plugins.join("installed_plugins.json");
    let registry = match read_json::<InstalledRegistry>(&path) {
        Ok(Some(registry)) if registry.version.is_number() => registry,
        Ok(Some(_)) => {
            out.notices.push(format!("Ignoring {fallback_scope} omp plugin registry `{}` with an unsupported version.", path.display()));
            return installs;
        }
        Ok(None) => return installs,
        Err(err) => {
            out.notices.push(format!("Could not read {fallback_scope} omp plugin registry `{}`: {err}", path.display()));
            return installs;
        }
    };
    for (id, entries) in registry.plugins {
        if id.is_empty() {
            continue;
        }
        for entry in entries {
            let InstalledEntry { scope, version, install_path, enabled } = entry;
            let scope = scope.filter(|scope| scope == "user" || scope == "project").unwrap_or_else(|| fallback_scope.to_owned());
            let local = install_path.and_then(|path| proven_dir(Path::new(&path)));
            if fallback_scope == "user" && let Some(path) = &local {
                installs.push(path.clone());
            }
            let mut plugin = Plugin::qualified(id.clone(), version, Some(scope));
            plugin.installed_at(local);
            plugin.installed = Installed::Yes { enabled: Some(enabled.unwrap_or(true)) };
            out.rows.push(plugin);
        }
    }
    installs
}

fn read_runtime(out: &mut Listing, plugins: &Path, marketplace_installs: &[PathBuf]) {
    let deps = runtime_file::<Package>(out, &plugins.join("package.json")).dependencies;
    let lock = runtime_file::<RuntimeConfig>(out, &plugins.join("omp-plugins.lock.json")).plugins.unwrap_or_default();
    let module_dir = plugins.join("node_modules");
    let names: BTreeSet<_> = deps.keys().chain(lock.keys()).collect();
    for name in names.into_iter().filter(|name| package_name(name)) {
        let module = module_dir.join(name);
        if !deps.contains_key(name) && !marketplace_installs.is_empty()
            && std::fs::canonicalize(&module).is_ok_and(|path| marketplace_installs.contains(&path)) { continue }
        match read_json::<Package>(&module.join("package.json")) {
            Ok(Some(package)) => {
                let id = package.name.filter(|name| !name.is_empty()).unwrap_or_else(|| name.clone());
                out.rows.push(Plugin {
                    name: id.clone(),
                    id: id.clone(),
                    version: package.version,
                    scope: Some("user".into()),
                    installed: Installed::Yes { enabled: lock.get(name.as_str()).and_then(|entry| entry.enabled) },
                    source: Some(Source::Npm(id)),
                    local: proven_dir(&module),
                    ..Plugin::default()
                });
            }
            Ok(None) => {}
            Err(err) => out.notices.push(format!("Could not read omp package {name}: {err}")),
        }
    }
}

fn runtime_file<T: serde::de::DeserializeOwned + Default>(out: &mut Listing, path: &Path) -> T {
    read_json(path).unwrap_or_else(|err| {
        out.notices.push(format!("Could not read omp package metadata: {err}"));
        None
    }).unwrap_or_default()
}

fn package_name(name: &str) -> bool {
    let valid = |part: &str| !part.is_empty() && part != "." && part != ".." && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
    match name.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').is_some_and(|(scope, name)| valid(scope) && valid(name)),
        None => valid(name),
    }
}

fn read_marketplaces(inventory: &mut Inventory, home: &Path, base: &Path, root: &Path) {
    let path = root.join("marketplaces.json");
    let mut result = read_json::<Marketplaces>(&path);
    // Read the legacy catalog in place instead of triggering omp's migration.
    if matches!(result, Ok(None)) && root != base {
        result = read_json(&base.join("marketplaces.json"));
    }
    let registry = match result {
        Ok(Some(registry)) => registry,
        Ok(None) => return inventory.available.notices.push("No omp plugin marketplaces are configured.".into()),
        Err(err) => {
            inventory.available.notices.push(format!("Could not read omp marketplace registry: {err}"));
            return;
        }
    };
    if registry.version.as_u64() != Some(1) {
        inventory.available.notices.push(format!("Ignoring omp marketplace registry `{}` with an unsupported version.", path.display()));
        return;
    }
    if registry.marketplaces.is_empty() {
        inventory.available.notices.push("No omp plugin marketplaces are configured.".into());
    }
    for marketplace in registry.marketplaces {
        if marketplace.name.is_empty() {
            inventory.available.notices.push(format!("Ignoring an unnamed entry in omp marketplace registry `{}`.", path.display()));
            continue;
        }
        let Some(catalog_path) = marketplace.catalog_path.filter(|path| !path.is_empty()) else {
            inventory.available.notices.push(format!("Marketplace {} has no cached catalog path.", marketplace.name));
            continue;
        };
        let catalog_path = expand_tilde(&catalog_path, home);
        if !catalog_path.is_absolute() {
            inventory.available.notices.push(format!("Invalid catalog path for marketplace {}.", marketplace.name));
            continue;
        }
        let checkout = catalog_path.parent().map(Path::to_owned);
        catalog(&mut inventory.available, &catalog_path, &marketplace.name, &mut inventory.installed.rows, checkout.as_deref());
    }
}

fn expand_tilde(path: &str, home: &Path) -> PathBuf {
    path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")).map_or_else(|| PathBuf::from(path), |rest| home.join(rest))
}

fn config_dir() -> PathBuf {
    std::env::var_os("PI_CONFIG_DIR").filter(|name| !name.is_empty()).map_or_else(|| PathBuf::from(".omp"), PathBuf::from)
}

fn profile_name(profile: &str) -> Result<Option<&str>, ()> {
    let profile = profile.trim();
    if profile.is_empty() || profile == "default" { return Ok(None) }
    let valid = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    (profile.len() <= 64 && valid(profile.as_bytes()[0]) && !profile.ends_with('.')
        && profile.bytes().all(|byte| valid(byte) || b"._-".contains(&byte))).then_some(Some(profile)).ok_or(())
}

fn profiled(root: PathBuf, profile: Option<&str>) -> PathBuf {
    match profile { Some(profile) => root.join("profiles").join(profile), None => root }
}

fn xdg_root(_base: &Path, _profile: Option<&str>) -> Option<PathBuf> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        if _profile.is_none() && std::env::var_os("PI_CODING_AGENT_DIR").is_some_and(|dir| !dir.is_empty() && Path::new(&dir) != _base.join("agent")) {
            return None;
        }
        let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME")?);
        if !data.is_absolute() {
            return None;
        }
        let root = profiled(data.join("omp"), _profile);
        return root.is_dir().then_some(root);
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    None
}

fn canonical(path: &Path) -> PathBuf { omgui_util::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()) }

fn project_plugins(cwd: &Path, home: &Path, user_config: &Path, legacy: &Path) -> Option<PathBuf> {
    let cwd = canonical(cwd);
    let user_config = canonical(user_config);
    let stops = [canonical(home), canonical(&std::env::temp_dir()), PathBuf::from("/tmp"), PathBuf::from("/var/tmp")];
    let path = cwd.ancestors().take_while(|dir| !stops.iter().any(|stop| stop.as_path() == *dir));
    let git = path.clone().find(|dir| dir.join(".git").exists());
    let legacy = (legacy != Path::new(".omp") && legacy.components().all(|component| matches!(component, std::path::Component::Normal(_)))).then_some(legacy);
    let mut fallback = None;
    for dir in path {
        let config = dir.join(".omp");
        if canonical(&config) == user_config { continue }
        let plugins = config.join("plugins");
        let old = legacy.map(|old| canonical(&dir.join(old))).filter(|old| old.starts_with(dir) && *old != user_config)
            .map(|old| old.join("plugins")).filter(|old| old.join("installed_plugins.json").exists());
        let foreign = git.is_none_or(|git| !dir.starts_with(git)) && config.join("agent").is_dir();
        if config.is_dir() && !foreign {
            return if plugins.join("installed_plugins.json").exists() { Some(plugins) } else { old.or(Some(plugins)) };
        }
        if old.is_some() { return old }
        if fallback.is_none() && dir.join(".git").exists() { fallback = Some(plugins); }
    }
    fallback
}

#[cfg(all(test, feature = "omp"))]
mod tests {
    use super::*;

    fn inventory(home: &Path, cwd: &Path) -> Inventory {
        let base = home.join(".omp");
        list_at(home, cwd, Path::new(".omp"), &base, &base)
    }

    fn write(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn write_catalog(home: &Path, name: &str, plugins: &str) -> String {
        let dir = home.join(".omp").join("catalogs");
        let path = dir.join(format!("{name}.json"));
        write(&path, &format!(r#"{{"name":"{name}","owner":{{"name":"owner"}},"plugins":[{plugins}]}}"#));
        path.display().to_string()
    }

    fn home() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn lists_installed_available_and_runtime_entries() {
        let dir = home();
        let home = dir.path().join("home");
        let plugins = home.join(".omp").join("plugins");
        write(&plugins.join("installed_plugins.json"), r#"{"version":2,"plugins":{"alpha@market":[{"scope":"user","version":"1.2.3","installPath":"/nowhere"}]}}"#);
        write(&plugins.join("omp-plugins.lock.json"), r#"{"plugins":{"dev-link":{"version":"9.9.9","enabled":true}}}"#);
        write(&plugins.join("node_modules/dev-link/package.json"), r#"{"name":"dev-link","version":"10.0.0"}"#);
        write(&plugins.join("package.json"), r#"{"dependencies":{"from-deps":"1.0.0","missing":"1.0.0"}}"#);
        write(&plugins.join("node_modules/from-deps/package.json"), r#"{"name":"from-deps","version":"1.0.0"}"#);
        let catalog = write_catalog(&home, "market", r#"{"name":"alpha","version":"1.0.0"},{"name":"beta","version":"2.0.0"}"#);
        write(&home.join(".omp").join("marketplaces.json"), &format!(r#"{{"version":1,"marketplaces":[{{"name":"market","catalogPath":{}}}]}}"#, serde_json::to_string(&catalog).unwrap()));
        let cwd = home.join("work");
        std::fs::create_dir(&cwd).unwrap();

        let inventory = inventory(&home, &cwd);

        let installed = |id: &str| inventory.installed.rows.iter().find(|plugin| plugin.id == id).unwrap();
        assert_eq!((installed("alpha@market").name.as_str(), installed("alpha@market").catalog.as_deref(), installed("alpha@market").version.as_deref(), installed("alpha@market").scope.as_deref()), ("alpha", Some("market"), Some("1.2.3"), Some("user")));
        assert_eq!((installed("dev-link").catalog.as_deref(), installed("dev-link").version.as_deref(), installed("dev-link").scope.as_deref()), (None, Some("10.0.0"), Some("user")));
        assert_eq!(installed("from-deps").version.as_deref(), Some("1.0.0"));
        assert!(!inventory.installed.rows.iter().any(|plugin| plugin.id == "missing"));
        assert!(inventory.available.rows.iter().any(|plugin| plugin.id == "beta@market" && plugin.version.as_deref() == Some("2.0.0") && plugin.scope.is_none()));
        assert!(inventory.installed.notices.is_empty() && inventory.available.notices.is_empty());
    }

    #[test]
    fn corrupt_sources_are_reported_without_hiding_good_catalogs() {
        let dir = home();
        let home = dir.path().join("home");
        let plugins = home.join(".omp").join("plugins");
        write(&plugins.join("installed_plugins.json"), r#"{"version":2,"plugins":[]}"#);
        let good = write_catalog(&home, "good", r#"{"name":"alpha","version":"1.0.0"}"#);
        let bad = home.join(".omp").join("catalogs").join("bad.json");
        write(&bad, "{not json");
        write(&home.join(".omp").join("marketplaces.json"), &format!(
            r#"{{"version":1,"marketplaces":[{{"name":"good","catalogPath":{}}},{{"name":"bad","catalogPath":{}}}]}}"#,
            serde_json::to_string(&good).unwrap(), serde_json::to_string(&bad.display().to_string()).unwrap()
        ));

        let inventory = inventory(&home, &home);

        assert_eq!(inventory.installed.notices.len(), 1);
        assert!(inventory.installed.notices[0].contains("installed_plugins.json"));
        assert!(inventory.available.notices.iter().any(|notice| notice.contains("bad")));
        assert!(inventory.available.notices.iter().any(|notice| notice.contains("Install state is incomplete")));
        assert!(inventory.available.rows.iter().any(|plugin| plugin.id == "alpha@good"));
    }

    #[test]
    fn project_scope_uses_the_nearest_omp_ancestor() {
        let dir = home();
        let home = dir.path().join("home");
        let project = home.join("project");
        let nested = project.join("src").join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir(project.join(".git")).unwrap();
        write(&home.join(".omp").join("plugins").join("installed_plugins.json"), r#"{"version":2,"plugins":{"user@market":[{"scope":"user","version":"1.0.0"}]}}"#);
        write(&project.join(".omp").join("plugins").join("installed_plugins.json"), r#"{"version":2,"plugins":{"proj@market":[{"scope":"project","version":"2.0.0","installPath":"/nowhere"}]}}"#);

        let inventory = inventory(&home, &nested);

        let row = |id: &str| inventory.installed.rows.iter().find(|plugin| plugin.id == id).unwrap();
        assert_eq!((row("user@market").scope.as_deref(), row("proj@market").scope.as_deref()), (Some("user"), Some("project")));
        assert_eq!(row("proj@market").catalog.as_deref(), Some("market"));
    }

    #[test]
    fn project_scan_ignores_the_user_config_root() {
        let dir = home();
        let home = dir.path().join("home");
        write(&home.join(".omp").join("plugins").join("installed_plugins.json"), r#"{"version":2,"plugins":{"user@market":[{"scope":"user","version":"1.0.0"}]}}"#);
        std::fs::create_dir_all(home.join("work")).unwrap();

        let inventory = inventory(&home, &home.join("work"));

        assert_eq!(inventory.installed.rows.iter().filter(|plugin| plugin.scope.as_deref() == Some("project")).count(), 0);
    }

    #[test]
    fn named_profile_reads_legacy_catalog_without_adopting_it() {
        let dir = home();
        let home = dir.path().join("home");
        let base = profiled(home.join(".omp"), profile_name("work").unwrap());
        let data = profiled(dir.path().join("xdg/omp"), profile_name("work").unwrap());
        let catalog = write_catalog(&home, "team", r#"{"name":"review"}"#);
        let registry = base.join("marketplaces.json");
        let original = format!(r#"{{"version":1,"marketplaces":[{{"name":"team","catalogPath":{}}}]}}"#, serde_json::to_string(&catalog).unwrap());
        write(&registry, &original);
        write(&data.join("plugins/installed_plugins.json"), r#"{"version":2,"plugins":{"notes@team":[{"scope":"user","version":"1.0"}]}}"#);

        let inventory = list_at(&home, &home, Path::new(".omp"), &base, &data);
        assert_eq!(inventory.installed.rows[0].id, "notes@team");
        assert_eq!(inventory.available.rows[0].id, "review@team");
        assert_eq!(std::fs::read_to_string(registry).unwrap(), original);
        assert!(!data.join("marketplaces.json").exists());
    }
}
