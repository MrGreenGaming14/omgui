use iced::Size;
use iced_test::Simulator;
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
