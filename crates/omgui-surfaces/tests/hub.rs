use omgui_contracts_base::surface::{Encoding, Frame, Input, InputEvent, Modifiers, MouseButton, SurfaceMode};
use omgui_contracts_base::tools::{CallCtx, OutputBlock, ToolOutput, ToolSpec, call};
use omgui_mcp::{Manager, ServerSpec, Status, allow_all};
use omgui_surfaces::docs::Fonts;
use omgui_surfaces::pixels::RgbaImage;
use omgui_surfaces::{HubConfig, HubEvent, McpEndpoint, Origin, SurfaceHub};
use omgui_util::error::{Errc, Result};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{broadcast, oneshot};

const PATIENCE: Duration = Duration::from_secs(20);

fn new_hub(dir: &Path, name: &str, width: u32, height: u32, color: [u8; 4]) -> (Arc<SurfaceHub>, PathBuf) {
    let mut config = HubConfig::discover(dir);
    (config.fonts, config.browser) = (Fonts::none(), None);
    #[cfg(feature = "remote-video")]
    {
        config.video.encoders = Some(Arc::new(omgui_surfaces::proto::video::LiveVideo::probe(None)));
    }
    let image = dir.join(name);
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(&image, RgbaImage::filled(width, height, color).to_png().unwrap()).unwrap();
    (SurfaceHub::new(config), image)
}

async fn rfb_server(w: u16, h: u16, rgb: [u8; 3]) -> (String, Arc<Mutex<Vec<u8>>>, oneshot::Sender<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (received, (update, updated)) = (Arc::new(Mutex::new(Vec::new())), oneshot::channel());
    let sink = received.clone();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 12];
        stream.write_all(b"RFB 003.008\n\x01\x01").await.unwrap();
        stream.read_exact(&mut buf).await.unwrap();
        stream.read_exact(&mut buf[..1]).await.unwrap();
        stream.write_all(&[0; 4]).await.unwrap();
        stream.read_exact(&mut buf[..1]).await.unwrap();
        let format: [u8; 16] = [32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16, 0, 0, 0];
        let init = [&w.to_be_bytes()[..], &h.to_be_bytes()[..], &format[..], &2u32.to_be_bytes()[..], &b"vm"[..]].concat();
        stream.write_all(&init).await.unwrap();
        let (mut rd, mut wr) = stream.into_split();
        tokio::spawn(async move {
            let mut chunk = [0u8; 256];
            while let Ok(n @ 1..) = rd.read(&mut chunk).await {
                sink.lock().unwrap().extend_from_slice(&chunk[..n]);
            }
        });
        if updated.await.is_ok() {
            let rect: Vec<u8> = [0, 0, w, h].iter().flat_map(|v| v.to_be_bytes()).collect();
            let pixels = (0..u32::from(w) * u32::from(h)).flat_map(|_| [rgb[0], rgb[1], rgb[2], 0]);
            let update: Vec<u8> = [0, 0, 0, 1].into_iter().chain(rect).chain([0; 4]).chain(pixels).collect();
            wr.write_all(&update).await.unwrap();
            std::future::pending::<()>().await;
        }
    });
    (address, received, update)
}

async fn next_frame(frames: &mut broadcast::Receiver<Arc<Frame>>) -> Arc<Frame> {
    tokio::time::timeout(PATIENCE, frames.recv()).await.expect("a frame in time").unwrap()
}

async fn wait_until(done: impl Fn() -> bool) {
    let reached = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(PATIENCE, reached).await.expect("reached in time");
}

async fn run(tools: &[ToolSpec], name: &str, args: Value) -> Result<ToolOutput> {
    call(tools, CallCtx::default(), name, args).await
}

fn png_of(output: &ToolOutput) -> Option<&[u8]> {
    output.blocks.iter().find_map(|b| if let OutputBlock::Image { data, .. } = b { Some(&data[..]) } else { None })
}

