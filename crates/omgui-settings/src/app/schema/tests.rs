use super::*;
use omgui_settings_api::JamOverrides;

fn config(text: &str) -> Config { text.parse::<Table>().unwrap().try_into().unwrap() }

#[test]
fn jam_permissions_save_only_a_nondefault_mode() {
    let defaults = Config::default();
    assert_eq!(defaults.jam.permissions, "ask");
    assert!(!toml::to_string(&defaults).unwrap().contains("[jam]"));
    let loaded = config("[jam]\npermissions = 'tools'");
    let saved = toml::to_string(&loaded).unwrap();
    assert_eq!(config(&saved).jam.permissions, "tools");
}

#[test]
fn jam_project_overrides_replace_app_values_without_overriding_permissions() {
    let app = config("[jam]\npermissions = 'tools'\nproject_dir = 'workflows'\ngraph_dirs = ['/graphs']\nmodel = '@default'\neffort = 'low'\nmax_depth = 5");
    let overrides = JamOverrides {
        project_dir: Some(".local/workflows".into()),
        graph_dirs: Some(Vec::new()),
        model: Some("provider/model:high".into()),
        effort: Some("high".into()),
        digest_interval_secs: Some(15),
        ..JamOverrides::default()
    };
    let effective = app.jam.with(&overrides);
    assert_eq!(effective.project_dir, Path::new(".local/workflows"));
    assert!(effective.graph_dirs.is_empty());
    assert_eq!(effective.model.as_deref(), Some("provider/model:high"));
    assert_eq!(effective.effort.as_deref(), Some("high"));
    assert_eq!(effective.permissions, "tools");
    assert_eq!(effective.max_depth, 5);
    assert_eq!(effective.digest_interval_secs, 15);
    assert_eq!(app.jam.with(&JamOverrides::default()), app.jam);
}

#[test]
fn jam_digest_interval_round_trips_when_it_is_the_only_nondefault_setting() {
    let loaded = config("[jam]\ndigest_interval_secs = 86400");
    loaded.jam.validate().unwrap();
    let saved = toml::to_string(&loaded).unwrap();
    assert_eq!(config(&saved).jam.digest_interval_secs, 86_400);
}

#[test]
fn jam_defaults_keep_existing_execution_policy() {
    let defaults = Config::default().jam;
    assert_eq!(defaults.project_dir, Path::new(".omp/jams"));
    assert!(defaults.graph_dirs.is_empty());
    assert_eq!((defaults.model, defaults.effort, defaults.concurrency, defaults.max_live), (None, None, None, None));
    assert_eq!((defaults.program_timeout_secs, defaults.max_depth, defaults.digest_items, defaults.first_prompt_titles), (600, 4, 10, 20));
    assert_eq!(defaults.digest_interval_secs, 600);
}

#[test]
fn reduce_motion_is_system_unless_set_and_only_saved_when_set() {
    assert_eq!(Config::default().reduce_motion, None);
    assert!(!toml::to_string(&Config::default()).unwrap().contains("reduce_motion"));
    for (text, expected) in [("reduce_motion = true", Some(true)), ("reduce_motion = false", Some(false))] {
        let loaded = config(text);
        assert_eq!(loaded.reduce_motion, expected);
        assert!(toml::to_string(&loaded).unwrap().contains(text), "{text} survives a save");
    }
}
