use std::{path::Path, sync::Arc, time::Duration};

use omgui_bus_api::NodeKey;
use omgui_settings::app::SessionHook;
use omgui_app::Application;
use omgui_bus::SessionWriter;
use omgui_base_api::delegation::AccessLevel;
use omgui_tools_api::{CallCtx, ToolOutput};
use omgui_harness_runtime::{Adapter, HarnessSession, SessionConfig};
use omgui_harness_api::{Availability, Capabilities, Prompt};
use omgui_core_api::{CallStatus, DecisionStatus, Dom, Draft, ElementKind, Patch, PatchSink, TextUpdate, TurnStatus, Value, attr};
use omgui_core_api::NodeId;
use omgui_core_api::{DecisionKind, answer};
use omgui_harness::testing::ScriptedAdapter;
use omgui_jam::{USER, board::Boards};
use omgui_mcp::{Manager, ServerSpec, allow_all, to_output};
use omgui_util_api::error::{Errc, Result, fail};
use serde_json::{Value as Json, json};

const LEAD: &str = "lead";

fn application(dir: &Path) -> Application {
    let app = Application::open_local(dir.into(), NodeKey([1; 32]), "test-node".into()).unwrap();
    app.config().edit(|config| {
        for harness in ["omp", "claude"] {
            config.set_session_hook(harness, SessionHook::Advisor, false);
        }
    }).unwrap();
    crate::install_extensions(&app).unwrap();
    app
}

async fn until<T>(mut condition: impl FnMut() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            if let Some(value) = condition() { return value; }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.expect("the board action settles")
}

fn snapshot(app: &Application) -> Json {
    app.extension_action("jam", "jam".into(), "snapshot".into(), json!({"session":LEAD}), false).unwrap()
}

fn post(app: &Application, title: &str, body: &str) -> String {
    app.extension_action("jam", "jam".into(), "action".into(), json!({"session":LEAD,
        "action":{"kind":"post", "channel":"#main", "title":title, "body":body}}), false).unwrap();
    let board = snapshot(app);
    let row = board["posts"].as_array().unwrap().iter().find(|row| row["title"] == title).unwrap();
    row["id"].as_str().unwrap().into()
}

fn permissions(app: &Application, session: &str, mode: &str) {
    app.extension_action("jam", "jam".into(), "jamLibrary".into(), json!({"session":session,
        "request":{"kind":"permissions", "mode":mode}}), true).unwrap();
}

