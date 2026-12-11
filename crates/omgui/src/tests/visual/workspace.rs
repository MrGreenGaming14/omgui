use super::*;
use omgui_ui_shell::shell;
use omgui_contracts_harness::{Capabilities, Feature, HarnessModel};
use omgui_core::{DomWriter, Draft, ElementKind as K, IntoAttrs, attr};
use omgui_projects::{FileSettingsStore, LiveSessions, ProjectService};
use omgui_settings::app::{Axis, Layout, Tile};
use omgui_ui_core::shell as shell_state;
use omgui_ui_core::shell::tiles::Tiles;
use omgui_ui_decisions::decisions;
use omgui_ui_profiles::profiles::StateAccess as _;
use omgui_ui_session::sessions::{self, StateAccess as _};
use omgui_ui_settings::settings::{models::{self, StateAccess as _}, projects};
use omgui_ui_usage::usage;

mod interaction;

const TITLE: &str = "Settings panel";
const REPLY: &str = "The settings panel now uses the same spacing, type and selection colors as the sidebar. The last check is to render it in both themes.";
const COMMAND: &str = "npm run theme:check";

fn workspace() -> TestApp {
    let mut test = TestApp::test("omp");
    test.app.profiles_mut().profile.chat_first = true;
    test.app.shell.tiles = Tiles::from_layout(&Layout::chat_first());
    test
}

fn populated() -> TestApp { populate(workspace()) }

// Write sample work through the same journal and subscription path as an adapter. A waiting
// decision stays bound to the scripted session, so reviewing the view doesn't authorize it.
fn populate(mut test: TestApp) -> TestApp {
    let quota = usage::parse(r#"{"reports":[
        {"provider":"openai-codex","metadata":{"email":"morgan@example.net","orgName":"Personal"},"limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0.42}},{"window":{"id":"7d"},"amount":{"usedFraction":0.23}}]},
        {"provider":"openai-codex","metadata":{"email":"studio@example.org","orgName":"Work"},"limits":[{"window":{"id":"5h"},"amount":{"usedFraction":0.17}}]},
        {"provider":"anthropic","metadata":{"email":"dev@example.net"},"limits":[{"window":{"id":"7d"},"amount":{"usedFraction":0.28}}]}
    ]}"#).unwrap();
    test.send(Message::from(usage::Msg::Loaded(Ok(quota))));
    for (title, prompt) in [("Terminal options", "Compare terminal fonts."), ("Release checklist", "Review the release checklist."), (TITLE, "Apply the new theme to the settings panel.")] {
        let id = test.session(prompt);
        let session = test.app.sessions().active().unwrap();
        DomWriter::new(session.writer.as_deref().unwrap()).set(session.dom.root().unwrap().id, attr::TITLE, title).unwrap();
        test.until("the sidebar has the journal title", |app| app.sessions().summary(&id).is_some_and(|s| s.title == title));
    }
    let session = test.app.sessions().active().unwrap();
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
    let session = test.app.sessions().active().unwrap();
    let turn = sessions::turns(&session.dom).last().unwrap().id;
    let request = session.dom.children_of_kind(turn, K::Message).next().unwrap().id;
    let decision = session.dom.children_of_kind(turn, K::Decision).next().unwrap().id;
    writer.set_text(request, "Check both themes before we merge.").unwrap();
    writer.set(decision, attr::TITLE, "Check theme tokens").unwrap();
    writer.set_text(decision, COMMAND).unwrap();
    test.until("the command reaches the session", |app| app.sessions().active().unwrap().dom.get(decision).is_some_and(|n| n.text == COMMAND));

    let session = test.app.sessions().active().unwrap().harness.clone().unwrap();
    let harness = session.harness().to_owned();
    // Register the request, then use a fixed response instead of the adapter's model list.
    drop(models::request_models(&mut test.app, session));
    let request = test.app.models().listing[&harness];
    test.send(Message::from(models::Msg::Listed { harness, request, result: Ok(vec![
        HarnessModel { id: "openai/gpt-5".into(), name: "GPT-5".into(), provider: "openai".into(), efforts: vec!["low".into(), "medium".into(), "high".into()] },
    ]) }));
    {
        let _entered = test.runtime.enter();
        let services = &test.app.services;
        let (store, _) = ProjectService::start(
            LiveSessions::new(services.library.clone()),
            FileSettingsStore::in_data_dir(&services.dirs.data),
            services.summarizer.clone(),
        );
        for name in ["Workbench", "Terminal tools"] {
            store.create(name, &Default::default()).unwrap();
        }
    }
    test.send(Message::from(projects::Msg::RefreshCatalogue));
    test.app.shell.workspace.cwd = PathBuf::from("/dev/null");
    test.app.shell.workspace.recent.clear();
    test
}

