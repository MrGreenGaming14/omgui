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
