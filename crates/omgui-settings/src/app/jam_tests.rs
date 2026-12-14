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
        let text = format!("version = 1\n[jam]\n{key} = {value}\n");
        let err = ConfigStore::decode(text.as_bytes()).unwrap_err();
        let path = if key == "graph_dirs" { "graph_dirs[1]" } else { key };
        assert!(err.code == Errc::InvalidArgument && err.msg.starts_with(&format!("`jam.{path}` ")) && err.msg.contains(reason), "{text}: {err:?}");
    }
}