#[test]
fn populated_workspace_goldens() {
    const CHILD_OUTPUT: &str = "OMGUI_WORKSPACE_GOLDEN_CHILD_OUTPUT";
    if let Some(output) = env::var_os(CHILD_OUTPUT) {
        fs::write(output, render_populated_workspace()).unwrap();
        return;
    }

    // Iced initializes one font database per process. Isolate this capture so both the
    // generic monospace role and glyph fallback are fixture inputs, not the host's fonts.
    let fixture = tempfile::tempdir().unwrap();
    let fontconfig = fixture.path().join("fonts.conf");
    fs::write(&fontconfig, r#"<fontconfig><dir prefix="relative">.</dir></fontconfig>"#).unwrap();
    fs::write(fixture.path().join("workbench-mono.ttf"), include_bytes!("../../../tests/fixtures/astryx/workbench-mono.ttf")).unwrap();
    let hashes = fixture.path().join("capture.sha256");
    let output = std::process::Command::new(env::current_exe().unwrap())
        .args(["--exact", "tests::visual::workspace::populated_workspace_goldens"])
        .env(CHILD_OUTPUT, &hashes)
        .env("FONTCONFIG_FILE", fontconfig)
        .env("LC_ALL", "C.UTF-8")
        .env("ICED_TEST_BACKEND", "tiny-skia")
        .output().unwrap();
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    let hashes = fs::read_to_string(hashes).expect("the isolated workspace test wrote its capture hashes");
    assert_eq!(hashes, include_str!("../../../tests/fixtures/astryx/workbench-tiny-skia-linux-x86_64.sha256"), "Review the workspace, Usage, and open submenu captures before changing the reference");
}

fn render_populated_workspace() -> String {
    iced_graphics::text::font_system().write().unwrap().raw().db_mut().set_monospace_family("Workbench Fixture Mono");
    let mut renderer = tiny_skia();
    let mut test = populated();
    let capture = env::var_os("OMGUI_WORKSPACE_CAPTURE_DIR").map(PathBuf::from);
    if let Some(path) = &capture { fs::create_dir_all(path).unwrap(); }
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
        test.send(Message::from(msg));
        for variant in variants {
            capture_case(&test, variant, "wide", wide, suffix);
        }
    }
    test.send(Message::from(usage::Msg::ToggleSidebar));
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
    test.app.shell.tiles = Tiles::from_layout(&Layout {
        main: Tile::Split { split: Axis::Row, ratio: 0.64, a: pane("chat"), b: Box::new(Tile::Split {
            split: Axis::Column, ratio: 0.5, a: pane("screen.agents"), b: pane("jobs"),
        }) },
        hidden: vec![], windows: vec![],
    });
    test.app.shell.set_layout_locked(true);
    for variant in variants { capture_case(&test, variant, "wide", wide, "-tile-dividers"); }
    hashes
}

