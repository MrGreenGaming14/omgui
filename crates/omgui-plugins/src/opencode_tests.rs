use super::*;

struct Fixture {
    _root: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    other: PathBuf,
    user: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = omgui_exec::paths::canonicalize(temp.path()).unwrap();
        let project = root.join("a");
        let other = root.join("b");
        for directory in [&project, &other] { fs::create_dir_all(directory.join(".git")).unwrap(); }
        let user = root.join("user/opencode");
        Self { _root: temp, root, project, other, user }
    }

    fn paths(&self, cwd: &Path) -> Paths {
        Paths { project: Ok(cwd.into()), user: Some(self.user.clone()), legacy_home: None,
            custom: None, project_disabled: false, pure: false }
    }

    fn local(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::write(&path, "export default async () => ({})\n").unwrap();
        path
    }
}

fn action(kind: ActionKind, scope: &str, target: &str) -> Action {
    Action { harness: "opencode".into(), kind, target: target.into(), scope: Some(scope.into()) }
}

fn row(paths: &Paths, scope: &str, name: &str) -> Plugin {
    paths.listing().rows.into_iter().find(|row| row.scope.as_deref() == Some(scope) && row.name == name).unwrap()
}

#[test]
fn project_lifecycle_uses_native_file_urls_and_leaves_sources_and_other_project_alone() {
    let f = Fixture::new();
    let paths = f.paths(&f.project);
    let other = f.paths(&f.other);
    let v1 = f.local("plugin café #1.js");
    let v2 = f.local("plugin v2.js");
    let config = f.project.join("opencode.jsonc");
    let change = action(ActionKind::Install, "project", v1.to_str().unwrap());
    assert!(paths.listing().rows.is_empty());
    let plan = draft(&paths, &change, None).unwrap();
    assert!(!config.exists());
    assert!(!f.user.exists());
    plan.edit.apply().unwrap();
    let first = row(&paths, "project", "plugin café #1.js");
    assert!(capabilities(Some(&first)).iter().any(|c| matches!(c, Capability::Unavailable(ActionKind::Enable, _))));
    assert!(capabilities(Some(&first)).iter().any(|c| matches!(c, Capability::Unavailable(ActionKind::Disable, _))));
    assert_eq!(first.installed, Installed::Configured);
    assert_eq!(first.source, Some(Source::Path(v1.clone())));
    let bytes = fs::read_to_string(&config).unwrap();
    let declared = Config::parse(&bytes).unwrap();
    let spec = declared.entries().next().unwrap().spec;
    assert!(spec.starts_with("file://") && spec.contains("%23"));
    assert_eq!(file_path(spec), Some(v1.clone()));

    let change = action(ActionKind::Update, "project", v2.to_str().unwrap());
    assert!(draft(&paths, &change, None).is_err());
    draft(&paths, &change, Some(&first)).unwrap().edit.apply().unwrap();
    let second = row(&paths, "project", "plugin v2.js");
    assert_eq!(second.source, Some(Source::Path(v2.clone())));
    assert!(draft(&paths, &action(ActionKind::Remove, "project", &first.id), None).is_err());
    draft(&paths, &action(ActionKind::Remove, "project", &second.id), None).unwrap().edit.apply().unwrap();
    assert!(paths.listing().rows.is_empty());
    assert!(other.listing().rows.is_empty());
    assert!(!f.other.join("opencode.jsonc").exists());
    assert_eq!(fs::read_to_string(v1).unwrap(), "export default async () => ({})\n");
    assert_eq!(fs::read_to_string(v2).unwrap(), "export default async () => ({})\n");
}

#[test]
fn updating_tuple_and_removing_entry_preserve_unrelated_jsonc_bytes() {
    let f = Fixture::new();
    let paths = f.paths(&f.project);
    let config = f.project.join("opencode.jsonc");
    let original = concat!("{\r\n",
        "  // retained top comment\r\n",
        "  \"model\": \"user/chosen\",\r\n",
        "  \"plugin\": [\r\n",
        "    [\"@scope/example@1.2.3\", /* options */ {\"target\":\"a\"}],\r\n",
        "    \"neighbor\", // retained inline comment\r\n",
        "  ],\r\n",
        "}\r\n");
    fs::write(&config, original).unwrap();
    let before = row(&paths, "project", "@scope/example");
    let pinned = action(ActionKind::Update, "project", "@scope/example@2.0.0-beta.2");
    draft(&paths, &pinned, Some(&before)).unwrap().edit.apply().unwrap();
    let next = original.replace("@scope/example@1.2.3", "@scope/example@2.0.0-beta.2");
    assert_eq!(fs::read_to_string(&config).unwrap(), next);
    let remove = action(ActionKind::Remove, "project", &row(&paths, "project", "@scope/example").id);
    draft(&paths, &remove, None).unwrap().edit.apply().unwrap();
    assert_eq!(fs::read_to_string(&config).unwrap(), next.replace(
        "[\"@scope/example@2.0.0-beta.2\", /* options */ {\"target\":\"a\"}],", ""));
    assert_eq!(row(&paths, "project", "neighbor").installed, Installed::Configured);
}