#[tokio::test(flavor = "multi_thread")]
async fn documents_and_vms_open_list_answer_tools_and_close() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, image) = new_hub(dir.path(), "dot.png", 30, 20, [200, 10, 10, 255]);
    let (mut events, tools) = (hub.events(), hub.tools());

    let opened = hub.open_document(&image, None).await.unwrap();
    assert_eq!((&opened.origin, opened.info.mode, opened.info.width, opened.info.height), (&Origin::Document, SurfaceMode::Document, 30, 20));
    assert!(matches!(events.recv().await.unwrap(), HubEvent::Opened { origin: Origin::Document, .. }));
    let uri = opened.info.uri.as_str();
    assert!(run(&tools, "surface_list", json!({})).await.unwrap().joined_text().contains(uri));
    let shot = run(&tools, "surface_screenshot", json!({ "uri": uri })).await.unwrap();
    let saved = shot.joined_text();
    let path = saved.strip_prefix("Screenshot (30x20) saved to ").unwrap_or_else(|| panic!("{shot:?}"));
    assert_eq!(std::fs::read(path).unwrap(), png_of(&shot).unwrap());
    let info = run(&tools, "surface_document_data", json!({ "uri": uri, "query": { "kind": "info" } })).await.unwrap();
    assert!(info.joined_text().contains("\"format\": \"png\""), "{info:?}");
    std::fs::write(&image, RgbaImage::filled(40, 10, [0, 0, 255, 255]).to_png().unwrap()).unwrap();
    hub.reload(&opened.info.uri).await.unwrap();
    assert_eq!((opened.surface.info().width, opened.surface.info().height), (40, 10), "a reload picks up the rewritten file");
    std::fs::write(&image, b"not a png").unwrap();
    assert!(hub.reload(&opened.info.uri).await.is_err());
    assert_eq!(opened.surface.info().width, 40, "a file that no longer parses keeps the last good version");
    run(&tools, "surface_open_file", json!({ "path": image })).await.unwrap();
    assert!(matches!(events.recv().await.unwrap(), HubEvent::Show { path, owner: None } if path == image));
    assert_eq!(run(&tools, "surface_open_file", json!({ "path": "dot.png" })).await.unwrap_err().code, Errc::InvalidArgument);
    assert_eq!(run(&tools, "surface_click", json!({ "uri": uri, "x": 1, "y": 1 })).await.unwrap_err().code, Errc::Unsupported);
    assert_eq!(hub.page_source(&opened.info.uri).await.unwrap_err().code, Errc::Unsupported);
    let missing = run(&tools, "surface_screenshot", json!({ "uri": "surface://docs/99" })).await;
    assert_eq!(missing.unwrap_err().code, Errc::NotFound);
    hub.close(&opened.info.uri).await.unwrap();
    assert!(hub.list().await.is_empty());
    assert!(matches!(events.recv().await.unwrap(), HubEvent::Closed { .. }));

    assert_eq!(hub.open_vm("no-port", None, None).await.unwrap_err().code, Errc::InvalidArgument);
    let (address, received, update) = rfb_server(8, 4, [0, 200, 0]).await;
    let vm = hub.open_vm(&address, None, None).await.unwrap();
    assert_eq!((&vm.origin, vm.info.uri.to_string()), (&Origin::Vm, format!("surface://vm/{address}")));
    let mut frames = vm.surface.frames().unwrap();
    update.send(()).unwrap();
    let frame = next_frame(&mut frames).await;
    assert_eq!((frame.width, frame.height, frame.encoding, &frame.data[..4]), (8, 4, Encoding::Rgba, &[0, 200, 0, 255][..]));
    run(&tools, "surface_click", json!({ "uri": vm.info.uri.as_str(), "x": 3, "y": 2 })).await.unwrap();
    wait_until(|| received.lock().unwrap().windows(6).any(|w| w == [5, 1, 0, 3, 0, 2])).await;
    hub.close(&vm.info.uri).await.unwrap();
    let listed = hub.list().await;
    assert_eq!((listed.len(), listed[0].open, &listed[0].origin), (1, false, &Origin::Vm));
}