#[test]
fn disclosures_keep_the_pending_decision_in_its_session() {
    let mut test = workspace();
    let caps = Capabilities::builder().host_tools().mcp_servers().features(&[Feature::SessionExtras]).build();
    let omp = test.app.services.harnesses.list.iter_mut().find(|h| h.id == "omp").unwrap();
    omp.adapter = std::sync::Arc::new(test.harness.clone().capabilities(caps));
    // Session startup opens the event feed only for adapters that advertise these extras.
    let mut test = populate(test);
    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        let size = Size::new(360., 720.);
        iced_test::Simulator::with_size(iced::Settings::default(), size, shell::view(app))
    }
    macro_rules! click {
        ($target:expr $(, $anchor:expr)?) => {{
            let mut ui = render(&test.app);
            $(
                let target = ui.find($target).unwrap();
                if target.visible_bounds().is_none() {
                    // Wheel events go to the scrollable under the pointer.
                    let anchor = ui.find($anchor).unwrap().visible_bounds().unwrap().center();
                    let y = anchor.y - target.bounds().center_y();
                    ui.point_at(anchor);
                    ui.simulate([Event::Mouse(mouse::Event::WheelScrolled {
                        delta: mouse::ScrollDelta::Pixels { x: 0., y },
                    })]);
                }
            )?
            ui.click($target).unwrap();
            for msg in ui.into_messages().collect::<Vec<_>>() { test.send(msg); }
        }};
    }
    test.command("panel.reveal.btw");
    assert!(render(&test.app).find("Ask").is_ok(), "side question input for this session");
    let pane = test.app.shell.tiles.find("btw").unwrap().0;
    test.send(Message::Shell(shell_state::Msg::Tiles(shell_state::tiles::Msg::HidePane(pane))));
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
    click!("Release checklist", "Projects");
    assert!(!decisions::focused(&test.app));
    click!("Sessions");
    click!(TITLE, "Projects");
    assert!(decisions::focused(&test.app));
    click!("Allow once", "Assistant");
    test.until("the displayed session receives the answer", |app| app.sessions().active().is_some_and(|s| s.dom.iter().any(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("answered"))));
}

#[test]
fn changing_tile_presentation_keeps_the_chat_and_the_pending_approval() {
    use omgui_settings::app::TilePresentation::{Compact, Detailed};
    let mut test = populated();
    let active = test.app.sessions().active.clone();
    let size = Size::new(1280., 800.);
    for (composer, transcript, sidebar) in [(Compact, Detailed, Compact), (Detailed, Compact, Detailed)] {
        let p = &mut test.app.profiles_mut().profile;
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
        assert_eq!(test.app.sessions().active, active);
    }
}

