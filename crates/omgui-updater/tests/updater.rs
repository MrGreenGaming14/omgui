use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use ed25519_dalek::{Signer, SigningKey};
use futures::FutureExt;
use omgui_contracts_base::Summarize;
use omgui_updater::model::{GateCheck, HoldChoice, InstalledStatus, ProductKind, SignatureStatus, Verdict};
use omgui_updater::gates::{Adapters, Ask};
use omgui_updater::attest::Attester;
use omgui_updater::{Feed, Gates, Installed, Product, SwapOutcome, TurnGate, Updater, UpdaterConfig};
use omgui_util_api::error::{Errc, Error};
use semver::Version;
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha512};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const EXT: &str = if cfg!(windows) { ".cmd" } else { "" };

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

fn tool(version: &str) -> Vec<u8> {
    if cfg!(windows) { format!("@echo off\r\necho tool {version}\r\n") } else { format!("#!/bin/sh\necho \"tool {version}\"\n") }.into_bytes()
}

type Files = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

async fn serve(State(files): State<Files>, uri: Uri, headers: HeaderMap) -> Response {
    let Some(body) = files.lock().unwrap().get(uri.path()).cloned() else { return StatusCode::NOT_FOUND.into_response() };
    let etag = format!("\"{}\"", hex::encode(Sha256::digest(&body)));
    if headers.get("if-none-match").is_some_and(|tag| *tag == *etag) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    ([("etag", etag)], body).into_response()
}

struct Site {
    base: String,
    files: Files,
}

impl Site {
    async fn serve() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let files = Files::default();
        let router = axum::Router::new().fallback(serve).with_state(files.clone());
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { base, files }
    }

    fn release(&self, repo: &str, version: &str, notes: &str, bytes: Vec<u8>, key: &SigningKey) {
        self.release_named(repo, version, notes, bytes, key, &format!("{repo}-{version}{EXT}"));
    }

    fn release_named(&self, repo: &str, version: &str, notes: &str, bytes: Vec<u8>, key: &SigningKey, name: &str) {
        let digest = Sha256::digest(&bytes);
        let url = |file: &str| format!("{}/files/{file}", self.base);
        let asset = json!({"name": name, "browser_download_url": url(name), "size": bytes.len(), "digest": format!("sha256:{}", hex::encode(digest))});
        let sig = json!({"name": format!("{name}.sig"), "browser_download_url": url(&format!("{name}.sig"))});
        let mut files = self.files.lock().unwrap();
        files.insert(format!("/files/{name}.sig"), format!("{}\n", hex::encode(key.sign(&digest).to_bytes())).into_bytes());
        files.insert(format!("/files/{name}"), bytes);
        let list = files.entry(format!("/repos/acme/{repo}/releases")).or_insert_with(|| b"[]".to_vec());
        let mut releases: Vec<Value> = serde_json::from_slice(list).unwrap();
        releases.push(json!({"tag_name": format!("v{version}"), "body": notes, "assets": [asset, sig]}));
        *list = serde_json::to_vec(&releases).unwrap();
    }

    fn attest(&self, repo: &str, version: &str, bundle: &[u8]) {
        let name = format!("{repo}-{version}{EXT}.sigstore.json");
        let mut files = self.files.lock().unwrap();
        files.insert(format!("/files/{name}"), bundle.to_vec());
        let list = files.get_mut(&format!("/repos/acme/{repo}/releases")).unwrap();
        let mut releases: Vec<Value> = serde_json::from_slice(list).unwrap();
        let assets = releases.last_mut().unwrap()["assets"].as_array_mut().unwrap();
        assets.push(json!({"name": name, "browser_download_url": format!("{}/files/{name}", self.base)}));
        *list = serde_json::to_vec(&releases).unwrap();
    }
}

fn product(id: &str, kind: ProductKind, installed: Installed, gates: Gates) -> Product {
    let feed = Feed::GitHub { owner: "acme".into(), repo: id.into() };
    Product { id: id.into(), label: id.into(), kind, feed, prereleases: false, asset: Some(format!("{id}-{{version}}{EXT}")), installed, executable: None, gates, attesters: Vec::new() }
}

fn no_probe<T: Send + 'static>() -> Ask<T> {
    Arc::new(|_: PathBuf| futures::future::ready(Err::<T, _>(omgui_util::error::err(Errc::Unsupported, "no omp here"))).boxed())
}

