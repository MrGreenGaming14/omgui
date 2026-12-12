use super::*;
use crate::runtime::test_host::{response, with_workspace};
use omgui_surfaces::docs::Fonts;
use omgui_surfaces::pixels::RgbaImage;
use serde_json::{Value, json};

fn frame(width: u32, height: u32, region: Rect, encoding: Encoding, data: Vec<u8>) -> Frame {
    Frame { seq: 1, captured_us: 0, input_seq: 0, width, height, region, encoding, keyframe: true, data: Bytes::from(data) }
}

fn full(width: u32, height: u32) -> Rect {
    Rect { x: 0, y: 0, width, height }
}

fn jpeg(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    use image::ImageEncoder;
    let pixels = rgb.repeat((width * height) as usize);
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 100)
        .write_image(&pixels, width, height, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

fn decoded(encoded: &Encoded) -> RgbaImage {
    let image = image::load_from_memory(&encoded.data).unwrap().into_rgba8();
    RgbaImage { width: image.width(), height: image.height(), data: image.into_raw() }
}

#[test]
fn a_vnc_uri_is_checked_before_credentials_are_stored() {
    let server = omgui_surfaces::vnc::RfbServer::default();
    assert_eq!(server.uri("localhost:5900").unwrap().as_str(), "surface://vm/localhost:5900");
    assert!(server.list().is_empty(), "checking an address stores nothing");
    assert!(server.uri("localhost").is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_session_takes_its_surfaces_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("picture.png");
    std::fs::write(&image, RgbaImage::filled(2, 2, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
    let surfaces = workspace(dir.path()).await.unwrap();
    let opened = surfaces.hub.open_document(&image, Some("gone".into())).await.unwrap();
    assert!(surfaces.hub.opened(&opened.info.uri).is_some());
    close_owned(dir.path(), "gone").await;
    assert!(surfaces.hub.opened(&opened.info.uri).is_none(), "a deleted session leaves no surface open");
    assert!(surfaces.hub.open_surfaces().is_empty());
    // An open that lands after the sweep is refused instead of resurrecting the deleted owner.
    assert!(surfaces.hub.open_document(&image, Some("gone".into())).await.is_err());
    assert!(surfaces.hub.open_surfaces().is_empty());
    shutdown(dir.path()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_show_opens_the_document_for_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("picture.png");
    std::fs::write(&image, RgbaImage::filled(2, 2, [9, 9, 9, 255]).to_png().unwrap()).unwrap();
    let surfaces = Surfaces::new(test_hub(dir.path()), dir.path().to_owned(), None);

    surfaces.show_agent_file(image.clone(), Some("a".into())).await;
    let opened = surfaces.hub.open_surfaces();
    assert_eq!(opened.len(), 1, "the shown document opens as a surface");
    assert_eq!(opened[0].owner.as_deref(), Some("a"));
    assert_eq!(opened[0].origin.server(), "docs");
    assert!(surfaces.files.locked().contains_key(&opened[0].info.uri), "the shown file is watched for changes");

    // The desktop has no editor tab: a format it can't render is not opened as a surface.
    let text = dir.path().join("notes.txt");
    std::fs::write(&text, "hello").unwrap();
    surfaces.show_agent_file(text, Some("a".into())).await;
    assert_eq!(surfaces.hub.open_surfaces().len(), 1);
}

#[test]
fn a_rebuilt_viewer_offers_a_newer_picture_than_the_expired_one() {
    let expired = Viewer::new();
    expired.show(&frame(2, 2, full(2, 2), Encoding::Rgba, [4; 16].to_vec()));
    let seen = *expired.generation.borrow();
    let rebuilt = Viewer::new();
    assert!(*rebuilt.generation.borrow() > seen, "a viewer created later is never behind a generation the renderer saw");
}

#[test]
fn pictures_compose_regions_and_pass_whole_jpegs_through() {
    let viewer = Viewer::new();
    assert!(viewer.encoded().unwrap().is_none(), "no picture before the first frame");

    let whole = jpeg(4, 2, [250, 0, 0]);
    viewer.show(&frame(4, 2, full(4, 2), Encoding::Jpeg, whole.clone()));
    let shown = viewer.encoded().unwrap().unwrap();
    assert_eq!((shown.mime, shown.width, shown.height), ("image/jpeg", 4, 2));
    assert_eq!(shown.data.as_ref(), whole.as_slice(), "a whole JPEG is shown as sent");

    // A region over the JPEG paints on the decoded picture, which then goes out as PNG.
    let blue = [0, 0, 255, 255].repeat(2);
    viewer.show(&frame(4, 2, Rect { x: 3, y: 0, width: 1, height: 2 }, Encoding::Rgba, blue));
    let shown = viewer.encoded().unwrap().unwrap();
    assert_eq!(shown.mime, "image/png");
    let picture = decoded(&shown);
    assert_eq!(picture.pixel(3, 1), Some([0, 0, 255, 255]));
    let left = picture.pixel(0, 0).unwrap();
    assert!(left[0] > 200 && left[1] < 40 && left[2] < 40, "the JPEG under the region stays: {left:?}");
    assert!(viewer.problem.locked().is_none());
}

#[test]
fn pictures_follow_a_resize_and_report_frames_they_cannot_show() {
    let viewer = Viewer::new();
    viewer.show(&frame(2, 2, full(2, 2), Encoding::Rgba, [9; 16].to_vec()));
    viewer.show(&frame(3, 1, full(3, 1), Encoding::Rgba, [7; 12].to_vec()));
    let picture = decoded(&viewer.encoded().unwrap().unwrap());
    assert_eq!((picture.width, picture.height), (3, 1));
    assert_eq!(picture.pixel(2, 0), Some([7; 4]));

    let generation = *viewer.generation.borrow();
    viewer.show(&frame(3, 1, full(3, 1), Encoding::H264, vec![0; 8]));
    assert!(*viewer.generation.borrow() > generation, "a problem wakes the renderer");
    assert!(viewer.problem.locked().as_deref().is_some_and(|problem| problem.contains("video")));
    assert_eq!(decoded(&viewer.encoded().unwrap().unwrap()).pixel(0, 0), Some([7; 4]), "the last picture stays up");

    viewer.show(&frame(3, 1, Rect { x: 2, y: 0, width: 2, height: 1 }, Encoding::Rgba, [1; 8].to_vec()));
    assert!(viewer.problem.locked().is_some(), "a region outside the picture is refused");
    viewer.show(&frame(3, 1, full(3, 1), Encoding::Rgba, [5; 12].to_vec()));
    assert!(viewer.problem.locked().is_none(), "the next good frame clears the problem");
}

#[test]
fn input_is_parsed_strictly() {
    let modifiers = r#"{"shift":false,"ctrl":true,"alt":false,"meta":false}"#;
    assert_eq!(parse_input(r#"{"kind":"mouseMove","x":1.5,"y":2}"#).unwrap(), Input::MouseMove { x: 1.5, y: 2.0 });
    assert_eq!(
        parse_input(&format!(r#"{{"kind":"mouseButton","x":0,"y":0,"button":"right","pressed":true,"modifiers":{modifiers}}}"#)).unwrap(),
        Input::MouseButton { x: 0.0, y: 0.0, button: MouseButton::Right, pressed: true, modifiers: Modifiers { ctrl: true, ..Modifiers::default() } },
    );
    assert_eq!(
        parse_input(&format!(r#"{{"kind":"key","key":"Enter","code":"Enter","pressed":false,"modifiers":{modifiers}}}"#)).unwrap(),
        Input::Key { key: "Enter".into(), code: "Enter".into(), pressed: false, modifiers: Modifiers { ctrl: true, ..Modifiers::default() } },
    );
    assert_eq!(parse_input(r#"{"kind":"text","text":"héllo"}"#).unwrap(), Input::Text { text: "héllo".into() });
    assert_eq!(parse_input(r#"{"kind":"resize","width":800,"height":600}"#).unwrap(), Input::Resize { width: 800, height: 600 });

    for bad in [
        r#"{"kind":"mouseMove","x":-1,"y":0}"#.to_owned(),
        r#"{"kind":"mouseMove","x":1e9,"y":0}"#.to_owned(),
        r#"{"kind":"mouseMove","x":1,"y":2,"extra":true}"#.to_owned(),
        r#"{"kind":"text","text":""}"#.to_owned(),
        r#"{"kind":"text","text":"a\u0007"}"#.to_owned(),
        r#"{"kind":"resize","width":0,"height":600}"#.to_owned(),
        r#"{"kind":"resize","width":9000,"height":600}"#.to_owned(),
        format!(r#"{{"kind":"key","key":"","code":"KeyA","pressed":true,"modifiers":{modifiers}}}"#),
        format!(r#"{{"kind":"scroll","x":0,"y":0,"dx":0,"dy":1e12,"modifiers":{modifiers}}}"#),
        r#"{"kind":"launch","command":"calc"}"#.to_owned(),
    ] {
        assert!(parse_input(&bad).is_err(), "{bad} should be refused");
    }
}

#[test]
fn only_web_pages_open_from_the_renderer() {
    assert_eq!(web_url("example.com").unwrap(), "https://example.com");
    assert_eq!(web_url("localhost:3000").unwrap(), "http://localhost:3000");
    assert_eq!(web_url("HTTPS://example.com/a").unwrap(), "HTTPS://example.com/a");
    assert_eq!(web_url("http://a").unwrap(), "http://a", "a one-letter host still opens");
    for bad in ["file:///etc/passwd", "chrome://settings", "data:text/html,hi", "about:blank", "ftp://host/file", "", "http://", "https://", "a\nb"] {
        assert!(web_url(bad).is_err(), "{bad} should be refused");
    }
}

#[test]
fn page_pictures_stay_inside_the_renderer_limits() {
    assert_eq!(page_scale(100.0, 100.0, 2.0).unwrap(), 2.0);
    let scale = page_scale(8_000.0, 100.0, 4.0).unwrap();
    assert!(8_000.0 * scale <= MAX_EDGE as f32 + 0.5);
    let scale = page_scale(6_000.0, 6_000.0, 1.0).unwrap();
    assert!(f64::from(6_000.0 * scale).powi(2) <= MAX_PAGE_PIXELS + 1.0);
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, 9.0] {
        assert!(page_scale(100.0, 100.0, bad).is_err());
    }
}

#[test]
fn tab_names_stay_printable_and_short() {
    assert_eq!(display_name("Quarterly\nreport\u{7}.pdf"), "Quarterlyreport.pdf");
    assert_eq!(display_name(&"😀".repeat(MAX_NAME + 5)).chars().count(), MAX_NAME);
}

#[test]
fn html_files_open_as_file_urls() {
    assert!(is_html(Path::new("/tmp/Page.HTM")));
    assert!(!is_html(Path::new("/tmp/page.pdf")));
    assert_eq!(file_url(Path::new("/tmp/a b#c.html")), "file:///tmp/a%20b%23c.html");
    assert_eq!(file_url(Path::new(r"C:\Docs\x.html")), "file:///C:/Docs/x.html");
}

fn test_hub(dir: &Path) -> Arc<SurfaceHub> {
    let mut config = HubConfig::discover(dir);
    (config.fonts, config.browser) = (Fonts::none(), None);
    config.virtual_display = Err("No virtual display".into());
    SurfaceHub::new(config)
}

// Keep the hub free of browser and MCP backends, and drive file checks explicitly.
fn tile_workspace(dir: &str) -> Arc<Surfaces> {
    let path = Path::new(dir);
    let surfaces = Surfaces::new(test_hub(path), path.to_owned(), None);
    assert!(WORKSPACES.locked().entry(path.to_owned()).or_default().set(surfaces.clone()).is_ok());
    surfaces
}

async fn tile_snapshot(dir: &str, session: Option<String>) -> Value {
    response(surfaces_snapshot(dir.into(), session, None, None).await.map(Option::unwrap))
}

#[tokio::test]
async fn unavailable_browser_and_invalid_desktop_requests_leave_the_tile_unchanged() {
    with_workspace(async |dir| {
        tile_workspace(dir);
        let before = tile_snapshot(dir, None).await;
        assert!(before["browser"].is_null());
        assert_eq!(before["capture"], "screencast");
        let capture = surfaces_set_capture(dir.into(), "virtualDisplay".into()).await.unwrap_err();
        assert!(capture.reason.contains(before["virtualDisplayUnavailable"].as_str().unwrap()));
        let address = surfaces_open_url(dir.into(), None, "file:///private".into()).await.unwrap_err();
        assert_eq!(address.status, Status::InvalidArg);
        let browser = surfaces_open_url(dir.into(), None, "https://example.invalid".into()).await.unwrap_err();
        assert!(browser.reason.contains("no Chrome or Chromium"));
        let desktop = surfaces_connect(dir.into(), None, "missing port".into(), None).await.unwrap_err();
        assert_eq!(desktop.status, Status::InvalidArg);
        assert!(desktop.reason.contains("host:port"));
        assert_eq!(tile_snapshot(dir, None).await, before);
    }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn documents_are_scoped_to_their_session_and_reload_from_disk() {
    with_workspace(async |dir| {
        let surfaces = tile_workspace(dir);
        let image = Path::new(dir).join("picture.png");
        std::fs::write(&image, RgbaImage::filled(3, 2, [10, 20, 30, 255]).to_png().unwrap()).unwrap();
        let owner = Some("a".to_owned());
        let other = Some("b".to_owned());
        let entry = response(surfaces_open_file(dir.into(), owner.clone(), image.to_str().unwrap().into()).await);
        let uri = entry["uri"].as_str().unwrap();
        assert_eq!(entry["mode"], "document");
        assert_eq!(entry["shared"], false);
        assert_eq!(response(surfaces_open_available(dir.into(), owner.clone(), uri.into()).await), entry);

        let mine = tile_snapshot(dir, owner.clone()).await;
        assert_eq!(mine["open"], json!([entry]));
        let revision = Some(mine["revision"].as_str().unwrap().to_owned());
        assert!(surfaces_snapshot(dir.into(), owner.clone(), revision.clone(), None).await.unwrap().is_none());
        assert_eq!(tile_snapshot(dir, other.clone()).await["open"], json!([]));
        assert!(surfaces_open_available(dir.into(), other.clone(), uri.into()).await.is_err());
        assert!(surfaces_release(dir.into(), other.clone(), uri.into()).await.is_err());
        assert!(surfaces_close(dir.into(), other.clone(), uri.into()).await.is_err());
        assert!(surfaces_document(dir.into(), None, uri.into()).await.is_err());
        let opened = surfaces.hub.opened(&uri.parse().unwrap()).unwrap();
        assert!(surfaces.opened_entry(opened.clone(), other.as_deref()).is_err());
        assert!(surfaces.opened_entry(opened, None).is_err());

        // Documents provide pages, not a live picture or an input target.
        let frame = surfaces_frame(dir.into(), owner.clone(), uri.into(), None, None).await;
        assert!(matches!(frame, Err(error) if error.reason.contains("no live picture")));
        let input = r#"{"kind":"text","text":"edit"}"#;
        let Err(error) = surfaces_input(dir.into(), owner.clone(), uri.into(), input.into()).await else {
            panic!("document input must be refused without a confirmation");
        };
        assert!(error.reason.contains("no live picture"));
        let doc = response(surfaces_document(dir.into(), owner.clone(), uri.into()).await);
        assert_eq!(doc, json!({"version":0, "format":"png", "pages":[{"width":3.0, "height":2.0, "links":[]}]}));
        assert_eq!(surfaces_link_url(dir.into(), owner.clone(), uri.into(), 0, 0, 0).await.unwrap(), None);
        let missing = surfaces_page(dir.into(), owner.clone(), uri.into(), 0, 1, 1.0).await;
        assert!(matches!(missing, Err(error) if error.status == Status::InvalidArg));
        let page = surfaces_page(dir.into(), owner.clone(), uri.into(), 0, 0, 1.0).await.unwrap();
        let pixels = image::load_from_memory(&page).unwrap().into_rgba8();
        assert_eq!(pixels.get_pixel(0, 0).0, [10, 20, 30, 255]);

        // An incomplete write reports a problem but leaves the last good document usable.
        std::fs::write(&image, b"partial").unwrap();
        surfaces.check_files().await;
        let failed = tile_snapshot(dir, owner.clone()).await;
        assert_eq!(failed["open"][0]["version"], 0);
        assert!(failed["open"][0]["problem"].as_str().unwrap().contains("Reloading"));
        assert_eq!(response(surfaces_document(dir.into(), owner.clone(), uri.into()).await), doc);

        // A complete replacement must refresh both the layout and the picture.
        std::fs::write(&image, RgbaImage::filled(5, 2, [200, 0, 0, 255]).to_png().unwrap()).unwrap();
        surfaces.check_files().await;
        let changed = response(surfaces_snapshot(dir.into(), owner.clone(), revision, None).await.map(Option::unwrap));
        assert_eq!(changed["open"][0]["version"], 1);
        assert!(changed["open"][0]["problem"].is_null());
        let stale = surfaces_page(dir.into(), owner.clone(), uri.into(), 0, 0, 1.0).await;
        assert!(matches!(stale, Err(error) if error.reason.contains("changed on disk")));
        let doc = response(surfaces_document(dir.into(), owner.clone(), uri.into()).await);
        assert_eq!(doc["version"], 1);
        assert_eq!(doc["pages"][0]["width"], 5.0);
        let page = surfaces_page(dir.into(), owner.clone(), uri.into(), 1, 0, 2.0).await.unwrap();
        let pixels = image::load_from_memory(&page).unwrap().into_rgba8();
        assert_eq!(pixels.dimensions(), (10, 4));
        assert_eq!(pixels.get_pixel(0, 0).0, [200, 0, 0, 255]);

        surfaces_close(dir.into(), owner.clone(), uri.into()).await.unwrap();
        assert_eq!(tile_snapshot(dir, owner).await["open"], json!([]));
        assert!(surfaces.files.locked().is_empty() && surfaces.papers.locked().is_empty());
    }).await;
}
