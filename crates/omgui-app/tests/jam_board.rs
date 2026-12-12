mod common;

use std::{path::Path, sync::Arc, time::Duration};

use common::{application, start, until};
use omgui_app::Application;
use omgui_bus::SessionWriter;
use omgui_contracts_base::{delegation::AccessLevel, tools::{CallCtx, ToolOutput}};
use omgui_contracts_harness::{Adapter, Answer, Availability, Capabilities, HarnessSession, Prompt, SessionConfig};
use omgui_core::{CallStatus, DecisionKind, DecisionStatus, Dom, Draft, ElementKind, NodeId, Patch, PatchSink, TextUpdate, TurnStatus, Value, answer, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_jam::USER;
use omgui_mcp::{Manager, ServerSpec, allow_all, to_output};
use omgui_util::error::{Errc, Result, fail};
use serde_json::{Value as Json, json};

const LEAD: &str = "lead";

fn omp_app(dir: &Path) -> (Application, ScriptedAdapter) {
    let app = application(dir);
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    add_omp(&app, adapter.clone());
    (app, adapter)
}

fn add_omp(app: &Application, adapter: impl Adapter + 'static) {
    app.register_adapter(Arc::new(adapter), &["always-ask"]);
}

async fn prompt(app: &Application, session: &str, text: &str) {
    app.send(session, Prompt { text: text.into(), by: USER.into(), ..Default::default() }).await.unwrap();
}

fn lead_context(app: &Application, text: &str) -> Option<String> {
    let dom = app.snapshot(LEAD).unwrap();
    let message = dom.iter().filter(|node| node.is_user_message()).last().unwrap();
    assert_eq!(message.text, text);
    message.str_attr(attr::APP_CONTEXT).map(str::to_owned)
}

async fn session(app: &Application, id: &str, text: &str) {
    start(app, app.data_dir(), id).await;
    prompt(app, id, text).await;
}

async fn host_call(app: &Application, session: &str, name: &str, args: Json) -> ToolOutput {
    let delegated = app.snapshot(session).unwrap().root().unwrap().attr(attr::DELEGATED_ACCESS).is_some();
    let tools = if delegated { app.delegated_interop_tools("omp") } else { app.session_interop_tools("omp") };
    // ScriptedAdapter records tool metadata but strips the runnable closures.
    let tool = tools.into_iter().find(|tool| tool.name == name).unwrap();
    let ctx = CallCtx { session_id: session.to_owned(), harness: Some("omp".into()), ..Default::default() };
    tokio::time::timeout(Duration::from_secs(4), (tool.run)(ctx, args)).await.unwrap().unwrap()
}

fn ok(result: ToolOutput) -> String {
    let text = result.joined_text();
    assert!(!result.is_error, "{text}");
    text
}

async fn board_call(app: &Application, session: &str, name: &str, args: Json, unread: usize) -> String {
    let text = ok(host_call(app, session, name, args).await);
    assert!(text.ends_with(&format!("\n\n{unread} unread")), "{name}: {text}");
    text
}

fn posted(text: &str) -> &str { text.strip_prefix("Posted ").unwrap().split_whitespace().next().unwrap() }

fn writer(app: &Application, session: &str) -> Arc<SessionWriter> {
    app.library().live(session).unwrap().writer
}

fn start_turn(writer: &SessionWriter) -> NodeId {
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node
}

async fn delegate(app: &Application, root: &str) -> (String, ScriptedAdapter) {
    let child = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().queue_mid_turn().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]);
    add_omp(app, child.clone());
    let args = json!({"harness":"omp", "role":"reviewer", "title":"Design review", "task":"Review the proposal", "request_id":"review"});
    let result = delegate_call(app, root, args).await;
    assert_eq!(result["status"], "done");
    (result["id"].as_str().unwrap().to_owned(), child)
}

async fn delegate_call(app: &Application, root: &str, args: Json) -> Json {
    let writer = writer(app, root);
    let turn = writer.with_dom(|dom| dom.children_of_kind(dom.root().unwrap().id, ElementKind::Turn).last().unwrap().id);
    let call = writer.commit(Draft::insert(turn, ElementKind::Call,
        [(attr::TOOL, Value::from("mcp__loa__delegate")), (attr::STATUS, CallStatus::Running.into())], "")).unwrap().node;
    writer.commit(Draft::insert(call, ElementKind::Input, [(attr::FORMAT, "json")], args.to_string())).unwrap();
    let result = serde_json::from_str(&ok(host_call(app, root, "delegate", args).await)).unwrap();
    writer.commit(Draft::set(call, attr::STATUS, CallStatus::Done)).unwrap();
    result
}

