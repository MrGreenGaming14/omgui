//! Full-app tests of the surfaces feature (`omgui_ui_surfaces`).

use std::path::Path;
use std::sync::Arc;

use omgui_contracts::surface::SurfaceUri;
use omgui_surfaces::{HubConfig, HubEvent, SurfaceHub, visible_to};

use omgui_ui_core::app::{App, Message};
use omgui_ui_session::sessions::Change;
use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_surfaces::surfaces::*;

#[test]
fn new_project_sessions_exclude_disabled_surface_tools() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
    (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
    test.app.surfaces_mut().hub = Some(SurfaceHub::new(config));
    let tools = omgui_settings::app::ProjectTools { disabled_tools: ["surface_list".into()].into(), ..Default::default() };
    test.app.services.config.edit(|config| config.projects.insert("demo".into(), tools.into())).unwrap();
    use omgui_ui_settings::settings::projects::{Msg as ProjectMsg, own};
    test.send(own(ProjectMsg::Activate("demo".into())));
    test.send(Message::Run("session.new".into()));
    test.until("the session started", |app| app.sessions().active.is_some());
    let config = test.harness.seen().configs.remove(0);
    assert!(!config.host_tools.iter().any(|tool| tool.name == "surface_list"));
    assert!(config.host_tools.iter().any(|tool| tool.name == "surface_open_file"));
}

