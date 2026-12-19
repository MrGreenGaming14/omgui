use super::*;

#[test]
fn invalid_jam_overrides_are_not_saved_or_loaded() {
    let temp = tempfile::tempdir().unwrap();
    let store = FileSettingsStore::new(temp.path());
    let path = store.file("app", SETTINGS);
    let mut settings = ProjectSettings::default();
    settings.jam.max_depth = Some(0);
    assert_eq!(store.save("app", &settings).unwrap_err().code, Errc::InvalidArgument);
    assert!(!path.exists());

    fs::write(&path, br#"{"jam":{"project_dir":"../other"}}"#).unwrap();
    let error = store.load("app").unwrap_err();
    assert_eq!(error.code, Errc::InvalidArgument);
    assert!(error.message.contains("jam.project_dir") && error.message.contains("app.json"), "{}", error.message);
}