#[derive(Default)]
struct RejectedLaunch {
    inserted: tokio::sync::Notify,
    reject: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Adapter for RejectedLaunch {
    fn harness(&self) -> &'static str { "omp" }
    async fn availability(&self) -> Availability { Availability::ready(None, None) }
    fn capabilities(&self) -> Capabilities { Capabilities::builder().host_tools().build() }
    fn delegation_access(&self) -> &'static [AccessLevel] { &[AccessLevel::ReadOnly] }
    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        omgui_harness::kit::insert_root(&omgui_core::DomWriter::new(&*sink), self.harness(), &config)?;
        self.inserted.notify_one();
        self.reject.notified().await;
        fail(Errc::Unsupported, "Test harness declined to launch")
    }
    async fn resume(&self, _: SessionConfig, _: &Dom, _: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        panic!("This test only starts a new delegated session")
    }
}

#[tokio::test]
async fn a_delegate_that_fails_to_launch_never_appears_in_history_or_joins_the_board() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    let adapter = Arc::new(RejectedLaunch::default());
    app.register_adapter(adapter.clone(), &["always-ask"]);
    let launch = delegate_call(&app, LEAD, json!({"harness":"omp", "role":"reviewer", "task":"Review the proposal"}));
    let (result, ()) = tokio::join!(launch, async {
        tokio::time::timeout(Duration::from_secs(4), adapter.inserted.notified()).await.unwrap();
        let rows = app.list().unwrap();
        assert_eq!(rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(), [LEAD]);
        adapter.reject.notify_one();
    });
    assert_eq!(result["status"], "failed", "{result}");
    assert_eq!(result["text"], "Test harness declined to launch");
    let failed = result["id"].as_str().unwrap();
    assert!(!app.list().unwrap().iter().any(|row| row.id == failed));
    assert!(!application(dir.path()).list().unwrap().iter().any(|row| row.id == failed));
    let board = app.orchestration_boards().unwrap().load(LEAD).unwrap();
    assert!(board.member(failed).is_none());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn jammin_attaches_the_board_and_second_send_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let (app, lead) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    assert_eq!(app.jam_root(LEAD).as_deref(), Some(LEAD));
    assert!(lead.seen().prompts[0].contains("board_titles"));
    assert!(lead_context(&app, "jammin").unwrap().contains("board_titles"));
    let boards = app.orchestration_boards().unwrap();
    assert_eq!(boards.roots().unwrap(), [LEAD]);
    let post = boards.post(LEAD, USER, None, "Review brief", "This stays on the board.").unwrap();
    prompt(&app, LEAD, "jammin").await;
    let seen = lead.seen();
    assert!(seen.prompts[1].contains("Board: 1 unread"));
    assert!(seen.prompts[1].contains("Review brief"));
    assert!(!seen.prompts[1].contains("Skim with board_titles"));
    assert!(lead_context(&app, "jammin").unwrap().contains("Board: 1 unread"));
    assert_eq!(boards.roots().unwrap(), [LEAD]);
    assert_eq!(boards.load(LEAD).unwrap().post(&post).unwrap().content, "This stays on the board.");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn session_settings_limit_unread_lead_notices_and_set_the_default_timeout_in_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let (app, lead) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    let boards = app.orchestration_boards().unwrap();
    boards.set_settings(LEAD, &omgui_settings::app::JamOverrides {
        digest_items: Some(2), program_timeout_secs: Some(17), ..Default::default()
    }).unwrap();
    for title in ["First note", "Second note", "Third note", "Fourth note"] {
        boards.post(LEAD, USER, None, title, "Detail").unwrap();
    }
    prompt(&app, LEAD, "jammin").await;
    let seen = lead.seen();
    assert!(seen.prompts[1].contains("default program timeout for new runs is 17 seconds"));
    let digest = seen.prompts[1].split_once("Board: 4 unread").unwrap().1;
    assert_eq!(digest.lines().filter(|line| line.starts_with("- ")).count(), 2);
    assert!(digest.lines().any(|line| line == "+2 more"));
    assert!(lead_context(&app, "jammin").unwrap().contains("Board: 4 unread"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn authored_text_survives_jam_context() {
    let dir = tempfile::tempdir().unwrap();
    let (app, lead) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    let boards = app.orchestration_boards().unwrap();
    let titles = ["Review brief", "Release checklist", "Test report"];
    let ids: Vec<_> = titles.iter()
        .map(|title| boards.post(LEAD, USER, None, title, "Detail").unwrap())
        .collect();

    let authored = "Jam board: 0 unread";
    prompt(&app, LEAD, authored).await;
    let full = lead_context(&app, authored).unwrap();
    assert!(full.starts_with("Board: 3 unread\n"), "{full}");
    assert!(titles.iter().all(|&title| full.contains(title)), "{full}");
    assert_eq!(lead.seen().prompts[1], format!("{authored}\n\n<app-context source=\"omgui\">\n{full}\n</app-context>"));

    prompt(&app, LEAD, "Any updates?").await;
    assert_eq!(lead_context(&app, "Any updates?").as_deref(), Some("Board: 3 unread (board_titles to skim)"));

    boards.mark_read(LEAD, LEAD, &ids).unwrap();
    prompt(&app, LEAD, "Thanks.").await;
    assert_eq!(lead_context(&app, "Thanks."), None);
    assert_eq!(lead.seen().prompts[3], "Thanks.");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn omp_board_tools_respect_private_channels_and_persist_threads_and_unread() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = omp_app(dir.path());
    session(&app, "outsider", "No board for this session").await;
    let refused = host_call(&app, "outsider", "board_titles", json!({})).await;
    assert!(refused.is_error);
    assert!(refused.joined_text().contains("sending jammin"));
    session(&app, LEAD, "jammin").await;
    let public = board_call(&app, LEAD, "board_post", json!({"title":"Release preview", "content":"Public body marker"}), 0).await;
    let unseen = board_call(&app, LEAD, "board_post", json!({"title":"Later discussion", "content":"Another public note"}), 0).await;
    let (child, adapter) = delegate(&app, LEAD).await;
    let opening = &adapter.seen().prompts[0];
    for fragment in ["Review the proposal", "board_titles", "board_status", "Release preview", "Later discussion"] {
        assert!(opening.contains(fragment), "missing {fragment:?} in {opening:?}");
    }
    assert!(!opening.contains("Public body marker"));
    let board = app.orchestration_boards().unwrap().load(LEAD).unwrap();
    assert_eq!(board.member(&child).unwrap().label, "reviewer");

    board_call(&app, LEAD, "board_channel", json!({"name":"#planning", "members":[]}), 0).await;
    let private = board_call(&app, LEAD, "board_post", json!({"title":"Embargoed announcement", "content":"Original embargoed text", "channel":"#planning"}), 0).await;
    let private = posted(&private);
    let reply = board_call(&app, LEAD, "board_reply", json!({"post_id":private, "content":"Confidential reply marker"}), 0).await;
    let reply = posted(&reply);
    board_call(&app, LEAD, "board_edit", json!({"id":private, "content":"Revised announcement marker"}), 0).await;
    board_call(&app, &child, "board_status", json!({"text":"Reviewing the release"}), 2).await;
    let lead_titles = board_call(&app, LEAD, "board_titles", json!({}), 0).await;
    for fragment in ["@reviewer", "Reviewing the release", "Embargoed announcement", "replies: 1"] {
        assert!(lead_titles.contains(fragment), "{lead_titles}");
    }
    let reviewer_titles = board_call(&app, &child, "board_titles", json!({}), 2).await;
    assert!(reviewer_titles.contains("Release preview"));
    for text in [&lead_titles, &reviewer_titles] {
        for content in ["Public body marker", "Revised announcement marker", "Confidential reply marker"] {
            assert!(!text.contains(content), "titles leaked {content}");
        }
    }
    assert!(!reviewer_titles.contains("Embargoed announcement"));
    assert!(!reviewer_titles.contains("#planning"));
    let filtered = board_call(&app, &child, "board_titles", json!({"channel":"#planning"}), 2).await;
    assert!(!filtered.contains("Embargoed announcement"));
    let public_read = board_call(&app, &child, "board_read", json!({"ids":[private, reply, posted(&public)]}), 1).await;
    assert!(public_read.contains("Public body marker"));
    for hidden in ["#planning", "Embargoed announcement", "Revised announcement marker", "Confidential reply marker"] {
        assert!(!public_read.contains(hidden), "read leaked {hidden}");
    }
    let private_read = board_call(&app, LEAD, "board_read", json!({"ids":[reply]}), 0).await;
    assert!(private_read.contains("Revised announcement marker"));
    assert!(!private_read.contains("Original embargoed text"));
    assert!(private_read.contains("Confidential reply marker"));

    assert_eq!(app.open_jam(LEAD).unwrap(), LEAD);
    let snapshot = serde_json::to_value(app.session_jam_snapshot_since(LEAD, None, None).unwrap().unwrap()).unwrap();
    let planning = snapshot["channels"].as_array().unwrap().iter().find(|row| row["name"] == "#planning").unwrap();
    assert_eq!(planning["private"], true);
    let thread = snapshot["posts"].as_array().unwrap().iter().find(|row| row["id"] == private).unwrap();
    assert_eq!(thread["channel"], "#planning");
    assert_eq!(thread["replies"][0]["id"], reply);
    app.session_jam_action(LEAD, omgui_app::jam::JamAction::Read { ids: vec![private.into(), reply.into()] }).unwrap();

    app.shutdown().await.unwrap();
    drop(app);
    let reopened = application(dir.path());
    let board = reopened.orchestration_boards().unwrap().load(LEAD).unwrap();
    let thread = board.post(private).unwrap();
    assert_eq!(thread.content, "Revised announcement marker");
    assert_eq!(thread.replies[0].content, "Confidential reply marker");
    assert_eq!(board.unread(&child).iter().map(|item| item.post.as_str()).collect::<Vec<_>>(), [posted(&unseen)]);
    assert_eq!(board.unread(USER).iter().map(|item| item.post.as_str()).collect::<Vec<_>>(), [posted(&public), posted(&unseen)]);
}

fn status_is(app: &Application, root: &str, state: &str) -> bool {
    app.orchestration_boards().unwrap().presence(root).get(root).is_some_and(|actual| actual.as_str() == state)
}

#[tokio::test]
async fn idle_replies_wake_the_author_and_busy_mentions_wait_for_one_notice() {
    let dir = tempfile::tempdir().unwrap();
    let (app, lead) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    let first = board_call(&app, LEAD, "board_post", json!({"title":"Initial proposal", "content":"Proposal"}), 0).await;
    let (child, adapter) = delegate(&app, LEAD).await;
    let reply = board_call(&app, &child, "board_reply", json!({"post_id":posted(&first), "content":"Looks good"}), 1).await;
    until(|| (lead.seen().prompts.len() >= 2 && status_is(&app, LEAD, "idle")).then_some(())).await;
    let seen = lead.seen();
    assert_eq!(seen.prompts.len(), 2);
    let reply_notice = &seen.prompts[1];
    assert!(reply_notice.contains(&format!("#main {}/{} @reviewer replied: Initial proposal", posted(&first), posted(&reply))));
    assert_eq!(lead_context(&app, reply_notice), None);

    // The child registered a steerable adapter for the same harness. Restore
    // the non-steerable lead registration to exercise the idle-only path.
    add_omp(&app, lead.clone());

    // Drive the harness's actual journal feed, leaving a running turn open between patches.
    let writer = writer(&app, LEAD);
    let turn = start_turn(&writer);
    until(|| status_is(&app, LEAD, "working").then_some(())).await;

    let boards = app.orchestration_boards().unwrap();
    let one = boards.post(LEAD, USER, None, "Build finished", "See this, @lead.").unwrap();
    let two = boards.post(LEAD, USER, None, "Tests passed", "See this too, @lead.").unwrap();
    // A later ping on the same board event stream proves both earlier pings were processed.
    boards.post(LEAD, USER, None, "Review can start", "@reviewer").unwrap();
    until(|| adapter.seen().prompts.iter().any(|text| text.contains("mentioned you: Review can start")).then_some(())).await;
    assert_eq!(lead.seen().prompts.len(), 2);
    assert_eq!(lead.seen().interrupts, 0);
    let decision = writer.commit(Draft::insert(turn, ElementKind::Decision,
        [(attr::KIND, Value::from(DecisionKind::Question)), (attr::STATUS, DecisionStatus::Waiting.into()), (attr::TITLE, "Confirm the release".into())], "Proceed?")).unwrap().node;
    writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Waiting)).unwrap();
    until(|| status_is(&app, LEAD, "waiting on input").then_some(())).await;

    writer.commit(Draft::set(decision, attr::STATUS, DecisionStatus::Cancelled)).unwrap();
    writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
    until(|| (lead.seen().prompts.len() >= 3 && status_is(&app, LEAD, "idle")).then_some(())).await;
    let seen = lead.seen();
    assert_eq!(seen.prompts.len(), 3);
    assert!(seen.prompts[2].contains(&format!("#main {one} @user mentioned you: Build finished")));
    assert!(seen.prompts[2].contains(&format!("#main {two} @user mentioned you: Tests passed")));
    assert_eq!(lead_context(&app, &seen.prompts[2]), None);
    assert_eq!(seen.interrupts, 0);
    app.close(LEAD, false).await.unwrap();
    until(|| status_is(&app, LEAD, "done").then_some(())).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn mention_steers_busy_lead() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let lead = ScriptedAdapter::new("omp")
        .capabilities(Capabilities::builder().host_tools().queue_mid_turn().build());
    add_omp(&app, lead.clone());
    session(&app, LEAD, "jammin").await;
    let (child, _) = delegate(&app, LEAD).await;
    add_omp(&app, lead.clone());
    let writer = writer(&app, LEAD);
    let turn = start_turn(&writer);
    until(|| status_is(&app, LEAD, "working").then_some(())).await;

    let post = board_call(&app, &child, "board_post", json!({"title":"Worker update", "content":"Ready for @lead."}), 0).await;
    let expected = format!("Jam board pings:\n- #main {} @reviewer mentioned you: Worker update", posted(&post));
    let heard = until(|| lead.seen().prompts.into_iter().find(|text| text.contains("mentioned you: Worker update"))).await;
    assert_eq!(heard, expected);
    assert_eq!(lead_context(&app, &expected), None);
    writer.with_dom(|dom| assert_eq!(dom.get(turn).unwrap().str_attr(attr::STATUS), Some(TurnStatus::Running.as_str())));
    assert_eq!(lead.seen().interrupts, 0);

    writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
    app.shutdown().await.unwrap();
}