fn http_spec(name: &str, url: String, token: &str) -> ServerSpec {
    let headers = vec![("Authorization".to_owned(), format!("Bearer {token}"))];
    ServerSpec::new(name, omgui_mcp::http(url, headers).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mcp_endpoint_declares_surfaces_and_a_second_hub_opens_them() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, image) = new_hub(dir.path(), "blue.png", 12, 6, [0, 0, 255, 255]);
    let doc = hub.open_document(&image, None).await.unwrap();
    let (address, _received, update) = rfb_server(6, 3, [250, 250, 0]).await;
    let vm = hub.open_vm(&address, None, None).await.unwrap();
    update.send(()).unwrap();

    let endpoint = McpEndpoint::start(hub.clone()).await.unwrap();
    let names: Vec<_> = endpoint.specs(None).into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["surface-browser", "surface-docs", "surface-vm"]);
    let manager = Manager::new(omgui_mcp::Options::default()).unwrap();
    for server in ["docs", "vm"] {
        let name = format!("surface-{server}");
        manager.add(http_spec(&name, endpoint.url(server), endpoint.token())).unwrap();
        let mut status = manager.watch(&name).unwrap();
        tokio::time::timeout(PATIENCE, status.wait_for(|s| matches!(s, Status::Running))).await.unwrap().unwrap();
    }
    let docs_tools: Vec<String> = manager.tools("surface-docs", &allow_all).unwrap().into_iter().map(|t| t.name.to_string()).collect();
    assert!(docs_tools.contains(&"surface_document_data".to_owned()) && !docs_tools.contains(&"surface_click".to_owned()));
    let declared = manager.surfaces("surface-docs").await.unwrap();
    assert_eq!((declared.len(), &declared[0].0), (1, &doc.info.uri));
    let args = json!({ "uri": vm.info.uri.as_str() }).as_object().cloned();
    let shot = omgui_mcp::to_output(manager.call_tool("surface-vm", "surface_screenshot", args, &allow_all).await.unwrap());
    assert!(png_of(&shot).is_some_and(|png| png.starts_with(b"\x89PNG")), "{shot:?}");
    let intruder = Manager::new(omgui_mcp::Options::default()).unwrap();
    assert!(intruder.probe(&http_spec("x", endpoint.url("vm"), "nope")).await.is_err(), "a bad token is refused");

    let (other, _) = new_hub(&dir.path().join("other"), "unused.png", 1, 1, [0; 4]);
    assert!(other.refresh_declared(&manager).await.is_empty());
    let listed = other.list().await;
    assert!(listed.len() == 2 && listed.iter().all(|l| !l.open && matches!(l.origin, Origin::Mcp(_))), "{listed:?}");
    let remote_vm = other.open(&vm.info.uri, None).await.unwrap();
    assert_eq!(remote_vm.origin, Origin::Mcp("surface-vm".into()));
    let mut frames = remote_vm.surface.frames().unwrap();
    let frame = next_frame(&mut frames).await;
    assert_eq!((frame.encoding, frame.width, frame.height), (Encoding::Png, 6, 3));
    for pressed in [true, false] {
        let input = Input::MouseButton { x: 1.0, y: 1.0, button: MouseButton::Left, pressed, modifiers: Modifiers::default() };
        remote_vm.surface.input(InputEvent { seq: 7, sent_us: 0, input }).await.unwrap();
    }
    while next_frame(&mut frames).await.input_seq != 7 {}
    let remote_doc = other.open(&doc.info.uri, None).await.unwrap();
    other.reload(&remote_doc.info.uri).await.expect("an MCP document does not reload through the local docs server");
    assert_eq!(remote_doc.surface.document().await.unwrap().data, std::fs::read(&image).unwrap());
    let shot = run(&other.tools(), "surface_screenshot", json!({ "uri": doc.info.uri.as_str() })).await.unwrap();
    assert!(png_of(&shot).is_some_and(|png| png.starts_with(b"\x89PNG")), "{shot:?}");
    manager.shutdown().await;
}

