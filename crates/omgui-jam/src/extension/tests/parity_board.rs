use super::*;
use crate::USER;
use omgui_ext_api::Delivery;

const LEAD: &str = "lead";

fn command(app: &Fixture, text: &str) -> Value {
    let mut result = app.request(ExtensionCall::Command {
        name: "jammin".into(), args: text.strip_prefix("jammin").unwrap().trim().into(),
        text: text.into(), session: LEAD.into(), origin: USER.into(),
    }).unwrap();
    assert_eq!(result["handled"], true);
    assert!(result.get("prompt").is_none());
    result["context"].take()
}

fn board_call(app: &Fixture, session: &str, name: &str, args: Value, unread: usize) -> String {
    let text = app.tool(session, name, args).unwrap();
    assert!(text.ends_with(&format!("\n\n{unread} unread")), "{name}: {text}");
    text
}

fn posted(text: &str) -> &str { text.strip_prefix("Posted ").unwrap().split_whitespace().next().unwrap() }

#[test]
fn jammin_attaches_the_board_and_second_send_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    assert!(command(&app, "jammin").as_str().unwrap().contains("board_titles"));
    assert_eq!(app.snapshot(LEAD, None, None).unwrap()["root"], LEAD);
    let boards = app.boards();
    assert_eq!(boards.roots().unwrap(), [LEAD]);
    let post = boards.post(LEAD, USER, None, "Review brief", "This stays on the board.").unwrap();
    let second = command(&app, "jammin");
    let second = second.as_str().unwrap();
    assert!(second.contains("Board: 1 unread"));
    assert!(second.contains("Review brief"));
    assert!(!second.contains("Skim with board_titles"));
    assert_eq!(boards.roots().unwrap(), [LEAD]);
    assert_eq!(boards.load(LEAD).unwrap().post(&post).unwrap().content, "This stays on the board.");
}

#[test]
fn authored_text_survives_jam_context() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    command(&app, "jammin");
    let titles = ["Review brief", "Release checklist", "Test report"];
    let boards = app.boards();
    let ids: Vec<_> = titles.iter().map(|title| boards.post(LEAD, USER, None, title, "Detail").unwrap()).collect();
    let full = app.hook("prompt", Value::Null).unwrap();
    let full = full.as_str().unwrap();
    assert!(full.starts_with("Board: 3 unread\n"), "{full}");
    assert!(titles.iter().all(|&title| full.contains(title)), "{full}");
    assert_eq!(app.hook("prompt", Value::Null).unwrap(), "Board: 3 unread (board_titles to skim)");
    boards.mark_read(LEAD, LEAD, &ids).unwrap();
    assert!(app.hook("prompt", Value::Null).unwrap().is_null());
}

