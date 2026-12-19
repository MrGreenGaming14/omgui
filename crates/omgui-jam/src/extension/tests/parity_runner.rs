use super::*;
use crate::{USER, graph, run::{NodeState, RunStatus}, settings::JamOverrides};
use std::fs;

const ROOT: &str = "lead";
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

fn file(path: PathBuf, text: &str) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

struct RunnerHost<'a> {
    host: &'a mut TestHost,
    messages: Vec<String>,
}

impl Host for RunnerHost<'_> {
    fn call(&mut self, call: HostCall) -> RpcResult {
        match &call {
            HostCall::Notify { message } => self.messages.push(message.clone()),
            HostCall::Context { .. } => {
                let mut context = self.host.call(call)?;
                context["limit"] = json!(4);
                return Ok(context);
            }
            HostCall::Spawn(spawn) => {
                let join = spawn.board_join.as_ref().unwrap();
                assert_eq!(join.root, spawn.session);
                assert_eq!(spawn.args["title"], join.label);
                assert_eq!(spawn.by, "jam");
                assert!(!spawn.native);
            }
            HostCall::Card { session, request, card } if card.get("options").is_some() => {
                assert_eq!(session, ROOT);
                self.messages.push(request.clone());
            }
            _ => {}
        }
        self.host.call(call)
    }
}

fn dispatch(app: &Fixture, call: ExtensionCall) -> Vec<String> {
    let mut host = RunnerHost { host: &mut app.host.borrow_mut(), messages: Vec::new() };
    app.jam.borrow_mut().dispatch(call, &mut host).unwrap();
    host.messages
}

fn command(app: &Fixture, root: &str, args: &str) -> Vec<String> {
    dispatch(app, ExtensionCall::Command {
        name: "jammin".into(), args: args.into(), text: format!("jammin {args}"), session: root.into(), origin: USER.into(),
    })
}

fn start(app: &Fixture, name: &str, source: &str) {
    file(app.host.borrow().cwd.join(format!(".omp/jams/{name}.toml")), source);
    let messages = command(app, ROOT, name);
    assert!(messages.is_empty(), "{messages:?}");
}

fn restart(app: &Fixture) -> Vec<String> {
    app.request(ExtensionCall::Deactivate {}).unwrap();
    dispatch(app, ExtensionCall::Activate {})
}

fn admit_all(app: &Fixture) {
    while let Some(mut data) = { let mut host = app.host.borrow_mut(); host.queue.pop_front() } {
        data["room"] = json!(true);
        let before = app.host.borrow().launches.len();
        dispatch(app, ExtensionCall::Hook { session: ROOT.into(), event: "admit".into(), data });
        assert_eq!(app.host.borrow().launches.len(), before + 1);
    }
}

fn member(app: &Fixture, label: &str) -> Option<String> {
    app.boards().load(ROOT).unwrap().by_label(label).map(|m| m.id.clone())
}

fn worker(app: &Fixture, label: &str) -> String {
    admit_all(app);
    member(app, label).unwrap_or_else(|| panic!("missing {label}"))
}

fn finish(app: &Fixture, child: &str, outcome: &str, summary: &str, items: &[&str]) {
    app.tool(child, "jam_done", json!({"outcome":outcome, "summary":summary, "items":items})).unwrap();
    app.event(child, EventKind::TurnEnded { turn: 1, status: "done".into() });
}

fn summary(app: &Fixture, expected: &str) -> String {
    app.boards().load(ROOT).unwrap().posts.iter().find(|p| p.content.starts_with(expected))
        .unwrap_or_else(|| panic!("missing {expected}")).content.clone()
}

