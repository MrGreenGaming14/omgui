use std::path::{Path, PathBuf};

use iced::{Element, Fill, Size, keyboard::{self, Key, Modifiers, key::{Named, NativeCode, Physical}}, widget::{column, container}};
use iced_test::Simulator;
use omgui_jam::{USER, graph, run::{Run, RunStatus}};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::{style::{self, Surface}, theme::{SpaceRole as S, sp}};
use omgui_ui_session::{hooks, sessions::{self, StateAccess as _}};

use crate::app::tests::TestApp;

fn surface(app: &App, size: Size) -> Simulator<'_, Message> {
    let tile = omgui_ui_shell::shell::tiles::view_kind(app, "jam");
    let composer = container(omgui_ui_jam::chip(app).unwrap_or_else(|| Element::from(iced::widget::Space::new())))
        .padding([sp(S::Xs), sp(S::M)]).width(Fill).style(style::container(Surface::Side));
    Simulator::with_size(iced::Settings::default(), size, column![container(tile).height(Fill), composer])
}

fn click(test: &mut TestApp, label: &str) {
    click_at(test, label, Size::new(1180.0, 760.0));
}

fn click_at(test: &mut TestApp, label: &str, size: Size) {
    let messages = {
        let mut ui = surface(&test.app, size);
        ui.click(label).unwrap();
        ui.into_messages()
    };
    for message in messages { test.send(message); }
}

