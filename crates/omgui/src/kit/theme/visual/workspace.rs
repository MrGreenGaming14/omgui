use super::*;
use crate::{app::tests::TestApp, decisions, sessions, shell, usage};
use omgui_core::{DomWriter, Draft, ElementKind as K, IntoAttrs, attr};
use omgui_contracts::harness::{Capabilities, Feature};
use omgui_settings::app::{Axis, Layout, Tile};

mod interaction;

const TITLE: &str = "Settings panel";
const REPLY: &str = "The settings panel now uses the same spacing, type and selection colors as the sidebar. The last check is to render it in both themes.";
const COMMAND: &str = "npm run theme:check";

// Write sample work through the same journal and subscription path as an adapter. A waiting
// decision stays bound to the scripted session, so reviewing the view doesn't authorize it.
fn populated() -> TestApp {
    let mut test = App::test("omp");
    test.app.profiles.profile.chat_first = true;
    test.app.shell.tiles = shell::tiles::Tiles::from_layout(&Layout::chat_first());
    let caps = Capabilities::builder().host_tools().mcp_servers().build();
    test.app.services.harnesses.add_adapter(std::sync::Arc::new(test.harness.clone().capabilities(caps)), "omp", true, None, None);
    let quota = usage::parse(r#"{"reports":[
        {"provider":"openai-codex","metadata":{"email":"morgan@example.net","orgName":"Personal"},"limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0.42}},{"window":{"id":"7d"},"amount":{"usedFraction":0.23}}]},
        {"provider":"openai-codex","metadata":{"email":"studio@example.org","orgName":"Work"},"limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0.17}}]},
        {"provider":"anthropic","metadata":{"email":"dev@example.net"},"limits":[{"window":{"id":"7d"},"amount":{"usedFraction":0.28}}]}
    ]}"#).unwrap();
    test.send(Message::Usage(usage::Msg::Loaded(Ok(quota))));
    for (title, prompt) in [("Terminal options", "Compare terminal fonts."), ("Release checklist", "Review the release checklist."), (TITLE, "Apply the new theme to the settings panel.")] {
        let id = test.session(prompt);
        let session = test.app.sessions.active().unwrap();
        DomWriter::new(session.writer.as_deref().unwrap()).set(session.dom.root().unwrap().id, attr::TITLE, title).unwrap();
        test.until("the sidebar has the journal title", |app| app.sessions.summary(&id).is_some_and(|s| s.title == title));
    }
    let session = test.app.sessions.active().unwrap();
    let sink = session.writer.clone().unwrap();
    let writer = DomWriter::new(sink.as_ref());
    let root = session.dom.root().unwrap().id;
    writer.set(root, attr::MODEL, "openai/gpt-5").unwrap();
    writer.set(root, attr::EFFORT, "medium").unwrap();
    let turn = sessions::turns(&session.dom).last().unwrap().id;
    let reply = session.dom.children_of_kind(turn, K::Message).last().unwrap().id;
    writer.set_text(reply, REPLY).unwrap();
    for (index, path) in ["settings.rs", "sidebar.rs", "theme.rs"].into_iter().enumerate() {
        let call = writer.commit(Draft::Insert { parent: turn, index: Some(index as u32 + 1), kind: K::Call,
            attrs: [(attr::TOOL, "read"), (attr::STATUS, "done")].into_attrs(), text: String::new() }).unwrap();
        writer.insert(call, K::Input, omgui_core::Attrs::new(), path).unwrap();
    }
    test.prompt("ask");
    test.until("the local session requests approval", decisions::focused);
    let session = test.app.sessions.active().unwrap();
    let turn = sessions::turns(&session.dom).last().unwrap().id;
    let request = session.dom.children_of_kind(turn, K::Message).next().unwrap().id;
    let decision = session.dom.children_of_kind(turn, K::Decision).next().unwrap().id;
    writer.set_text(request, "Check both themes before we merge.").unwrap();
    writer.set(decision, attr::TITLE, "Check theme tokens").unwrap();
    writer.set_text(decision, COMMAND).unwrap();
    test.until("the command reaches the session", |app| app.sessions.active().unwrap().dom.get(decision).is_some_and(|n| n.text == COMMAND));
    test.send(Message::Models(crate::settings::models::Msg::Listed { harness: "omp".into(), result: Ok(vec![
        omgui_contracts::harness::HarnessModel { id: "openai/gpt-5".into(), name: "GPT-5".into(), provider: "openai".into(), efforts: vec!["low".into(), "medium".into(), "high".into()] },
    ]) }));
    test.send(Message::Projects(crate::settings::projects::Msg::Listed(Ok(["Workbench", "Terminal tools"].map(|name| {
        omgui_projects::ProjectSummary { name: name.into(), cwd: None, sessions: 0, last_active: 0 }
    }).into()))));
    test
}

#[test]
fn populated_workspace_goldens() {
    fonts::load_builtin();
    let mut test = populated();
    let capture = env::var_os("OMGUI_WORKSPACE_CAPTURE_DIR").map(PathBuf::from);
    if let Some(path) = &capture { fs::create_dir_all(path).unwrap(); }
    let mut renderer = futures::executor::block_on(<Renderer as Headless>::new(fonts::DEFAULT, iced::Settings::default().default_text_size, Some("tiny-skia"))).unwrap();
    assert_eq!(renderer.name(), "tiny-skia");
    let mut hashes = String::new();
    let mut capture_case = |test: &TestApp, variant: Variant, layout: &str, size: Size, suffix: &str| {
        let tokens = builtin_tokens(variant);
        set_active((*tokens).clone());
        let theme = tokens.theme();
        let base = theme.base();
        let view = || shell::view(&test.app);
        let mut sim = iced_test::Simulator::with_size(iced::Settings::default(), size, view());
        assert!(sim.find("Allow once").is_ok(), "the approval is actionable at {layout} width");
        assert!(sim.find(COMMAND).is_ok(), "show the command before requesting approval");
        let mut ui = UserInterface::build(view(), size, Cache::default(), &mut renderer);
        let cursor = mouse::Cursor::Unavailable;
        let events = [Event::Window(window::Event::Unfocused), Event::Window(window::Event::RedrawRequested(Instant::now()))];
        let _ = ui.update(&events, cursor, &mut renderer, &mut clipboard::Null, &mut Vec::new());
        ui.draw(&mut renderer, &theme, &renderer::Style { text_color: base.text_color }, cursor);
        let physical = Size::new(size.width as u32, size.height as u32);
        let rgba = renderer.screenshot(physical, 1., base.background_color);
        let name = format!("{}-{layout}{suffix}.png", variant.as_str());
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(&rgba, physical.width, physical.height, ExtendedColorType::Rgba8).unwrap();
        for byte in Sha256::digest(&png) { write!(hashes, "{byte:02x}").unwrap(); }
        writeln!(hashes, "  {name}").unwrap();
        if let Some(dir) = &capture { fs::write(dir.join(name), png).unwrap(); }
    };

    let variants = [Variant::Light, Variant::Dark];
    let wide = Size::new(1280., 800.);
    let narrow = Size::new(620., 740.);
    for variant in variants {
        capture_case(&test, variant, "wide", wide, "");
        capture_case(&test, variant, "narrow", narrow, "");
    }
    for (msg, suffix) in [
        (usage::Msg::ToggleSidebar, "-usage-providers"),
        (usage::Msg::ToggleProvider("openai-codex".into()), "-usage-expanded"),
    ] {
        test.send(Message::Usage(msg));
        for variant in variants {
            capture_case(&test, variant, "wide", wide, suffix);
        }
    }
    test.send(Message::Usage(usage::Msg::ToggleSidebar));
    for target in ["More", "Access"] {
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), wide, shell::view(&test.app));
        ui.click(target).unwrap();
        for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    }
    capture_case(&test, Variant::Light, "wide", wide, "-more");
    capture_case(&test, Variant::Dark, "narrow", narrow, "-more");
    // Locked, headerless tiles must remain distinguishable even with the same ground.
    test.app.shell.picker = None;
    let pane = |id: &str| Box::new(Tile::Stack { tabs: vec![id.into()], active: 0 });
    test.app.shell.tiles = shell::tiles::Tiles::from_layout(&Layout {
        main: Tile::Split { split: Axis::Row, ratio: 0.64, a: pane("chat"), b: Box::new(Tile::Split {
            split: Axis::Column, ratio: 0.5, a: pane("screen.agents"), b: pane("jobs"),
        }) },
        hidden: vec![], windows: vec![],
    });
    test.app.shell.set_layout_locked(true);
    for variant in variants { capture_case(&test, variant, "wide", wide, "-tile-dividers"); }
    assert_eq!(hashes, include_str!("../../../../tests/fixtures/astryx/workbench-tiny-skia-linux-x86_64.sha256"), "Review the workspace, Usage, and open submenu captures before changing the reference");
}