#[test]
fn preserves_user_array_precedence_and_exact_scoped_identity() {
    let f = Fixture::new();
    let paths = f.paths(&f.project);
    fs::create_dir_all(&f.user).unwrap();
    let jsonc = f.user.join("opencode.jsonc");
    let json = f.user.join("opencode.json");
    let project = f.project.join("opencode.json");
    fs::write(&jsonc, "{\"model\":\"user/chosen\"}").unwrap();
    fs::write(&json, "{\"plugin\":[\"already\"]}").unwrap();
    fs::write(&project, "{\"plugin\":[\"@scope/chosen@2.0.0\"]}").unwrap();
    let install = action(ActionKind::Install, "user", "@scope/chosen@1.0.0");
    draft(&paths, &install, None).unwrap().edit.apply().unwrap();
    assert_eq!(fs::read_to_string(&jsonc).unwrap(), "{\"model\":\"user/chosen\"}");
    let user = row(&paths, "user", "@scope/chosen");
    let other_project = row(&f.paths(&f.other), "user", "@scope/chosen");
    assert_eq!(user.id, other_project.id);
    assert_ne!(user.id, row(&paths, "project", "@scope/chosen").id);
    let duplicate = action(ActionKind::Install, "user", "@scope/chosen@9.0.0");
    assert!(draft(&paths, &duplicate, None).err().unwrap().contains("already has a declaration"));
    assert!(draft(&paths, &action(ActionKind::Remove, "project", &user.id), None).is_err());
    assert!(draft(&paths, &action(ActionKind::Update, "user", "@scope/different@2.0.0"), Some(&user)).is_err());
    draft(&paths, &action(ActionKind::Remove, "user", &user.id), None).unwrap().edit.apply().unwrap();
    assert_eq!(fs::read_to_string(&project).unwrap(), "{\"plugin\":[\"@scope/chosen@2.0.0\"]}");
    assert!(f.paths(&f.other).listing().rows.iter().all(|row| row.name != "@scope/chosen"));
    assert_eq!(row(&paths, "user", "already").installed, Installed::Configured);
}

#[test]
fn stale_plan_does_not_overwrite_same_or_newly_appeared_config() {
    let f = Fixture::new();
    let paths = f.paths(&f.project);
    let config = f.project.join("opencode.jsonc");
    let alternate = f.project.join("opencode.json");
    fs::write(&config, "{\"plugin\":[\"old\"]}").unwrap();
    let add = action(ActionKind::Install, "project", "pkg@3.0.0");
    let first = draft(&paths, &add, None).unwrap();
    let edited = "{\"plugin\":[\"old\"],\"model\":\"new/user-choice\"}";
    fs::write(&config, edited).unwrap();
    assert_eq!(first.edit.apply().unwrap_err(), STALE);
    let second = draft(&paths, &add, None).unwrap();
    fs::write(&alternate, "{\"plugin\":[\"pkg@1.0.0\"]}").unwrap();
    assert_eq!(second.edit.apply().unwrap_err(), STALE);
    assert_eq!(fs::read_to_string(&config).unwrap(), edited);
    assert_eq!(fs::read_to_string(&alternate).unwrap(), "{\"plugin\":[\"pkg@1.0.0\"]}");
}