#[test]
fn omp_board_tools_respect_private_channels_and_persist_threads_and_unread() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    let refused = app.tool("outsider", "board_titles", json!({})).unwrap_err();
    assert!(refused.contains("sending jammin"));
    command(&app, "jammin");
    let public = board_call(&app, LEAD, "board_post", json!({"title":"Release preview", "content":"Public body marker"}), 0);
    let unseen = board_call(&app, LEAD, "board_post", json!({"title":"Later discussion", "content":"Another public note"}), 0);
    let opening = app.hook("delegate", Value::Null).unwrap();
    let opening = opening.as_str().unwrap();
    for fragment in ["board_titles", "board_status", "Release preview", "Later discussion"] {
        assert!(opening.contains(fragment), "missing {fragment:?} in {opening:?}");
    }
    assert!(!opening.contains("Public body marker"));
    let child = "worker";
    app.boards().join(LEAD, child, "reviewer").unwrap();
    board_call(&app, LEAD, "board_channel", json!({"name":"#planning", "members":[]}), 0);
    let private = board_call(&app, LEAD, "board_post", json!({"title":"Embargoed announcement", "content":"Original embargoed text", "channel":"#planning"}), 0);
    let private = posted(&private);
    let reply = board_call(&app, LEAD, "board_reply", json!({"post_id":private, "content":"Confidential reply marker"}), 0);
    let reply = posted(&reply);
    board_call(&app, LEAD, "board_edit", json!({"id":private, "content":"Revised announcement marker"}), 0);
    board_call(&app, child, "board_status", json!({"text":"Reviewing the release"}), 2);
    let lead_titles = board_call(&app, LEAD, "board_titles", json!({}), 0);
    for fragment in ["@reviewer", "Reviewing the release", "Embargoed announcement", "replies: 1"] {
        assert!(lead_titles.contains(fragment), "{lead_titles}");
    }
    let reviewer_titles = board_call(&app, child, "board_titles", json!({}), 2);
    assert!(reviewer_titles.contains("Release preview"));
    for text in [&lead_titles, &reviewer_titles] {
        for content in ["Public body marker", "Revised announcement marker", "Confidential reply marker"] {
            assert!(!text.contains(content), "titles leaked {content}");
        }
    }
    assert!(!reviewer_titles.contains("Embargoed announcement"));
    assert!(!reviewer_titles.contains("#planning"));
    let filtered = board_call(&app, child, "board_titles", json!({"channel":"#planning"}), 2);
    assert!(!filtered.contains("Embargoed announcement"));
    let public_read = board_call(&app, child, "board_read", json!({"ids":[private, reply, posted(&public)]}), 1);
    assert!(public_read.contains("Public body marker"));
    for hidden in ["#planning", "Embargoed announcement", "Revised announcement marker", "Confidential reply marker"] {
        assert!(!public_read.contains(hidden), "read leaked {hidden}");
    }
    let private_read = board_call(&app, LEAD, "board_read", json!({"ids":[reply]}), 0);
    assert!(private_read.contains("Revised announcement marker"));
    assert!(!private_read.contains("Original embargoed text"));
    assert!(private_read.contains("Confidential reply marker"));

    assert_eq!(app.open(), LEAD);
    let snapshot = app.snapshot(LEAD, None, None).unwrap();
    let planning = snapshot["channels"].as_array().unwrap().iter().find(|row| row["name"] == "#planning").unwrap();
    assert_eq!(planning["private"], true);
    let thread = snapshot["posts"].as_array().unwrap().iter().find(|row| row["id"] == private).unwrap();
    assert_eq!(thread["channel"], "#planning");
    assert_eq!(thread["replies"][0]["id"], reply);
    app.update(LEAD, actions::JamAction::Read { ids: vec![private.into(), reply.into()] }).unwrap();
    drop(app);
    let reopened = Fixture::new(dir.path());
    let board = reopened.boards().load(LEAD).unwrap();
    let thread = board.post(private).unwrap();
    assert_eq!(thread.content, "Revised announcement marker");
    assert_eq!(thread.replies[0].content, "Confidential reply marker");
    assert_eq!(board.unread(child).iter().map(|item| item.post.as_str()).collect::<Vec<_>>(), [posted(&unseen)]);
    assert_eq!(board.unread(USER).iter().map(|item| item.post.as_str()).collect::<Vec<_>>(), [posted(&public), posted(&unseen)]);
}

fn permissions(mode: &str) -> ExtensionCall {
    ExtensionCall::Action {
        tile: "jam".into(), action: "jamLibrary".into(), gesture: true,
        payload: json!({"session":LEAD, "request":{"kind":"permissions", "mode":mode}}),
    }
}

#[derive(Default)]
struct Answers {
    lead: Vec<(u64, Value)>,
}

impl Answers {
    fn dispatch(&mut self, app: &Fixture, call: ExtensionCall) {
        struct RecordingHost<'a>(&'a mut TestHost, &'a mut Answers);
        impl Host for RecordingHost<'_> {
            fn call(&mut self, call: HostCall) -> RpcResult {
                if let HostCall::Answer { session, decision, answer } = call {
                    if session == LEAD { self.1.lead.push((decision, answer)); }
                    Ok(Value::Null)
                } else {
                    self.0.call(call)
                }
            }
        }
        app.jam.borrow_mut().dispatch(call, &mut RecordingHost(&mut app.host.borrow_mut(), self)).unwrap();
    }

    fn waiting(&mut self, app: &Fixture) {
        self.dispatch(app, ExtensionCall::Session(SessionEvent {
            session: LEAD.into(), kind: EventKind::DecisionWaiting { decision: 42 },
        }));
    }
}

#[test]
fn raising_jam_permissions_sweeps_a_waiting_delegate_approval() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    let mut answers = Answers::default();
    answers.waiting(&app);
    assert!(answers.lead.is_empty());
    assert_eq!(app.boards().presence(LEAD)[LEAD].as_str(), "waiting on input");
    answers.dispatch(&app, permissions("tools"));
    assert_eq!(answers.lead, [(0, json!("allow_once"))]);
}