fn capture(test: &TestApp, name: &str, w: f32, h: f32) {
    if let Some(dir) = std::env::var_os("OMGUI_JAM_SHELL_PNG") {
        let path = PathBuf::from(dir).join(format!("{name}.png"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(surface(&test.app, Size::new(w, h)).snapshot(&iced::Theme::Dark).unwrap().matches_image(path).unwrap());
    }
}

fn key(test: &mut TestApp, key: Key, modifiers: Modifiers) {
    test.send(Message::Key(keyboard::Event::KeyPressed {
        modified_key: key.clone(), key, physical_key: Physical::Unidentified(NativeCode::Unidentified),
        location: keyboard::Location::Standard, modifiers, repeat: false, text: None,
    }));
}

fn record(app: &App, root: &str) -> Run {
    let board = app.services.boards.load(root).unwrap();
    Run::from_record(&board.runs.last().unwrap().record).unwrap()
}

fn config(description: &str, node: &str) -> String {
    format!("description = {description:?}\n[[node]]\nid = {node:?}\nrun = [\"echo\", \"hello\"]\noutcomes = [\"pass\", \"fail\"]\n")
}

fn saved_configs(test: &TestApp, root: &str) {
    for (name, desc, node, global) in [
        ("soc_bringup", "UART bring-up: plan, fan-out impl, tests, lint, review", "lint", false),
        ("uart_core", "One peripheral: spec, impl, sim", "sim", false),
        ("doc_sweep", "Update docs for changed modules", "docs", false),
        ("smoke", "Build and run the smoke tests", "smoke", true),
    ] {
        let graph = graph::parse(Path::new(name), &config(desc, node)).unwrap();
        (hooks::jam(&test.app).save_config)(&test.app, root, name, &graph, global).unwrap();
    }
}

#[test]
fn jam_shell_config_replacement_and_cancel_wait_for_confirmation() {
    let mut test = TestApp::test("omp");
    let root = test.session("Start a test session");
    let boards = test.app.services.boards.clone();
    super::jam_ui_board::seed_empty_board(&test, &root);
    super::jam_ui_board::seed_demo_posts(&test, &root);
    saved_configs(&test, &root);
    let loaded = graph::load_source(&config("Earlier work", "check"), &graph::Roots {
        global: test.app.services.dirs.jams.clone(), ..graph::Roots::default()
    }, Default::default()).unwrap();
    for (i, status) in [RunStatus::Finished { outcome: Some("approved".into()) }, RunStatus::Failed, RunStatus::Cancelled].into_iter().enumerate() {
        let mut prior = Run::new(format!("earlier-{i}"), loaded.clone(), 1);
        prior.status = status;
        prior.started = 1_800_000_000_000 + i as i64 * 600_000;
        boards.save_run(&root, &prior.id, "soc_bringup", &prior.to_record()).unwrap();
    }
    let live = super::jam_ui_graph::demo_run(&mut test, &root).id;

    click(&mut test, "⋯");
    capture(&test, "26-more-menu", 1180.0, 420.0);
    key(&mut test, Key::Named(Named::Escape), Modifiers::empty());
    click(&mut test, "Cancel run");
    capture(&test, "19-graph-cancel-confirm", 1180.0, 400.0);
    assert_eq!(record(&test.app, &root).status, RunStatus::Running);
    click(&mut test, "Keep running");
    assert_eq!(record(&test.app, &root).status, RunStatus::Running);

    click(&mut test, "soc_bringup ⌄");
    capture(&test, "24-config-picker", 1180.0, 420.0);
    click(&mut test, "doc_sweep");
    // Picking a config previews it; nothing runs until Run.
    assert!(surface(&test.app, Size::new(1180.0, 760.0)).find("doc_sweep: not running").is_ok());
    assert_eq!(record(&test.app, &root).id, live);
    click(&mut test, "Run");
    capture(&test, "25-config-confirm", 1180.0, 300.0);
    assert_eq!(record(&test.app, &root).id, live);
    click(&mut test, "Keep current");
    assert_eq!(record(&test.app, &root).id, live);
    click(&mut test, "Run");
    click(&mut test, "Start");
    let new = record(&test.app, &root);
    assert_ne!(new.id, live);
    assert_eq!(new.config.as_deref(), Some("doc_sweep"));
    let snapshot = boards.load(&root).unwrap();
    let replaced = snapshot.runs.iter().find(|entry| entry.id == live).unwrap();
    assert_eq!(Run::from_record(&replaced.record).unwrap().status, RunStatus::Cancelled);
    assert_eq!(snapshot.live_run().unwrap().id, new.id);
    click(&mut test, "Cancel run");
    click(&mut test, "Cancel run");
    assert_eq!(record(&test.app, &root).status, RunStatus::Cancelled);

    let (pane, _) = test.app.shell.tiles.find("jam").unwrap();
    click(&mut test, "⋯");
    click(&mut test, "Open board in new tile");
    let (board, _) = test.app.shell.tiles.find("jam.board").expect("the new Board tile");
    assert_ne!(board, pane);
}

#[test]
fn save_current_as_preserves_bundle_dependencies() {
    use std::{fs, sync::Arc};

    use omgui_contracts_base::delegation::AccessLevel;
    use omgui_contracts_harness::Capabilities;
    use omgui_core::{TurnStatus, attr};

    let mut test = TestApp::test("omp");
    let root = test.session("Run the bundled checks");
    test.harness = test.harness.clone().capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    let executable = test.dir.path().join("no-omp");
    test.app.services.harnesses.add_adapter(Arc::new(test.harness.clone()), "omp", true, None, Some(executable));
    test.app.services.boards.create(&root, "lead", "full").unwrap();
    let project = test.app.sessions().get(&root).unwrap().cwd().unwrap().join(".omp/jams");
    let global = test.app.services.dirs.jams.clone();
    let original = project.join("original");
    let entry = original.join("original.jam");
    fs::create_dir_all(original.join("agents")).unwrap();
    #[cfg(windows)]
    let (script_name, script) = ("bundle-check.cmd", "@echo off\r\necho {\"outcome\":\"pass\",\"summary\":\"bundled check: %~1\"}\r\n");
    #[cfg(not(windows))]
    let (script_name, script) = ("bundle-check", "#!/bin/sh\nprintf '{\"outcome\":\"pass\",\"summary\":\"bundled check: %s\"}\\n' \"$1\"\n");
    fs::write(original.join(script_name), script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(original.join(script_name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let disk = format!(r#"
name = 'Bundle checks'
[[node]]
id = 'check'
run = ['{script_name}', 'disk']
outcomes = ['pass']
[[node]]
id = 'step'
graph = 'sibling'
[[edge]]
from = 'check'
on = 'pass'
to = 'step'
"#);
    const SIBLING: &str = r#"
[interface]
outcomes = ['done']
[[node]]
id = 'report'
agent = 'reporter'
prompt = 'Report on the copied check.'
outcomes = ['done']
"#;
    const AGENT: &str = "---\nname: reporter\n---\nBundled reporter instructions.\n";
    fs::write(&entry, &disk).unwrap();
    fs::write(original.join("sibling.jam"), SIBLING).unwrap();
    fs::write(original.join("agents/reporter.md"), AGENT).unwrap();
    let start = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).start_source)(&mut test.app, &root, &disk, Some(&entry), Default::default(), true, false).unwrap()
    };
    test.run(start);
    let id = record(&test.app, &root).id;
    let edit = {
        let _entered = test.runtime.enter();
        (hooks::jam(&test.app).graph_apply)(&mut test.app, &root, Some(&id), &disk.replace("'disk'", "'saved'"), true, None).unwrap()
    };
    test.run(edit);
    test.command("jam.runs");

    let copies = [(project.as_path(), "project-copy", false), (global.as_path(), "global-copy", true)];
    for (dir, name, global) in copies {
        click(&mut test, "Bundle checks ⌄");
        click(&mut test, "Save current as…");
        let messages = {
            let mut ui = surface(&test.app, Size::new(1180.0, 760.0));
            ui.click(iced_test::selector::id("jam-save-config-name")).unwrap();
            ui.typewrite(name);
            ui.into_messages()
        };
        for message in messages { test.send(message); }
        if global { click(&mut test, "Project"); }
        click(&mut test, "Save");
        assert!(dir.join(name).join(format!("{name}.jam")).is_file(), "{name} should be saved as a bundle");
        assert!(!dir.join(name).join("original.jam").exists());
    }

    let mut current = "Bundle checks";
    for (i, (dir, name, _)) in copies.into_iter().enumerate() {
        click(&mut test, &format!("{current} ⌄"));
        click(&mut test, name);
        click(&mut test, "Run");
        click(&mut test, "Start");
        assert_eq!(record(&test.app, &root).config.as_deref(), Some(name));
        test.until("the copied sibling agent opens its turn", |app| {
            record(app, &root).nodes.iter().find(|node| node.path == "step/report")
                .and_then(|node| app.sessions().get(node.session.as_ref()?))
                .and_then(|session| sessions::turns(&session.dom).next())
                .is_some_and(|turn| turn.str_attr(attr::STATUS) == Some(TurnStatus::Waiting.as_str()))
        });
        let run = record(&test.app, &root);
        let sibling = omgui_util::fs::canonicalize(dir.join(name).join("sibling.jam")).unwrap();
        assert!(run.loaded.graphs.contains_key(&sibling));
        let check = run.nodes.iter().find(|node| node.path == "check").unwrap();
        assert_eq!(check.summary.as_deref(), Some("bundled check: saved"));
        assert_eq!(test.harness.seen().prompts.iter().filter(|prompt| {
            prompt.contains("Bundled reporter instructions.") && prompt.contains("Report on the copied check.")
        }).count(), i + 1);
        current = name;
    }
    assert_eq!(fs::read_to_string(entry).unwrap(), disk);
    assert_eq!(fs::read_to_string(original.join("sibling.jam")).unwrap(), SIBLING);
    assert_eq!(fs::read_to_string(original.join("agents/reporter.md")).unwrap(), AGENT);
    assert_eq!(fs::read_to_string(original.join(script_name)).unwrap(), script);
}

#[test]
fn jam_shell_chip_prioritizes_approval_but_menu_can_open_the_mention() {
    let mut test = TestApp::test("omp");
    let root = test.session("Start a test session");
    let boards = test.app.services.boards.clone();
    super::jam_ui_board::seed_empty_board(&test, &root);
    super::jam_ui_board::seed_demo_posts(&test, &root);
    super::jam_ui_board::seed_run(&test, &root);
    let snapshot = boards.load(&root).unwrap();
    let fifo = snapshot.posts.iter().find(|post| post.author == "impl[2]" && post.channel == "#main").unwrap();
    boards.reply(&root, &root, &fifo.id, "@user Can you confirm the FIFO size?").unwrap();
    let first = boards.load(&root).unwrap().unread(USER).into_iter().find(|item| item.mentions_me).unwrap();
    test.command("jam.open");

    click(&mut test, "⌄");
    capture(&test, "29-jam-chip-menu", 1180.0, 760.0);
    click(&mut test, "Next mention");
    assert!(surface(&test.app, Size::new(1180.0, 760.0)).find("Reply").is_ok());
    let unread = boards.load(&root).unwrap().unread(USER);
    assert!(unread.iter().all(|item| item.post != first.post), "the chip opened and read the first mentioned thread");
    assert!(unread.iter().any(|item| item.mentions_me), "another mention remains");
    click(&mut test, "approve 1");
    assert_eq!(boards.load(&root).unwrap().unread(USER), unread, "the chip opened Graph instead of reading another mention");
    assert!(surface(&test.app, Size::new(1180.0, 760.0)).find("Approve and run").is_ok());
}

#[test]
fn jam_shell_empty_action_drafts_jammin_without_sending() {
    let mut test = TestApp::test("omp");
    let root = test.session("Start a test session");
    test.command("jam.open");
    capture(&test, "30-no-jam", 900.0, 360.0);
    click(&mut test, "Put “jammin” in the composer");
    assert_eq!((hooks::chat(&test.app).draft_text)(&test.app, test.app.sessions().active.as_ref()), "jammin");
    assert_eq!(test.harness.seen().prompts, ["Start a test session"]);
    assert!(!test.app.services.boards.exists(&root));

    super::jam_ui_board::seed_empty_board(&test, &root);
    test.command("jam.open");
    capture(&test, "31-jam-just-started-shell", 900.0, 400.0);
    key(&mut test, Key::Character("2".into()), Modifiers::CTRL);
    assert!(surface(&test.app, Size::new(900.0, 400.0)).find("No graph runs").is_ok());
}

#[test]
fn jam_shell_permissions_picker_updates_board_mode() {
    let mut test = TestApp::test("fake");
    let root = test.session("hello");
    let boards = test.app.services.boards.clone();
    boards.create(&root, "lead", "ask").unwrap();
    test.command("jam.open");
    let narrow = Size::new(420.0, 320.0);
    capture(&test, "perm-wide", 1180.0, 320.0);
    capture(&test, "perm-narrow", narrow.width, narrow.height);
    click_at(&mut test, "Ask first", narrow);
    capture(&test, "perm-wide-menu", 1180.0, 320.0);
    capture(&test, "perm-narrow-menu", narrow.width, narrow.height);
    click_at(&mut test, "Full access", narrow);
    assert_eq!(boards.load(&root).unwrap().permissions.as_deref(), Some("full"));
    let mut ui = surface(&test.app, narrow);
    assert!(ui.find("Full access").is_ok());
    assert!(ui.find("Auto agents").is_err());
}

#[test]
fn jam_shell_escape_only_intercepts_when_the_jam_tile_is_focused() {
    let mut test = TestApp::test("fake");
    let root = test.session("hello");
    test.prompt("ask");
    test.until("the approval waits", |app| app.sessions().active().and_then(|s| sessions::turn_status(&s.dom)) == Some("Waiting"));
    test.app.services.boards.create(&root, "lead", "ask").unwrap();
    test.command("jam.open");
    key(&mut test, Key::Named(Named::Escape), Modifiers::empty());
    assert_eq!(test.harness.seen().interrupts, 0);

    let chat = omgui_ui_core::shell::open_tab(&mut test.app, "chat");
    test.run(chat);
    key(&mut test, Key::Named(Named::Escape), Modifiers::empty());
    key(&mut test, Key::Named(Named::Escape), Modifiers::empty());
    assert_eq!(test.harness.seen().interrupts, 1);
}

#[test]
fn saved_jams_open_from_the_tile_as_previews_and_run_with_their_layout_and_descriptions() {
    use iced::advanced::widget::Id;

    let mut test = TestApp::test("omp");
    let root = test.session("Start a test session");
    let jams = test.app.services.dirs.jams.join("flow");
    std::fs::create_dir_all(&jams).unwrap();
    // Comments and order must survive a description edit.
    std::fs::write(jams.join("flow.jam"), "description = 'Two checks'\n# first step\n[[node]]\nid = 'first'\nrun = ['true']\noutcomes = ['pass', 'fail']\n\n[[node]]\nid = 'second'\nrun = ['true']\noutcomes = ['pass', 'fail']\n\n[[edge]]\nfrom = 'first'\non = 'pass'\nto = 'second'\n").unwrap();
    let layout = r#"{"first":[0.0,0.0],"second":[0.0,2.0]}"#;
    std::fs::write(jams.join("layout.json"), layout).unwrap();
    test.command("jam.open");
    test.until("the saved jams are listed", |app| surface(app, Size::new(1180.0, 760.0)).find("Two checks").is_ok());
    capture(&test, "32-no-jam-saved", 900.0, 420.0);
    assert!(!test.app.services.boards.exists(&root));

    click(&mut test, "Open");
    assert!(test.app.services.boards.exists(&root), "Open attaches a jam without jammin");
    assert!(test.app.services.boards.load(&root).unwrap().runs.is_empty(), "previewing runs nothing");
    assert!(surface(&test.app, Size::new(1180.0, 760.0)).find("flow: not running").is_ok());

    click(&mut test, "Outline");
    click(&mut test, "first");
    capture(&test, "33-preview-node", 1180.0, 760.0);
    click(&mut test, "Canvas");
    capture(&test, "34-preview-canvas", 1180.0, 760.0);
    // Dragging a node of a config that hasn't run saves its position with the config.
    let messages = {
        use iced::{Event, Point, mouse};
        let mut ui = surface(&test.app, Size::new(1180.0, 760.0));
        let (from, to) = (Point::new(60.0, 215.0), Point::new(400.0, 215.0));
        ui.point_at(from);
        ui.simulate([Event::Mouse(mouse::Event::CursorMoved { position: from }), Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
        for step in 1..=4 {
            let at = Point::new(from.x + (to.x - from.x) * step as f32 / 4.0, from.y);
            ui.point_at(at);
            ui.simulate([Event::Mouse(mouse::Event::CursorMoved { position: at })]);
        }
        ui.simulate([Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))]);
        ui.into_messages()
    };
    for message in messages { test.send(message); }
    let moved: std::collections::BTreeMap<String, (f32, f32)> = serde_json::from_str(&std::fs::read_to_string(jams.join("layout.json")).unwrap()).unwrap();
    assert!(moved["first"].0 > 1.0 && moved["second"] == (0.0, 2.0), "{moved:?}");
    let layout = std::fs::read_to_string(jams.join("layout.json")).unwrap();
    let layout = layout.as_str();
    click(&mut test, "Outline");
    let messages = {
        let mut ui = surface(&test.app, Size::new(1180.0, 760.0));
        ui.click(Id::from("jam.node.about")).unwrap();
        ui.typewrite("Fast smoke check before the slow one.");
        ui.into_messages()
    };
    for message in messages { test.send(message); }
    click(&mut test, "Save description");
    let text = std::fs::read_to_string(jams.join("flow.jam")).unwrap();
    assert!(text.contains("# first step") && text.contains(r#"description = "Fast smoke check before the slow one.""#), "{text}");
    assert!(text.find("id = 'first'").unwrap() < text.find("Fast smoke").unwrap() && text.find("Fast smoke").unwrap() < text.find("id = 'second'").unwrap());

    click(&mut test, "Run");
    let board = test.app.services.boards.load(&root).unwrap();
    let entry = board.runs.last().expect("Run starts the previewed config");
    assert_eq!(Run::from_record(&entry.record).unwrap().config.as_deref(), Some("flow"));
    assert_eq!(entry.layout.as_deref(), Some(layout), "the preview's layout carries over to the run");
    let run = Run::from_record(&entry.record).unwrap();
    assert_eq!(run.loaded.top().nodes[0].description.as_deref(), Some("Fast smoke check before the slow one."));
    assert!(surface(&test.app, Size::new(1180.0, 760.0)).find("flow: not running").is_err());

    // In a live run, a description is applied to the run's graph and saved to the config.
    assert_eq!(run.status, RunStatus::Running);
    click(&mut test, "Outline");
    click(&mut test, "second");
    let messages = {
        let mut ui = surface(&test.app, Size::new(1180.0, 760.0));
        ui.click(Id::from("jam.node.about")).unwrap();
        ui.typewrite("Slow suite.");
        ui.into_messages()
    };
    for message in messages { test.send(message); }
    click(&mut test, "Save description");
    let live = record(&test.app, &root);
    assert_eq!(live.id, run.id);
    assert_eq!(live.loaded.top().nodes[1].description.as_deref(), Some("Slow suite."));
    assert!(std::fs::read_to_string(jams.join("flow.jam")).unwrap().contains(r#"description = "Slow suite.""#));
}
