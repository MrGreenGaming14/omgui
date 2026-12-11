use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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
        assert!(request.starts_with(b"GET /repos/MrGreenGaming14/omgui/releases?"));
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

    crate::migrate_legacy_data(new.to_str().unwrap().to_owned()).await.unwrap();
    assert_eq!(std::fs::read_to_string(new.join("config.toml")).unwrap(), "legacy settings");
    assert!(!old.exists());

    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("config.toml"), "other workspace").unwrap();
    crate::migrate_legacy_data(new.to_str().unwrap().to_owned()).await.unwrap();
    assert_eq!(std::fs::read_to_string(new.join("config.toml")).unwrap(), "legacy settings");
    assert_eq!(std::fs::read_to_string(old.join("config.toml")).unwrap(), "other workspace");
}