#[cfg(feature = "remote-video")]
#[tokio::test(flavor = "multi_thread")]
async fn network_viewers_get_video_or_source_frames_documents_and_rejections() {
    use omgui_surfaces::proto::{Opened as Viewer, ViewerEvent, ViewerOptions, memory_pair, open, serve};
    const ALL: [Encoding; 5] = [Encoding::Rgba, Encoding::Jpeg, Encoding::Png, Encoding::H264, Encoding::Hevc];
    let dir = tempfile::tempdir().unwrap();
    let (hub, image) = new_hub(dir.path(), "doc.png", 4, 2, [1, 2, 3, 255]);
    let (address, received, update) = rfb_server(8, 4, [0, 200, 0]).await;
    let vm = hub.open_vm(&address, None, None).await.unwrap();
    update.send(()).unwrap();
    for (accepted, datagrams, encoding) in [(&ALL[..], Some(1200), Encoding::H264), (&ALL[..3], None, Encoding::Rgba)] {
        let (server_end, viewer_end) = memory_pair(datagrams);
        let network = hub.network_surface(&vm.info.uri).await.unwrap();
        tokio::spawn(serve(network.clone(), server_end));
        let Ok(Viewer::Pixel(mut viewer)) = open(viewer_end, &vm.info.uri, ViewerOptions::new(accepted.to_vec())).await else {
            panic!("expected a pixel surface");
        };
        let mut seen = Vec::new();
        let wait = async {
            loop {
                vm.surface.request_keyframe().await.unwrap();
                match tokio::time::timeout(Duration::from_millis(200), viewer.next_event()).await {
                    Ok(Ok(ViewerEvent::Frame(f))) if f.encoding == encoding => break f,
                    Ok(Ok(ViewerEvent::Frame(f))) => seen.push(f.encoding),
                    Ok(Err(error)) => panic!("the viewer stream ended while waiting for {encoding:?}: {error}"),
                    _ => {}
                }
            }
        };
        // A stalled or fallen-back encoder must fail the test, not hang CI.
        let Ok(shown) = tokio::time::timeout(PATIENCE, wait).await else {
            panic!("no {encoding:?} frame within {PATIENCE:?}; other frames: {seen:?}; stream: {:?}", network.stream());
        };
        assert_eq!((shown.width, shown.height), (8, 4));
        assert_eq!(viewer.input().send(Input::MouseMove { x: 3.0, y: 2.0 }).unwrap(), 1);
    }
    wait_until(|| received.lock().unwrap().windows(6).any(|w| w == [5, 0, 0, 3, 0, 2])).await;

    let doc = hub.open_document(&image, None).await.unwrap();
    let (server_end, viewer_end) = memory_pair(Some(1200));
    tokio::spawn(serve(hub.network_surface(&doc.info.uri).await.unwrap(), server_end));
    let Ok(Viewer::Document(viewer)) = open(viewer_end, &doc.info.uri, ViewerOptions::new(vec![])).await else {
        panic!("expected a document surface");
    };
    assert_eq!(viewer.receive().await.unwrap().data, std::fs::read(&image).unwrap());
    let (server_end, viewer_end) = memory_pair(None);
    tokio::spawn(serve(doc.surface.clone(), server_end));
    let rejected = open(viewer_end, &vm.info.uri, ViewerOptions::new(ALL.to_vec())).await;
    assert_eq!(rejected.err().map(|e| e.code), Some(Errc::Rejected));
}

#[cfg(not(target_os = "linux"))]
#[test]
fn the_virtual_display_says_it_needs_linux_elsewhere() {
    assert_eq!(omgui_surfaces::VirtualDisplaySetup::find(None, None).unwrap_err(), "needs Linux (Xvfb)");
}

