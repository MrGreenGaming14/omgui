use std::sync::Arc;

use iced::Size;
use iced_test::Simulator;
use omgui_contracts::harness::{AccessLevel, Capabilities};
use omgui_jam::run::{NodeState, Run, RunStatus};
use omgui_ui_core::app::{App, Message};
use omgui_ui_kit::text::format_clock;

use crate::app::tests::TestApp;

fn tile(app: &App) -> Simulator<'_, Message> {
    Simulator::with_size(iced::Settings::default(), Size::new(1000.0, 720.0), crate::shell::tiles::view_kind(app, "jam"))
}

#[test]
fn expanding_a_jam_post_shows_its_thread_and_marks_it_read() {
    let mut test = TestApp::test("omp");
    let root = test.session("Start a test session");
    let boards = test.app.services.boards.clone();
    boards.create(&root, "lead").unwrap();
    let post = boards.post(&root, &root, None, "Planning handoff", "Bring a short plan to the review.").unwrap();
    boards.join(&root, "reviewer", "reviewer").unwrap();
    boards.reply(&root, "reviewer", &post, "@user The plan is ready.").unwrap();
    let board = boards.load(&root).unwrap();
    let clock = format_clock(board.post(&post).unwrap().replies[0].created).unwrap();
    let heading = format!("Unread · Planning handoff · @lead · 1 reply · {clock}");
    let reply = format!("@reviewer · {clock}");

    test.command("jam.open");
    let messages = {
        let mut ui = tile(&test.app);
        assert!(ui.find(reply.as_str()).is_err());
        ui.click(heading.as_str()).unwrap();
        ui.into_messages()
    };
    for message in messages { test.send(message); }
    assert!(boards.load(&root).unwrap().unread("user").is_empty());
    let read_heading = format!("Planning handoff · @lead · 1 reply · {clock}");
    test.until("the board updates after marking the thread read", |app| tile(app).find(read_heading.as_str()).is_ok());
    let mut ui = tile(&test.app);
    assert!(ui.find(reply.as_str()).is_ok());
    assert!(ui.find("Reply").is_ok());
}

fn click(test: &mut TestApp, label: &str) {
    let messages = {
        let mut ui = tile(&test.app);
        ui.click(label).unwrap();
        ui.into_messages()
    };
    for message in messages { test.send(message); }
}

fn run(app: &App, root: &str) -> Run {
    let board = app.services.boards.load(root).unwrap();
    assert_eq!(board.runs.len(), 1);
    Run::from_record(&board.runs[0].record).unwrap()
}

#[test]
fn editing_a_running_graph_in_the_jam_tile_preserves_the_running_node() {
    let mut test = TestApp::test("omp");
    let root = test.session("Start a test session");
    test.harness = test.harness.clone().capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    let executable = test.dir.path().join("no-omp");
    test.app.services.harnesses.add_adapter(Arc::new(test.harness.clone()), "omp", true, None, Some(executable));
    test.app.services.boards.create(&root, "lead").unwrap();
    test.command("jam.runs");

    click(&mut test, "New graph");
    assert_eq!(run(&test.app, &root).status, RunStatus::Paused);
    click(&mut test, "Add node");
    click(&mut test, "Apply");
    click(&mut test, "Resume");
    test.until("the first graph node has a running session", |app| {
        run(app, &root).nodes.iter().any(|node| node.node == "node-1" && node.state == NodeState::Running && node.session.is_some())
    });
    let original = run(&test.app, &root);

    click(&mut test, "Add node");
    click(&mut test, "Add edge");
    assert!(tile(&test.app).find("Unsaved changes").is_ok());
    assert_eq!(run(&test.app, &root).loaded.top(), original.loaded.top());
    click(&mut test, "Apply");

    let edited = run(&test.app, &root);
    assert_eq!(edited.id, original.id);
    assert_eq!(edited.status, RunStatus::Running);
    assert_eq!(edited.nodes[0], original.nodes[0]);
    let graph = edited.loaded.top();
    assert!(graph.nodes.iter().any(|node| node.id == "node-2"));
    let edge = graph.edges.iter().find(|edge| edge.from == "node-1" && edge.to == "node-2").expect("the new edge");
    assert_eq!(edge.on, "done");
    assert!(tile(&test.app).find("Unsaved changes").is_err());

    if let Some(path) = std::env::var_os("OMGUI_JAM_GRAPH_PNG") {
        assert!(tile(&test.app).snapshot(&iced::Theme::Dark).unwrap().matches_image(path).unwrap());
    }
}
