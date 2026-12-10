use std::{path::{Path, PathBuf}, sync::Arc};

use iced::{Element, Event, Fill, Point, Size, advanced::{input_method, widget::Id}, keyboard::{self, Key, Modifiers, key::{Named, NativeCode, Physical}}, mouse, widget::{column, container}};
use iced_test::Simulator;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::Capabilities;
use omgui_jam::{graph::{self, NodeKind, Roots}, run::{Control, NodeState, ResolvedInvocation, Run, RunStatus}};
use omgui_settings::models::selector::THINKING_LEVELS;
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::{style::{self, Surface}, theme::{SpaceRole as S, sp}};
use omgui_ui_session::{hooks, sessions::StateAccess as _};

use crate::app::tests::TestApp;

const WIDE: Size = Size::new(1180.0, 720.0);
const NARROW: Size = Size::new(360.0, 760.0);
const CLOCK: i64 = 1_800_000_000_000;

// Keep the review cwd short and absolute without depending on the test runner's cwd.
#[cfg(windows)]
const REVIEW_CWD: &str = r"C:\home\you\soc";
#[cfg(not(windows))]
const REVIEW_CWD: &str = "/home/you/soc";

fn tile(app: &App, size: Size) -> Simulator<'_, Message> {
    let tile = omgui_ui_shell::shell::tiles::view_kind(app, "jam");
    let chip = omgui_ui_jam::chip(app).unwrap_or_else(|| Element::from(iced::widget::Space::new()));
    Simulator::with_size(iced::Settings::default(), size, column![container(tile).height(Fill),
        container(chip).width(Fill).padding([sp(S::Xs), sp(S::M)]).style(style::container(Surface::Side))])
}

fn interact(test: &mut TestApp, size: Size, action: impl FnOnce(&mut Simulator<'_, Message>)) {
    let mut ui = tile(&test.app, size);
    action(&mut ui);
    for message in ui.into_messages() { test.send(message); }
}

fn click(test: &mut TestApp, size: Size, label: &str) {
    interact(test, size, |ui| { ui.click(label).unwrap_or_else(|e| panic!("{label}: {e:?}")); });
}

fn click_outline(test: &mut TestApp, size: Size, label: &str) {
    interact(test, size, |ui| {
        let row = ui.find(label).unwrap_or_else(|e| panic!("{label}: {e:?}"));
        if row.visible_bounds().is_none() {
            // Wheel over the outline, not the fixed banners or the details pane.
            let pane = ui.find(Id::from("jam.graph.outline")).unwrap().visible_bounds().unwrap();
            ui.point_at(pane.center());
            ui.simulate([Event::Mouse(mouse::Event::WheelScrolled {
                delta: mouse::ScrollDelta::Pixels { x: 0.0, y: pane.center_y() - row.bounds().center_y() },
            })]);
        }
        ui.click(label).unwrap_or_else(|e| panic!("{label}: {e:?}"));
    });
}

fn input(test: &mut TestApp, field: &str, value: &str) {
    let messages = {
        let mut ui = tile(&test.app, WIDE);
        ui.click(Id::from(format!("jam.graph.{field}"))).unwrap();
        ui.simulate([Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::CTRL)), Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Character("a".into()), modified_key: Key::Character("a".into()),
            physical_key: Physical::Unidentified(NativeCode::Unidentified), location: keyboard::Location::Standard,
            modifiers: Modifiers::CTRL, repeat: false, text: None,
        }), Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::empty())),
            Event::InputMethod(input_method::Event::Commit(value.to_owned()))]);
        ui.into_messages()
    };
    for message in messages { test.send(message); }
}
fn key(test: &mut TestApp, key: Key, modifiers: Modifiers) {
    test.send(Message::Key(keyboard::Event::KeyPressed {
        modified_key: key.clone(), key, physical_key: Physical::Unidentified(NativeCode::Unidentified),
        location: keyboard::Location::Standard, modifiers, repeat: false, text: None,
    }));
}