fn boards(app: &Application) -> Boards {
    Boards::open(app.data_dir().join("extensions/jam/boards")).unwrap()
}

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
    app.start("omp", SessionConfig { session_id: id.into(), cwd: app.data_dir().into(),
        approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
    prompt(app, id, text).await;
}

async fn host_call(app: &Application, session: &str, name: &str, args: Json) -> ToolOutput {
    let delegated = app.snapshot(session).unwrap().root().unwrap().attr(attr::DELEGATED_ACCESS).is_some();
    let tools = if delegated { app.delegated_interop_tools("omp") } else { app.session_interop_tools("omp") };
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
        omgui_harness_runtime::insert_root(&omgui_core_api::writer::DomWriter::new(&*sink), self.harness(), &config)?;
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
    let reopened = Application::open_local(dir.path().into(), NodeKey([1; 32]), "test-node".into()).unwrap();
    assert!(!reopened.list().unwrap().iter().any(|row| row.id == failed));
    let board = boards(&app).load(LEAD).unwrap();
    assert!(board.member(failed).is_none());
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn jammin_attaches_the_board_and_second_send_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let (app, lead) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    assert_eq!(snapshot(&app)["root"], LEAD);
    assert!(lead.seen().prompts[0].contains("board_titles"));
    assert!(lead_context(&app, "jammin").unwrap().contains("board_titles"));
    assert_eq!(boards(&app).roots().unwrap(), [LEAD]);
    let post = post(&app, "Review brief", "This stays on the board.");
    prompt(&app, LEAD, "jammin").await;
    let seen = lead.seen();
    assert!(seen.prompts[1].contains("Board: 1 unread"));
    assert!(seen.prompts[1].contains("Review brief"));
    assert!(!seen.prompts[1].contains("Skim with board_titles"));
    assert!(lead_context(&app, "jammin").unwrap().contains("Board: 1 unread"));
    assert_eq!(boards(&app).roots().unwrap(), [LEAD]);
    assert_eq!(boards(&app).load(LEAD).unwrap().post(&post).unwrap().content, "This stays on the board.");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn authored_text_survives_jam_context() {
    let dir = tempfile::tempdir().unwrap();
    let (app, lead) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    let titles = ["Review brief", "Release checklist", "Test report"];
    let ids: Vec<_> = titles.iter()
        .map(|title| post(&app, title, "Detail"))
        .collect();

    let authored = "Jam board: 0 unread";
    prompt(&app, LEAD, authored).await;
    let full = lead_context(&app, authored).unwrap();
    assert!(full.starts_with("Board: 3 unread\n"), "{full}");
    assert!(titles.iter().all(|&title| full.contains(title)), "{full}");
    assert_eq!(lead.seen().prompts[1], format!("{authored}\n\n<app-context source=\"omgui\">\n{full}\n</app-context>"));

    prompt(&app, LEAD, "Any updates?").await;
    assert_eq!(lead_context(&app, "Any updates?").as_deref(), Some("Board: 3 unread (board_titles to skim)"));

    board_call(&app, LEAD, "board_read", json!({"ids":ids}), 0).await;
    prompt(&app, LEAD, "Thanks.").await;
    assert_eq!(lead_context(&app, "Thanks."), None);
    assert_eq!(lead.seen().prompts[3], "Thanks.");
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn delegate_receives_the_task_and_public_titles_but_not_post_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _) = omp_app(dir.path());
    session(&app, LEAD, "jammin").await;
    board_call(&app, LEAD, "board_post", json!({"title":"Release preview", "content":"Public body marker"}), 0).await;
    board_call(&app, LEAD, "board_post", json!({"title":"Later discussion", "content":"Another public note"}), 0).await;
    let (child, adapter) = delegate(&app, LEAD).await;
    let opening = &adapter.seen().prompts[0];
    for fragment in ["Review the proposal", "board_titles", "board_status", "Release preview", "Later discussion"] {
        assert!(opening.contains(fragment), "missing {fragment:?} in {opening:?}");
    }
    assert!(!opening.contains("Public body marker"));
    let board = boards(&app).load(LEAD).unwrap();
    assert_eq!(board.member(&child).unwrap().label, "reviewer");
    app.shutdown().await.unwrap();
}

fn status_is(app: &Application, root: &str, state: &str) -> bool {
    snapshot(app)["members"].as_array().unwrap().iter().any(|m| m["id"] == root && m["state"] == state)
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

    add_omp(&app, lead.clone());

    let writer = writer(&app, LEAD);
    let turn = start_turn(&writer);
    until(|| status_is(&app, LEAD, "working").then_some(())).await;

    let one = post(&app, "Build finished", "See this, @lead.");
    let two = post(&app, "Tests passed", "See this too, @lead.");
    post(&app, "Review can start", "@reviewer");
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
    post(&app, "User handoff", "Read this first.");
    let post = mcp_call(&manager, "board_post", json!({"title":"Claude handoff", "content":"MCP body marker"})).await;
    assert!(post.ends_with("\n\n1 unread"), "{post}");
    let id = posted(&post);
    let read = mcp_call(&manager, "board_read", json!({"ids":[id]})).await;
    assert!(read.contains("@lead: Claude handoff"));
    assert!(read.contains("MCP body marker"));
    assert_eq!(boards(&app).load(LEAD).unwrap().post(id).unwrap().author, LEAD);
    app.shutdown().await.unwrap();
}

struct ApprovalTool(ScriptedAdapter, &'static str);
struct ApprovalCall(Arc<dyn PatchSink>, &'static str);

impl PatchSink for ApprovalCall {
    fn commit(&self, draft: Draft) -> Result<Patch> {
        self.commit_at(draft, omgui_util_api::time::now_ms())
    }

    fn commit_at(&self, mut draft: Draft, ts: i64) -> Result<Patch> {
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
    permissions(&app, LEAD, "tools");
    expect_allowed_once(&app).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn agent_modes_auto_answer_new_app_tool_approvals() {
    for (mode, tool) in [("tools", "delegate"), ("full", "mcp__loa__delegate")] {
        let dir = tempfile::tempdir().unwrap();
        let app = approval_jam(dir.path(), tool).await;
        permissions(&app, LEAD, mode);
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
        permissions(&app, LEAD, mode);
        raise_approval(&app).await;
        expect_waiting(&app).await;
        permissions(&app, LEAD, "full");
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
    permissions(&app, "first", "tools");
    app.shutdown().await.unwrap();
    drop(app);
    let (reopened, _) = omp_app(dir.path());
    session(&reopened, "third", "jammin").await;
    let boards = boards(&reopened);
    assert_eq!(boards.load("first").unwrap().permissions.as_deref(), Some("tools"));
    assert_eq!(boards.load("second").unwrap().permissions.as_deref(), Some("ask"));
    assert_eq!(boards.load("third").unwrap().permissions.as_deref(), Some("tools"));
    reopened.shutdown().await.unwrap();
}