#[test]
fn omp_bash_activity_distinguishes_approval_from_execution() {
    use iced_test::selector::{Candidate, Target};

    fn render(app: &App) -> iced_test::Simulator<'_, Message> {
        iced_test::Simulator::with_size(iced::Settings::default(), APPROVAL_VIEWPORT, shell::view(app))
    }
    fn containing(needle: &str) -> impl FnMut(Candidate<'_>) -> Option<Target> + '_ {
        move |candidate| match candidate {
            Candidate::Text { content, .. } if content.contains(needle) => Some(candidate.into()),
            _ => None,
        }
    }
    fn visible(ui: &mut iced_test::Simulator<'_, Message>, text: &str) -> bool {
        ui.find(containing(text)).is_ok_and(|found| found.visible_bounds().is_some())
    }
    macro_rules! click {
        ($test:ident, $target:expr) => {{
            let mut ui = render(&$test.app);
            ui.click($target).unwrap();
            for msg in ui.into_messages() { $test.send(msg); }
        }};
    }

    const PROPOSED: &str = "Proposed tool call";
    const AWAITING: &str = "Awaiting approval";
    const DENIED: &str = "Denied — not run";
    const CANCELLED: &str = "Cancelled — not run";
    const RAN: &str = "Ran 1 command";
    let capture = env::var_os("OMGUI_WORKSPACE_CAPTURE_DIR").map(PathBuf::from);
    let mut renderer = capture.as_ref().map(|dir| {
        fs::create_dir_all(dir).unwrap();
        tiny_skia()
    });
    fonts::load_builtin();

    for variant in [Variant::Light, Variant::Dark] {
        let mut capture_frame = |app: &App, phase: &str| {
            if let Some((dir, renderer)) = capture.as_ref().zip(renderer.as_mut()) {
                capture_approval_frame(app, renderer, &dir.join(format!("{}-bash-{phase}.png", variant.as_str())));
            }
        };
        for (choice, settled, phase, answer) in [
            ("Deny", DENIED, "denied", Some(("Deny", "Denied", "Rejected by user"))),
            ("Allow once", RAN, "allowed", Some(("Approve", "Allowed", "/fixture/project"))),
            ("Stop", CANCELLED, "stopped", None),
        ] {
            let denied = choice == "Deny";
            let (mut test, fake) = omp_bash_approval(variant, answer.map(|(_, _, result)| (result, denied)));
            if answer.is_none() {
                test.until("the streamed Bash arguments are published", |app| {
                    app.sessions().active().is_some_and(|session| {
                        session.dom.iter().any(|n| n.kind == K::Input && n.text == PWD_ARGS)
                    })
                });
                assert!(!decisions::focused(&test.app));
                if !visible(&mut render(&test.app), PWD_ARGS) {
                    click!(test, containing(PROPOSED));
                }
                {
                    let mut ui = render(&test.app);
                    assert!(visible(&mut ui, PROPOSED));
                    assert!(visible(&mut ui, PWD_ARGS), "the proposal displays the streamed arguments");
                    for absent in [AWAITING, "Allow once", "Ran ", "running…", "failed"] {
                        assert!(ui.find(containing(absent)).is_err(), "proposed activity shows {absent:?}");
                    }
                }
                capture_frame(&test.app, "proposed");
                fs::write(test.dir.path().join(SHOW_PWD_APPROVAL), []).unwrap();
            }
            test.until("the linked Bash approval can be answered", decisions::focused);

            // Live activity may start expanded; use its real disclosure to test the collapsed row.
            if visible(&mut render(&test.app), "Shell") {
                click!(test, containing(AWAITING));
            }
            {
                let mut ui = render(&test.app);
                assert!(visible(&mut ui, AWAITING));
                assert!(!visible(&mut ui, "Shell"), "the activity is collapsed");
                assert!(visible(&mut ui, "omp wants to run"));
                assert!(visible(&mut ui, "Command: pwd"));
                for absent in [PROPOSED, "Ran ", "running…", "failed", DENIED, CANCELLED] {
                    assert!(ui.find(containing(absent)).is_err(), "pending activity shows {absent:?} before {choice}");
                }
            }
            if denied { capture_frame(&test.app, "awaiting"); }
            let footer = if let Some((wire_answer, footer, result)) = answer {
                click!(test, choice);

                // The offline OMP process waits for the clicked answer, then delivers the native result.
                test.until("the command result and answer reach the transcript", |app| {
                    app.sessions().active().is_some_and(|session| {
                        !session.busy()
                            && session.dom.iter().any(|n| n.kind == K::Result && n.text == result)
                            && session.dom.iter().any(|n| n.kind == K::Decision && n.str_attr(attr::STATUS) == Some("answered"))
                    })
                });
                assert!(fake.received().iter().any(|frame| frame["id"] == "pwd-approval" && frame["value"] == wire_answer));
                format!("{footer} by {}", test.app.services.node.label)
            } else {
                // The composer shows Stop while approval is waiting; don't answer the card.
                click!(test, iced::widget::Id::new("composer.action"));
                test.until("the stopped turn settles", |app| {
                    app.sessions().active().is_some_and(|session| {
                        !session.busy() && sessions::turns(&session.dom).any(|turn| turn.str_attr(attr::STATUS) == Some("cancelled"))
                    })
                });
                let received = fake.received();
                assert!(received.iter().any(|frame| frame["type"] == "abort_and_restore_queue"));
                assert!(received.iter().all(|frame| frame["type"] != "extension_ui_response" && frame["type"] != "bash"),
                    "Stop must not answer the approval or run Bash: {received:?}");

                let dom = &test.app.sessions().active().unwrap().dom;
                let call = dom.iter().find(|n| n.kind == K::Call && n.str_attr(attr::CALL_ID) == Some("pwd-call")).unwrap();
                let decision = dom.iter().find(|n| n.kind == K::Decision && n.str_attr(attr::REQUEST_ID) == Some("pwd-approval")).unwrap();
                assert_eq!(decision.int_attr(attr::CALL), Some(call.id.0 as i64));
                assert_eq!(decision.str_attr(attr::STATUS), Some("cancelled"));
                assert!(decision.attr(attr::ANSWER).is_none(), "the linked decision was not answered");
                assert!(dom.children_of_kind(call.id, K::Result).next().is_none(), "the stopped call has no execution result");

                "Cancelled".to_owned()
            };
            assert!(!decisions::focused(&test.app));
            {
                let mut ui = render(&test.app);
                for expected in [settled, "Approval request from omp", "Command: pwd", &footer] {
                    assert!(visible(&mut ui, expected), "missing {expected:?} after {choice}");
                }
                for absent in [PROPOSED, AWAITING, "omp needs approval", "omp wants to run", "Allow once", "running…", "failed",
                    if denied { "Ran " } else { DENIED }, if answer.is_some() { CANCELLED } else { "Ran " }] {
                    assert!(ui.find(containing(absent)).is_err(), "resolved activity shows {absent:?}");
                }
                if let Some((_, _, result)) = answer {
                    assert!(ui.find(result).is_err(), "the settled activity is collapsed");
                } else {
                    assert!(ui.find("Cancelled").unwrap().visible_bounds().is_some(), "the decision card has a cancelled footer");
                }
            }
            capture_frame(&test.app, phase);
            if let Some((_, _, result)) = answer.filter(|_| !denied) {
                click!(test, containing(RAN));
                click!(test, "Ran pwd");
                assert!(visible(&mut render(&test.app), result), "the allowed command's output is visible");
            } else if answer.is_none() {
                click!(test, containing(CANCELLED));
                let mut ui = render(&test.app);
                assert!(visible(&mut ui, "Shell"), "the stopped Bash activity is expanded");
                for absent in ["Ran ", "running…", "failed", "Failed", "Error"] {
                    assert!(ui.find(containing(absent)).is_err(), "expanded stopped activity shows {absent:?}");
                }
            }
        }
    }
}