#[test]
fn incident_card_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    start(&app, "incident", "[[node]]\nid='worker'\nprompt='Check the result.'\noutcomes=['pass']");
    let child = worker(&app, "worker");
    let id = app.latest().id;
    let request = format!("jam-incident:{id}:1");
    let wake = format!("Jam incident {id}#1:");
    let wake_count = || app.host.borrow().notices.iter().filter(|n| n.session == ROOT && n.text.starts_with(&wake)).count();
    let cards = dispatch(&app, ExtensionCall::Session(SessionEvent { session: child, kind: EventKind::Closed }));
    assert_eq!(cards.iter().filter(|m| m.starts_with("jam-incident:")).collect::<Vec<_>>(), [&request]);
    assert_eq!(wake_count(), 1);
    assert_eq!(restart(&app), std::slice::from_ref(&request));
    let cards = dispatch(&app, ExtensionCall::Session(SessionEvent { session: ROOT.into(), kind: EventKind::Loaded }));
    assert_eq!(cards, std::slice::from_ref(&request));
    assert!(wake_count() >= 2);
    let run = app.latest();
    assert_eq!(run.id, id);
    assert_eq!(run.nodes[0].state, NodeState::Faulted);
    assert_eq!(run.nodes[0].visits.len(), 1);
    assert_eq!(run.incidents.len(), 1);
    assert!(run.incidents[0].resolution.is_none());
    let decision = run.incidents[0].card.unwrap();
    assert_eq!(decision as usize, app.host.borrow().cards.len());
    assert!(app.host.borrow().cards.last().unwrap()["options"].as_array().unwrap().contains(&json!("Skip as pass")));
    app.hook("answer", json!({"request":request,"decision":decision,"values":["Skip as pass"],"by":USER})).unwrap();
    assert_eq!(app.latest().status, RunStatus::Finished { outcome: Some("pass".into()) });
}

#[test]
fn invocation_starts_a_read_only_child_with_the_agent_and_board_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    file(dir.path().join(".omp/agents/planner.md"), "---\nname: planner\ndescription: Plans verification\nmodel: [test/planner, test/fallback]\nthinkingLevel: medium\n---\nDraft the verification checklist.");
    file(dir.path().join(".omp/jams/check.toml"), r#"
args = { block = 'required' }
[[node]]
id = 'plan'
agent = 'planner'
prompt = 'Plan checks for {{args.block}}.'
outcomes = ['ready', 'blocked']
"#);
    command(&app, ROOT, "");
    let boards = app.boards();
    boards.set_settings(ROOT, &JamOverrides {
        first_prompt_titles: Some(1), model: Some("test/jam".into()), effort: Some("high".into()), ..Default::default()
    }).unwrap();
    boards.post(ROOT, USER, None, "Earlier check", "Old checklist").unwrap();
    boards.post(ROOT, USER, None, "Acceptance notes", "Private details not in the opening prompt").unwrap();
    command(&app, ROOT, "check block=uart");
    let child = worker(&app, "plan");
    let host = app.host.borrow();
    let config = &host.launches[0];
    assert_eq!(config["access"], "read-only");
    assert_eq!(config["model"], "test/planner");
    assert_eq!(config["effort"], "medium");
    assert_eq!(config["title"], "plan");
    assert_eq!(config["harness"], "omp");
    assert_eq!(config["role"], "planner");
    let run = app.latest();
    assert_eq!(run.nodes[0].session.as_deref(), Some(child.as_str()));
    assert_eq!(run.agent_models["planner"], "test/planner");
    assert_eq!(run.agent_efforts["planner"], "medium");
    assert_eq!(run.nodes[0].model.as_deref(), Some("test/planner"));
    assert_eq!(run.nodes[0].effort.as_deref(), Some("medium"));
    assert!(manifest().contributes.tools.iter().any(|tool| tool.name == "jam_done" && tool.read_only));
    let prompt = config["task"].as_str().unwrap();
    assert!(prompt.starts_with("Draft the verification checklist."));
    assert!(prompt.contains("Plan checks for uart."));
    assert!(prompt.contains("jam_done with outcome one of [ready, blocked]"));
    assert!(prompt.contains("Skim with board_titles"));
    assert!(prompt.contains("Acceptance notes"));
    assert!(!prompt.contains("Earlier check"));
    assert!(!prompt.contains("Private details not in the opening prompt"));
}