#[test]
fn agent_modes_auto_answer_new_app_tool_approvals() {
    for mode in ["tools", "full"] {
        let dir = tempfile::tempdir().unwrap();
        let app = Fixture::new(dir.path());
        app.open();
        app.request(permissions(mode)).unwrap();
        let mut answers = Answers::default();
        answers.waiting(&app);
        assert_eq!(answers.lead, [(42, json!("allow_once"))]);
    }
}

#[test]
fn jam_permissions_persist_and_seed_new_boards_without_changing_old_ones() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.action("second", "open", json!({}), false).unwrap();
    app.request(permissions("tools")).unwrap();
    let saved = serde_json::from_str(&app.host.borrow().prompts[0]).unwrap();
    drop(app);
    let reopened = Fixture::new(dir.path());
    reopened.request(ExtensionCall::Settings { settings: saved }).unwrap();
    reopened.action("third", "open", json!({}), false).unwrap();
    let boards = reopened.boards();
    assert_eq!(boards.load(LEAD).unwrap().permissions.as_deref(), Some("tools"));
    assert_eq!(boards.load("second").unwrap().permissions.as_deref(), Some("ask"));
    assert_eq!(boards.load("third").unwrap().permissions.as_deref(), Some("tools"));
}

fn scoped_graph_member(app: &Fixture) -> String {
    let dir = app.host.borrow().data.join("jams");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("checks.toml"), r#"
[interface]
outcomes = ['ready']

[[node]]
id = 'worker'
channel = '#notes'
prompt = 'Review the interface.'
outcomes = ['ready']
"#).unwrap();
    std::fs::write(dir.join("scoped.toml"), r#"
[[node]]
id = 'review'
graph = 'checks'
channel = '#contract'
"#).unwrap();
    command(app, "jammin");
    command(app, "jammin scoped");
    app.admit(true);
    let board = app.boards().load(LEAD).unwrap();
    let child = board.by_label("review/worker").unwrap().id.clone();
    app.event(&child, EventKind::TurnStarted);
    app.event(&child, EventKind::DecisionWaiting { decision: 1 });
    child
}

#[test]
fn unfiltered_titles_include_every_visible_channel_for_scoped_workers() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    let child = scoped_graph_member(&app);
    let child = child.as_str();
    let boards = app.boards();
    boards.post(LEAD, USER, None, "Whole-jam update", "Shared information").unwrap();
    boards.post(LEAD, USER, Some("#review/notes"), "Worker notes", "Scoped information").unwrap();
    let contract = board_call(&app, child, "board_post", json!({"title":"Interface contract", "content":"Contract details"}), 2);
    assert!(contract.contains("in #contract."));

    let all = board_call(&app, child, "board_titles", json!({}), 2);
    for title in ["Whole-jam update", "Worker notes", "Interface contract"] { assert!(all.contains(title), "{all}"); }
    let main = board_call(&app, child, "board_titles", json!({"channel":"#main"}), 2);
    assert!(main.contains("Interface contract"), "{main}");
    assert!(!main.contains("Whole-jam update") && !main.contains("Worker notes"), "{main}");
}

struct BusyWorker<'a> {
    host: &'a mut TestHost,
    worker: &'a str,
}

impl Host for BusyWorker<'_> {
    fn call(&mut self, call: HostCall) -> RpcResult {
        if let HostCall::Notice(message) = &call && message.session == self.worker {
            return Ok(json!("blocked"));
        }
        self.host.call(call)
    }
}

fn delivered(app: &Fixture) {
    app.event(LEAD, EventKind::Delivered { request: "ping".into(), outcome: Delivery::Sent });
}