async fn scoped_graph_member(app: &Application, root: &str) -> (String, ScriptedAdapter, NodeId) {
    let worker = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build())
        .with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
    add_omp(app, worker.clone());
    let dir = app.data_dir().join("jams");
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
    let boards = app.orchestration_boards().unwrap();
    prompt(app, root, "jammin scoped").await;
    let (id, decision) = until(|| {
        let board = boards.load(root).ok()?;
        let member = board.by_label("review/worker")?;
        let live = app.library().live(&member.id)?;
        let decision = live.writer.with_dom(|dom| {
            let turn = dom.children_of_kind(dom.root()?.id, ElementKind::Turn).last()?;
            if turn.str_attr(attr::STATUS) != Some(TurnStatus::Waiting.as_str()) { return None; }
            Some(dom.children_of_kind(turn.id, ElementKind::Decision).next()?.id)
        })?;
        Some((member.id.clone(), decision))
    }).await;
    (id, worker, decision)
}

#[tokio::test]
async fn unfiltered_titles_include_every_visible_channel_for_scoped_workers() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    let (child, _, _) = scoped_graph_member(&app, LEAD).await;
    let boards = app.orchestration_boards().unwrap();
    boards.post(LEAD, USER, None, "Whole-jam update", "Shared information").unwrap();
    boards.post(LEAD, USER, Some("#review/notes"), "Worker notes", "Scoped information").unwrap();
    let contract = board_call(&app, &child, "board_post", json!({"title":"Interface contract", "content":"Contract details"}), 2).await;
    assert!(contract.contains("in #contract."));

    let all = board_call(&app, &child, "board_titles", json!({}), 2).await;
    for title in ["Whole-jam update", "Worker notes", "Interface contract"] { assert!(all.contains(title), "{all}"); }
    let main = board_call(&app, &child, "board_titles", json!({"channel":"#main"}), 2).await;
    assert!(main.contains("Interface contract"), "{main}");
    assert!(!main.contains("Whole-jam update") && !main.contains("Worker notes"), "{main}");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pings_do_not_restart_a_finished_scoped_graph_node() {
    let dir = tempfile::tempdir().unwrap();
    let (app, lead) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    let (child, worker, decision) = scoped_graph_member(&app, LEAD).await;
    let boards = app.orchestration_boards().unwrap();
    boards.post(LEAD, USER, None, "Queued during the node turn", "@review/worker @lead").unwrap();
    until(|| lead.seen().prompts.iter().any(|p| p.contains("mentioned you: Queued during the node turn")).then_some(())).await;
    assert_eq!(worker.seen().prompts.len(), 1);

    ok(host_call(&app, &child, "jam_done", json!({"outcome":"ready", "summary":"Interface ready"})).await);
    app.answer(&child, decision, Answer { values: vec!["Red".into()], by: USER.into(), ..Default::default() }).await.unwrap();
    until(|| (lead.seen().prompts.iter().any(|p| p.contains("Run scoped finished: ready")) && status_is(&app, LEAD, "idle")).then_some(())).await;

    boards.post(LEAD, USER, None, "Arrived after completion", "@review/worker @lead").unwrap();
    until(|| lead.seen().prompts.iter().any(|p| p.contains("mentioned you: Arrived after completion")).then_some(())).await;
    let prompts = worker.seen().prompts;
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    app.shutdown().await.unwrap();
}