#[test]
fn surfaces_record_into_owner_and_filter_panel_tabs_by_session() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
    (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
    let hub = SurfaceHub::new(config);
    test.app.surfaces_mut().hub = Some(Arc::clone(&hub));

    let s1 = test.session("one");
    let s2 = test.session("two");
    assert_ne!(s1, s2);
    assert_eq!(active_id(test.app.sessions()), Some(s2.as_str()));

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let img = |name: &str| {
        let path = test.app.services.dirs.data.join(name);
        std::fs::write(&path, omgui_surfaces::pixels::RgbaImage::filled(4, 4, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
        path
    };
    let owned_s1 = rt.block_on(hub.open_document(&img("s1.png"), Some(s1.to_string()))).unwrap();
    let unowned = rt.block_on(hub.open_document(&img("u.png"), None)).unwrap();

    let _ = update(&mut test.app, Msg::Hub(HubEvent::Opened { info: owned_s1.info.clone(), origin: owned_s1.origin.clone(), owner: owned_s1.owner.clone() }));
    assert!(test.app.sessions().get(s1.as_str()).unwrap().surfaces.iter().any(|(u, _)| u == &owned_s1.info.uri));
    assert!(test.app.sessions().get(s2.as_str()).unwrap().surfaces.is_empty());
    assert_eq!(test.app.surfaces().active, None);

    let _ = update(&mut test.app, Msg::Hub(HubEvent::Opened { info: unowned.info.clone(), origin: unowned.origin.clone(), owner: None }));
    assert!(test.app.sessions().get(s2.as_str()).unwrap().surfaces.is_empty());

    let shown = |app: &App, session: Option<&str>| -> Vec<SurfaceUri> {
        app.surfaces().tabs.iter().filter(|t| visible_to(t.owner.as_deref(), session)).map(|t| t.state.uri().clone()).collect()
    };
    for (session, expected) in [
        (Some(s1.as_str()), vec![owned_s1.info.uri.clone(), unowned.info.uri.clone()]),
        (Some(s2.as_str()), vec![unowned.info.uri.clone()]),
        (None, vec![unowned.info.uri.clone()]),
    ] {
        assert_eq!(shown(&test.app, session), expected);
    }

    test.app.surfaces_mut().active = Some(owned_s1.info.uri.clone());
    test.app.sessions_mut().active = Some(s2.clone().into());
    let _ = changed(&mut test.app, &Change::Activated(Some(s2.into())));
    assert_eq!(test.app.surfaces().active, Some(unowned.info.uri.clone()));
    test.app.surfaces_mut().active = None;
    test.app.sessions_mut().active = Some(s1.clone().into());
    let _ = changed(&mut test.app, &Change::Activated(Some(s1.into())));
    assert_eq!(test.app.surfaces().active, Some(owned_s1.info.uri));
}

fn deck() -> Vec<u8> {
    use std::io::Write;
    const NS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide";
    let slide = |title: &str| format!(r#"<p:sld {NS}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="9144000" cy="1270000"/></a:xfrm></p:spPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#);
    let parts = [
        ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#.to_owned()),
        ("_rels/.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#.to_owned()),
        ("ppt/presentation.xml", format!(r#"<p:presentation {NS}><p:sldIdLst><p:sldId id="256" r:id="rId1"/><p:sldId id="257" r:id="rId2"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/></p:presentation>"#)),
        ("ppt/_rels/presentation.xml.rels", format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="{rel}" Target="slides/slide2.xml"/></Relationships>"#)),
        ("ppt/slides/slide1.xml", slide("First")),
        ("ppt/slides/slide2.xml", slide("Second")),
    ];
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in parts {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn tab_state<'a>(test: &'a crate::app::tests::TestApp, uri: &SurfaceUri) -> &'a tab::State {
    &test.app.surfaces().tabs.iter().find(|t| t.state.uri() == uri).unwrap().state
}

fn rendered(test: &crate::app::tests::TestApp) -> iced_test::Simulator<'_, Message> {
    iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), view_tab(&test.app, TAB).unwrap())
}

#[test]
fn code_toggle_maps_pages_to_parts_and_stays_read_only() {
    use iced::widget::text_editor::{Action, Edit};
    let mut test = crate::app::tests::TestApp::test("fake");
    let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
    (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
    test.app.surfaces_mut().hub = Some(SurfaceHub::new(config));
    let open = |test: &mut crate::app::tests::TestApp, name: &str, bytes: Vec<u8>| -> SurfaceUri {
        let path = test.app.services.dirs.data.join(name);
        std::fs::write(&path, bytes).unwrap();
        let task = { let _entered = test.runtime.enter(); open_document(&mut test.app, path) };
        test.run(task);
        test.app.surfaces().active.clone().expect("the document tab is active")
    };

    let png = open(&mut test, "pixel.png", omgui_surfaces::pixels::RgbaImage::filled(4, 4, [1, 2, 3, 255]).to_png().unwrap());
    assert!(tab_state(&test, &png).code().is_none());
    assert!(rendered(&test).find("Code").is_err(), "an image has nothing behind its pixels");

    let pptx = open(&mut test, "deck.pptx", deck());
    assert!(rendered(&test).find("Code").is_ok(), "a deck shows the Rendered / Code toggle");
    let send = |test: &mut crate::app::tests::TestApp, msg: tab::Message| test.send(m(Msg::Tab(pptx.clone(), msg)));
    send(&mut test, tab::Message::DocumentScrolled { top: 560.0, viewport: iced::Size::new(800.0, 100.0) });
    assert_eq!(tab_state(&test, &pptx).page(), 1);

    let clicks = {
        let mut ui = rendered(&test);
        ui.click("Code").unwrap();
        ui.into_messages().collect::<Vec<_>>()
    };
    clicks.into_iter().for_each(|msg| test.send(msg));
    let state = tab_state(&test, &pptx);
    assert!(state.showing_code());
    assert_eq!(state.code().unwrap().part(), Some("ppt/slides/slide2.xml"));
    let shown = state.code().unwrap().shown().unwrap();
    assert!(shown.contains("Second"), "{shown}");

    send(&mut test, tab::Message::Code(code::Message::Action(Action::Edit(Edit::Insert('x')))));
    send(&mut test, tab::Message::Code(code::Message::Action(Action::Edit(Edit::Paste(Arc::new("pasted".into()))))));
    assert_eq!(tab_state(&test, &pptx).code().unwrap().shown().unwrap(), shown, "edits are dropped");

    send(&mut test, tab::Message::ToggleCode);
    assert!(!tab_state(&test, &pptx).showing_code());
    assert_eq!(tab_state(&test, &pptx).page(), 1, "switching back keeps the slide");

    send(&mut test, tab::Message::ToggleCode);
    send(&mut test, tab::Message::Code(code::Message::Pick("ppt/slides/slide1.xml".into())));
    assert!(tab_state(&test, &pptx).code().unwrap().shown().unwrap().contains("First"));
    send(&mut test, tab::Message::ToggleCode);
    assert_eq!(tab_state(&test, &pptx).page(), 0, "switching back shows the picked part's slide");

    // Back to Code on slide 2 and straight back to Rendered before its source lands: the slide stays, not the last part's.
    send(&mut test, tab::Message::DocumentScrolled { top: 560.0, viewport: iced::Size::new(800.0, 100.0) });
    let state = &mut test.app.surfaces_mut().tabs.iter_mut().find(|t| t.state.uri() == &pptx).unwrap().state;
    drop(state.update(tab::Message::ToggleCode));
    drop(state.update(tab::Message::ToggleCode));
    assert_eq!(tab_state(&test, &pptx).page(), 1, "a load in flight doesn't move the rendered view");

    send(&mut test, tab::Message::ToggleCode);
    test.send(m(Msg::Select(png.clone())));
    test.send(m(Msg::Select(pptx.clone())));
    assert!(tab_state(&test, &pptx).showing_code(), "the toggle is kept per tab across tab switches");
}

#[test]
fn decks_show_a_rail_notes_and_follow_links() {
    use omgui_surfaces::docs::LinkTarget;
    let mut test = crate::app::tests::TestApp::test("fake");
    let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
    (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
    test.app.surfaces_mut().hub = Some(SurfaceHub::new(config));
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../omgui-surfaces/tests/fixtures/pptx/pictures-links.pptx");
    let task = { let _entered = test.runtime.enter(); open_document(&mut test.app, fixture) };
    test.run(task);
    let uri = test.app.surfaces().active.clone().expect("the deck tab is active");
    {
        let mut ui = rendered(&test);
        // The deck lists slide3.xml (hidden) second.
        for shown in ["1", "2 (hidden)", "3", "Speaker notes for the first slide.\nSecond line.", "1 / 3", "Play"] {
            assert!(ui.find(shown).is_ok(), "{shown} is shown");
        }
    }
    let send = |test: &mut crate::app::tests::TestApp, msg: deck::Message| test.send(m(Msg::Tab(uri.clone(), tab::Message::Deck(msg))));
    send(&mut test, deck::Message::Key(deck::Key::End));
    assert_eq!(tab_state(&test, &uri).page(), 2);
    send(&mut test, deck::Message::Key(deck::Key::Home));
    let links = tab_state(&test, &uri).deck().expect("a deck").links(0).to_vec();
    let jump = links.iter().find(|l| l.target == LinkTarget::Page(2)).expect("the first slide links to the third");
    send(&mut test, deck::Message::Link(jump.target.clone()));
    assert_eq!(tab_state(&test, &uri).page(), 2, "the link jumps to its slide");
    assert!(rendered(&test).find("Notes on the target.").is_ok(), "the notes follow the slide");
    let web = links.iter().find(|l| matches!(&l.target, LinkTarget::Url(url) if url.contains("example.com"))).expect("a web link");
    send(&mut test, deck::Message::Link(web.target.clone()));
    assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.contains("https://example.com/omgui")), "web links go to the browser: {:?}", test.app.shell.notice);

    // The deck has the keyboard, then the command palette opens over it.
    send(&mut test, deck::Message::Go(0));
    let keys = |test: &crate::app::tests::TestApp| {
        let mut ui = rendered(test);
        ui.tap_key(iced::keyboard::key::Named::PageDown);
        ui.into_messages().filter(|msg| matches!(msg.feature::<Msg>(), Some(Msg::Tab(_, tab::Message::Deck(deck::Message::Key(_)))))).count()
    };
    assert_eq!(keys(&test), 1);
    drop(test.app.shell.palette.update(omgui_ui_core::shell::palette::Message::Open));
    assert!(test.app.shell.palette.is_open());
    assert_eq!(keys(&test), 0, "deck keys don't act while the palette is open");
}

#[test]
fn agents_show_files_now_or_when_their_session_activates_and_changed_files_reload() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let mut config = HubConfig::discover(&test.app.services.dirs.data.join("surfaces"));
    (config.fonts, config.browser) = (omgui_surfaces::docs::Fonts::none(), None);
    let hub = SurfaceHub::new(config);
    test.app.surfaces_mut().hub = Some(Arc::clone(&hub));
    let (s1, s2) = (test.session("one"), test.session("two"));
    let png = |path: &Path, width| std::fs::write(path, omgui_surfaces::pixels::RgbaImage::filled(width, 4, [1, 2, 3, 255]).to_png().unwrap()).unwrap();
    let [now, later] = ["now.png", "later.png"].map(|name| test.dir.path().join(name));
    png(&now, 4);
    png(&later, 4);
    let [now, later] = [now, later].map(|path| omgui_util::fs::canonicalize(path).unwrap());
    let show = |path: &Path, owner: &str| Message::from(Msg::Hub(HubEvent::Show { path: path.to_owned(), owner: Some(owner.to_owned()) }));
    let shown = |app: &App, path: &Path| app.surfaces().tabs.iter().find(|t| t.path.as_deref() == Some(path)).map(|t| t.state.uri().clone());

    test.send(show(&later, &s1));
    test.send(show(&later, &s1));
    test.send(show(&now, &s2));
    let uri = shown(&test.app, &now).expect("the active session's file opens right away");
    assert!(shown(&test.app, &later).is_none(), "a background session's file waits");

    png(&now, 9);
    test.send(Message::Shell(omgui_ui_core::shell::Msg::CheckProfile));
    assert_eq!(hub.opened(&uri).unwrap().surface.info().width, 9, "the tick reloads a changed file");

    test.app.sessions_mut().active = Some(s1.clone().into());
    let task = { let _e = test.runtime.enter(); changed(&mut test.app, &Change::Activated(Some(s1.into()))) };
    test.run(task);
    assert!(shown(&test.app, &later).is_some(), "switching to the session shows its file");
    assert_eq!(test.app.surfaces().tabs.len(), 2, "asked twice, shown once");
}