fn capture_ui(ui: &mut Simulator<'_, Message>, name: &str) {
    if let Some(dir) = std::env::var_os("OMGUI_JAM_GRAPH_PNG") {
        let path = PathBuf::from(dir).join(format!("{name}.png"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(ui.snapshot(&iced::Theme::Dark).unwrap().matches_image(path).unwrap(), "{name}");
    }
}

fn capture(test: &TestApp, size: Size, name: &str) {
    capture_ui(&mut tile(&test.app, size), name);
}

fn pick(test: &mut TestApp, id: &'static str, options: &[impl AsRef<str>], choice: &str, screenshot: &str) {
    let index = options.iter().position(|option| option.as_ref() == choice)
        .unwrap_or_else(|| panic!("{id}: no option {choice}"));
    let messages = {
        let mut ui = tile(&test.app, WIDE);
        let control = ui.click(Id::from(id)).unwrap().visible_bounds().unwrap();
        // Iced's menu draws its labels directly, so the simulator can't query
        // a row by text. It opens on the roomier side and scrolls when clipped.
        let below = WIDE.height - (control.y + control.height);
        let content_height = control.height * options.len() as f32;
        let menu_height = content_height.min(below.max(control.y));
        let menu_y = if below > control.y { control.y + control.height } else { control.y - menu_height };
        let row = control.height * (index as f32 + 0.5);
        let offset = (row - menu_height / 2.0).clamp(0.0, content_height - menu_height);
        if offset > 0.0 {
            ui.point_at(Point::new(control.center_x(), menu_y + menu_height / 2.0));
            ui.simulate([Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -offset } })]);
        }
        capture_ui(&mut ui, screenshot);
        let position = Point::new(control.center_x(), menu_y + row - offset);
        ui.point_at(position);
        ui.simulate([Event::Mouse(mouse::Event::CursorMoved { position })].into_iter().chain(iced_test::simulator::click()));
        ui.into_messages()
    };
    for message in messages { test.send(message); }
}

fn save(test: &mut TestApp, root: &str, run: &Run) {
    test.app.services.boards.save_run(root, &run.id, "soc_bringup", &run.to_record()).unwrap();
    test.command("jam.runs");
}

fn read_run(test: &TestApp, root: &str) -> Run {
    Run::from_record(&test.app.services.boards.load(root).unwrap().runs.last().unwrap().record).unwrap()
}

fn finish(run: &mut Run, path: &str, outcome: &str, summary: &str, items: &[&str]) {
    run.done(path, outcome, summary, items.iter().map(|s| s.to_string()).collect()).unwrap();
    run.ended(path);
}

fn fixture_invocation(run: &Run, id: &str) -> ResolvedInvocation {
    let graph = run.loaded.top();
    let NodeKind::Program(program) = &graph.nodes.iter().find(|node| node.id == id).unwrap().kind else { panic!("{id} is not a program") };
    ResolvedInvocation::resolve(program.argv.as_deref(), program.shell.as_deref(), Path::new(REVIEW_CWD), &[], graph.folder())
}