fn adapters(reply: Arc<Mutex<String>>) -> Adapters {
    let reviewer = move |_: &Path| -> Summarize {
        let reply = reply.clone();
        Arc::new(move |_: String, _: String| futures::future::ready(Ok::<_, Error>(reply.lock().unwrap().clone())).boxed())
    };
    Adapters { tools: no_probe(), session_version: no_probe(), config_keys: no_probe(), protocol_versions: no_probe(), contract: no_probe(), reviewer: Arc::new(reviewer) }
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
fn electron_archive(version: &str) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut add = |name: &str, data: &[u8], mode| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        header.set_cksum();
        tar.append_data(&mut header, name, data).unwrap();
    };
    for name in ["omgui", "omgui-bridge", "omgui-netd", "omgui-sandbox-stub"] {
        add(&format!("{name}{}", std::env::consts::EXE_SUFFIX), b"fixture", 0o755);
    }
    #[cfg(target_os = "linux")]
    for name in ["chrome-sandbox", "chrome_crashpad_handler"] {
        add(name, b"fixture", 0o755);
    }
    #[cfg(windows)]
    add("chrome_elf.dll", b"fixture", 0o644);
    for name in [
        "icudtl.dat", "resources.pak", "locales/en-US.pak",
        "resources/app/dist/main.cjs", "resources/app/dist/preload.cjs", "resources/app/dist/renderer/index.html",
        "resources/app/dist/renderer/index.js", "resources/app/native/omgui_app.node",
        "resources/app/dist/web/index.html", "resources/app/dist/web/index.js", "resources/app/dist/web/index.css",
        "resources/app/dist/web/manifest.webmanifest", "resources/app/dist/web/icon-192.png", "resources/app/dist/web/icon-512.png",
    ] {
        add(name, b"fixture", 0o644);
    }
    let manifest = json!({"version": version, "main": "dist/main.cjs"}).to_string();
    add("resources/app/package.json", manifest.as_bytes(), 0o644);
    tar.into_inner().unwrap().finish().unwrap()
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
#[tokio::test]
async fn electron_update_authenticates_stages_and_hands_off_without_replacing_the_launcher() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let key = SigningKey::from_bytes(&[7; 32]);
    let stranger = SigningKey::from_bytes(&[9; 32]);
    let old = v("1.0.0");
    let mut p = product("app", ProductKind::App, Installed::Running(old.clone()), Gates::None);
    p.asset = Some("app-{version}.tar.gz".into());
    p.executable = Some(format!("omgui{}", std::env::consts::EXE_SUFFIX));
    let mut config = UpdaterConfig::new(dir.path().join("electron-updates"), vec![p]);
    config.github_api = site.base.clone();
    config.trusted_keys = vec![key.verifying_key()];
    let updater = Updater::open(config.clone()).unwrap();
    let publish = |version: &str, package: &str, key: &SigningKey| {
        site.release_named("app", version, "", electron_archive(package), key, &format!("app-{version}.tar.gz"));
    };

    publish("2.0.0", "2.0.0", &stranger);
    updater.check("app").await.unwrap();
    assert_eq!(updater.stage_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::PermissionDenied);
    publish("3.0.0", "2.0.0", &key);
    updater.check("app").await.unwrap();
    assert_eq!(updater.stage_electron_app(&v("3.0.0")).await.unwrap_err().code, Errc::Corrupt);
    assert!(updater.overview().products[0].staged.is_empty());

    publish("4.0.0", "4.0.0", &key);
    updater.check("app").await.unwrap();
    let version = v("4.0.0");
    assert_eq!(updater.stage_electron_app(&version).await.unwrap(), version);
    assert!(updater.electron_handoff().unwrap().is_none(), "download is not activation");
    let exe = updater.install_electron_app(&version).await.unwrap();
    assert!(exe.starts_with(omgui_util::fs::canonicalize(&config.root).unwrap()));
    assert_eq!(Updater::open(config.clone()).unwrap().electron_handoff().unwrap(), Some(exe));
    config.products[0].installed = Installed::Running(version);
    assert!(Updater::open(config.clone()).unwrap().electron_handoff().unwrap().is_none(), "the active build must not relaunch itself");

    config.root = dir.path().join("updates");
    config.products[0].installed = Installed::Running(old.clone());
    let legacy = Updater::open(config.clone()).unwrap();
    legacy.check("app").await.unwrap();
    legacy.stage("app").await.unwrap();
    let turns = TurnGate::default();
    legacy.gate("app").await.unwrap();
    legacy.swap("app", &turns).await.unwrap();
    let target = omgui_updater::app_handoff(&config.root, &old).unwrap();
    assert!(target.parent().unwrap().join("resources/app/package.json").is_file());
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
fn electron_app(running: Version) -> Product {
    let mut p = product("app", ProductKind::App, Installed::Running(running), Gates::None);
    p.asset = Some("app-{version}.tar.gz".into());
    p.executable = Some(format!("omgui{}", std::env::consts::EXE_SUFFIX));
    p
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
fn publish_electron(site: &Site, key: &SigningKey, version: &str) {
    site.release_named("app", version, "", electron_archive(version), key, &format!("app-{version}.tar.gz"));
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
async fn install_electron(updater: &Updater, version: &str) {
    updater.check("app").await.unwrap();
    updater.stage_electron_app(&v(version)).await.unwrap();
    updater.install_electron_app(&v(version)).await.unwrap();
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
fn active_of(config: &UpdaterConfig) -> omgui_updater::model::Active {
    omgui_util::fs::read_json(&config.root.join("versions/app/active.json")).unwrap().expect("an active pointer")
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
async fn restore_refused(updater: &Updater, config: &UpdaterConfig, turns: &TurnGate, what: &str) {
    let error = updater.restore_electron_app(&v("2.0.0"), turns).await.unwrap_err();
    assert_eq!(error.code, Errc::Corrupt, "{what}: {error}");
    assert_eq!(active_of(config).current, v("3.0.0"), "{what} keeps the active build");
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
#[tokio::test]
async fn restore_returns_the_previous_managed_build_once_and_keeps_the_displaced_one() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let key = SigningKey::from_bytes(&[7; 32]);
    let mut config = UpdaterConfig::new(dir.path().join("updates"), vec![electron_app(v("1.0.0"))]);
    (config.github_api, config.trusted_keys) = (site.base.clone(), vec![key.verifying_key()]);
    let updater = Updater::open(config.clone()).unwrap();
    assert_eq!(updater.electron_previous().unwrap(), None, "a first install has no predecessor");
    assert_eq!(updater.restore_electron_app(&v("1.0.0"), &TurnGate::default()).await.unwrap_err().code, Errc::NotFound);

    publish_electron(&site, &key, "2.0.0");
    install_electron(&updater, "2.0.0").await;
    assert_eq!(updater.electron_previous().unwrap(), None, "the first managed build has no predecessor");
    publish_electron(&site, &key, "3.0.0");
    install_electron(&updater, "3.0.0").await;

    config.products[0].installed = Installed::Running(v("3.0.0"));
    let updater = Updater::open(config.clone()).unwrap();
    assert_eq!(updater.electron_previous().unwrap(), Some(v("2.0.0")));

    let turns = TurnGate::default();
    turns.set(1);
    assert_eq!(updater.restore_electron_app(&v("2.0.0"), &turns).await.unwrap_err().code, Errc::Busy, "active work blocks a restore");
    turns.set(0);
    for stale in ["1.0.0", "3.0.0"] {
        assert_eq!(updater.restore_electron_app(&v(stale), &turns).await.unwrap_err().code, Errc::Conflict, "{stale} is not the predecessor");
        assert_eq!(active_of(&config).current, v("3.0.0"), "a refused restore keeps the active build");
    }

    publish_electron(&site, &key, "4.0.0");
    updater.check("app").await.unwrap();
    updater.stage_electron_app(&v("4.0.0")).await.unwrap();
    updater.gate("app").await.unwrap();
    assert_eq!(updater.overview().products[0].pending_swap, Some(v("4.0.0")));

    let exe = updater.restore_electron_app(&v("2.0.0"), &turns).await.unwrap();
    assert!(exe.starts_with(omgui_util::fs::canonicalize(&config.root).unwrap()));
    assert!(exe.ends_with(Path::new(&format!("2.0.0/payload/omgui{}", std::env::consts::EXE_SUFFIX))));
    let restored = active_of(&config);
    assert_eq!((restored.current, restored.previous, restored.restored_from), (v("2.0.0"), None, Some(v("3.0.0"))));
    assert_eq!(updater.overview().products[0].pending_swap, None, "a queued forward swap is cleared");
    assert_eq!(updater.electron_pending_restore().unwrap(), Some(v("2.0.0")), "the displaced build reports the pending restore");
    assert_eq!(updater.electron_previous().unwrap(), None);
    let mut restarted = config.clone();
    restarted.products[0].installed = Installed::Running(v("2.0.0"));
    let restarted = Updater::open(restarted).unwrap();
    assert_eq!(restarted.electron_previous().unwrap(), None, "the restored build has no predecessor");
    assert_eq!(restarted.electron_pending_restore().unwrap(), None, "the restored build is running");
    assert_eq!(restarted.restore_electron_app(&v("2.0.0"), &turns).await.unwrap_err().code, Errc::NotFound);

    let status = updater.overview().products.swap_remove(0);
    assert!(status.staged.contains(&v("3.0.0")) && status.staged.contains(&v("4.0.0")));
    assert!(config.root.join("versions").join("app").join("3.0.0/payload/resources/app/dist/renderer/index.js").is_file());

    let handoff = |running: &str| {
        let mut probe = config.clone();
        probe.products[0].installed = Installed::Running(v(running));
        Updater::open(probe).unwrap().electron_handoff().unwrap()
    };
    assert_eq!(handoff("1.0.0"), Some(exe.clone()));
    assert_eq!(handoff("3.0.0"), Some(exe.clone()), "the build the restore displaced picks it up");
    assert_eq!(handoff("4.0.0"), None, "a newer build installed by hand is not downgraded");
    assert_eq!(handoff("2.0.0"), None);

    updater.install_electron_app(&v("4.0.0")).await.unwrap();
    let updated = active_of(&config);
    assert_eq!((updated.current, updated.previous, updated.restored_from), (v("4.0.0"), Some(v("2.0.0")), None));
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
#[tokio::test]
async fn restore_rejects_a_modified_payload_proof_or_layout_without_switching() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let key = SigningKey::from_bytes(&[7; 32]);
    let mut config = UpdaterConfig::new(dir.path().join("updates"), vec![electron_app(v("1.0.0"))]);
    (config.github_api, config.trusted_keys) = (site.base.clone(), vec![key.verifying_key()]);
    let updater = Updater::open(config.clone()).unwrap();
    publish_electron(&site, &key, "2.0.0");
    install_electron(&updater, "2.0.0").await;
    publish_electron(&site, &key, "3.0.0");
    install_electron(&updater, "3.0.0").await;
    config.products[0].installed = Installed::Running(v("3.0.0"));
    let updater = Updater::open(config.clone()).unwrap();
    let turns = TurnGate::default();
    let staged = config.root.join("versions").join("app").join("2.0.0");
    let payload = staged.join("payload");
    let (updater, config, turns) = (&updater, &config, &turns);

    let manifest = payload.join("resources/app/package.json");
    let saved = std::fs::read(&manifest).unwrap();
    std::fs::remove_file(&manifest).unwrap();
    restore_refused(updater, config, turns, "a missing manifest file").await;
    std::fs::write(&manifest, &saved).unwrap();

    let addon = payload.join("resources/app/native/omgui_app.node");
    let saved = std::fs::read(&addon).unwrap();
    std::fs::write(&addon, b"tampered addon").unwrap();
    restore_refused(updater, config, turns, "a rewritten addon").await;
    std::fs::write(&addon, &saved).unwrap();
    let exe = payload.join(format!("omgui{}", std::env::consts::EXE_SUFFIX));
    let saved = std::fs::read(&exe).unwrap();
    std::fs::write(&exe, vec![b'f'; saved.len()]).unwrap();
    restore_refused(updater, config, turns, "a rewritten executable").await;
    std::fs::write(&exe, &saved).unwrap();

    let extra = payload.join("resources/app/dist/renderer/injected.js");
    std::fs::write(&extra, b"void 0").unwrap();
    restore_refused(updater, config, turns, "an extra payload file").await;
    std::fs::remove_file(&extra).unwrap();

    let signature = staged.join("artifact").join("app-2.0.0.tar.gz.sig");
    let saved_signature = std::fs::read(&signature).unwrap();
    std::fs::remove_file(&signature).unwrap();
    let error = updater.restore_electron_app(&v("2.0.0"), turns).await.unwrap_err();
    assert_eq!(error.code, Errc::NotFound, "a missing proof: {error}");
    assert_eq!(active_of(config).current, v("3.0.0"), "a missing proof keeps the active build");
    std::fs::write(&signature, b"not a signature").unwrap();
    let error = updater.restore_electron_app(&v("2.0.0"), turns).await.unwrap_err();
    assert_eq!(error.code, Errc::PermissionDenied, "an altered proof: {error}");
    assert_eq!(active_of(config).current, v("3.0.0"), "an altered proof keeps the active build");
    std::fs::write(&signature, &saved_signature).unwrap();

    let archive = staged.join("artifact").join("app-2.0.0.tar.gz");
    let saved = std::fs::read(&archive).unwrap();
    let mut altered = saved.clone();
    altered.push(0);
    std::fs::write(&archive, &altered).unwrap();
    restore_refused(updater, config, turns, "a changed archive").await;
    std::fs::write(&archive, &saved).unwrap();

    let exe = updater.restore_electron_app(&v("2.0.0"), turns).await.unwrap();
    assert!(exe.is_file());
    assert_eq!(active_of(config).current, v("2.0.0"));
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
#[tokio::test]
async fn an_interrupted_activation_keeps_the_last_usable_build() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let key = SigningKey::from_bytes(&[7; 32]);
    let mut config = UpdaterConfig::new(dir.path().join("updates"), vec![electron_app(v("1.0.0"))]);
    (config.github_api, config.trusted_keys) = (site.base.clone(), vec![key.verifying_key()]);
    let updater = Updater::open(config.clone()).unwrap();
    publish_electron(&site, &key, "2.0.0");
    install_electron(&updater, "2.0.0").await;
    publish_electron(&site, &key, "3.0.0");
    install_electron(&updater, "3.0.0").await;

    let manifest = config.root.join("versions").join("app").join("3.0.0").join("staged.json");
    std::fs::remove_file(&manifest).unwrap();
    let updater = Updater::open(config.clone()).unwrap();
    assert_eq!(updater.electron_handoff().unwrap_err().code, Errc::NotFound, "a broken activation is not launched");
    assert_eq!(active_of(&config).current, v("3.0.0"), "handoff leaves the pointer alone");
    assert!(config.root.join("versions").join("app").join("2.0.0/payload/resources/app/package.json").is_file(), "the last usable build remains");

    let turns = TurnGate::default();
    assert_eq!(updater.rollback("app", &turns).await.unwrap(), SwapOutcome::Swapped { from: Some(v("3.0.0")), to: v("2.0.0") });
    let target = Updater::open(config.clone()).unwrap().electron_handoff().unwrap().expect("the recovered build launches");
    assert!(target.ends_with(Path::new(&format!("2.0.0/payload/omgui{}", std::env::consts::EXE_SUFFIX))));
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
#[tokio::test]
async fn activation_and_reuse_reject_a_modified_payload_or_proof() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let key = SigningKey::from_bytes(&[7; 32]);
    let mut config = UpdaterConfig::new(dir.path().join("updates"), vec![electron_app(v("1.0.0"))]);
    (config.github_api, config.trusted_keys) = (site.base.clone(), vec![key.verifying_key()]);
    let updater = Updater::open(config.clone()).unwrap();
    publish_electron(&site, &key, "2.0.0");
    updater.check("app").await.unwrap();
    updater.stage_electron_app(&v("2.0.0")).await.unwrap();
    let staged = config.root.join("versions").join("app").join("2.0.0");
    let payload = staged.join("payload");
    let artifact = staged.join("artifact").join("app-2.0.0.tar.gz");
    let signature = staged.join("artifact").join("app-2.0.0.tar.gz.sig");
    let active = || omgui_util::fs::read_json::<omgui_updater::model::Active>(&config.root.join("versions/app/active.json")).unwrap();
    let saved_artifact = std::fs::read(&artifact).unwrap();
    let saved_signature = std::fs::read(&signature).unwrap();

    let addon = payload.join("resources/app/native/omgui_app.node");
    let saved_addon = std::fs::read(&addon).unwrap();
    std::fs::write(&addon, b"tampered addon").unwrap();
    assert_eq!(updater.stage_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::Corrupt, "reuse rejects a rewritten addon");
    assert_eq!(updater.install_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::Corrupt, "activation rejects a rewritten addon");
    assert!(active().is_none(), "a rejected activation does not switch");
    std::fs::write(&addon, &saved_addon).unwrap();

    let extra = payload.join("resources/app/dist/renderer/injected.js");
    std::fs::write(&extra, b"void 0").unwrap();
    assert_eq!(updater.stage_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::Corrupt, "reuse rejects an extra payload file");
    assert_eq!(updater.install_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::Corrupt, "activation rejects an extra payload file");
    std::fs::remove_file(&extra).unwrap();

    let manifest = payload.join("resources/app/package.json");
    let saved_manifest = std::fs::read(&manifest).unwrap();
    std::fs::remove_file(&manifest).unwrap();
    assert_eq!(updater.stage_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::Corrupt, "reuse rejects a missing payload file");
    assert_eq!(updater.install_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::Corrupt, "activation rejects a missing payload file");
    std::fs::write(&manifest, &saved_manifest).unwrap();

    std::fs::remove_file(&signature).unwrap();
    assert_eq!(updater.stage_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::NotFound, "reuse requires the proof");
    assert_eq!(updater.install_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::NotFound, "activation requires the proof");
    assert!(active().is_none());
    std::fs::write(&signature, b"not a signature").unwrap();
    assert_eq!(updater.stage_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::PermissionDenied, "reuse rejects an altered proof");
    assert_eq!(updater.install_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::PermissionDenied, "activation rejects an altered proof");
    std::fs::write(&signature, &saved_signature).unwrap();

    let mut altered = saved_artifact.clone();
    altered.push(0);
    std::fs::write(&artifact, &altered).unwrap();
    assert_eq!(updater.stage_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::Corrupt, "reuse rejects an altered archive");
    assert_eq!(updater.install_electron_app(&v("2.0.0")).await.unwrap_err().code, Errc::Corrupt, "activation rejects an altered archive");
    assert!(active().is_none());
    std::fs::write(&artifact, &saved_artifact).unwrap();

    let exe = updater.install_electron_app(&v("2.0.0")).await.unwrap();
    assert!(exe.is_file());
    assert_eq!(active().unwrap().current, v("2.0.0"));
}

#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
#[tokio::test]
async fn startup_handoff_rejects_a_modified_payload_or_proof_and_recovers_the_last_usable_build() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let key = SigningKey::from_bytes(&[7; 32]);
    let mut config = UpdaterConfig::new(dir.path().join("updates"), vec![electron_app(v("1.0.0"))]);
    (config.github_api, config.trusted_keys) = (site.base.clone(), vec![key.verifying_key()]);
    let updater = Updater::open(config.clone()).unwrap();
    publish_electron(&site, &key, "2.0.0");
    install_electron(&updater, "2.0.0").await;
    config.products[0].installed = Installed::Running(v("2.0.0"));
    let updater = Updater::open(config.clone()).unwrap();
    publish_electron(&site, &key, "3.0.0");
    install_electron(&updater, "3.0.0").await;
    config.products[0].installed = Installed::Running(v("2.0.0"));
    let updater = Updater::open(config.clone()).unwrap();
    let exe = updater.electron_handoff().unwrap().expect("the newer build hands off");
    assert!(exe.ends_with(Path::new(&format!("3.0.0/payload/omgui{}", std::env::consts::EXE_SUFFIX))));
    let staged = config.root.join("versions").join("app").join("3.0.0");
    let payload = staged.join("payload");
    let signature = staged.join("artifact").join("app-3.0.0.tar.gz.sig");
    let saved_signature = std::fs::read(&signature).unwrap();

    std::fs::remove_file(&signature).unwrap();
    assert_eq!(updater.electron_handoff().unwrap_err().code, Errc::NotFound, "handoff requires the proof");
    std::fs::write(&signature, b"not a signature").unwrap();
    assert_eq!(updater.electron_handoff().unwrap_err().code, Errc::PermissionDenied, "handoff rejects an altered proof");
    std::fs::write(&signature, &saved_signature).unwrap();

    let addon = payload.join("resources/app/native/omgui_app.node");
    let saved_addon = std::fs::read(&addon).unwrap();
    std::fs::write(&addon, b"tampered addon").unwrap();
    assert_eq!(updater.electron_handoff().unwrap_err().code, Errc::Corrupt, "handoff rejects a rewritten payload");
    assert_eq!(active_of(&config).current, v("3.0.0"), "a refused handoff leaves the pointer alone");
    assert!(config.root.join("versions").join("app").join("2.0.0/payload/resources/app/package.json").is_file(), "the last usable build remains");

    let turns = TurnGate::default();
    assert_eq!(updater.rollback("app", &turns).await.unwrap(), SwapOutcome::Swapped { from: Some(v("3.0.0")), to: v("2.0.0") });
    let mut recovered = config.clone();
    recovered.products[0].installed = Installed::Running(v("1.0.0"));
    let recovered = Updater::open(recovered).unwrap();
    let target = recovered.electron_handoff().unwrap().expect("the recovered build launches");
    assert!(target.ends_with(Path::new(&format!("2.0.0/payload/omgui{}", std::env::consts::EXE_SUFFIX))));
    std::fs::write(&addon, &saved_addon).unwrap();
}

#[tokio::test]
async fn check_stage_gate_swap_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let (key, stranger) = (SigningKey::from_bytes(&[7; 32]), SigningKey::from_bytes(&[9; 32]));
    let installed = dir.path().join("tool");
    omgui_util::exec::write_executable(&installed, "#!/bin/sh\necho 'tool 1.0.0'\n").unwrap();
    let reply = Arc::new(Mutex::new(r#"{"breaking": [], "removed": ["`--fast` removed"]}"#.to_owned()));
    let products = vec![
        product("tool", ProductKind::Harness("tool".into()), Installed::Executable(installed), Gates::Changelog),
        product("app", ProductKind::App, Installed::Running(v("0.1.0")), Gates::None),
    ];
    let mut config = UpdaterConfig::new(dir.path().join("updates"), products);
    (config.github_api, config.reviewer, config.trusted_keys) = (site.base.clone(), "tool".into(), vec![key.verifying_key()]);
    config.adapters = Some(adapters(reply.clone()));
    let updater = Updater::open(config.clone()).unwrap();
    let status = |i: usize| updater.overview().products.swap_remove(i);
    let turns = TurnGate::default();

    site.release("tool", "1.1.0", "- `--fast` removed", tool("1.1.0"), &key);
    updater.detect().await;
    assert_eq!(updater.check("tool").await.unwrap().map(|r| r.version), Some(v("1.1.0")));
    assert!(updater.check("tool").await.unwrap().is_some(), "a 304 keeps the cached offer");
    assert!(matches!((status(0).current, status(0).installed), (Some(c), InstalledStatus::System(_)) if c == v("1.0.0")));
    assert!(updater.gate("tool").await.unwrap_err().message.contains("not staged"));
    assert_eq!(updater.stage("tool").await.unwrap(), v("1.1.0"));
    assert_eq!(status(0).error, None, "a success clears the error");

    let report = updater.gate("tool").await.unwrap();
    assert_eq!(report.harmful().map(|c| c.check).collect::<Vec<_>>(), [GateCheck::Changelog]);
    assert_eq!(status(0).held.map(|h| h.version), Some(v("1.1.0")));
    assert_eq!(updater.choose("tool", HoldChoice::UpdateAnyway).unwrap(), Some(v("1.1.0")));
    turns.set(1);
    assert!(matches!(updater.apply_pending(&turns).await.as_slice(), [(_, Ok(SwapOutcome::Deferred))]));
    turns.set(0);
    assert!(matches!(updater.apply_pending(&turns).await.as_slice(), [(_, Ok(SwapOutcome::Swapped { from: None, .. }))]));
    let managed = updater.executable("tool").unwrap();
    assert!(managed.starts_with(&config.root));
    assert_eq!((status(0).current, status(0).installed), (Some(v("1.1.0")), InstalledStatus::Managed(managed)));

    *reply.lock().unwrap() = r#"{"breaking": [], "removed": []}"#.to_owned();
    site.release("tool", "1.2.0", "- faster", tool("1.2.0"), &key);
    updater.check("tool").await.unwrap();
    updater.stage("tool").await.unwrap();
    assert_eq!(updater.gate("tool").await.unwrap().checks.iter().map(|c| c.verdict).collect::<Vec<_>>(), [Verdict::Pass]);
    assert_eq!(updater.swap("tool", &turns).await.unwrap(), SwapOutcome::Swapped { from: Some(v("1.1.0")), to: v("1.2.0") });
    assert_eq!(updater.rollback("tool", &turns).await.unwrap(), SwapOutcome::Swapped { from: Some(v("1.2.0")), to: v("1.1.0") });

    site.release("app", "0.2.0", "- faster", tool("0.2.0"), &stranger);
    updater.check("app").await.unwrap();
    updater.stage("app").await.unwrap();
    assert!(matches!(status(1).signature, Some(SignatureStatus::Rejected(_))));
    assert!(updater.gate("app").await.unwrap().checks.is_empty(), "app updates rely on signatures");
    assert_eq!(updater.swap("app", &turns).await.unwrap_err().code, Errc::PermissionDenied);

    site.release("app", "0.3.0", "- attested elsewhere", tool("0.3.0"), &stranger);
    site.attest("app", "0.3.0", include_bytes!("fixtures/uv-provenance.sigstore.json"));
    let mut attested = config.clone();
    attested.products[1].attesters = vec![Attester::github_workflow("astral-sh/uv", "release.yml", "refs/heads/main")];
    let updater = Updater::open(attested).unwrap();
    updater.check("app").await.unwrap();
    updater.stage("app").await.unwrap();
    let rejected = updater.overview().products.swap_remove(1).signature;
    assert!(matches!(&rejected, Some(SignatureStatus::Rejected(why)) if why.contains("build attestation rejected")), "{rejected:?}");
    updater.gate("app").await.unwrap();
    assert_eq!(updater.swap("app", &turns).await.unwrap_err().code, Errc::PermissionDenied, "an attestation for another artifact");

    site.release("app", "0.4.0", "- signed too", tool("0.4.0"), &key);
    site.attest("app", "0.4.0", include_bytes!("fixtures/uv-provenance.sigstore.json"));
    updater.check("app").await.unwrap();
    updater.stage("app").await.unwrap();
    assert_eq!(updater.overview().products.swap_remove(1).signature, Some(SignatureStatus::Signed), "a trusted key still vouches");

    let status = Updater::open(config).unwrap().overview().products.swap_remove(0);
    assert_eq!((status.current, status.offer.map(|r| r.version)), (Some(v("1.1.0")), Some(v("1.2.0"))));
    assert!(status.report.is_some_and(|r| r.is_clean()) && status.last_check_unix.is_some());
}

#[test]
fn catalog_maps_installations_to_harness_ids() {
    let products = omgui_updater::default_products(v("1.0.0"));
    let id = |product| products.iter().find(|p| p.id == product).unwrap().harness_id();
    assert_eq!(id("claude"), Some(omgui_harness::claude::HARNESS));
    assert_eq!(id("omp"), Some(omgui_harness::omp::HARNESS));
    assert_eq!(id("app"), None);
    assert_eq!(id("agy"), Some(omgui_harness::antigravity::HARNESS));
    let attesters = |product| &products.iter().find(|p| p.id == product).unwrap().attesters;
    let nightly = omgui_updater::attest::Attester::github_repository(omgui_updater::attest::OMGUI_REPOSITORY_ID, "nightly.yml", "refs/heads/main");
    assert_eq!(attesters("app").as_slice(), [nightly]);
    assert!(attesters("omp").is_empty() && attesters("claude").is_empty());
}

#[tokio::test]
async fn manifest_updates_stage_and_activate_the_platform_executable() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let manifest_url = format!("{}/manifest.json", site.base);
    let version = v("1.5.25");
    let bytes = b"Antigravity fixture";
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o755);
    header.set_size(bytes.len() as u64);
    tar.append_data(&mut header, "antigravity", bytes.as_slice()).unwrap();
    let archive = tar.into_inner().unwrap().finish().unwrap();

    for (name, executable, payload) in [("cli_linux_x64.tar.gz", Some("antigravity"), archive.as_slice()), ("cli_windows_x64.exe", None, bytes.as_slice())] {
        let mut agy = omgui_updater::default_products(v("1.0.0")).into_iter().find(|p| p.id == "agy").unwrap();
        if executable.is_none() == cfg!(windows) {
            assert_eq!(agy.executable.as_deref(), executable);
        }
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
        assert!(matches!(&agy.feed, Feed::Manifest { url } if url.ends_with(&format!("_{arch}.json"))));
        agy.executable = executable.map(str::to_owned);
        agy.installed = Installed::Running(v("1.5.24"));
        agy.feed = Feed::Manifest { url: manifest_url.clone() };
        let path = format!("/files/{name}");
        let url = format!("{}{path}?download=1", site.base);
        let sha512 = hex::encode(Sha512::digest(payload));
        {
            let mut files = site.files.lock().unwrap();
            files.insert(path, payload.to_vec());
            files.insert("/manifest.json".into(), serde_json::to_vec(&json!({"version": version, "url": url, "sha512": sha512.to_ascii_uppercase()})).unwrap());
        }
        let updater = Updater::open(UpdaterConfig::new(dir.path().join(name), vec![agy])).unwrap();
        assert_eq!(updater.check("agy").await.unwrap().map(|r| r.version), Some(version.clone()));
        assert_eq!(updater.stage("agy").await.unwrap(), version);
        assert!(updater.gate("agy").await.unwrap().is_clean());
        assert_eq!(updater.swap("agy", &TurnGate::default()).await.unwrap(), SwapOutcome::Swapped { from: None, to: version.clone() });
        let lease = updater.launch("agy").await.unwrap();
        let path = lease.executable().unwrap();
        assert_eq!(path.file_name().unwrap().to_str().unwrap(), executable.unwrap_or(name));
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}

#[tokio::test]
async fn launches_wait_only_for_their_own_product_and_resolve_the_activated_executable() {
    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let key = SigningKey::from_bytes(&[7; 32]);
    let installed = dir.path().join("managed");
    omgui_util::exec::write_executable(&installed, "#!/bin/sh\necho 'claude 1.0.0'\n").unwrap();
    let products = vec![
        product("other", ProductKind::Harness("other".into()), Installed::Executable(installed.clone()), Gates::None),
        product("managed", ProductKind::Harness("managed".into()), Installed::Executable(installed), Gates::None),
    ];
    let mut config = UpdaterConfig::new(dir.path().join("updates"), products);
    config.github_api = site.base.clone();
    let updater = Updater::open(config).unwrap();
    site.release("managed", "1.1.0", "", tool("1.1.0"), &key);
    updater.detect().await;
    updater.check("managed").await.unwrap();
    updater.stage("managed").await.unwrap();
    updater.gate("managed").await.unwrap();

    let first_launch = updater.launch("managed").await.unwrap();
    assert!(first_launch.executable().is_none());
    let turns = TurnGate::default();
    let mut update = std::pin::pin!(updater.swap("managed", &turns));
    assert!(futures::poll!(&mut update).is_pending());
    let mut next_launch = std::pin::pin!(updater.launch("managed"));
    assert!(futures::poll!(&mut next_launch).is_pending());

    assert!(matches!(futures::poll!(std::pin::pin!(updater.launch("other"))), std::task::Poll::Ready(Ok(_))));
    drop(first_launch);
    assert!(matches!(update.await.unwrap(), SwapOutcome::Swapped { .. }));
    let lease = next_launch.await.unwrap();
    assert_eq!(lease.executable().unwrap(), updater.executable("managed").unwrap());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn claude_activation_waits_for_startup_recovery_and_process_cleanup() {
    use omgui_contracts_harness::{Adapter, SessionConfig, SessionState};
    use omgui_contracts_account::{McpServerSpec, McpTransport};
    use omgui_core::MemorySink;
    use omgui_harness::claude::ClaudeAdapter;
    use tokio::time::{Duration, sleep, timeout};

    let dir = tempfile::tempdir().unwrap();
    let site = Site::serve().await;
    let key = SigningKey::from_bytes(&[7; 32]);
    let installed = dir.path().join("claude");
    omgui_util::exec::write_executable(&installed, "#!/bin/sh\necho 'claude 1.0.0'\n").unwrap();
    let products = vec![product("claude", ProductKind::Harness("claude".into()), Installed::Executable(installed.clone()), Gates::None)];
    let mut config = UpdaterConfig::new(dir.path().join("updates"), products);
    config.github_api = site.base.clone();
    let updater = Updater::open(config).unwrap();
    let turns = TurnGate::default();
    let script = r#"#!/bin/sh
if [ "$1" = --version ]; then echo "claude TEST_VERSION"; exit; fi
printf '%s\n' "$0" >> launches
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"request_id":"\([^"]*\)".*/\1/')
  case "$line" in
    *'"subtype":"mcp_set_servers"'*)
      sleep 20 &
      printf '%s\n' "$!" > worker
      while [ ! -f release ]; do sleep 0.01; done
      printf '{"type":"control_response","response":{"subtype":"error","request_id":"%s","error":"Unsupported control request subtype: mcp_set_servers"}}\n' "$id"
      ;;
    *) printf '{"type":"control_response","response":{"subtype":"success","request_id":"%s","response":{}}}\n' "$id" ;;
  esac
done
"#;
    for version in ["1.1.0", "1.2.0"] {
        site.release("claude", version, "", script.replace("TEST_VERSION", version).into_bytes(), &key);
        updater.check("claude").await.unwrap();
        updater.stage("claude").await.unwrap();
        updater.gate("claude").await.unwrap();
        if version == "1.1.0" {
            updater.swap("claude", &turns).await.unwrap();
        }
    }

    let old_path = updater.executable("claude").unwrap();
    let cwd = dir.path().to_owned();
    let startup = tokio::spawn({
        let updater = updater.clone();
        async move {
            let lease = updater.launch("claude").await.unwrap();
            let config = SessionConfig {
                executable: lease.executable().map(Path::to_owned),
                cwd,
                session_id: "lifecycle".into(),
                mcp_servers: vec![McpServerSpec {
                    name: "fixture-mcp".into(),
                    transport: McpTransport::Http { url: "http://127.0.0.1:9/mcp".into(), headers: Default::default() },
                }],
                ..Default::default()
            };
            ClaudeAdapter::with_executable(installed).start(config, Arc::new(MemorySink::new())).await
        }
    });
    let worker_file = dir.path().join("worker");
    let worker = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(pid) = std::fs::read_to_string(&worker_file).ok().and_then(|value| value.trim().parse::<u32>().ok()) {
                break pid;
            }
            sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("the original CLI reached MCP registration");

    let mut update = std::pin::pin!(updater.swap("claude", &turns));
    assert!(futures::poll!(&mut update).is_pending());
    let mut next_launch = std::pin::pin!(updater.launch("claude"));
    assert!(futures::poll!(&mut next_launch).is_pending());
    std::fs::write(dir.path().join("release"), "").unwrap();
    let session = timeout(Duration::from_secs(5), startup).await.unwrap().unwrap().expect("legacy MCP startup recovers");
    assert_eq!(session.state(), SessionState::Idle);
    let launches = std::fs::read_to_string(dir.path().join("launches")).unwrap();
    assert_eq!(launches.lines().map(Path::new).collect::<Vec<_>>(), [&*old_path, &*old_path]);

    let stat_path = format!("/proc/{worker}/stat");
    timeout(Duration::from_secs(2), async {
        loop {
            match std::fs::read_to_string(&stat_path) {
                Ok(stat) if stat.rsplit_once(") ").is_some_and(|(_, fields)| fields.starts_with(['Z', 'X'])) => break,
                Ok(_) => sleep(Duration::from_millis(10)).await,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => panic!("reading the worker's status failed: {error}"),
            }
        }
    }).await.expect("the first CLI's child exited after restart");
    session.shutdown().await.unwrap();

    assert_eq!(update.await.unwrap(), SwapOutcome::Swapped { from: Some(v("1.1.0")), to: v("1.2.0") });
    let lease = next_launch.await.unwrap();
    assert_ne!(lease.executable(), Some(old_path.as_path()));
    assert_eq!(lease.executable(), updater.executable("claude").as_deref());
}