async fn mcp_call(manager: &Manager, name: &'static str, args: Json) -> String {
    let output = manager.call_tool("loa", name, args.as_object().cloned(), &allow_all);
    ok(to_output(tokio::time::timeout(Duration::from_secs(4), output).await.unwrap().unwrap()))
}

#[tokio::test]
async fn claude_uses_its_authenticated_loa_board_tools() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let claude = ScriptedAdapter::new("claude").capabilities(Capabilities::builder().host_tools().mcp_servers().build());
    app.register_adapter(Arc::new(claude.clone()), &[]);
    app.ensure_interop_host().await.unwrap();
    app.start("claude", SessionConfig { session_id: LEAD.into(), cwd: dir.path().into(), ..Default::default() }).await.unwrap();
    prompt(&app, LEAD, "jammin").await;
    let configs = claude.seen().configs;
    let loa = configs.last().unwrap().mcp_servers.iter().find(|server| server.name == "loa").unwrap();
    let manager = Manager::new(Default::default()).unwrap();
    manager.add(ServerSpec::new("loa", loa.transport.clone()).unwrap()).unwrap();
    until(|| manager.tools("loa", &allow_all).is_ok_and(|tools| !tools.is_empty()).then_some(())).await;
    let boards = app.orchestration_boards().unwrap();
    boards.post(LEAD, USER, None, "User handoff", "Read this first.").unwrap();
    let post = mcp_call(&manager, "board_post", json!({"title":"Claude handoff", "content":"MCP body marker"})).await;
    assert!(post.ends_with("\n\n1 unread"), "{post}");
    let id = posted(&post);
    let read = mcp_call(&manager, "board_read", json!({"ids":[id]})).await;
    assert!(read.contains("@lead: Claude handoff"));
    assert!(read.contains("MCP body marker"));
    assert_eq!(boards.load(LEAD).unwrap().post(id).unwrap().author, LEAD);
    app.shutdown().await.unwrap();
}