#[test]
fn pings_do_not_restart_a_finished_scoped_graph_node() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    let child = scoped_graph_member(&app);
    let boards = app.boards();
    boards.post(LEAD, USER, None, "Queued during the node turn", "@review/worker @lead").unwrap();
    let while_waiting = |session: &str, kind| {
        app.jam.borrow_mut().dispatch(ExtensionCall::Session(SessionEvent {
            session: session.into(), kind,
        }), &mut BusyWorker { host: &mut app.host.borrow_mut(), worker: &child }).unwrap();
    };
    while_waiting(LEAD, EventKind::Ready);
    let heard = |text: &str| app.host.borrow().notices.iter().any(|n| n.session == LEAD && n.text.contains(text));
    assert!(heard("mentioned you: Queued during the node turn"));
    delivered(&app);
    assert_eq!(app.host.borrow().launches.len(), 1);
    assert!(!app.host.borrow().notices.iter().any(|n| n.session == child));

    app.tool(&child, "jam_done", json!({"outcome":"ready", "summary":"Interface ready"})).unwrap();
    while_waiting(&child, EventKind::DecisionAnswered);
    app.event(&child, EventKind::TurnEnded { turn: 1, status: "done".into() });
    app.event(LEAD, EventKind::Ready);
    assert!(heard("Run scoped finished: ready"));
    app.event(LEAD, EventKind::TurnEnded { turn: 2, status: "done".into() });
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "idle");

    boards.post(LEAD, USER, None, "Arrived after completion", "@review/worker @lead").unwrap();
    app.event(&child, EventKind::Ready);
    assert!(heard("mentioned you: Arrived after completion"));
    let host = app.host.borrow();
    assert_eq!(host.launches.len(), 1);
    assert!(!host.notices.iter().any(|n| n.session == child), "{:?}", host.notices);
}

#[test]
fn idle_replies_wake_the_author_and_busy_mentions_wait_for_one_notice() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    let boards = app.boards();
    let first = board_call(&app, LEAD, "board_post", json!({"title":"Initial proposal", "content":"Proposal"}), 0);
    boards.join(LEAD, "worker", "reviewer").unwrap();
    let reply = board_call(&app, "worker", "board_reply", json!({"post_id":posted(&first), "content":"Looks good"}), 1);
    {
        let host = app.host.borrow();
        assert_eq!(host.notices.len(), 1);
        let notice = &host.notices[0];
        assert_eq!(notice.session, LEAD);
        assert!(notice.text.contains(&format!("#main {}/{} @reviewer replied: Initial proposal", posted(&first), posted(&reply))));
        assert_eq!(notice.context, None);
    }
    delivered(&app);
    app.event(LEAD, EventKind::TurnStarted);
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "working");
    app.host.borrow_mut().blocked = true;
    let one = boards.post(LEAD, USER, None, "Build finished", "See this, @lead.").unwrap();
    let two = boards.post(LEAD, USER, None, "Tests passed", "See this too, @lead.").unwrap();
    app.event(LEAD, EventKind::DecisionWaiting { decision: 1 });
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "waiting on input");
    assert_eq!(app.host.borrow().notices.len(), 1);
    app.event(LEAD, EventKind::DecisionAnswered);
    app.event(LEAD, EventKind::TurnEnded { turn: 2, status: "done".into() });
    app.host.borrow_mut().blocked = false;
    app.event(LEAD, EventKind::Ready);
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "idle");
    {
        let host = app.host.borrow();
        assert_eq!(host.notices.len(), 2);
        let notice = &host.notices[1];
        assert_eq!(notice.session, LEAD);
        assert!(notice.text.contains(&format!("#main {one} @user mentioned you: Build finished")));
        assert!(notice.text.contains(&format!("#main {two} @user mentioned you: Tests passed")));
        assert_eq!(notice.context, None);
        assert!(host.closed.is_empty());
    }
    app.event(LEAD, EventKind::Closed);
    assert_eq!(boards.presence(LEAD)[LEAD].as_str(), "done");
}

#[test]
fn mention_steers_busy_lead() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
    app.boards().join(LEAD, "worker", "reviewer").unwrap();
    app.event(LEAD, EventKind::TurnStarted);
    let post = board_call(&app, "worker", "board_post", json!({"title":"Worker update", "content":"Ready for @lead."}), 0);
    let host = app.host.borrow();
    assert_eq!(host.notices.len(), 1);
    let notice = &host.notices[0];
    assert!(notice.steer);
    assert_eq!(notice.session, LEAD);
    assert_eq!(notice.text, format!("Jam board pings:\n- #main {} @reviewer mentioned you: Worker update", posted(&post)));
    assert_eq!(notice.context, None);
    assert_eq!(app.boards().presence(LEAD)[LEAD].as_str(), "working");
    assert!(host.closed.is_empty());
}