pub(super) fn demo_run(test: &mut TestApp, root: &str) -> Run {
    let child = graph::parse(Path::new("uart_core.toml"), CHILD).unwrap();
    (hooks::jam(&test.app).save_config)(&test.app, root, "uart_core", &child, true).unwrap();
    let loaded = graph::load_source(SOC, &Roots { global: test.app.services.dirs.jams.clone(), ..Roots::default() }, Default::default()).unwrap();
    let mut initial = loaded.clone();
    let top = initial.graphs.get_mut(&initial.root).unwrap();
    top.nodes.retain(|node| node.id != "lint");
    for node in &mut top.nodes { node.after.retain(|id| id != "lint"); }
    top.edges.retain(|edge| edge.from != "lint" && edge.to != "lint");
    let mut run = Run::new("3", initial, 12);
    run.config = Some("soc_bringup".into());
    run.set_clock(CLOCK);
    run.set_initial_author("lead");
    run.start();
    finish(&mut run, "plan", "ready", "", &[]);
    run.started("docs", "demo-docs", None, None);
    run.ended("docs");
    finish(&mut run, "uart/spec", "ready", "", &["regs", "rx"]);
    finish(&mut run, "uart/impl[0]", "done", "Registers ready", &[]);
    run.started("uart/impl[1]", "demo-uart-rx", None, None);
    finish(&mut run, "split", "ready", "", &["regs", "tx", "rx", "fifo"]);
    for i in 0..4 {
        let id = format!("impl[{i}]");
        run.started(&id, &format!("demo-{id}"), None, None);
        finish(&mut run, &id, "done", "", &[]);
    }
    finish(&mut run, "integrate", "done", "", &[]);
    run.set_clock(CLOCK + 60_000);
    run.reconfigure_by(loaded, "lead").unwrap();
    run.hold("lint", &fixture_invocation(&run, "lint"));
    let output = "running 9 tests\ntest tx::send ... ok\ntest tx::flush ... ok\ntest rx::poll ... ok\ntest regs::reset ... ok\ntest regs::write ... ok\ntest rx::parity_even ... ok\ntest rx::parity_odd ... ok\ntest rx::stop_bit ... FAILED\ntest rx::framing ... FAILED\n2 tests failed";
    for visit in ["", "@2"] {
        let check = format!("check{visit}");
        run.program_approved(&check, "user");
        run.program_dispatched(&check, &fixture_invocation(&run, "check"));
        run.set_clock(CLOCK + 60_000);
        run.exited(&check, Some(1), output);
        if visit.is_empty() { finish(&mut run, "fix", "done", "Fixed parity; stop-bit tests still fail.", &[]); }
    }
    run.started("fix@2", "demo-fix", None, None);
    let boards = test.app.services.boards.clone();
    for (id, label, node) in [("demo-docs", "docs", "docs"), ("demo-fix", "fix", "fix@2"), ("demo-impl[0]", "impl", "impl[0]")] {
        boards.join(root, id, label).unwrap();
        boards.set_member_node(root, id, &run.id, node).unwrap();
    }
    boards.channel(root, "user", "#rtl", &["demo-impl[0]".into()]).unwrap();
    boards.set_channel_origin(root, "#rtl", "impl").unwrap();
    save(test, root, &run);
    boards.save_layout(root, &run.id, r#"{"plan":[0,1.5],"split":[0.95,0.65],"impl":[1.9,0.65],"integrate":[2.85,0.65],"docs":[0.95,2.35],"uart":[0.95,3.85],"lint":[3.8,1.5],"check":[3.8,0],"fix":[4.75,0],"review":[4.75,2.2]}"#).unwrap();
    test.command("jam.runs");
    run
}

fn select_in_canvas(test: &mut TestApp, label: &str) {
    click(test, WIDE, "Outline");
    click_outline(test, WIDE, label);
    click(test, WIDE, "Canvas");
}

#[test]
fn graph_wide_and_narrow_show_one_review_and_the_selected_run_details() {
    let mut test = TestApp::test("omp");
    let root = test.session("Run integration checks");
    test.app.services.boards.create(&root, "lead", "ask").unwrap();
    let run = demo_run(&mut test, &root);
    capture(&test, NARROW, "27-graph-narrow");
    click(&mut test, NARROW, "Review");
    capture(&test, NARROW, "28-graph-narrow-detail");
    let mut narrow = tile(&test.app, NARROW);
    assert!(narrow.find("Run this command?").is_ok());
    assert!(narrow.find("Review").is_err());
    assert!(narrow.find(REVIEW_CWD).is_ok());
    drop(narrow);
    click(&mut test, NARROW, "‹ Outline");
    let short_narrow = Size::new(NARROW.width, 420.0);
    click_outline(&mut test, short_narrow, "review");
    interact(&mut test, short_narrow, |ui| {
        assert!(ui.find("review").unwrap().visible_bounds().is_some());
        ui.click("‹ Outline").unwrap();
    });
    capture(&test, WIDE, "10-graph-wide");
    select_in_canvas(&mut test, "fix");
    capture(&test, WIDE, "11-graph-agent-node");
    select_in_canvas(&mut test, "check");
    capture(&test, WIDE, "12-graph-program-node");
    assert!(tile(&test.app, WIDE).find("Exit → outcome").is_ok());
    click(&mut test, WIDE, "Review");
    capture(&test, WIDE, "13-graph-held-approval");
    let mut wide = tile(&test.app, WIDE);
    assert!(wide.find("Approve and run").is_ok());
    assert!(wide.find(REVIEW_CWD).is_ok());
    drop(wide);
    let clock = omgui_ui_kit::text::format_clock(CLOCK + 60_000).unwrap();
    let (minute, _) = clock.split_whitespace().next_back().unwrap().rsplit_once(':').unwrap();
    assert!(tile(&test.app, WIDE).find(format!("@lead in a live edit at {minute}").as_str()).is_ok());
    key(&mut test, Key::Character("a".into()), Modifiers::empty());
    assert_eq!(read_run(&test, &root).nodes.iter().find(|node| node.path == "lint").unwrap().state, NodeState::Held);
    select_in_canvas(&mut test, "▾ impl[×4]");
    capture(&test, WIDE, "14-graph-fanout-node");
    select_in_canvas(&mut test, "▸ uart");
    click(&mut test, WIDE, "Expand instance");
    capture(&test, Size::new(1180.0, 760.0), "15-graph-instance-expanded");
    click(&mut test, WIDE, "Collapse instance");
    click(&mut test, WIDE, "×");
    click(&mut test, WIDE, "Outline");
    capture(&test, WIDE, "16-graph-outline");
    click(&mut test, WIDE, "Canvas");

    click(&mut test, WIDE, "Edit graph");
    click(&mut test, WIDE, "+ Program");
    input(&mut test, "Id", "perf");
    input(&mut test, "Command", "make perf");
    click(&mut test, WIDE, "Outline");
    click_outline(&mut test, WIDE, "docs");
    click(&mut test, WIDE, "Delete");
    click_outline(&mut test, WIDE, "check");
    click(&mut test, WIDE, "Connect");
    click_outline(&mut test, WIDE, "perf");
    click(&mut test, WIDE, "Canvas");
    capture(&test, WIDE, "17-graph-edit");
    assert!(tile(&test.app, WIDE).find("Edge  check → perf").is_ok());
    assert!(tile(&test.app, WIDE).find("On which outcome of check?").is_ok());
    assert!(tile(&test.app, WIDE).find("1 problem block Apply").is_ok());
    let cwd = test.app.sessions().get(&root).unwrap().cwd_attr().unwrap();
    let mut draft = tile(&test.app, WIDE);
    let resolved = |script| ResolvedInvocation::resolve(None, Some(script), Path::new(cwd), &[], None).display_command();
    assert!(draft.find(format!("Applying approves {} in {cwd}.", resolved("make perf")).as_str()).is_ok());
    assert!(draft.find(format!("Applying approves {} in {cwd}.", resolved("make lint RTL=uart STRICT=1")).as_str()).is_err());
    drop(draft);
    click(&mut test, WIDE, "pass");
    select_in_canvas(&mut test, "perf");
    capture(&test, WIDE, "18-graph-edit-valid");
    click(&mut test, WIDE, "Discard");

    click(&mut test, Size::new(1180.0, 400.0), "Cancel run");
    capture(&test, Size::new(1180.0, 400.0), "19-graph-cancel-confirm-detail");
    click(&mut test, WIDE, "Keep running");
    let mut paused = run.clone();
    paused.release("lint");
    paused.program_dispatched("lint", &fixture_invocation(&paused, "lint"));
    paused.exited("lint", Some(0), "No warnings");
    paused.control(Control::Pause, "user");
    save(&mut test, &root, &paused);
    capture(&test, Size::new(1180.0, 640.0), "20-run-paused");
    let mut failed = paused.clone();
    failed.status = RunStatus::Failed;
    failed.failure = Some("check hit max visits (3 of 3) on fix → check. Last exit 1.".into());
    failed.nodes.iter_mut().find(|node| node.path == "check@2").unwrap().state = NodeState::Failed;
    save(&mut test, &root, &failed);
    capture(&test, Size::new(1180.0, 640.0), "21-run-failed");
    assert!(tile(&test.app, WIDE).find("Show check").is_ok());
    let mut finished = run.clone();
    finished.status = RunStatus::Finished { outcome: Some("approved".into()) };
    finished.ended = Some(CLOCK + 120_000);
    for node in &mut finished.nodes { node.state = NodeState::Done; }
    save(&mut test, &root, &finished);
    capture(&test, Size::new(1180.0, 640.0), "22-run-finished");
    assert!(tile(&test.app, WIDE).find("Edit graph").is_err());
    let mut cancelled = run;
    cancelled.control(Control::Cancel, "user");
    save(&mut test, &root, &cancelled);
    capture(&test, Size::new(1180.0, 640.0), "23-run-cancelled");
}

#[test]
fn running_agent_nodes_show_their_board_status_until_they_finish() {
    let mut test = TestApp::test("omp");
    let root = test.session("Run integration checks");
    test.app.services.boards.create(&root, "lead", "ask").unwrap();
    let mut run = demo_run(&mut test, &root);
    test.app.services.boards.status(&root, "demo-fix", Some("Rerunning stop-bit tests"), None).unwrap();
    test.command("jam.runs");
    click(&mut test, WIDE, "Outline");
    assert!(tile(&test.app, WIDE).find("Rerunning stop-bit tests").is_ok());
    capture(&test, WIDE, "29-graph-live-status-outline");
    click_outline(&mut test, WIDE, "fix");
    assert!(tile(&test.app, WIDE).find("Rerunning stop-bit tests").is_ok());
    click(&mut test, WIDE, "Canvas");
    capture(&test, WIDE, "30-graph-live-status-canvas");
    finish(&mut run, "fix@2", "done", "Stop-bit tests pass.", &[]);
    save(&mut test, &root, &run);
    let mut ui = tile(&test.app, WIDE);
    assert!(ui.find("Rerunning stop-bit tests").is_err());
    assert!(ui.find("done  Stop-bit tests pass.").is_ok());
}

#[test]
fn fanout_outline_and_details_keep_worker_status_on_exact_rows() {
    let mut test = TestApp::test("omp");
    let root = test.session("Review fan-out workers");
    let boards = test.app.services.boards.clone();
    boards.create(&root, "lead", "ask").unwrap();
    let loaded = graph::load_source(r#"
[[node]]
id = "plan"
prompt = "List work"
outcomes = ["ready"]
[[node]]
id = "worker"
prompt = "Implement {{item}}"
for_each = "plan.items"
outcomes = ["done"]
"#, &Roots::default(), Default::default()).unwrap();
    let mut run = Run::new("fanout-status", loaded, 4);
    run.start();
    finish(&mut run, "plan", "ready", "", &["registers", "receiver", "transmitter"]);
    finish(&mut run, "worker[0]", "done", "", &[]);
    let workers = [("worker[1]", "Reading receiver traces"), ("worker[2]", "Checking transmitter timing")];
    for (path, status) in workers {
        run.started(path, path, None, None);
        boards.join(&root, path, path).unwrap();
        boards.set_member_node(&root, path, &run.id, path).unwrap();
        boards.status(&root, path, Some(status), None).unwrap();
    }
    save(&mut test, &root, &run);

    // The narrow tile shows either Outline or details, never both. Clicking
    // the caption also checks that it belongs to the row that opens the detail.
    click_outline(&mut test, NARROW, "1/3 done");
    {
        let mut ui = tile(&test.app, NARROW);
        assert!(ui.find("‹ Outline").is_ok());
        assert!(ui.find("worker[×3]").is_ok());
        assert!(ui.find("1/3 done").is_ok(), "aggregate detail caption");
        for (_, status) in workers { assert!(ui.find(status).is_err(), "worker status leaked into aggregate detail: {status}"); }
    }
    click(&mut test, NARROW, "‹ Outline");
    for (path, status) in workers {
        click_outline(&mut test, NARROW, status);
        {
            let mut ui = tile(&test.app, NARROW);
            assert!(ui.find("‹ Outline").is_ok());
            assert!(ui.find(path).is_ok());
            assert!(ui.find(status).is_ok(), "worker detail caption: {path}");
            for (_, other) in workers {
                if other != status { assert!(ui.find(other).is_err(), "wrong worker status in detail: {path}"); }
            }
        }
        click(&mut test, NARROW, "‹ Outline");
    }
}

#[test]
fn graph_shows_model_selectors_on_canvas_outline_and_status() {
    let mut test = TestApp::test("omp");
    let root = test.session("Review node models");
    test.app.services.boards.create(&root, "lead", "ask").unwrap();
    let cases = [
        ("explicit", "\nmodel = 'demo/sonnet:high'\neffort = 'high'", "demo/sonnet:high", "demo/sonnet:high (set on node)"),
        ("role", "\nmodel = '@slow'", "@slow", "@slow (set on node)"),
        ("inherited", "\nagent = 'reviewer'", "demo/review", "demo/review (from agent reviewer)"),
        ("fallback", "", "default", "omp default"),
    ];
    let source = cases.iter().map(|(id, extra, _, _)| {
        format!("[[node]]\nid = '{id}'\nprompt = 'Review'\noutcomes = ['ok']{extra}\n")
    }).collect::<String>();
    let loaded = graph::load_source(&source, &Roots {
        global: test.app.services.dirs.jams.clone(), agents: vec!["reviewer".into()], ..Roots::default()
    }, Default::default()).unwrap();
    let mut run = Run::new("model-test", loaded, 4);
    run.agent_models.insert("reviewer".into(), "demo/review".into());
    run.set_clock(CLOCK);
    save(&mut test, &root, &run);
    capture(&test, WIDE, "models-canvas");

    // The canvas paints text directly, so changing just one displayed selector
    // must change the rendered pixels even with no node selected.
    let baseline = test.dir.path().join("model-baseline.sha256");
    assert!(tile(&test.app, WIDE).snapshot(&iced::Theme::Dark).unwrap().matches_hash(&baseline).unwrap());
    for (index, (id, ..)) in cases.iter().enumerate() {
        let mut changed = run.clone();
        if *id == "inherited" {
            changed.agent_models.insert("reviewer".into(), "demo/different".into());
        } else {
            let graph = changed.loaded.graphs.get_mut(&changed.loaded.root).unwrap();
            let NodeKind::Agent(agent) = &mut graph.nodes[index].kind else { unreachable!() };
            agent.model = Some("demo/different".into());
        }
        save(&mut test, &root, &changed);
        assert!(!tile(&test.app, WIDE).snapshot(&iced::Theme::Dark).unwrap().matches_hash(&baseline).unwrap(), "{id}");
    }
    save(&mut test, &root, &run);
    click(&mut test, WIDE, "Outline");
    for (id, _, model, detail) in cases {
        assert!(tile(&test.app, WIDE).find(model).is_ok(), "{id}: {model}");
        click_outline(&mut test, WIDE, id);
        assert!(tile(&test.app, WIDE).find(detail).is_ok(), "{id}: {detail}");
    }

    run.defaults.model = Some("@plan".into());
    run.defaults.effort = Some("medium".into());
    save(&mut test, &root, &run);
    click_outline(&mut test, WIDE, "fallback");
    {
        let mut ui = tile(&test.app, WIDE);
        assert!(ui.find("@plan (from jam settings)").is_ok());
        assert!(ui.find("medium").is_ok());
    }

    click_outline(&mut test, WIDE, "explicit");
    assert!(tile(&test.app, WIDE).find("high").is_ok());

    run.start();
    run.started("explicit", "demo-session", Some("@smol".into()), Some("low".into()));
    save(&mut test, &root, &run);
    let mut ui = tile(&test.app, WIDE);
    assert!(ui.find("@smol (used at launch)").is_ok());
    assert!(ui.find("low").is_ok());
}

#[test]
fn connecting_a_draft_preserves_the_running_agent_and_only_applies_after_an_outcome() {
    let mut test = TestApp::test("omp");
    let root = test.session("Start a test session");
    test.harness = test.harness.clone().capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    test.app.services.harnesses.add_adapter(Arc::new(test.harness.clone()), "omp", true, None, Some(test.dir.path().join("no-omp")));
    test.app.services.boards.create(&root, "lead", "ask").unwrap();
    let source = "[[node]]\nid = 'first'\nprompt = 'Begin'\noutcomes = ['ok']\n";
    let task = (hooks::jam(&test.app).graph_apply)(&mut test.app, &root, None, source, false, None).unwrap();
    test.run(task);
    test.until("first agent started", |app| app.services.boards.load(&root).unwrap().live_run()
        .and_then(|entry| Run::from_record(&entry.record).ok())
        .is_some_and(|run| run.nodes.iter().any(|node| node.path == "first" && node.session.is_some() && node.state == NodeState::Running)));
    let original = read_run(&test, &root);
    test.command("jam.runs");
    key(&mut test, Key::Named(Named::Tab), Modifiers::empty());
    key(&mut test, Key::Named(Named::Enter), Modifiers::empty());
    assert!(tile(&test.app, WIDE).find("Open session").is_ok());
    let drag = {
        let mut ui = tile(&test.app, WIDE);
        let bounds = ui.find(Id::from("jam.graph.canvas")).unwrap().visible_bounds().unwrap();
        let start = Point::new(bounds.x + sp(S::Xl) * 2.0, bounds.y + sp(S::Xl) * 3.0);
        ui.point_at(start);
        ui.simulate([Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))]);
        let position = Point::new(start.x + sp(S::Xl), start.y + sp(S::M));
        ui.point_at(position);
        ui.simulate([Event::Mouse(mouse::Event::CursorMoved { position }), Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))]);
        ui.into_messages()
    };
    for message in drag { test.send(message); }
    let board = test.app.services.boards.load(&root).unwrap();
    let saved = board.live_run().unwrap().layout.as_deref().unwrap();
    let positions: std::collections::BTreeMap<String, (f32, f32)> = serde_json::from_str(saved).unwrap();
    assert!(positions.get("first").is_some_and(|&(x, y)| x > 0.0 && y > 0.0));
    click(&mut test, WIDE, "Edit graph");
    click(&mut test, WIDE, "Outline");
    click(&mut test, WIDE, "+ Agent");
    click_outline(&mut test, WIDE, "first");
    click(&mut test, WIDE, "Connect");
    click_outline(&mut test, WIDE, "node-1");
    assert!(tile(&test.app, WIDE).find("On which outcome of first?").is_ok());
    key(&mut test, Key::Character("s".into()), Modifiers::CTRL);
    assert!(read_run(&test, &root).loaded.top().edges.is_empty());
    click(&mut test, WIDE, "ok");
    click_outline(&mut test, WIDE, "node-1");
    let mut models = vec!["omp default".to_owned()];
    models.extend((hooks::delegation(&test.app).model_roles)(&test.app, &root).into_iter().map(|role| format!("@{role}")));
    models.extend((hooks::delegation(&test.app).models)(&test.app, "omp"));
    pick(&mut test, "jam.graph.model", &models, "@slow", "models-editor-model");
    let mut levels = THINKING_LEVELS;
    levels.rotate_right(1);
    pick(&mut test, "jam.graph.thinking", &levels, "high", "models-editor-thinking");
    let [read_only, ask, edits, full] = AccessLevel::ALL.map(AccessLevel::as_str);
    pick(&mut test, "jam.graph.access", &["Default (read-only)", read_only, ask, edits, full], "edits", "models-editor-access");
    capture(&test, WIDE, "models-editor-selected");
    click(&mut test, WIDE, "Apply  Ctrl+S");
    let changed = read_run(&test, &root);
    assert_eq!(changed.nodes[0], original.nodes[0]);
    assert_eq!(changed.loaded.top().edges[0].to, "node-1");
    assert_eq!(changed.loaded.top().edges[0].on, "ok");
    let NodeKind::Agent(agent) = &changed.loaded.top().nodes.iter().find(|node| node.id == "node-1").unwrap().kind else { unreachable!() };
    assert_eq!(agent.model.as_deref(), Some("@slow"));
    assert_eq!(agent.effort.as_deref(), Some("high"));
    assert_eq!(agent.access.as_deref(), Some("edits"));
    click_outline(&mut test, WIDE, "node-1");
    let mut ui = tile(&test.app, WIDE);
    assert!(ui.find("Requested access").is_ok());
    assert!(ui.find("edits").is_ok());
}