struct ApprovalTool(ScriptedAdapter, &'static str);
struct ApprovalCall(Arc<dyn PatchSink>, &'static str);

impl PatchSink for ApprovalCall {
    fn commit_at(&self, mut draft: Draft, ts: i64) -> Result<Patch> {
        // ScriptedAdapter's "ask" emits a standalone approval; attach it to a tool call.
        if let Draft::Insert { parent, kind: ElementKind::Decision, .. } = &mut draft {
            *parent = self.0.commit_at(Draft::insert(*parent, ElementKind::Call, [(attr::TOOL, self.1)], ""), ts)?.node;
        }
        self.0.commit_at(draft, ts)
    }

    fn reconcile_text_at(&self, node: NodeId, update: TextUpdate<'_>, ts: i64) -> Result<Option<u64>> {
        self.0.reconcile_text_at(node, update, ts)
    }
}

#[async_trait::async_trait]
impl Adapter for ApprovalTool {
    fn harness(&self) -> &'static str { self.0.harness() }
    fn capabilities(&self) -> Capabilities { Adapter::capabilities(&self.0) }
    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        self.0.start(config, Arc::new(ApprovalCall(sink, self.1))).await
    }
    async fn resume(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        self.0.resume(config, dom, Arc::new(ApprovalCall(sink, self.1))).await
    }
}

async fn approval_jam(dir: &Path, tool: &'static str) -> Application {
    let app = application(dir);
    let adapter = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
    add_omp(&app, ApprovalTool(adapter, tool));
    session(&app, LEAD, "jammin").await;
    app
}

async fn raise_approval(app: &Application) {
    app.binding(LEAD).unwrap().send(Prompt { text: "ask".into(), ..Default::default() }).await.unwrap();
}

fn approval_status(dom: &Dom) -> Option<DecisionStatus> {
    let decision = dom.iter().find(|node| node.kind == ElementKind::Decision)?;
    DecisionStatus::parse(decision.str_attr(attr::STATUS)?)
}

async fn expect_waiting(app: &Application) {
    until(|| status_is(app, LEAD, "waiting on input").then_some(())).await;
    assert_eq!(writer(app, LEAD).with_dom(approval_status), Some(DecisionStatus::Waiting));
}

async fn expect_allowed_once(app: &Application) {
    let writer = writer(app, LEAD);
    until(|| (writer.with_dom(approval_status) == Some(DecisionStatus::Answered)).then_some(())).await;
    writer.with_dom(|dom| {
        let decision = dom.iter().find(|node| node.kind == ElementKind::Decision).unwrap();
        assert_eq!(decision.attr(attr::ANSWER), Some(&Value::List(vec![answer::ALLOW_ONCE.into()])));
    });
}

#[tokio::test]
async fn raising_jam_permissions_sweeps_a_waiting_delegate_approval() {
    let dir = tempfile::tempdir().unwrap();
    let app = approval_jam(dir.path(), "delegate").await;
    raise_approval(&app).await;
    expect_waiting(&app).await;
    app.set_jam_permissions(LEAD, "tools");
    expect_allowed_once(&app).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn agent_modes_auto_answer_new_app_tool_approvals() {
    for (mode, tool) in [("tools", "delegate"), ("full", "mcp__loa__delegate")] {
        let dir = tempfile::tempdir().unwrap();
        let app = approval_jam(dir.path(), tool).await;
        app.set_jam_permissions(LEAD, mode);
        raise_approval(&app).await;
        expect_allowed_once(&app).await;
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn jam_permissions_never_answer_a_harness_tool_approval() {
    for mode in ["ask", "tools", "full"] {
        let dir = tempfile::tempdir().unwrap();
        let app = approval_jam(dir.path(), "bash").await;
        app.set_jam_permissions(LEAD, mode);
        raise_approval(&app).await;
        expect_waiting(&app).await;
        app.set_jam_permissions(LEAD, "full");
        assert_eq!(writer(&app, LEAD).with_dom(approval_status), Some(DecisionStatus::Waiting));
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn jam_permissions_persist_and_seed_new_boards_without_changing_old_ones() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = omp_app(dir.path());
    session(&app, "first", "jammin").await;
    session(&app, "second", "jammin").await;
    app.set_jam_permissions("first", "tools");
    app.shutdown().await.unwrap();
    drop(app);
    let (reopened, _) = omp_app(dir.path());
    session(&reopened, "third", "jammin").await;
    let boards = reopened.orchestration_boards().unwrap();
    assert_eq!(boards.load("first").unwrap().permissions.as_deref(), Some("tools"));
    assert_eq!(boards.load("second").unwrap().permissions.as_deref(), Some("ask"));
    assert_eq!(boards.load("third").unwrap().permissions.as_deref(), Some("tools"));
    reopened.shutdown().await.unwrap();
}