#[test]
fn disclosures_keep_the_pending_decision_in_its_session() {
    let mut test = populated();
    let caps = Capabilities::builder().host_tools().mcp_servers().features(&[Feature::SessionExtras]).build();
    test.app.services.harnesses.add_adapter(std::sync::Arc::new(test.harness.clone().capabilities(caps)), "omp", true, None, None);
    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        let size = Size::new(360., 720.);
        iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(app))
    }
    macro_rules! click {
        ($target:expr) => {{
            let mut ui = render(&test.app);
            if ui.find($target).is_ok_and(|widget| widget.visible_bounds().is_none()) {
                let visible_list = ui.find("Projects").unwrap().visible_bounds().unwrap();
                ui.point_at(visible_list.center());
                ui.simulate([Event::Mouse(mouse::Event::WheelScrolled {
                    delta: mouse::ScrollDelta::Pixels { x: 0., y: -600. },
                })]);
            }
            ui.click($target).unwrap();
            for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
        }};
    }
    test.command("panel.reveal.btw");
    assert!(render(&test.app).find("Ask").is_ok(), "side question input for this session");
    let pane = test.app.shell.tiles.find("btw").unwrap().0;
    test.send(Message::Shell(shell::Msg::Tiles(shell::tiles::Msg::HidePane(pane))));
    click!("More");
    click!("Access");
    {
        let mut ui = render(&test.app);
        let parent = ui.find("Access").unwrap().visible_bounds().unwrap();
        let child = ui.find("Ask and remember").unwrap().visible_bounds().unwrap();
        assert!(parent.x + parent.width <= child.x && child.x + child.width <= 360., "both menus fit side by side");
    }
    click!("Workflow");
    assert!(render(&test.app).find("Edit workflows…").is_ok());
    assert!(render(&test.app).find("Ask and remember").is_err());
    let mut ui = render(&test.app);
    ui.point_at(iced::Point::new(1., 1.));
    ui.simulate([
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
    ]);
    for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
    assert!(render(&test.app).find("Workflow").is_err(), "an outside click dismisses both menus");
    assert!(render(&test.app).find("Copy message").is_err());
    click!("Assistant");
    assert!(render(&test.app).find("Copy message").is_ok());
    click!("Sessions");
    click!("Release checklist");
    assert!(!decisions::focused(&test.app));
    click!("Sessions");
    click!(TITLE);
    assert!(decisions::focused(&test.app));
    click!("Allow once");
    test.until("the displayed session receives the answer", |app| app.sessions.active().is_some_and(|s| s.dom.iter().any(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("answered"))));
}

#[test]
fn changing_tile_presentation_keeps_the_chat_and_the_pending_approval() {
    use omgui_settings::app::TilePresentation::{Compact, Detailed};
    let mut test = populated();
    let active = test.app.sessions.active.clone();
    let size = Size::new(1280., 800.);
    for (composer, transcript, sidebar) in [(Compact, Detailed, Compact), (Detailed, Compact, Detailed)] {
        let p = &mut test.app.profiles.profile;
        p.composer_style = composer;
        p.transcript_style = transcript;
        p.sidebar_style = sidebar;
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(&test.app));
        assert_eq!(ui.find("More").is_ok(), composer == Compact);
        assert_eq!(ui.find("Copy message").is_ok(), transcript == Detailed);
        let projects = ui.find("Projects").unwrap().bounds();
        let sessions = ui.find("Sessions").unwrap().bounds();
        assert!(projects.y < sessions.y);
        assert!(ui.find(COMMAND).is_ok() && ui.find("Allow once").is_ok());
        assert_eq!(test.app.sessions.active, active);
    }
}
