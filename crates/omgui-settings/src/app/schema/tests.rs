use super::*;

fn config(text: &str) -> Config { text.parse::<Table>().unwrap().try_into().unwrap() }

#[test]
fn jam_permissions_and_digest_save_independently() {
    for (text, permissions, interval) in [
        ("", "ask", 600),
        ("[jam]\npermissions = 'tools'", "tools", 600),
        ("[jam]\ndigest_interval_secs = 86400", "ask", 86_400),
    ] {
        let loaded = config(text);
        loaded.jam.validate().unwrap();
        let saved = Table::try_from(&loaded).unwrap();
        assert_eq!(saved.contains_key("jam"), !text.is_empty(), "{text}");
        let reloaded: Config = saved.try_into().unwrap();
        assert_eq!((reloaded.jam.permissions.as_str(), reloaded.jam.digest_interval_secs), (permissions, interval), "{text}");
    }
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
fn reduce_motion_is_system_unless_set_and_only_saved_when_set() {
    for (text, expected) in [("", None), ("reduce_motion = true", Some(true)), ("reduce_motion = false", Some(false))] {
        let loaded = config(text);
        assert_eq!(loaded.reduce_motion, expected, "{text}");
        assert_eq!(Table::try_from(&loaded).unwrap().get("reduce_motion"), expected.map(toml::Value::Boolean).as_ref(), "{text}");
    }
}