#[test]
fn node_model_role_and_effort_override_agent_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    file(dir.path().join(".omp/agents/reviewer.md"), "---\nname: reviewer\ndescription: Checks work\nmodel: test/fallback\nthinkingLevel: low\n---\nReview the change.");
    app.host.borrow_mut().roles = Some(vec!["slow".into(), "local-check".into()]);
    start(&app, "check", r#"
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
    worker(&app, "review");
    let host = app.host.borrow();
    assert_eq!(host.launches[0]["model"], "@slow");
    assert_eq!(host.launches[0]["effort"], "high");
    let run = app.latest();
    assert_eq!(run.nodes[0].model.as_deref(), Some("@slow"));
    assert_eq!(run.nodes[0].effort.as_deref(), Some("high"));
}

#[test]
fn invalid_graphs_report_the_source_line_without_starting_a_child() {
    for (body, line, error) in [
        ("[[edge]]\nfrom = 'a'\non = 'ok'\nto = 'missing'\n", 8, "unknown node \"missing\""),
        ("[[edge]]\nfrom = 'a'\non = 'ok'\nto = 'a'\n", 5, "requires max_visits"),
        ("model = '@unknown-jam-role'\n", 5, "unknown model role @unknown-jam-role"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let app = Fixture::new(dir.path());
        app.host.borrow_mut().roles = Some(vec!["slow".into()]);
        let graph = format!("[[node]]\nid = 'a'\nprompt = 'Start'\noutcomes = ['ok']\n{body}");
        let path = file(dir.path().join(".omp/jams/invalid.toml"), &graph);
        let notices = command(&app, ROOT, "invalid");
        let notice = notices.iter().find(|text| text.contains(error)).unwrap_or_else(|| panic!("{notices:?}"));
        let (source, _) = notice.split_once(&format!(":{line}:")).expect(notice);
        assert_eq!(fs::canonicalize(source).unwrap(), path.canonicalize().unwrap());
        assert!(app.boards().load(ROOT).unwrap().runs.is_empty());
        assert!(app.host.borrow().queue.is_empty());
        assert!(app.host.borrow().launches.is_empty());
    }
}

#[test]
fn outcome_edges_wait_for_the_turn_to_end_and_choose_only_one_branch() {
    for (outcome, branch, other) in [("ready", "build", "review"), ("blocked", "review", "build")] {
        let dir = tempfile::tempdir().unwrap();
        let app = Fixture::new(dir.path());
        file(dir.path().join("jams/branch.toml"), r#"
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
        command(&app, ROOT, "branch");
        let choose = worker(&app, "choose");
        app.tool(&choose, "jam_done", json!({"outcome":outcome,"summary":"Selected a route","items":[]})).unwrap();
        assert!(app.host.borrow().queue.is_empty());
        assert!(member(&app, branch).is_none(), "jam_done alone must not start the edge target");
        app.event(&choose, EventKind::TurnEnded { turn: 1, status: "done".into() });
        let next = worker(&app, branch);
        finish(&app, &next, "complete", "Finished the chosen route", &[]);
        summary(&app, "Run branch finished: complete");
        assert!(member(&app, other).is_none());
        assert!(app.host.borrow().queue.is_empty());
    }
}

#[test]
fn fanout_respects_concurrency_joins_and_loop_limits() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    start(&app, "work", r#"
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
    let count = |prefix: &str| app.host.borrow().launches.iter().filter(|l| l["task"].as_str().unwrap().starts_with(prefix)).count();
    let plan = worker(&app, "plan");
    let watch = worker(&app, "watch");
    finish(&app, &plan, "ready", "Two work items", &["receiver", "transmitter"]);
    let first = worker(&app, "impl[0]");
    assert_eq!(count("Implement receiver."), 1);
    assert!(member(&app, "impl[1]").is_none(), "watch and the first worker fill both slots");
    finish(&app, &first, "done", "Receiver done", &[]);
    let second = worker(&app, "impl[1]");
    assert_eq!(count("Implement transmitter."), 1);
    finish(&app, &watch, "ok", "Nothing else to report", &[]);
    assert!(app.latest().nodes.iter().any(|node| node.path == "watch" && node.state == NodeState::Done));
    assert!(app.host.borrow().queue.is_empty());
    assert!(member(&app, "review").is_none(), "the join still has an unfinished worker");
    finish(&app, &second, "done", "Transmitter done", &[]);
    let review = worker(&app, "review");
    finish(&app, &review, "changes", "Try another pass", &[]);
    let first = worker(&app, "impl[0]@2");
    let second = worker(&app, "impl[1]@2");
    finish(&app, &second, "done", "Transmitter revised", &[]);
    finish(&app, &first, "done", "Receiver revised", &[]);
    let review = worker(&app, "review@2");
    finish(&app, &review, "changes", "Would keep iterating", &[]);
    summary(&app, "Run work finished: changes");
    assert_eq!(count("Implement "), 4);
    assert_eq!(count("Review all work."), 2);
}

#[test]
fn graph_instances_scope_channels_and_export_outcomes_and_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    file(dir.path().join("jams/child.toml"), r#"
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
    start(&app, "nested", r#"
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
    let uart = worker(&app, "uart/impl");
    let dma = worker(&app, "dma/impl");
    for (label, own, other) in [("uart", &uart, &dma), ("dma", &dma, &uart)] {
        let scoped = format!("#{label}/impl");
        {
            let host = app.host.borrow();
            let prompt = host.launches.iter().find_map(|l| l["task"].as_str().filter(|s| s.starts_with(&format!("Implement {label}.")))).unwrap();
            assert!(prompt.lines().any(|line| line.starts_with("Visible channels:") && line.contains(&scoped)), "{prompt}");
            assert!(prompt.contains(&format!("For this node, #main is #{label}-contract.")));
        }
        let board = app.boards().load(ROOT).unwrap();
        let member = board.member(own).unwrap();
        assert_eq!(member.node.as_deref(), Some(format!("{label}/impl").as_str()));
        assert_eq!(member.run.as_deref(), Some(board.live_run().unwrap().id.as_str()));
        assert_eq!(board.channels.iter().find(|channel| channel.name == scoped).unwrap().origin.as_deref(), member.node.as_deref());
        let notes = json!({"title":label,"content":"Notes","channel":scoped});
        app.tool(own, "board_post", notes.clone()).unwrap();
        assert!(app.tool(other, "board_post", notes).is_err(), "another instance cannot post in {scoped}");
        let posted = app.tool(own, "board_post", json!({"title":"Contract","content":"Interface notes"})).unwrap();
        assert!(posted.contains(&format!("in #{label}-contract.")));
    }
    finish(&app, &uart, "approve", "UART passed", &["uart.txt"]);
    finish(&app, &dma, "approve", "DMA passed", &[]);
    let parent = worker(&app, "integrate");
    assert!(app.host.borrow().launches.iter().any(|l| l["task"].as_str().unwrap().starts_with("Integrate UART passed and DMA passed using uart.txt.")));
    finish(&app, &parent, "ok", "Integrated", &[]);
    summary(&app, "Run nested finished: ok");
}

#[test]
fn long_loop_keeps_the_board_journal_small() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.open();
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
    let data = dir.path().join("extensions/jam");
    let journal = data.join("boards").join(ROOT).join("journal.loaj");
    let before = fs::metadata(&journal).unwrap().len();
    start(&app, "loop", &graph);
    let seed = worker(&app, "seed");
    finish(&app, &seed, "ok", "Loop started", &[]);
    for visit in 1..=41 {
        for node in ["first", "next"] {
            let label = if visit == 1 { node.to_owned() } else { format!("{node}@{visit}") };
            let child = worker(&app, &label);
            finish(&app, &child, "ok", "Step complete", &[]);
        }
    }
    summary(&app, "Run loop finished: ok");
    let growth = fs::metadata(journal).unwrap().len() - before;
    assert!(growth < 64 * 1024, "board journal grew by {growth} bytes");
    let run = app.latest();
    let folder = data.join("runs").join(ROOT).join(&run.id);
    let graphs: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("graph-") && name.ends_with(".json")).collect();
    assert_eq!(graphs, ["graph-0.json"]);
    let state: Value = serde_json::from_slice(&fs::read(folder.join("state.json")).unwrap()).unwrap();
    assert_eq!(state["id"], run.id);
}

#[test]
fn legacy_board_runs_migrate_on_boot() {
    use omgui_bus::{Authorize, JournalOptions, SessionWriter, Store, WriterConfig};
    use omgui_bus_api::NodeKey;
    use omgui_core_api::{Dom, Draft, ElementKind, attr};
    use std::sync::Arc;

    struct OwnerOnly;
    impl Authorize for OwnerOnly {
        fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> omgui_util_api::error::Result<()> {
            panic!("legacy fixture is written locally")
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("extensions/jam");
    let app = Fixture::new(dir.path());
    app.open();
    app.request(ExtensionCall::Deactivate {}).unwrap();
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
        let dom = journal.load().unwrap();
        let draft = Draft::insert(dom.root().unwrap().id, ElementKind::Run, [
            (attr::ID, omgui_core_api::Value::from(legacy.id.as_str())), (attr::NAME, legacy.loaded.top().name.as_str().into()),
            (attr::RECORD, record.to_string().into()), (attr::LAYOUT, layout.into()), (attr::CREATED, 1_i64.into()),
        ], "");
        let seq = dom.seq();
        let local = NodeKey([0; 32]);
        let writer = SessionWriter::new(WriterConfig { session: ROOT.into(), owner: local, local, dom,
            persist: Box::new(Arc::new(journal)), authorize: Arc::new(OwnerOnly) });
        writer.commit_if_revision(seq, draft).unwrap();
    }
    let services = runtime::Services::open(&mut *app.host.borrow_mut(), Default::default()).unwrap();
    app.jam.borrow_mut().active = Some((services, State::default()));
    let runs = app.runs();
    let history = app.snapshot(ROOT, None, None).unwrap();
    assert_eq!(history["root"], ROOT);
    assert_eq!(history["runs"], json!([]));
    assert!(!runs.exists(ROOT, &legacy.id));
    restart(&app);
    let child = worker(&app, "next");
    assert_ne!(child, "legacy-worker");
    let restored = runs.load(ROOT, &legacy.id).unwrap();
    assert_eq!(restored.nodes[0], legacy.nodes[0]);
    assert_eq!(restored.nodes[1].session.as_deref(), Some(child.as_str()));
    assert_eq!(runs.layout(ROOT, &legacy.id).unwrap().as_deref(), Some(layout));
    let run_dir = data.join("runs").join(ROOT).join(&legacy.id);
    assert!(run_dir.join("state.json").is_file());
    assert!(run_dir.join("layout.json").is_file());
    let dom = store.read(ROOT).unwrap();
    let indexed = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Run).next().unwrap();
    assert!(indexed.attr(attr::RECORD).is_none());
    assert!(indexed.attr(attr::LAYOUT).is_none());
    assert_eq!(indexed.str_attr(attr::STATUS), Some("running"));
    finish(&app, &child, "ok", "Finished after migration", &[]);
    summary(&app, "Run migration finished: ok");
    let journal = store.read(ROOT).unwrap().seq();
    let revision = runs.revision(ROOT);
    restart(&app);
    assert_eq!(store.read(ROOT).unwrap().seq(), journal);
    assert_eq!(runs.revision(ROOT), revision);
}

#[test]
fn sessions_in_the_same_project_choose_independent_jam_defaults_and_keep_live_runs_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    let cwd = dir.path().join(".");
    app.host.borrow_mut().cwd = cwd.clone();
    let (alpha, beta) = ("alpha", "beta");
    app.request(ExtensionCall::Initialize { protocol: PROTOCOL, manifest: Box::new(manifest()), grants: manifest().permissions,
        settings: json!({"project_dir":"app-jams","graph_dirs":["~/shared-jams"],"model":"test/app","effort":"low"}) }).unwrap();
    app.host.borrow_mut().overrides = json!({"project_dir":"project-jams","model":"test/project","effort":"medium","max_live":7});
    restart(&app);
    let source = |title: &str| format!("name = '{title}'\n[[node]]\nid = 'check'\nprompt = 'Check {title}.'\noutcomes = ['ok']\n");
    let boards = app.boards();
    for root in [alpha, beta] { boards.create(root, "lead", "ask").unwrap(); }
    let extra = file(dir.path().join("shared-jams").join("extra.toml"), &source("shared"));
    boards.set_settings(alpha, &JamOverrides {
        project_dir: Some("alpha-jams".into()), model: Some("test/alpha".into()), effort: Some("high".into()),
        max_live: Some(1), ..Default::default()
    }).unwrap();
    let catalog = |root| app.action(root, "jamLibrary", json!({"request":{"kind":"catalog"}}), true).unwrap();
    for (root, directory, label) in [(alpha, "alpha-jams", "alpha"), (beta, "project-jams", "project")] {
        let graph = graph::parse(Path::new("build.toml"), &source(label)).unwrap();
        {
            let mut jam = app.jam.borrow_mut();
            let (services, state) = jam.active.as_mut().unwrap();
            let mut host = app.host.borrow_mut();
            let runtime = Runtime { host: RefCell::new(&mut *host), services, state };
            runner::save_config(&runtime, root, "build", &graph, false).unwrap();
        }
        let listed = catalog(root);
        let path = |name: &str| listed["configs"].as_array().unwrap().iter().find(|info| info["name"] == name).unwrap()["path"].clone();
        assert_eq!(path("build"), json!(cwd.join(directory).join("build.toml")));
        assert_eq!(path("extra"), json!(extra));
        command(&app, root, "build");
    }
    admit_all(&app);
    let record = |root: &str| app.runs().load(root, &boards.load(root).unwrap().runs.last().unwrap().id).unwrap();
    let old_alpha = record(alpha).nodes[0].session.clone().unwrap();
    let old_beta = record(beta).nodes[0].session.clone().unwrap();
    boards.set_settings(alpha, &JamOverrides {
        project_dir: Some("fresh-jams".into()), model: Some("test/fresh".into()), effort: Some("off".into()), ..Default::default()
    }).unwrap();
    let has_build = || catalog(alpha)["configs"].as_array().unwrap().iter().any(|info| info["name"] == "build");
    assert!(!has_build());
    assert_eq!(boards.load(alpha).unwrap().permissions.as_deref(), Some("ask"));
    restart(&app);
    admit_all(&app);
    for (root, old, name, model, effort, limit) in [
        (alpha, old_alpha, "alpha", "test/alpha", "high", 1),
        (beta, old_beta, "project", "test/project", "medium", 4),
    ] {
        let run = record(root);
        assert_eq!(run.loaded.top().name, name);
        assert_eq!(run.max_live, limit);
        let restarted = run.nodes[0].session.as_deref().unwrap();
        assert_ne!(restarted, old);
        let index = restarted.strip_prefix("worker-").unwrap().parse::<usize>().unwrap() - 1;
        let host = app.host.borrow();
        assert_eq!(host.launches[index]["model"], model);
        assert_eq!(host.launches[index]["effort"], effort);
    }
    assert!(!has_build());
}