#[test]
fn unsupported_and_malformed_configs_are_not_treated_as_empty() {
    let f = Fixture::new();
    let paths = f.paths(&f.project);
    let config = f.project.join("opencode.jsonc");
    let install = action(ActionKind::Install, "project", "benign@1.2.3");
    for (text, notice) in [
        (r#"{"plugins": [{"package":"other"}]}"#, "OpenCode 2"),
        (r#"{"plugin":["a"] "model":"b"}"#, "Invalid OpenCode"),
        (r#"{"plugin":["a" "b"]}"#, "Invalid OpenCode"),
        (r#"{"plugin": ["a"], "\u0070lugin": ["b"]}"#, "Duplicate"),
        (r#"{"plugin": [["a", false]]}"#, "Invalid OpenCode"),
        (r#"{"plugin": ["{env:PLUGIN_SELECTION}"]}"#, "substitutes"),
    ] {
        fs::write(&config, text).unwrap();
        assert!(draft(&paths, &install, None).err().unwrap().contains(notice), "{text}");
        assert!(paths.listing().notices.iter().any(|message| message.contains(notice)), "{text}");
        assert_eq!(fs::read_to_string(&config).unwrap(), text);
    }
    let mut custom = paths;
    custom.custom = Some("OPENCODE_CONFIG_DIR handoff".into());
    assert_eq!(draft(&custom, &install, None).err().unwrap(), "OPENCODE_CONFIG_DIR handoff");
    assert!(super::preview(install, Path::new("opencode2"), &f.project, None, "").err().unwrap().contains("OpenCode 2"));
}

#[test]
fn exact_selection_refuses_tags_ranges_and_ambiguous_package_sources() {
    for spec in ["@scope/simple", "simple", "@scope/simple@1.2.3", "simple@1.2.3-rc.1+build.2"] {
        assert_eq!(selection(spec, false).unwrap(), spec);
    }
    for spec in ["@scope", "odd/scope", "pkg@", "pkg@latest", "pkg@^1.2.3", "pkg@1.2", "pkg@npm:other", "-flags", "other pkg", "https://other.org/plugin", "./plugin.js"] {
        assert!(selection(spec, false).is_err(), "{spec}");
    }
    assert!(selection("simple", true).is_err());
    let f = Fixture::new();
    let dir = f.root.join("package");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("package.json"), r#"{"name":"local","main":"index.js"}"#).unwrap();
    assert_eq!(file_path(&selection(dir.to_str().unwrap(), false).unwrap()), Some(dir));
}

#[cfg(unix)]
#[test]
fn expanded_file_url_does_not_create_an_unmanageable_reference() {
    let f = Fixture::new();
    let path = (0..4).fold(f.root.clone(), |directory, _| directory.join("é".repeat(60)));
    fs::create_dir_all(&path).unwrap();
    let source = path.join("plugin.js");
    fs::write(&source, "export default async () => ({})\n").unwrap();
    let paths = f.paths(&f.project);
    let install = action(ActionKind::Install, "project", source.to_str().unwrap());
    assert!(draft(&paths, &install, None).err().unwrap().contains("too long"));
    let config = f.project.join("opencode.jsonc");
    assert!(!config.exists());
    let spec = Url::from_file_path(source).unwrap();
    fs::write(&config, format!("{{\"plugin\":[{}]}}", quoted(spec.as_str()))).unwrap();
    let listing = paths.listing();
    let plugin = &listing.rows[0];
    assert!(plugin.id.len() <= MAX_ROW_ID);
    assert!(capabilities(Some(plugin)).iter().any(|c| matches!(c, Capability::Handoff(ActionKind::Remove, _))));
}

#[test]
fn native_only_references_do_not_expose_credentials_in_rows() {
    let f = Fixture::new();
    let config = f.project.join("opencode.json");
    let secret = "fixture-secret";
    let spec = format!("https://example:{secret}@plugins.example/sample");
    fs::write(&config, format!("{{\"plugin\":[{}]}}", quoted(&spec))).unwrap();
    let paths = f.paths(&f.project);
    let plugin = &paths.listing().rows[0];
    assert!(!format!("{plugin:?}").contains(secret));
    assert!(capabilities(Some(plugin)).iter().any(|c| matches!(c, Capability::Handoff(ActionKind::Remove, _))));
    let guessed = action(ActionKind::Remove, "project", &row_id(&config, &spec, "edit"));
    assert!(draft(&paths, &guessed, None).err().unwrap().contains(MANUAL));
}

#[test]
fn inherited_project_rows_are_read_only_without_touching_ancestor_config() {
    let f = Fixture::new();
    let config = f.project.join("opencode.json");
    fs::write(&config, "{\"plugin\":[\"parent-plugin\"]}").unwrap();
    let sub = f.project.join("sub");
    fs::create_dir(&sub).unwrap();
    let paths = f.paths(&sub);
    let selected = row(&paths, "project", "parent-plugin");
    assert!(capabilities(Some(&selected)).iter().any(|c| matches!(c, Capability::Handoff(ActionKind::Remove, _))));
    let remove = action(ActionKind::Remove, "project", &selected.id);
    assert!(draft(&paths, &remove, None).is_err());
    let install = action(ActionKind::Install, "project", "child-plugin");
    draft(&paths, &install, None).unwrap().edit.apply().unwrap();
    assert_eq!(fs::read_to_string(config).unwrap(), "{\"plugin\":[\"parent-plugin\"]}");
    assert!(!f.paths(&f.project).listing().rows.iter().any(|row| row.name == "child-plugin"));
}

#[cfg(unix)]
#[test]
fn redirected_configs_are_never_written() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let paths = f.paths(&f.project);
    let external = f.other.join("opencode.jsonc");
    fs::write(&external, "{\"plugin\":[\"other-project\"]}").unwrap();
    symlink(&external, f.project.join("opencode.jsonc")).unwrap();
    let install = action(ActionKind::Install, "project", "benign");
    assert!(draft(&paths, &install, None).is_err());
    fs::remove_file(f.project.join("opencode.jsonc")).unwrap();
    symlink(&f.other, f.project.join(".opencode")).unwrap();
    assert!(draft(&paths, &install, None).is_err());
    assert_eq!(fs::read_to_string(external).unwrap(), "{\"plugin\":[\"other-project\"]}");
}