const APPROVAL_VIEWPORT: Size = Size::new(1280., 800.);
const PWD_ARGS: &str = r#"{"command":"pwd"}"#;
const SHOW_PWD_APPROVAL: &str = "show-pwd-approval";

fn omp_bash_approval(variant: Variant, answer: Option<(&str, bool)>) -> (TestApp, omgui_harness::testing::FakeProcess) {
    use std::sync::Arc;
    use omgui_contracts_harness::{Adapter, Prompt};
    use omgui_harness::omp::{OmpAdapter, OmpAdapterConfig};
    use omgui_harness::testing::{FakeProcess, handshake_v2};

    let mut test = workspace();
    test.command(&format!("theme.{}", variant.as_str()));
    let mut script = handshake_v2();
    let reply = |script: &mut String, command: &str, data: &str| {
        script.push_str(&format!("< {command} reply\n> {{\"type\":\"response\",\"id\":\"{{{{reply}}}}\",\"command\":\"{command}\",\"success\":true,\"data\":{data}}}\n"));
    };
    for command in ["set_event_filter", "set_subagent_subscription", "set_ask_dialog"] { reply(&mut script, command, "{}"); }
    reply(&mut script, "get_state", r#"{"sessionId":"native-pwd","isStreaming":false}"#);
    reply(&mut script, "live_stop", "null");
    reply(&mut script, "prompt", r#"{"agentInvoked":true}"#);
    script.push_str("> {\"type\":\"agent_start\"}\n");
    if answer.is_none() {
        script.push_str(r#"> {"type":"message_update","messageId":"bash-proposal","message":{"role":"assistant"},"assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"block":{"type":"toolCall","id":"pwd-call","name":"bash","arguments":{}}}}
"#);
        writeln!(script, "> {}", serde_json::json!({
            "type": "message_update", "messageId": "bash-proposal", "message": {"role":"assistant"},
            "assistantMessageEvent": {"type":"toolcall_delta","contentIndex":0,"delta":PWD_ARGS}
        })).unwrap();
        // Activation requests the picker before the visual test can release the proposal gate.
        reply(&mut script, "get_model_picker", r#"{"rows":[]}"#);
        writeln!(script, "await-file {SHOW_PWD_APPROVAL}").unwrap();
    }
    // OMP announces the call before its linked approval; only the answer path emits a result.
    script.push_str(r#"> {"type":"tool_execution_start","toolCallId":"pwd-call","toolName":"bash","intent":"pwd","args":{"command":"pwd"}}
> {"type":"extension_ui_request","id":"pwd-approval","method":"select","title":"Allow tool: bash\nCommand: pwd","options":["Approve","Deny"]}
"#);
    if let Some((result, denied)) = answer {
        reply(&mut script, "get_model_picker", r#"{"rows":[]}"#);
        script.push_str("< extension_ui_response\n");
        writeln!(script, "> {}", serde_json::json!({
            "type": "tool_execution_end", "toolCallId": "pwd-call", "result": result, "isError": denied
        })).unwrap();
        script.push_str("> {\"type\":\"prompt_result\",\"status\":\"completed\",\"agentInvoked\":true}\n");
    } else {
        reply(&mut script, "abort_and_restore_queue", r#"{"steering":[],"followUp":[]}"#);
        reply(&mut script, "get_state", r#"{"sessionId":"native-pwd","isStreaming":false}"#);
        script.push_str("> {\"type\":\"prompt_result\",\"status\":\"aborted\",\"agentInvoked\":true}\n");
    }

    let fake = FakeProcess::install(test.dir.path(), &script).unwrap();
    let adapter = Arc::new(OmpAdapter::new(OmpAdapterConfig {
        executable: fake.executable().to_owned(),
        approval_mode: Some("always-ask".into()),
        ..OmpAdapterConfig::new(test.app.services.node.key.as_str(), test.dir.path().join("state"))
    }));
    let id = omgui_bus::SessionId::from(sessions::new_session_id());
    let library = test.app.services.library.clone();
    let start: sessions::SpawnStart = Arc::new(move |mut config| {
        config.executable = None;
        config.host_tools.clear();
        config.named = true;
        let (adapter, library) = (adapter.clone(), library.clone());
        Box::pin(async move {
            let live = library.create(&config.session_id).map_err(|error| error.msg)?;
            let running = adapter.start(config, live.writer.clone()).await.map_err(|error| error.msg)?;
            running.send(Prompt { text: "Show the current directory.".into(), ..Prompt::default() }).await.map_err(|error| error.msg)?;
            Ok(Arc::from(running))
        })
    });
    let launch = {
        let _entered = test.runtime.enter();
        sessions::spawn(&mut test.app, sessions::Spawn { id, harness: "omp".into(), start, prompt: None, delegated: None })
    };
    test.run(launch);
    (test, fake)
}

fn capture_approval_frame(app: &App, renderer: &mut Renderer, path: &Path) {
    let mut ui = UserInterface::build(shell::view(app), APPROVAL_VIEWPORT, Cache::default(), renderer);
    let cursor = mouse::Cursor::Unavailable;
    let events = [Event::Window(window::Event::Unfocused), Event::Window(window::Event::RedrawRequested(Instant::now()))];
    let _ = ui.update(&events, cursor, renderer, &mut clipboard::Null, &mut Vec::new());
    let theme = &app.shell.theme;
    let base = theme.base();
    ui.draw(renderer, theme, &renderer::Style { text_color: base.text_color }, cursor);
    let size = Size::new(APPROVAL_VIEWPORT.width as u32, APPROVAL_VIEWPORT.height as u32);
    let rgba = renderer.screenshot(size, 1., base.background_color);
    PngEncoder::new(fs::File::create(path).unwrap()).write_image(&rgba, size.width, size.height, ExtendedColorType::Rgba8).unwrap();
}