#[test]
fn a_graph_can_finish_and_update_its_jobs_after_the_lead_closes() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    start(&app, "background", CHAIN);
    let first = worker(&app, "first");
    app.event(ROOT, EventKind::Closed);
    assert!(app.host.borrow().closed.is_empty(), "closing the lead does not stop workers");
    finish(&app, &first, "ok", "First done without the lead", &[]);
    let next = worker(&app, "next");
    finish(&app, &next, "ok", "Second done without the lead", &[]);
    let result = summary(&app, "Run background finished: ok");
    assert!(result.contains("First done without the lead"));
    assert!(result.contains("Second done without the lead"));
    assert_eq!(app.host.borrow().closed, [first, next]);
    assert!(app.latest().nodes.iter().all(|node| node.state == NodeState::Done));
}

#[cfg(unix)]
#[test]
fn run_again_keeps_saved_folder_graph_args_and_bundled_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let app = Fixture::new(dir.path());
    app.boards().create(ROOT, "lead", "full").unwrap();
    let folder = dir.path().join(".omp/jams/repeat");
    let source = file(folder.join("repeat.jam"), r#"
args = { target = 'required' }
[[node]]
id = 'check'
run = ['check.sh', '{{args.target}}']
outcomes = ['pass']
[[node]]
id = 'step'
graph = 'sibling'
args = { target = '{{args.target}}' }
[[edge]]
from = 'check'
on = 'pass'
to = 'step'
"#);
    file(folder.join("sibling.jam"), r#"
[interface]
args = { target = 'required' }
outcomes = ['done']
[[node]]
id = 'report'
agent = 'reporter'
prompt = 'Report on {{args.target}}.'
outcomes = ['done']
"#);
    file(folder.join("agents/reporter.md"), "---\nname: reporter\n---\nBundled reporter instructions.\n");
    file(folder.join("check.sh"), "printf '{\"outcome\":\"pass\",\"summary\":\"bundled check: %s\"}\\n' \"$1\"\n");
    let run_check = || {
        assert_eq!(app.admit(true), "launched");
        let host = app.host.borrow();
        let invocation: omgui_ext_api::Invocation = serde_json::from_value(host.invocations.last().unwrap().clone()).unwrap();
        let request = format!("approval-{}", host.approvals.len());
        drop(host);
        let output = std::process::Command::new(invocation.executable).args(invocation.args).current_dir(invocation.cwd)
            .envs(invocation.env).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        app.hook("process", json!({"request":request,"result":{"code":output.status.code(),"fault":false,
            "stdout":String::from_utf8(output.stdout).unwrap(),"stderr":String::from_utf8(output.stderr).unwrap()}})).unwrap();
        admit_all(&app);
        app.latest().nodes.iter().find(|node| node.path == "step/report").unwrap().session.clone().unwrap()
    };
    command(&app, ROOT, "repeat target=\"saved target\"");
    let original = app.latest();
    let child = run_check();
    finish(&app, &child, "done", "Reported", &[]);
    assert!(matches!(app.latest().status, RunStatus::Finished { .. }));
    fs::write(&source, "[[node]]\nid = 'different'\nrun = ['false']\noutcomes = ['pass', 'fail']\n").unwrap();
    app.update(ROOT, actions::JamAction::Rerun { run: original.id.clone() }).unwrap();
    let repeated = app.latest();
    assert_ne!(repeated.id, original.id, "Run again must start a new run from the saved graph");
    assert_eq!(repeated.loaded.top().path, omgui_exec::paths::canonicalize(source).unwrap());
    assert_eq!(repeated.loaded.args, BTreeMap::from([("target".into(), "saved target".into())]));
    let new_child = run_check();
    let repeated = app.latest();
    let check = repeated.nodes.iter().find(|node| node.path == "check").unwrap();
    assert_eq!(check.summary.as_deref(), Some("bundled check: saved target"));
    assert_ne!(new_child, child);
    assert_eq!(app.host.borrow().launches.iter().filter(|launch| {
        let prompt = launch["task"].as_str().unwrap();
        prompt.contains("Report on saved target.") && prompt.contains("Bundled reporter instructions.")
    }).count(), 2);
}
