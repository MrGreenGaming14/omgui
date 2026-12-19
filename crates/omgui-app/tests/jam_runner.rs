mod common;

use omgui_core::DomEdit;
use std::{fs, path::{Path, PathBuf}, sync::Arc};

use common::{application, start, until};
use omgui_app::{Application, delegation::OrchestrationEvent};
use omgui_harness_api::workspace::AppEvent;
use omgui_bus::{JournalOptions, Store};
use omgui_base_api::delegation::AccessLevel;
use omgui_tools_api::{CallCtx, ToolOutput};
use omgui_harness_runtime::Adapter;
use omgui_harness_api::{Answer, Capabilities, Prompt};
use omgui_core_api::{DecisionStatus, Draft, ElementKind, PatchSink, TurnStatus, attr};
use omgui_core_api::NodeId;
use omgui_core_api::DecisionKind;
use omgui_harness::testing::ScriptedAdapter;
use omgui_jam::{USER, board::Boards, graph, run::{Control, FaultKind, NodeState, Resolution, Run, RunStatus, RunStore}};
use omgui_settings_api::JamOverrides;
use serde_json::{Value, json};

struct Jam {
    app: Application,
    harness: ScriptedAdapter,
    dir: tempfile::TempDir,
}

impl Jam {
    async fn new(leads: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let app = open(dir.path());
        let harness = ScriptedAdapter::new("omp").capabilities(Capabilities::builder().host_tools().build());
        app.register_adapter(Arc::new(harness.clone()), &["always-ask"]);
        for root in leads { start(&app, dir.path(), root).await; }
        let harness = harness.with_delegation_access(&[AccessLevel::ReadOnly]).with_question();
        register_worker(&app, &harness);
        Self { app, harness, dir }
    }

    async fn restart(&mut self) {
        self.app.shutdown().await.unwrap();
        self.app = open(self.dir.path());
        register_worker(&self.app, &self.harness);
        self.app.start_orchestration();
    }

    async fn prompt(&self, root: &str, text: &str) {
        self.app.send(root, Prompt { text: text.into(), by: USER.into(), ..Default::default() }).await.unwrap();
    }

    fn project_file(&self, name: &str, text: &str) -> PathBuf {
        fixture(name.split('/').fold(self.dir.path().join(".omp"), |path, part| path.join(part)), text)
    }

    fn boards(&self) -> Boards { self.app.orchestration_boards().unwrap() }

    fn record(&self, root: &str) -> Run {
        let board = self.boards().load(root).unwrap();
        self.app.jam_run(root, &board.runs.last().unwrap().id).unwrap()
    }

    fn node_session(&self, root: &str, label: &str) -> Option<String> {
        Some(self.boards().load(root).ok()?.by_label(label)?.id.clone())
    }

    async fn wait_node(&self, root: &str, label: &str) -> String {
        until(|| {
            let id = self.node_session(root, label)?;
            decision(&self.app, &id, 1)?;
            Some(id)
        }).await
    }

    async fn result(&self, root: &str, text: &str) {
        let boards = self.boards();
        until(|| boards.load(root).ok()?.posts.iter().any(|post| post.content.starts_with(text)).then_some(())).await;
    }
}

fn open(dir: &Path) -> Application {
    let app = application(&dir.join("data"));
    let boards = Boards::open(app.data_dir().join("boards")).unwrap();
    app.use_orchestration_boards(boards, dir.join("home"));
    app
}

fn register_worker(app: &Application, harness: &ScriptedAdapter) {
    let adapter: Arc<dyn Adapter> = Arc::new(harness.clone());
    app.register_adapter(adapter.clone(), &["always-ask"]);
    app.set_delegation_target(&adapter, "omp", true, Some(app.data_dir().join("no-omp")));
}

fn fixture(file: PathBuf, text: &str) -> PathBuf {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, text).unwrap();
    file
}

fn decision(app: &Application, child: &str, turns: usize) -> Option<NodeId> {
    let dom = app.snapshot(child).ok()?;
    let turn = dom.children_of_kind(dom.root()?.id, ElementKind::Turn).nth(turns - 1)?;
    if turn.str_attr(attr::STATUS) != Some(TurnStatus::Waiting.as_str()) { return None; }
    let decision = dom.children_of_kind(turn.id, ElementKind::Decision).next()?.id;
    Some(decision)
}

async fn tool(app: &Application, child: &str, name: &str, args: Value) -> ToolOutput {
    let spec = app.interop_tools().into_iter().find(|tool| tool.name == name).unwrap();
    let caller = CallCtx { session_id: child.into(), ..Default::default() };
    (spec.run)(caller, args).await.unwrap()
}

async fn done(app: &Application, child: &str, outcome: &str, summary: &str, items: &[&str]) {
    let result = tool(app, child, "jam_done", json!({ "outcome": outcome, "summary": summary, "items": items })).await;
    assert!(!result.is_error, "{}", result.joined_text());
}

async fn end(app: &Application, child: &str, turns: usize) {
    let question = decision(app, child, turns).expect("an open scripted question");
    app.answer(child, question, Answer { values: vec!["Red".into()], by: USER.into(), reason: None }).await.unwrap();
}

