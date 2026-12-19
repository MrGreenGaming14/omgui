use super::*;

#[test]
fn migrates_legacy_settings_without_clobbering_explicit_extension_keys() {
    let dir = tempfile::tempdir().unwrap();
    let store = ConfigStore::in_dir(dir.path());
    std::fs::write(store.path(), "version = 1
[jam]
permissions = 'tools'
max_depth = 2
[extensions.jam]
enabled = false
[extensions.jam.settings]
max_depth = 4
").unwrap();
    let loaded = store.load().unwrap();
    let entry = &loaded.extensions["jam"];
    assert_eq!(entry.enabled, Some(false));
    assert_eq!(entry.settings["permissions"], "tools");
    assert_eq!(entry.settings["max_depth"], 4);
    store.save(&loaded).unwrap();
    let saved = std::fs::read_to_string(store.path()).unwrap();
    assert!(!saved.contains("[jam]"));
    assert!(saved.contains("[extensions.jam.settings]"));
    assert_eq!(ConfigStore::decode(saved.as_bytes()).unwrap(), loaded);
}
