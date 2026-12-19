use super::*;
use crate::runtime::test_host::{response, with_workspace};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn stale_desktop_actions_cannot_stage_install_or_request_a_restart() {
    with_workspace(async |dir| {
        let view = response(updates_overview(dir.into()).await);
        let app = view["products"].as_array().unwrap().iter().find(|product| product["id"] == APP).unwrap();
        assert_eq!(app["current"], BUILD);
        assert!(app["action"].is_null());
        assert_eq!(view.get("previousAppVersion"), Some(&serde_json::Value::Null));
        assert_eq!(view.get("restoredAppVersion"), Some(&serde_json::Value::Null));
        assert!(updates_restore_app(dir.into(), "0.0.1".into()).await.is_err());
        let expected = "999.0.0";
        let download = updates_download(dir.into(), APP.into(), expected.into()).await.unwrap_err();
        let install = updates_install_app(dir.into(), expected.into()).await.unwrap_err();
        for error in [download, install] {
            assert!(error.reason.contains(if ELECTRON_RELEASE_SUPPORTED { "no longer available" } else { "available only" }));
        }
        let error = updates_install(dir.into(), APP.into(), expected.into()).await.unwrap_err();
        assert!(error.reason.contains("desktop restart flow"));
        let error = updates_install(dir.into(), "unknown".into(), expected.into()).await.unwrap_err();
        assert_eq!(error.reason, "Unknown update product");
        assert!(updates_app_handoff(dir.into()).await.unwrap().is_none());
        assert!(!Path::new(dir).join(STORE).join("versions").exists());
    }).await;
}

#[tokio::test]
async fn corrupted_settings_stop_discovery_and_are_not_overwritten_by_a_channel_change() {
    with_workspace(async |dir| {
        let store = ConfigStore::in_dir(Path::new(dir));
        std::fs::write(store.path(), "[updater").unwrap();
        let error = updates_check(dir.into()).await.unwrap_err();
        assert!(error.reason.contains("Load update settings"));
        let error = updates_set_channel(dir.into(), "nightly".into()).await.unwrap_err();
        assert!(error.reason.contains("Save app update channel"));
        assert_eq!(std::fs::read_to_string(store.path()).unwrap(), "[updater");
    }).await;
}

#[tokio::test]
async fn checking_a_published_release_discovers_the_app_offer_without_installing_it() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        assert!(request.starts_with(b"GET /repos/Security-Society-at-LSU/omgui/releases?"));
        let json = r#"[{"tag_name":"v999.0.0","body":"Nightly tooling improvements"}]"#;
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len());
        stream.write_all(response.as_bytes()).await.unwrap();
    });
    let cached = open(dir.path(), Settings { updater: UpdaterSettings::default(), executables: BTreeMap::new() }).unwrap();
    let mut config = cached.updater.config().clone();
    config.github_api = format!("http://{addr}");
    config.products.retain(|product| product.kind == ProductKind::App);
    let updater = Updater::open(config).unwrap();

    tokio::time::timeout(Duration::from_secs(3), discover(&updater)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), server).await.unwrap().unwrap();
    let json = snapshot(updater.clone(), UpdateChannel::Stable, 123, Vec::new()).await.unwrap();
    let view: serde_json::Value = serde_json::from_str(&json).unwrap();
    let app = &view["products"][0];
    assert_eq!(app["current"], BUILD);
    assert_eq!(app["offered"], "999.0.0");
    assert!(app["changelog"].as_str().unwrap().contains("Nightly tooling improvements"));
    assert_eq!(app["action"], serde_json::Value::Null);
    assert_eq!(view["checkIntervalSecs"], 123);
    assert!(require_action(&updater, omgui_updater::APP, "999.0.0", Action::Install).is_err());
    assert!(!dir.path().join(STORE).join("versions").exists(), "discovery must not stage or activate any payload");
}

#[tokio::test]
async fn direct_install_migrates_legacy_data_without_merging_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("loa");
    let new = dir.path().join("omgui");
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("config.toml"), "legacy settings").unwrap();

    crate::maintenance::migrate_legacy_data(new.to_str().unwrap().to_owned()).await.unwrap();
    assert_eq!(std::fs::read_to_string(new.join("config.toml")).unwrap(), "legacy settings");
    assert!(!old.exists());

    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("config.toml"), "other workspace").unwrap();
    crate::maintenance::migrate_legacy_data(new.to_str().unwrap().to_owned()).await.unwrap();
    assert_eq!(std::fs::read_to_string(new.join("config.toml")).unwrap(), "legacy settings");
    assert_eq!(std::fs::read_to_string(old.join("config.toml")).unwrap(), "other workspace");
}