async fn finish(app: &Application, child: &str, outcome: &str, summary: &str, items: &[&str]) {
    done(app, child, outcome, summary, items).await;
    end(app, child, 1).await;
}

const ROOT: &str = "lead";

const INCIDENT_GRAPH: &str = "[[node]]\nid = 'worker'\nprompt = 'Check the result.'\noutcomes = ['pass']\n";

fn waiting_incident_card(app: &Application, request: &str) -> Option<NodeId> {
    let dom = app.snapshot(ROOT).ok()?;
    let mut waiting = dom.iter().filter(|node| node.kind == ElementKind::Decision
        && node.str_attr(attr::STATUS) == Some(DecisionStatus::Waiting.as_str())
        && node.str_attr(attr::REQUEST_ID).is_some_and(|id| id.starts_with("jam-incident:")));
    let card = waiting.next()?;
    assert!(waiting.next().is_none(), "only one incident is open");
    assert_eq!(card.str_attr(attr::KIND), Some(DecisionKind::Question.into()));
    assert_eq!(card.str_attr(attr::REQUEST_ID), Some(request));
    Some(card.id)
}

async fn close_incident_worker(test: &Jam, worker: &str, id: u32) -> (String, NodeId) {
    let run = test.record(ROOT).id;
    let request = format!("jam-incident:{run}:{id}");
    test.app.close(worker, false).await.unwrap();
    let card = until(|| waiting_incident_card(&test.app, &request)).await;
    (run, card)
}

