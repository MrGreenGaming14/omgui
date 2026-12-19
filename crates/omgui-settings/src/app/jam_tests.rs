use super::*;

#[test]
fn invalid_persisted_jam_settings_name_the_setting() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::in_dir(dir.path());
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
        std::fs::write(store.path(), format!("version = 1\n[jam]\n{key} = {value}\n")).unwrap();
        let error = store.load().unwrap_err();
        assert_eq!(error.code, Errc::InvalidArgument);
        assert!(error.message.contains(&format!("jam.{key}")) && error.message.contains(reason), "{}", error.message);
    }
}