#[tokio::test(flavor = "multi_thread")]
async fn surface_ownership_filters_list_and_rejects_other_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, img_a) = new_hub(dir.path(), "a.png", 8, 8, [10, 20, 30, 255]);
    let img_u = dir.path().join("u.png");
    std::fs::write(&img_u, RgbaImage::filled(8, 8, [40, 50, 60, 255]).to_png().unwrap()).unwrap();

    let mut events = hub.events();
    let doc_a = hub.open_document(&img_a, Some("s1".into())).await.unwrap();
    assert!(matches!(&events.recv().await.unwrap(), HubEvent::Opened { owner: Some(o), .. } if o == "s1"));
    let doc_u = hub.open_document(&img_u, None).await.unwrap();
    assert!(matches!(events.recv().await.unwrap(), HubEvent::Opened { owner: None, .. }));

    let tools = hub.tools();
    for (caller, sees_a, can_read_a) in [("", false, false), ("s1", true, true), ("s2", false, false)] {
        let ctx = || CallCtx { session_id: caller.into(), ..Default::default() };
        let list = call(&tools, ctx(), "surface_list", json!({})).await.unwrap().joined_text();
        assert_eq!(list.contains(doc_a.info.uri.as_str()), sees_a, "caller={caller:?}");
        assert!(list.contains(doc_u.info.uri.as_str()), "unowned visible to {caller:?}");
        let res = call(&tools, ctx(), "surface_screenshot", json!({ "uri": doc_a.info.uri.as_str() })).await;
        assert_eq!(res.is_ok(), can_read_a, "caller={caller:?}");
        if !can_read_a {
            assert_eq!(res.unwrap_err().code, Errc::Rejected);
        }
    }

    let (address, _received, update) = rfb_server(4, 4, [1, 2, 3]).await;
    update.send(()).unwrap();
    let vm = hub.open_vm(&address, None, None).await.unwrap();
    hub.close(&vm.info.uri).await.unwrap();
    call(&tools, CallCtx { session_id: "s2".into(), ..Default::default() }, "surface_screenshot", json!({ "uri": vm.info.uri.as_str() })).await.unwrap();
    assert_eq!(hub.opened(&vm.info.uri).unwrap().owner.as_deref(), Some("s2"));

    let endpoint = McpEndpoint::start(hub.clone()).await.unwrap();
    let token_of = |owner| match &endpoint.specs(owner)[0].transport {
        omgui_contracts_account::McpTransport::Http { headers, .. } => headers["Authorization"].strip_prefix("Bearer ").unwrap().to_owned(),
        _ => panic!("expected http transport"),
    };
    let (tok_s1, tok_s2) = (token_of(Some("s1")), token_of(Some("s2")));
    assert_eq!(tok_s1, token_of(Some("s1")));
    assert_ne!(tok_s1, tok_s2);
    let manager = Manager::new(omgui_mcp::Options::default()).unwrap();
    for (name, tok) in [("s1-docs", &tok_s1), ("s2-docs", &tok_s2)] {
        manager.add(http_spec(name, endpoint.url("docs"), tok)).unwrap();
        let mut status = manager.watch(name).unwrap();
        tokio::time::timeout(PATIENCE, status.wait_for(|s| matches!(s, Status::Running))).await.unwrap().unwrap();
    }
    let s1_uris: Vec<_> = manager.surfaces("s1-docs").await.unwrap().into_iter().map(|(u, _)| u).collect();
    let s2_uris: Vec<_> = manager.surfaces("s2-docs").await.unwrap().into_iter().map(|(u, _)| u).collect();
    assert!(s1_uris.contains(&doc_a.info.uri) && s1_uris.contains(&doc_u.info.uri));
    assert!(!s2_uris.contains(&doc_a.info.uri) && s2_uris.contains(&doc_u.info.uri));
    assert!(manager.read_resource("s1-docs", doc_a.info.uri.as_str()).await.is_ok());
    assert!(manager.read_resource("s2-docs", doc_a.info.uri.as_str()).await.is_err());
    assert!(manager.probe(&http_spec("bad", endpoint.url("docs"), "unknown")).await.is_err());
    manager.shutdown().await;
}