#[tokio::test]
async fn dead_worker_raises_an_incident() {
    let test = Jam::new(&[ROOT]).await;
    test.project_file("jams/incident.toml", INCIDENT_GRAPH);
    test.prompt(ROOT, "jammin incident").await;
    let worker = test.wait_node(ROOT, "worker").await;
    let (id, card) = close_incident_worker(&test, &worker, 1).await;
    let run = test.record(ROOT);
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert_eq!(run.incidents[0].kind, FaultKind::Exited);
    assert_eq!(run.incidents[0].session.as_deref(), Some(worker.as_str()));
    assert_eq!(test.boards().load(ROOT).unwrap().live_run().unwrap().status, "running");

    let wake = format!("Jam incident {id}#1:");
    until(|| test.harness.seen().prompts.iter().any(|prompt| prompt.starts_with(&wake)).then_some(())).await;
    until(|| {
        let dom = test.app.snapshot(ROOT).ok()?;
        dom.iter().any(|node| node.is_user_message() && node.text.starts_with(&wake)
            && node.str_attr(attr::BY) == Some("jam")).then_some(())
    }).await;

    for labels in [&["something else"][..], &[], &["Retry", "Skip as pass"], &["Skip as failed"]] {
        let answer = Answer { values: labels.iter().map(|label| (*label).to_owned()).collect(), by: USER.into(), ..Default::default() };
        let error = test.app.answer(ROOT, card, answer).await.unwrap_err();
        assert!(error.to_string().contains("Choose one of the incident options"), "{error}");
        assert_eq!(waiting_incident_card(&test.app, &format!("jam-incident:{id}:1")), Some(card));
        assert!(test.record(ROOT).incidents[0].resolution.is_none());
    }

    test.app.answer(ROOT, card, Answer { values: vec!["Retry".into()], by: USER.into(), ..Default::default() }).await.unwrap();
    let retried = until(|| {
        let run = test.record(ROOT);
        let session = run.nodes[0].session.as_deref()?;
        (session != worker && decision(&test.app, session, 1).is_some()).then(|| session.to_owned())
    }).await;
    let run = test.record(ROOT);
    assert!(matches!(&run.incidents[0].resolution, Some(Resolution::Retried { by, .. }) if by == USER));
    assert_eq!(run.nodes[0].visits.last().map(|visit| visit.n), Some(2));

    let (_, second) = close_incident_worker(&test, &retried, 2).await;
    assert_ne!(second, card);
    test.app.answer(ROOT, second, Answer { values: vec!["Skip as pass".into()], by: USER.into(), ..Default::default() }).await.unwrap();
    let run = test.record(ROOT);
    assert_eq!(run.status, RunStatus::Finished { outcome: Some("pass".into()) });
    assert!(matches!(&run.incidents[1].resolution, Some(Resolution::Skipped { by, outcome, .. }) if by == USER && outcome == "pass"));
    assert!(waiting_incident_card(&test.app, &format!("jam-incident:{id}:2")).is_none());
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn incident_card_survives_restart() {
    let mut test = Jam::new(&[ROOT]).await;
    test.project_file("jams/incident.toml", INCIDENT_GRAPH);
    test.prompt(ROOT, "jammin incident").await;
    let worker = test.wait_node(ROOT, "worker").await;
    let (id, _) = close_incident_worker(&test, &worker, 1).await;
    let request = format!("jam-incident:{id}:1");
    let wake = format!("Jam incident {id}#1:");
    let wake_count = |test: &Jam| test.harness.seen().prompts.iter().filter(|prompt| prompt.starts_with(&wake)).count();
    until(|| (wake_count(&test) == 1).then_some(())).await;

    test.restart().await;
    test.app.resume(ROOT, Default::default()).await.unwrap();
    until(|| (wake_count(&test) >= 2).then_some(())).await;
    let card = until(|| waiting_incident_card(&test.app, &request)).await;
    let run = test.record(ROOT);
    assert_eq!(run.id, id);
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert_eq!(run.nodes[0].visits.len(), 1);
    assert_eq!(run.incidents.len(), 1);
    assert!(run.incidents[0].resolution.is_none());

    test.app.answer(ROOT, card, Answer { values: vec!["Skip as pass".into()], by: USER.into(), ..Default::default() }).await.unwrap();
    assert_eq!(test.record(ROOT).status, RunStatus::Finished { outcome: Some("pass".into()) });
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn invocation_starts_a_read_only_child_with_the_agent_and_board_prompt() {
    let test = Jam::new(&[ROOT]).await;
    test.project_file("agents/planner.md", "---\nname: planner\ndescription: Plans verification\nmodel: [test/planner, test/fallback]\nthinkingLevel: medium\n---\nDraft the verification checklist.");
    test.project_file("jams/check.toml", r#"
args = { block = 'required' }
[[node]]
id = 'plan'
agent = 'planner'
prompt = 'Plan checks for {{args.block}}.'
outcomes = ['ready', 'blocked']
"#);
    test.prompt(ROOT, "jammin").await;
    let boards = test.boards();
    boards.set_settings(ROOT, &JamOverrides {
        first_prompt_titles: Some(1), model: Some("test/jam".into()), effort: Some("high".into()), ..Default::default()
    }).unwrap();
    boards.post(ROOT, USER, None, "Earlier check", "Old checklist").unwrap();
    boards.post(ROOT, USER, None, "Acceptance notes", "Private details not in the opening prompt").unwrap();
    test.prompt(ROOT, "jammin check block=uart").await;
    let child = test.wait_node(ROOT, "plan").await;
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == child).unwrap();
    assert_eq!(config.delegated_access, Some(AccessLevel::ReadOnly));
    assert_eq!(config.model.as_deref(), Some("test/planner"));
    assert_eq!(config.effort.as_deref(), Some("medium"));
    let run = test.record(ROOT);
    assert_eq!(run.agent_models["planner"], "test/planner");
    assert_eq!(run.agent_efforts["planner"], "medium");
    assert_eq!(run.nodes[0].model.as_deref(), Some("test/planner"));
    assert_eq!(run.nodes[0].effort.as_deref(), Some("medium"));
    assert!(config.host_tools.iter().any(|tool| tool.name == "jam_done" && tool.read_only));
    let prompt = seen.prompts.iter().find(|prompt| prompt.starts_with("Draft the verification checklist.")).unwrap();
    assert!(prompt.contains("Plan checks for uart."));
    assert!(prompt.contains("jam_done with outcome one of [ready, blocked]"));
    assert!(prompt.contains("Skim with board_titles"));
    assert!(prompt.contains("Acceptance notes"));
    assert!(!prompt.contains("Earlier check"));
    assert!(!prompt.contains("Private details not in the opening prompt"));

    let dom = test.app.snapshot(ROOT).unwrap();
    let job = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Job)
        .find(|job| job.str_attr(attr::SESSION) == Some(child.as_str())).unwrap();
    assert_eq!(job.str_attr(attr::KIND), Some("subagent"));
    assert_eq!(job.str_attr(attr::HARNESS), Some("omp"));
    assert_eq!(job.str_attr(attr::TITLE), Some("plan"));
    let child_dom = test.app.snapshot(&child).unwrap();
    let session = child_dom.root().unwrap();
    assert_eq!(session.str_attr(attr::PARENT_SESSION), Some(ROOT));
    assert_eq!(session.int_attr(attr::PARENT_CALL), i64::try_from(job.id.0).ok());
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn node_model_role_and_effort_override_agent_defaults() {
    let test = Jam::new(&[ROOT]).await;
    test.project_file("agents/reviewer.md", "---\nname: reviewer\ndescription: Checks work\nmodel: test/fallback\nthinkingLevel: low\n---\nReview the change.");
    test.project_file("config.yml", "modelRoles:\n  local-check: test/fallback\n");
    test.project_file("jams/check.toml", r#"
[[node]]
id = 'review'
agent = 'reviewer'
prompt = 'Look for regressions.'
model = '@slow'
effort = 'high'
outcomes = ['ready']

[[node]]
id = 'verify'
after = ['review']
prompt = 'Verify the review.'
model = '@local-check:medium'
outcomes = ['ready']
"#);
    test.prompt(ROOT, "jammin check").await;
    let child = test.wait_node(ROOT, "review").await;
    let seen = test.harness.seen();
    let config = seen.configs.iter().find(|config| config.session_id == child).unwrap();
    assert_eq!(config.model.as_deref(), Some("@slow"));
    assert_eq!(config.effort.as_deref(), Some("high"));
    let run = test.record(ROOT);
    assert_eq!(run.nodes[0].model.as_deref(), Some("@slow"));
    assert_eq!(run.nodes[0].effort.as_deref(), Some("high"));
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_graphs_report_the_source_line_without_starting_a_child() {
    for (body, line, error) in [
        ("[[edge]]\nfrom = 'a'\non = 'ok'\nto = 'missing'\n", 8, "unknown node \"missing\""),
        ("[[edge]]\nfrom = 'a'\non = 'ok'\nto = 'a'\n", 5, "requires max_visits"),
        ("model = '@unknown-jam-role'\n", 5, "unknown model role @unknown-jam-role"),
    ] {
        let test = Jam::new(&[ROOT]).await;
        let graph = format!("[[node]]\nid = 'a'\nprompt = 'Start'\noutcomes = ['ok']\n{body}");
        let file = test.project_file("jams/invalid.toml", &graph);
        let mut events = test.app.subscribe_orchestration();
        test.prompt(ROOT, "jammin invalid").await;
        let notice = until(|| {
            while let Ok(event) = events.try_recv() {
                if let OrchestrationEvent::Notice(text) = event && text.contains(error) { return Some(text); }
            }
            None
        }).await;
        let (source, _) = notice.split_once(&format!(":{line}:")).expect(&notice);
        assert_eq!(fs::canonicalize(source).unwrap(), file.canonicalize().unwrap());
        assert!(test.boards().load(ROOT).unwrap().runs.is_empty());
        assert_eq!(test.harness.seen().configs.len(), 1, "only the root session was started");
        test.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn outcome_edges_wait_for_the_turn_to_end_and_choose_only_one_branch() {
    for (outcome, branch, other) in [("ready", "build", "review"), ("blocked", "review", "build")] {
        let test = Jam::new(&[ROOT]).await;
        fixture(test.app.data_dir().join("jams/branch.toml"), r#"
[[node]]
id = 'choose'
prompt = 'Choose a route.'
outcomes = ['ready', 'blocked']
[[node]]
id = 'build'
prompt = 'Build it.'
outcomes = ['complete']
[[node]]
id = 'review'
prompt = 'Review the blockage.'
outcomes = ['complete']
[[edge]]
from = 'choose'
on = 'ready'
to = 'build'
[[edge]]
from = 'choose'
on = 'blocked'
to = 'review'
"#);
        test.prompt(ROOT, "jammin branch").await;
        let choose = test.wait_node(ROOT, "choose").await;
        done(&test.app, &choose, outcome, "Selected a route", &[]).await;
        assert!(test.node_session(ROOT, branch).is_none(), "jam_done alone must not start the edge target");
        end(&test.app, &choose, 1).await;
        let next = test.wait_node(ROOT, branch).await;
        finish(&test.app, &next, "complete", "Finished the chosen route", &[]).await;
        test.result(ROOT, "Run branch finished: complete").await;
        assert!(test.node_session(ROOT, other).is_none());
        test.app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn fanout_respects_concurrency_joins_and_loop_limits() {
    let test = Jam::new(&[ROOT]).await;
    test.project_file("jams/work.toml", r#"
concurrency = 2
[[node]]
id = 'plan'
prompt = 'Identify work items.'
outcomes = ['ready']
[[node]]
id = 'watch'
prompt = 'Watch the run.'
outcomes = ['ok']
[[node]]
id = 'impl'
for_each = 'plan.items'
prompt = 'Implement {{item}}.'
outcomes = ['done']
[[node]]
id = 'review'
after = ['impl']
prompt = 'Review all work.'
outcomes = ['changes']
[[edge]]
from = 'plan'
on = 'ready'
to = 'impl'
[[edge]]
from = 'review'
on = 'changes'
to = 'impl'
max_visits = 1
"#);
    test.prompt(ROOT, "jammin work").await;
    let plan = test.wait_node(ROOT, "plan").await;
    let watch = test.wait_node(ROOT, "watch").await;
    finish(&test.app, &plan, "ready", "Two work items", &["receiver", "transmitter"]).await;
    let first = test.wait_node(ROOT, "impl[0]").await;
    assert!(test.harness.seen().prompts.iter().any(|text| text.starts_with("Implement receiver.")));
    assert!(test.node_session(ROOT, "impl[1]").is_none(), "watch and the first worker fill both slots");
    finish(&test.app, &first, "done", "Receiver done", &[]).await;
    let second = test.wait_node(ROOT, "impl[1]").await;
    assert!(test.harness.seen().prompts.iter().any(|text| text.starts_with("Implement transmitter.")));
    finish(&test.app, &watch, "ok", "Nothing else to report", &[]).await;
    until(|| test.record(ROOT).nodes.iter().any(|node| node.path == "watch" && node.state == NodeState::Done).then_some(())).await;
    assert!(test.node_session(ROOT, "review").is_none(), "the join still has an unfinished worker");
    finish(&test.app, &second, "done", "Transmitter done", &[]).await;
    let review = test.wait_node(ROOT, "review").await;
    finish(&test.app, &review, "changes", "Try another pass", &[]).await;

    let first = test.wait_node(ROOT, "impl[0]@2").await;
    let second = test.wait_node(ROOT, "impl[1]@2").await;
    finish(&test.app, &second, "done", "Transmitter revised", &[]).await;
    finish(&test.app, &first, "done", "Receiver revised", &[]).await;
    let review = test.wait_node(ROOT, "review@2").await;
    finish(&test.app, &review, "changes", "Would keep iterating", &[]).await;
    test.result(ROOT, "Run work finished: changes").await;
    let seen = test.harness.seen();
    assert_eq!(seen.prompts.iter().filter(|text| text.starts_with("Implement ")).count(), 4);
    assert_eq!(seen.prompts.iter().filter(|text| text.starts_with("Review all work.")).count(), 2);
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_node_missing_jam_done_is_prompted_once_then_raises_an_incident() {
    let test = Jam::new(&[ROOT]).await;
    test.project_file("jams/omission.toml", r#"
[[node]]
id = 'omit'
prompt = 'Report an outcome.'
outcomes = ['ok']
"#);
    test.prompt(ROOT, "jammin omission").await;
    let child = test.wait_node(ROOT, "omit").await;
    end(&test.app, &child, 1).await;
    until(|| decision(&test.app, &child, 2)).await;
    let reminders = || test.harness.seen().prompts.iter().filter(|text| text.contains("ended its turn without reporting an outcome")).count();
    assert_eq!(reminders(), 1);
    end(&test.app, &child, 2).await;
    let run = until(|| {
        let run = test.record(ROOT);
        (!run.incidents.is_empty()).then_some(run)
    }).await;
    assert_eq!(reminders(), 1);
    assert_eq!(run.status, RunStatus::Running);
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert_eq!(run.incidents[0].kind, FaultKind::NoOutcome);
    assert!(run.incidents[0].resolution.is_none());
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn graph_instances_scope_channels_and_export_outcomes_and_outputs() {
    let test = Jam::new(&[ROOT]).await;
    fixture(test.app.data_dir().join("jams/child.toml"), r#"
[interface]
args = { block = 'required' }
outcomes = ['approve']
items = 'Reviewed files'
[[node]]
id = 'impl'
channel = '#impl'
prompt = 'Implement {{args.block}}.'
outcomes = ['approve']
"#);
    test.project_file("jams/nested.toml", r#"
[[node]]
id = 'uart'
graph = 'child'
args = { block = 'uart' }
channel = '#uart-contract'
[[node]]
id = 'dma'
graph = 'child'
args = { block = 'dma' }
channel = '#dma-contract'
[[node]]
id = 'integrate'
after = ['dma']
prompt = 'Integrate {{uart.summary}} and {{dma.summary}} using {{uart.items}}.'
outcomes = ['ok']
[[edge]]
from = 'uart'
on = 'approve'
to = 'integrate'
"#);
    test.prompt(ROOT, "jammin nested").await;
    let uart = test.wait_node(ROOT, "uart/impl").await;
    let dma = test.wait_node(ROOT, "dma/impl").await;
    for (label, own, other) in [("uart", &uart, &dma), ("dma", &dma, &uart)] {
        let seen = test.harness.seen();
        let prompt = seen.prompts.iter().find(|text| text.starts_with(&format!("Implement {label}."))).unwrap();
        assert!(prompt.lines().any(|line| line.starts_with("Visible channels:") && line.contains(&format!("#{label}/impl"))));
        assert!(prompt.contains(&format!("For this node, #main is #{label}-contract.")));
        let board = test.boards().load(ROOT).unwrap();
        let member = board.member(own).unwrap();
        assert_eq!(member.node.as_deref(), Some(format!("{label}/impl").as_str()));
        assert_eq!(member.run.as_deref(), Some(board.live_run().unwrap().id.as_str()));
        let scoped = format!("#{label}/impl");
        assert_eq!(board.channels.iter().find(|channel| channel.name == scoped).unwrap().origin.as_deref(), member.node.as_deref());
        let posted = tool(&test.app, own, "board_post", json!({"title": label, "content": "Notes", "channel": scoped})).await;
        assert!(!posted.is_error, "{}", posted.joined_text());
        let hidden = tool(&test.app, other, "board_post", json!({"title": label, "content": "Notes", "channel": scoped})).await;
        assert!(hidden.is_error, "another instance cannot post in {scoped}");
        let posted = tool(&test.app, own, "board_post", json!({"title": "Contract", "content": "Interface notes"})).await;
        assert!(!posted.is_error, "{}", posted.joined_text());
        assert!(posted.joined_text().contains(&format!("in #{label}-contract.")));
    }
    finish(&test.app, &uart, "approve", "UART passed", &["uart.txt"]).await;
    finish(&test.app, &dma, "approve", "DMA passed", &[]).await;
    let parent = test.wait_node(ROOT, "integrate").await;
    assert!(test.harness.seen().prompts.iter().any(|text| text.starts_with("Integrate UART passed and DMA passed using uart.txt.")));
    finish(&test.app, &parent, "ok", "Integrated", &[]).await;
    test.result(ROOT, "Run nested finished: ok").await;
    test.app.shutdown().await.unwrap();
}

const CHAIN: &str = r#"
[[node]]
id = 'first'
prompt = 'First step.'
outcomes = ['ok']
[[node]]
id = 'next'
prompt = 'Next step.'
outcomes = ['ok']
[[edge]]
from = 'first'
on = 'ok'
to = 'next'
"#;

#[tokio::test]
async fn finished_session_worker_is_closed() {
    let test = Jam::new(&[ROOT]).await;
    test.project_file("jams/close-worker.toml", CHAIN);
    test.prompt(ROOT, "jammin close-worker").await;
    let worker = test.wait_node(ROOT, "first").await;
    assert!(test.app.binding(&worker).is_some());

    let mut events = test.app.subscribe();
    finish(&test.app, &worker, "ok", "First done", &[]).await;
    until(|| {
        while let Ok(event) = events.try_recv() {
            if matches!(event, AppEvent::Closed { session } if session == worker) { return Some(()); }
        }
        None
    }).await;
    assert!(test.app.binding(&worker).is_none());
    assert!(test.app.snapshot(&worker).is_ok(), "closing the worker must preserve its journal");
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn long_loop_keeps_the_board_journal_small() {
    let test = Jam::new(&[ROOT]).await;
    test.app.open_jam(ROOT).unwrap();
    let graph = format!("{CHAIN}{}", r#"
[[node]]
id = 'seed'
prompt = 'Enter the loop.'
outcomes = ['ok']
[[edge]]
from = 'seed'
on = 'ok'
to = 'first'
[[edge]]
from = 'next'
on = 'ok'
to = 'first'
max_visits = 40
"#);
    test.project_file("jams/loop.toml", &graph);
    let data = test.app.data_dir();
    let journal = data.join("boards").join(ROOT).join("journal.loaj");
    let before = fs::metadata(&journal).unwrap().len();
    test.app.start_jam_config(ROOT, "loop", Default::default(), false).unwrap();
    let seed = test.wait_node(ROOT, "seed").await;
    finish(&test.app, &seed, "ok", "Loop started", &[]).await;

    for visit in 1..=41 {
        for node in ["first", "next"] {
            let label = if visit == 1 { node.to_owned() } else { format!("{node}@{visit}") };
            let worker = test.wait_node(ROOT, &label).await;
            finish(&test.app, &worker, "ok", "Step complete", &[]).await;
        }
    }
    test.result(ROOT, "Run loop finished: ok").await;

    let growth = fs::metadata(journal).unwrap().len() - before;
    assert!(growth < 64 * 1024, "board journal grew by {growth} bytes");
    let run = test.record(ROOT);
    let dir = data.join("jam-runs").join(ROOT).join(&run.id);
    let graph_files: Vec<_> = fs::read_dir(&dir).unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("graph-") && name.ends_with(".json"))
        .collect();
    assert_eq!(graph_files, ["graph-0.json"]);
    let state: Value = serde_json::from_slice(&fs::read(dir.join("state.json")).unwrap()).unwrap();
    assert_eq!(state["id"], run.id);
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn legacy_board_runs_migrate_on_boot() {
    let Jam { app, harness, dir } = Jam::new(&[ROOT]).await;
    app.open_jam(ROOT).unwrap();
    app.shutdown().await.unwrap();
    let data = app.data_dir().to_owned();
    drop(app);

    let loaded = graph::load_source_at(CHAIN, Path::new("migration.toml"), &graph::Roots::default(), Default::default()).unwrap();
    let mut legacy = Run::new("legacy-run", loaded, 1);
    legacy.start();
    legacy.started("first", "legacy-first", None, None);
    legacy.done("first", "ok", "Finished before migration", Vec::new()).unwrap();
    legacy.ended("first");
    legacy.started("next", "legacy-worker", None, None);
    let mut record = serde_json::to_value(&legacy).unwrap();
    record["loaded"] = serde_json::to_value(&legacy.loaded).unwrap();
    record.as_object_mut().unwrap().remove("graph_revision");
    let layout = r#"{"next":[12,34]}"#;
    let store = Store::new(data.join("boards"), JournalOptions::default()).unwrap();
    {
        let journal = store.open(ROOT).unwrap();
        let mut dom = journal.load().unwrap();
        let root = dom.root().unwrap().id;
        let draft = Draft::insert(root, ElementKind::Run, [
            (attr::ID, omgui_core_api::Value::from(legacy.id.as_str())), (attr::NAME, legacy.loaded.top().name.as_str().into()),
            (attr::RECORD, record.to_string().into()), (attr::LAYOUT, layout.into()), (attr::CREATED, 1_i64.into()),
        ], "");
        let patch = dom.commit(draft, 1).unwrap();
        journal.append_applied(&patch, &dom).unwrap();
    }

    let mut test = Jam { app: open(dir.path()), harness, dir };
    register_worker(&test.app, &test.harness);
    let runs = RunStore::open(data.join("jam-runs")).unwrap();
    let history = serde_json::to_value(test.app.session_jam_snapshot(ROOT).unwrap()).unwrap();
    assert_eq!(history["root"], ROOT);
    assert_eq!(history["runs"], json!([]));
    assert!(!runs.exists(ROOT, &legacy.id));

    test.app.start_orchestration();
    let worker = test.wait_node(ROOT, "next").await;
    assert_ne!(worker, "legacy-worker");
    let restored = runs.load(ROOT, &legacy.id).unwrap();
    assert_eq!(restored.nodes[0], legacy.nodes[0]);
    assert_eq!(restored.nodes[1].session.as_deref(), Some(worker.as_str()));
    assert_eq!(runs.layout(ROOT, &legacy.id).unwrap().as_deref(), Some(layout));
    let run_dir = data.join("jam-runs").join(ROOT).join(&legacy.id);
    assert!(run_dir.join("state.json").is_file());
    assert!(run_dir.join("layout.json").is_file());
    let dom = store.read(ROOT).unwrap();
    let indexed = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Run).next().unwrap();
    assert!(indexed.attr(attr::RECORD).is_none());
    assert!(indexed.attr(attr::LAYOUT).is_none());
    assert_eq!(indexed.str_attr(attr::STATUS), Some("running"));

    finish(&test.app, &worker, "ok", "Finished after migration", &[]).await;
    test.result(ROOT, "Run migration finished: ok").await;
    let journal = store.read(ROOT).unwrap().seq();
    let revision = runs.revision(ROOT);
    test.restart().await;
    assert_eq!(store.read(ROOT).unwrap().seq(), journal);
    assert_eq!(runs.revision(ROOT), revision);
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pause_prevents_starts_resume_continues_and_cancel_interrupts_live_nodes() {
    let test = Jam::new(&[ROOT]).await;
    let graph = format!("{CHAIN}\n[[node]]\nid = 'also'\nprompt = 'Concurrent step.'\noutcomes = ['ok']\nafter = ['first']\n");
    test.project_file("jams/control.toml", &graph);
    test.prompt(ROOT, "jammin control").await;
    let first = test.wait_node(ROOT, "first").await;
    let id = test.record(ROOT).id;
    test.app.control_jam(ROOT, &id, Control::Pause);
    assert_eq!(test.record(ROOT).status, RunStatus::Paused);
    assert_eq!(test.harness.seen().interrupts, 0, "pause does not interrupt ongoing work");
    finish(&test.app, &first, "ok", "First done", &[]).await;
    until(|| (test.record(ROOT).nodes[0].state == NodeState::Done).then_some(())).await;
    assert!(test.node_session(ROOT, "next").is_none());
    assert!(test.node_session(ROOT, "also").is_none());
    until(|| (test.app.library().live(&first).is_none() && test.harness.seen().interrupts > 0).then_some(())).await;
    let interrupts_before_cancel = test.harness.seen().interrupts;
    test.app.control_jam(ROOT, &id, Control::Resume);
    let next = test.wait_node(ROOT, "next").await;
    let also = test.wait_node(ROOT, "also").await;
    test.app.control_jam(ROOT, &id, Control::Cancel);
    until(|| (test.app.library().live(&next).is_none() && test.app.library().live(&also).is_none()
        && test.harness.seen().interrupts >= interrupts_before_cancel + 2).then_some(())).await;
    assert_eq!(test.harness.seen().interrupts - interrupts_before_cancel, 2);
    test.result(ROOT, "Run control cancelled").await;
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn restart_continues_an_unfinished_run_without_replaying_finished_nodes() {
    let mut test = Jam::new(&[ROOT]).await;
    test.project_file("jams/restart.toml", CHAIN);
    test.prompt(ROOT, "jammin restart").await;
    let first = test.wait_node(ROOT, "first").await;
    finish(&test.app, &first, "ok", "First done", &[]).await;
    let unfinished = test.wait_node(ROOT, "next").await;
    let before = test.record(ROOT);
    test.restart().await;
    let after = until(|| {
        let run = test.record(ROOT);
        let id = run.nodes[1].session.as_deref()?;
        (id != unfinished && decision(&test.app, id, 1).is_some()).then_some(run)
    }).await;
    assert_eq!(before.id, after.id);
    assert_eq!(before.nodes[0], after.nodes[0]);
    let seen = test.harness.seen();
    assert_eq!(seen.prompts.iter().filter(|text| text.starts_with("First step.")).count(), 1);
    assert_eq!(seen.prompts.iter().filter(|text| text.starts_with("Next step.")).count(), 2);
    let restarted = after.nodes[1].session.as_deref().unwrap();
    finish(&test.app, restarted, "ok", "Second done after restart", &[]).await;
    test.result(ROOT, "Run restart finished: ok").await;
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn sessions_in_the_same_project_choose_independent_jam_defaults_and_keep_live_runs_after_restart() {
    let (alpha, beta) = ("alpha", "beta");
    let mut test = Jam::new(&[alpha, beta]).await;
    test.app.config().edit(|config| {
        config.jam.project_dir = "app-jams".into();
        config.jam.graph_dirs = vec!["~/shared-jams".into()];
        config.jam.model = Some("test/app".into());
        config.jam.effort = Some("low".into());
        config.interop.max_live = 4;
    }).unwrap();
    let source = |title: &str| format!("name = '{title}'\n[[node]]\nid = 'check'\nprompt = 'Check {title}.'\noutcomes = ['ok']\n");
    let boards = test.boards();
    let projects = test.app.data_dir().join("projects");
    fs::create_dir_all(&projects).unwrap();
    omgui_fs::write_json_atomic(&projects.join("ci.json"), &json!({ "jam": {
        "project_dir": "project-jams", "model": "test/project", "effort": "medium", "max_live": 7,
    } })).unwrap();
    for root in [alpha, beta] {
        let writer = test.app.library().live(root).unwrap().writer;
        let node = writer.with_dom(|dom| dom.root().unwrap().id);
        writer.commit(Draft::set(node, attr::PROJECT, "ci")).unwrap();
        boards.create(root, "lead", "ask").unwrap();
    }
    let extra = fixture(test.dir.path().join("home/shared-jams/extra.toml"), &source("shared"));
    boards.set_settings(alpha, &JamOverrides {
        project_dir: Some("alpha-jams".into()), model: Some("test/alpha".into()), effort: Some("high".into()),
        max_live: Some(1), ..Default::default()
    }).unwrap();
    for (root, directory, label) in [(alpha, "alpha-jams", "alpha"), (beta, "project-jams", "project")] {
        let graph = graph::parse(Path::new("build.toml"), &source(label)).unwrap();
        test.app.save_jam_config(root, "build", &graph, false).unwrap();
        let listed = test.app.jam_configs(root).unwrap();
        assert_eq!(listed.iter().find(|info| info.name == "build").unwrap().path, test.dir.path().join(directory).join("build.toml"));
        assert_eq!(listed.iter().find(|info| info.name == "extra").unwrap().path, extra);
        test.app.start_jam_config(root, "build", Default::default(), false).unwrap();
    }

    let (old_alpha, old_beta) = (test.wait_node(alpha, "check").await, test.wait_node(beta, "check").await);
    boards.set_settings(alpha, &JamOverrides {
        project_dir: Some("fresh-jams".into()), model: Some("test/fresh".into()), effort: Some("off".into()), ..Default::default()
    }).unwrap();
    assert!(!test.app.jam_configs(alpha).unwrap().iter().any(|info| info.name == "build"));
    assert_eq!(boards.load(alpha).unwrap().permissions.as_deref(), Some("ask"));
    test.restart().await;
    for (root, old, name, model, effort, limit) in [
        (alpha, old_alpha, "alpha", "test/alpha", "high", 1),
        (beta, old_beta, "project", "test/project", "medium", 4),
    ] {
        let run = until(|| {
            let run = test.record(root);
            let id = run.nodes[0].session.as_deref()?;
            (id != old && decision(&test.app, id, 1).is_some()).then_some(run)
        }).await;
        assert_eq!(run.loaded.top().name, name);
        assert_eq!(run.max_live, limit);
        let restarted = run.nodes[0].session.as_deref().unwrap();
        let seen = test.harness.seen();
        let config = seen.configs.iter().find(|config| config.session_id == restarted).unwrap();
        assert_eq!(config.model.as_deref(), Some(model));
        assert_eq!(config.effort.as_deref(), Some(effort));
    }
    assert!(!test.app.jam_configs(alpha).unwrap().iter().any(|info| info.name == "build"));
    test.app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_graph_can_finish_and_update_its_jobs_after_the_lead_closes() {
    let test = Jam::new(&[ROOT]).await;
    test.project_file("jams/background.toml", CHAIN);
    test.prompt(ROOT, "jammin background").await;
    let first = test.wait_node(ROOT, "first").await;
    test.app.close(ROOT, false).await.unwrap();
    assert!(test.app.binding(ROOT).is_none());
    assert_eq!(test.harness.seen().interrupts, 0, "closing the lead does not stop workers");

    finish(&test.app, &first, "ok", "First done without the lead", &[]).await;
    let next = test.wait_node(ROOT, "next").await;
    finish(&test.app, &next, "ok", "Second done without the lead", &[]).await;
    test.result(ROOT, "Run background finished: ok").await;
    let board = test.boards().load(ROOT).unwrap();
    let summary = board.posts.iter().find(|post| post.content.starts_with("Run background finished: ok")).unwrap();
    assert!(summary.content.contains("First done without the lead"));
    assert!(summary.content.contains("Second done without the lead"));

    let dom = test.app.snapshot(ROOT).unwrap();
    for child in [&first, &next] {
        let job = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Job)
            .find(|job| job.str_attr(attr::SESSION) == Some(child.as_str())).unwrap();
        assert_eq!(job.str_attr(attr::STATUS), Some("done"));
    }
    test.app.shutdown().await.unwrap();
}
