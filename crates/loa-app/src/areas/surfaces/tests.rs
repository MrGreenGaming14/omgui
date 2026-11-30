use crate::surface::tab::{Message, State};
use futures::StreamExt;
use loa_surfaces::{CaptureMode, HubConfig, SurfaceHub, docs::Fonts, pixels::RgbaImage};

#[tokio::test]
async fn a_document_surface_opens_and_zooms_locally() {
    let dir = tempfile::tempdir().unwrap();
    let hub = SurfaceHub::new(HubConfig {
        browser: None, fonts: Fonts::none(), screenshot_dir: dir.path().join("shots"),
        capture: CaptureMode::Screencast, virtual_display: Err("no virtual display".into()),
        #[cfg(feature = "remote-video")]
        video: loa_surfaces::VideoConfig { enabled: false, ffmpeg: None, encoders: None },
    });
    let path = dir.path().join("a.png");
    std::fs::write(&path, RgbaImage::filled(30, 20, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
    let opened = hub.open_document(&path).await.unwrap();
    let (mut tab, fetch) = State::open(opened.surface, &hub.config().fonts);
    let mut events = iced_runtime::task::into_stream(fetch).unwrap();
    let Some(iced_runtime::Action::Output(message)) = events.next().await else { panic!("expected document") };
    let _ = tab.update(message);
    for (zoom, want) in [(Some(true), 1.25), (Some(false), 1.0), (None, 1.0)] {
        let _ = tab.update(Message::Zoom(zoom));
        let doc = tab.document().unwrap();
        assert_eq!((doc.page_count(), doc.zoom()), (Some(1), want));
    }
    hub.close(&opened.info.uri).await.unwrap();
    assert!(hub.opened(&opened.info.uri).is_none());
}
