use super::*;
use crate::docs::Fonts;
use std::time::Duration;

fn hub(dir: &Path) -> Arc<SurfaceHub> {
    let mut config = HubConfig::discover(dir);
    (config.fonts, config.browser) = (Fonts::none(), None);
    SurfaceHub::new(config)
}

#[tokio::test(flavor = "multi_thread")]
async fn retirement_waits_for_admitted_opens_and_refuses_later_ones() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let admitted = hub.admit(Some("gone")).unwrap();
    let mut retiring = tokio::spawn({
        let hub = Arc::clone(&hub);
        async move { hub.retire_owner("gone").await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut retiring).await.is_err(),
        "retirement waits for the open it admitted",
    );
    drop(admitted);
    tokio::time::timeout(Duration::from_secs(5), &mut retiring).await.expect("retirement finishes").unwrap();
    assert!(hub.admit(Some("gone")).is_err(), "a deleted session opens nothing more");
    assert!(hub.admit(Some("other")).is_ok(), "other sessions keep opening");
    assert!(hub.admit(None).is_ok(), "shared opens stay admitted");
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_admission_waits_then_refuses_every_open() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let admitted = hub.admit(None).unwrap();
    let mut closing = tokio::spawn({
        let hub = Arc::clone(&hub);
        async move { hub.close_admission().await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut closing).await.is_err(),
        "closing waits for the open it admitted",
    );
    drop(admitted);
    tokio::time::timeout(Duration::from_secs(5), &mut closing).await.expect("closing finishes").unwrap();
    assert!(hub.admit(None).is_err(), "nothing opens after shutdown");
    assert!(hub.admit(Some("a")).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vnc_endpoint_is_reserved_while_its_handshake_pends() {
    let dir = tempfile::tempdir().unwrap();
    let hub = hub(dir.path());
    let slot = hub.vm_slot("localhost:5900");
    let held = Arc::clone(&slot).lock_owned().await;
    let same = hub.vm_slot("localhost:5900");
    assert!(Arc::ptr_eq(&slot, &same), "the same endpoint shares one reservation");
    assert!(same.try_lock().is_err(), "a pending handshake keeps the endpoint reserved");
    let other = hub.vm_slot("localhost:5901");
    assert!(other.try_lock().is_ok(), "another endpoint is free");
    drop(held);
    assert!(same.try_lock().is_ok(), "registration releases the endpoint");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retired_owner_cannot_open_a_document() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("picture.png");
    std::fs::write(&image, crate::pixels::RgbaImage::filled(2, 2, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
    let hub = hub(dir.path());
    hub.retire_owner("gone").await;
    assert!(hub.open_document(&image, Some("gone".into())).await.is_err(), "a late open never resurrects a deleted owner");
    assert!(hub.open_document(&image, Some("kept".into())).await.is_ok());
}
