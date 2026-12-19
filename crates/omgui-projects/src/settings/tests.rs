use super::*;

#[test]
fn project_extension_overrides_round_trip_without_core_interpreting_them() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileSettingsStore::new(temp.path());
    let path = store.file("app", SETTINGS);
    fs::write(&path, br#"{"jam":{"project_dir":"workflows","digest_items":3}}"#).unwrap();
    let settings = store.load("app").unwrap();
    store.save("app", &settings).unwrap();
    assert_eq!(store.load("app").unwrap().jam["digest_items"], 3);
}