const CHILD: &str = r#"
[interface]
outcomes = ['pass', 'fail']
[[node]]
id = 'spec'
prompt = 'Specify the peripheral'
outcomes = ['ready']
[[node]]
id = 'impl'
prompt = 'Implement {{item}}'
outcomes = ['done']
for_each = 'spec.items'
[[node]]
id = 'sim'
run = 'make sim'
outcomes = ['pass', 'fail']
after = ['impl']
[[node]]
id = 'fix'
prompt = 'Fix the simulation'
outcomes = ['fail']
[[edge]]
from = 'spec'
on = 'ready'
to = 'impl'
[[edge]]
from = 'sim'
on = 'fail'
to = 'fix'
"#;

const SOC: &str = r#"
description = 'UART bring-up: plan, fan-out impl, tests, lint, review'
[[node]]
id = 'plan'
prompt = 'Design the integration'
outcomes = ['ready']
[[node]]
id = 'split'
prompt = 'Identify worker tasks'
outcomes = ['ready']
[[node]]
id = 'impl'
prompt = 'Implement {{item}}'
outcomes = ['done']
for_each = 'split.items'
channel = '#rtl'
[[node]]
id = 'integrate'
prompt = 'Integrate the workers'
outcomes = ['done']
after = ['impl']
[[node]]
id = 'docs'
prompt = 'Update the UART docs'
outcomes = ['done']
[[node]]
id = 'uart'
graph = 'uart_core'
outcomes = ['pass', 'fail']
[[node]]
id = 'lint'
run = 'make lint RTL=uart STRICT=1'
outcomes = ['pass', 'fail']
[[node]]
id = 'check'
run = 'cargo test -p uart --features sim'
outcomes = ['pass', 'fail']
[[node]]
id = 'fix'
prompt = 'Tests failed. Output summary: {{check.summary}}'
outcomes = ['done', 'blocked']
[[node]]
id = 'review'
prompt = 'Review the integration'
outcomes = ['approved']
after = ['check', 'lint', 'uart']
[[edge]]
from = 'plan'
on = 'ready'
to = 'split'
[[edge]]
from = 'plan'
on = 'ready'
to = 'docs'
[[edge]]
from = 'plan'
on = 'ready'
to = 'uart'
[[edge]]
from = 'split'
on = 'ready'
to = 'impl'
[[edge]]
from = 'impl'
on = 'done'
to = 'integrate'
[[edge]]
from = 'integrate'
on = 'done'
to = 'check'
[[edge]]
from = 'integrate'
on = 'done'
to = 'lint'
[[edge]]
from = 'check'
on = 'pass'
to = 'review'
[[edge]]
from = 'lint'
on = 'pass'
to = 'review'
[[edge]]
from = 'uart'
on = 'pass'
to = 'review'
[[edge]]
from = 'check'
on = 'fail'
to = 'fix'
[[edge]]
from = 'fix'
on = 'done'
to = 'check'
max_visits = 3
"#;
