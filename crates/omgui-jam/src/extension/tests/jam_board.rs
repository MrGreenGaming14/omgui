use super::*;
use crate::{USER, settings::JamOverrides};
use omgui_ext_api::Delivery;

fn command(app: &Fixture) -> String {
    let result = app.request(ExtensionCall::Command { name: "jammin".into(), args: String::new(),
        text: "/jammin".into(), session: "lead".into(), origin: "user".into() }).unwrap();
    assert!(result.get("prompt").is_none());
    result["context"].as_str().unwrap().into()
}

#[test]
fn jammin_keeps_authored_text_and_respects_board_overrides_and_digest_interval() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    assert!(command(&app).contains("Skim with board_titles"));
    let boards = app.boards();
    boards.set_settings("lead", &JamOverrides { digest_items: Some(2), program_timeout_secs: Some(17), ..Default::default() }).unwrap();
    let ids: Vec<_> = ["First note", "Second note", "Third note", "Fourth note"].into_iter()
        .map(|title| boards.post("lead", USER, None, title, "Detail").unwrap()).collect();
    let context = command(&app);
    assert!(!context.contains("Skim with board_titles"));
    assert!(context.contains("default program timeout for new runs is 17 seconds"));
    let digest = context.split_once("Board: 4 unread").unwrap().1;
    assert_eq!(digest.lines().filter(|line| line.starts_with("- ")).count(), 2);
    assert!(digest.lines().any(|line| line == "+2 more"));
    assert_eq!(app.hook("prompt",Value::Null).unwrap(), "Board: 4 unread (board_titles to skim)");
    boards.mark_read("lead","lead",&ids).unwrap();
    assert!(app.hook("prompt",Value::Null).unwrap().is_null());
}

#[test]
fn private_threads_are_scoped_and_blocked_or_rejected_mentions_retry_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    let boards = app.boards();
    boards.join("lead", "member", "worker").unwrap();
    boards.join("lead", "worker", "other").unwrap();
    boards.channel("lead", "lead", "#private", &["member".into()]).unwrap();
    app.host.borrow_mut().blocked = true;
    app.tool("member", "board_post", json!({"channel":"#private", "title":"first", "content":"@lead secret"})).unwrap();
    assert!(app.host.borrow().notices.is_empty());
    assert!(!app.tool("worker", "board_titles", json!({})).unwrap().contains("first"));
    let id = boards.load("lead").unwrap().posts[0].id.clone();
    assert!(app.tool("worker", "board_read", json!({"ids":[id]})).unwrap().contains("No visible"));
    assert!(app.tool("lead", "board_read", json!({"ids":[id]})).unwrap().contains("secret"));
    app.host.borrow_mut().blocked = false;
    app.event("lead",EventKind::Ready);
    assert!(app.host.borrow().notices.iter().any(|n| n.steer && n.text.contains("first")));
    app.tool("member", "board_post", json!({"title":"second", "content":"@lead again"})).unwrap();
    app.event("lead",EventKind::Delivered { request:"ping".into(), outcome:Delivery::Rejected });
    let host = app.host.borrow();
    let retry = &host.notices.last().unwrap().text;
    assert!(retry.find("first").unwrap() < retry.find("second").unwrap());
}

#[test]
fn only_lead_can_write_and_decision_answers_require_board_policy() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    assert!(app.tool("worker","jam_graph_write",json!({"toml":""})).unwrap_err().contains("Only the jam lead"));
    app.event("worker",EventKind::DecisionWaiting { decision: 4 });
    assert!(app.host.borrow().prompts.is_empty());
    app.boards().set_permissions("lead","tools").unwrap();
    app.event("worker",EventKind::DecisionWaiting { decision: 4 });
    assert_eq!(app.host.borrow().prompts,["worker"]);
}
