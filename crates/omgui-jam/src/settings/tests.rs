use super::*;

#[test]
fn invalid_persisted_jam_settings_name_the_setting() {
    for (key, value, reason) in [
        ("project_dir", "'nested/../jams'", "relative"),
        ("project_dir", "'/jams'", "relative"),
        ("graph_dirs", "['~/graphs', 'relative']", "absolute"),
        ("model", "'@bad role'", "role"),
        ("effort", "'fastest'", "thinking level"),
        ("program_timeout_secs", "0", "positive"),
        ("program_timeout_secs", "9223372036854775807", "seconds"),
        ("max_depth", "9", "1 and 8"),
        ("concurrency", "0", "at least 1"),
        ("max_live", "0", "at least 1"),
        ("digest_items", "51", "1 and 50"),
        ("digest_interval_secs", "0", "1 and 86400"),
        ("digest_interval_secs", "86401", "1 and 86400"),
        ("first_prompt_titles", "101", "0 and 100"),
    ] {
        let settings: JamSettings = toml::from_str(&format!("{key} = {value}")).unwrap();
        let error = settings.validate().unwrap_err();
        assert_eq!(error.code, Errc::InvalidArgument);
        assert!(error.message.contains(&format!("jam.{key}")) && error.message.contains(reason), "{}", error.message);
    }
}

#[test]
fn jam_project_overrides_replace_app_values_without_overriding_permissions() {
    let app = toml::from_str::<JamSettings>("permissions = 'tools'\nproject_dir = 'workflows'\ngraph_dirs = ['/graphs']\nmodel = '@default'\neffort = 'low'\nmax_depth = 5").unwrap();
    let overrides = JamOverrides {
        project_dir: Some(".local/workflows".into()),
        graph_dirs: Some(Vec::new()),
        model: Some("provider/model:high".into()),
        effort: Some("high".into()),
        digest_interval_secs: Some(15),
        ..JamOverrides::default()
    };
    let effective = app.with(&overrides);
    assert_eq!(effective.project_dir, Path::new(".local/workflows"));
    assert!(effective.graph_dirs.is_empty());
    assert_eq!(effective.model.as_deref(), Some("provider/model:high"));
    assert_eq!(effective.effort.as_deref(), Some("high"));
    assert_eq!(effective.permissions, "tools");
    assert_eq!(effective.max_depth, 5);
    assert_eq!(effective.digest_interval_secs, 15);
    assert_eq!(app.with(&JamOverrides::default()), app);
}

#[test]
fn jam_digest_interval_round_trips_when_it_is_the_only_nondefault_setting() {
    let loaded = toml::from_str::<JamSettings>("digest_interval_secs = 86400").unwrap();
    loaded.validate().unwrap();
    let saved = toml::to_string(&loaded).unwrap();
    assert_eq!(toml::from_str::<JamSettings>(&saved).unwrap().digest_interval_secs, 86_400);
}

#[test]
fn jam_defaults_keep_existing_execution_policy() {
    let defaults = JamSettings::default();
    assert_eq!(defaults.project_dir, Path::new(".omp/jams"));
    assert!(defaults.graph_dirs.is_empty());
    assert_eq!((defaults.model, defaults.effort, defaults.concurrency, defaults.max_live), (None, None, None, None));
    assert_eq!((defaults.program_timeout_secs, defaults.max_depth, defaults.digest_items, defaults.first_prompt_titles), (600, 4, 10, 20));
    assert_eq!(defaults.digest_interval_secs, 600);
}

