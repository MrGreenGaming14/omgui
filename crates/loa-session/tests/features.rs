//! Session features over a real journal-backed library with a scripted echo harness.

use async_trait::async_trait;
use futures::future::BoxFuture;
use loa_bus::{Authorize, Bus, JournalOptions, NodeKey, SessionId, Store};
use loa_contracts::Summarize;
use loa_contracts::harness::{Adapter, Answer, Capabilities, Feature, HarnessSession, Prompt, SessionConfig, SessionState, unsupported};
use loa_core::{Dom, Draft, ElementKind as K, NodeId, PatchSink, SessionMode, Value, attr};
use loa_session::hooks::{self, Advisor, TurnHooks};
use loa_session::library::Library;
use loa_session::plan::{self, Outcome, PlanGate, Verdict};
use loa_util::error::{Errc, Result, fail};
use std::path::Path;
use std::sync::{Arc, Mutex};

struct Nobody;
impl Authorize for Nobody {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

fn library(dir: &Path) -> Library {
    Library::new(Store::new(dir, JournalOptions::default()).unwrap(), Arc::new(Bus::new()), NodeKey([1; 32]), Arc::new(Nobody))
}

/// What the echo harness saw.
#[derive(Default)]
struct Seen {
    modes: Mutex<Vec<SessionMode>>,
    contexts: Mutex<Vec<Option<String>>>,
    forked: Mutex<Vec<Dom>>,
}

/// Writes each prompt as a turn with an echo reply.
struct Echo(Arc<dyn PatchSink>, NodeId, Arc<Seen>);

#[async_trait]
impl HarnessSession for Echo {
    async fn send(&self, prompt: Prompt) -> Result<()> {
        let turn = self.0.commit(Draft::insert(self.1, K::Turn, [(attr::STATUS, Value::from("done"))], ""))?.node;
        self.0.commit(Draft::insert(turn, K::Message, [(attr::ROLE, Value::from("user"))], prompt.text.as_str()))?;
        self.0.commit(Draft::insert(turn, K::Message, [(attr::ROLE, Value::from("assistant"))], format!("echo {}", prompt.text)))?;
        Ok(())
    }
    async fn interrupt(&self) -> Result<()> { Ok(()) }
    async fn answer(&self, _: NodeId, _: Answer) -> Result<()> { Err(unsupported("echo", "answer")) }
    async fn set_mode(&self, mode: SessionMode) -> Result<()> {
        self.2.modes.lock().unwrap().push(mode);
        Err(unsupported("echo", "set_mode"))
    }
    fn harness(&self) -> &'static str { "echo" }
    fn state(&self) -> SessionState { SessionState::Idle }
    async fn wait_idle(&self) -> Result<()> { Ok(()) }
    async fn shutdown(&self) -> Result<()> { Ok(()) }
}

#[derive(Default)]
struct EchoAdapter {
    native_fork: bool,
    seen: Arc<Seen>,
}

#[async_trait]
impl Adapter for EchoAdapter {
    fn harness(&self) -> &'static str { "echo" }
    fn capabilities(&self) -> Capabilities {
        Capabilities { features: if self.native_fork { vec![Feature::Fork] } else { vec![] }, import: true, export: true, ..Default::default() }
    }
    async fn start(&self, config: SessionConfig, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        self.seen.contexts.lock().unwrap().push(config.context.clone());
        let attrs = [(attr::ID, Value::from(config.session_id)), (attr::HARNESS, "echo".into()), (attr::NODE, "me".into()), (attr::CREATED, Value::Int(1))];
        let root = sink.commit(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, ""))?.node;
        Ok(Box::new(Echo(sink, root, self.seen.clone())))
    }
    async fn resume(&self, _: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        Ok(Box::new(Echo(sink, dom.root().unwrap().id, self.seen.clone())))
    }
    async fn fork(&self, config: SessionConfig, dom: &Dom, sink: Arc<dyn PatchSink>) -> Result<Box<dyn HarnessSession>> {
        self.seen.forked.lock().unwrap().push(dom.clone());
        self.resume(config, dom, sink).await
    }
    fn import(&self, native: &Path, sink: &dyn PatchSink) -> Result<()> {
        let text = std::fs::read_to_string(native)?;
        let attrs = [(attr::ID, Value::from("native-7")), (attr::HARNESS, "echo".into()), (attr::NODE, "".into()), (attr::CREATED, Value::Int(5))];
        let root = sink.commit_at(Draft::insert(NodeId::DOCUMENT, K::Session, attrs, ""), 5)?.node;
        for line in text.lines() {
            let turn = sink.commit_at(Draft::insert(root, K::Turn, [(attr::STATUS, Value::from("done"))], ""), 6)?.node;
            sink.commit_at(Draft::insert(turn, K::Message, [(attr::ROLE, Value::from("user"))], line), 6)?;
        }
        Ok(())
    }
    fn export(&self, dom: &Dom, out: &Path) -> Result<()> {
        Ok(std::fs::write(out, dom.iter().filter(|n| n.kind == K::Message).map(|n| n.text.as_str()).collect::<Vec<_>>().join("\n"))?)
    }
}

fn config(id: &str) -> SessionConfig { SessionConfig { session_id: id.to_owned(), node: "me".into(), ..Default::default() } }
fn prompt(text: &str) -> Prompt { Prompt { text: text.into(), by: "me".into(), ..Default::default() } }
fn root_of(lib: &Library, id: &str) -> loa_core::Node { lib.load(id).unwrap().root().unwrap().clone() }

/// A session `s1` with two turns.
async fn two_turns(lib: &Library, adapter: &EchoAdapter) -> Vec<NodeId> {
    let session = adapter.start(config("s1"), lib.create("s1").unwrap().writer).await.unwrap();
    session.send(prompt("first")).await.unwrap();
    session.send(prompt("second")).await.unwrap();
    lib.turn_seqs("s1").unwrap().into_iter().map(|(node, _)| node).collect()
}

#[tokio::test]
async fn sessions_persist_fork_rewind_import_and_export() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = EchoAdapter { native_fork: true, ..Default::default() };
    let lib = library(&dir.path().join("store"));
    let turns = two_turns(&lib, &adapter).await;
    let dom = lib.load("s1").unwrap();
    assert!(lib.close("s1").unwrap());
    let lib = library(&dir.path().join("store"));
    assert_eq!(lib.open("s1").unwrap().writer.with_dom(Dom::clone), dom, "reopens from its journal");

    let source = lib.through_turn("s1", turns[0]).unwrap();
    loa_session::fork(&adapter, &lib, &source, config("b1")).await.unwrap().send(prompt("third")).await.unwrap();
    let root = root_of(&lib, "b1");
    assert_eq!((root.str_attr(attr::ID), root.str_attr(attr::PARENT_SESSION)), (Some("b1"), Some("s1")));
    assert_eq!(root.int_attr(attr::FORKED_AT), Some(source.seq() as i64));
    assert_eq!(adapter.seen.forked.lock().unwrap()[0].seq(), source.seq() + 3, "native fork relabels the root only");

    let fallback = EchoAdapter::default();
    let target = lib.before_turn("s1", turns[1]).unwrap();
    assert!(target.get(turns[1]).is_none() && target.get(turns[0]).is_some());
    loa_session::rewind(&fallback, &lib, &dom, &target, config("r1")).await.unwrap();
    let context = fallback.seen.contexts.lock().unwrap()[0].clone().unwrap();
    assert!(context.contains("user: first") && !context.contains("second"), "{context}");
    assert_eq!(root_of(&lib, "r1").int_attr(attr::FORKED_AT), Some(target.seq() as i64));
    assert_eq!(lib.load("s1").unwrap(), dom, "the old timeline is untouched");

    let (native, out) = (dir.path().join("native.txt"), dir.path().join("out.txt"));
    std::fs::write(&native, "alpha\nbeta").unwrap();
    lib.import(&adapter, &native, "imp-1", "my-node").unwrap();
    let root = root_of(&lib, "imp-1");
    assert_eq!((root.str_attr(attr::ID), root.str_attr(attr::NATIVE_ID), root.str_attr(attr::NODE)), (Some("imp-1"), Some("native-7"), Some("my-node")));
    lib.export(&adapter, "imp-1", &out).unwrap();
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "alpha\nbeta");
    assert!(lib.import(&adapter, &dir.path().join("missing"), "imp-2", "me").is_err());
    assert!(lib.load("imp-2").is_err(), "a failed import leaves nothing behind");
    lib.delete("s1").unwrap();
    assert!(lib.load("s1").is_err() && lib.live("s1").is_none());
    assert!(lib.export_xml("imp-1", &out).is_ok() && std::fs::read_to_string(&out).unwrap().contains("<session"));
}

#[tokio::test]
async fn plan_mode_denies_tool_approvals_until_the_plan_is_approved() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = EchoAdapter::default();
    let lib = library(dir.path());
    let writer = lib.create("p1").unwrap().writer;
    let session = adapter.start(config("p1"), writer.clone()).await.unwrap();
    let dom = || writer.with_dom(Dom::clone);
    let gate = PlanGate::new();
    assert!(gate.permit("p1").is_err(), "fails closed");
    gate.enforce_through_approvals("p1");
    let permit = gate.permit("p1").unwrap();
    let step = plan::begin(&dom(), writer.as_ref()).unwrap();
    assert!(gate.active("p1") && plan::open_step(&dom()) == Some(step));

    session.send(prompt(&plan::wrap_prompt("add a cache"))).await.unwrap();
    let turn = lib.turn_seqs("p1").unwrap()[0].0;
    let approval = writer.commit(Draft::insert(turn, K::Decision, [(attr::KIND, Value::from("approval")), (attr::STATUS, Value::from("waiting"))], "rm")).unwrap().node;
    assert_eq!(gate.verdict("p1", dom().get(approval).unwrap()).unwrap().values, ["deny"]);

    let root = dom().root().unwrap().id;
    let review = plan::submit(writer.as_ref(), root, step, plan::plan_text(&dom(), turn).unwrap()).unwrap();
    assert!(plan::is_app_plan(&dom(), review) && !plan::is_app_plan(&dom(), approval));
    let Outcome::Revise { permit, step, prompt: again } = plan::answer_plan(session.as_ref(), &dom(), writer.as_ref(), review, "me", Verdict::Reject("smaller".into()), permit).await.unwrap() else { panic!("reject keeps plan mode") };
    assert!(again.contains("smaller") && again.ends_with(plan::PLAN_STEP) && gate.active("p1"));
    let review = plan::submit(writer.as_ref(), root, step, "1. small cache").unwrap();
    let Outcome::Execute { prompt: go } = plan::answer_plan(session.as_ref(), &dom(), writer.as_ref(), review, "me", Verdict::Edit("1. tiny cache".into()), permit).await.unwrap() else { panic!("edit approves") };
    assert!(go.contains("1. tiny cache") && !gate.active("p1"));
    assert_eq!(dom().root().unwrap().str_attr(attr::MODE), Some("normal"));
    assert_eq!(dom().get(review).unwrap().attr(attr::ANSWER), Some(&Value::List(vec![Value::from("edit")])));
    assert_eq!(adapter.seen.modes.lock().unwrap().as_slice(), [SessionMode::Normal]);
}

#[tokio::test]
async fn compaction_and_the_advisor_use_the_small_model() {
    let dir = tempfile::tempdir().unwrap();
    let adapter = EchoAdapter::default();
    let lib = library(dir.path());
    let turns = two_turns(&lib, &adapter).await;
    let live = lib.live("s1").unwrap();
    let source = live.writer.with_dom(Dom::clone);
    let running = adapter.resume(config("s1"), &source, live.writer.clone()).await.unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let answers = Mutex::new(vec!["They said first and second.", "You ignored the rule.", "OK."]);
    let log = asked.clone();
    let model: Summarize = Arc::new(move |_: String, prompt: String| -> BoxFuture<'static, Result<String>> {
        log.lock().unwrap().push(prompt);
        let answer = answers.lock().unwrap().remove(0).to_owned();
        Box::pin(async move { Ok(answer) })
    });
    let request = loa_session::Compaction { running: running.as_ref(), source: &source, source_sink: live.writer.as_ref(), next: config("s1-c"), smol_model: "smol", instructions: Some("keep it short") };
    loa_session::compact(&adapter, &lib, &model, request).await.unwrap().unwrap();
    assert!(asked.lock().unwrap()[0].contains("user: first") && asked.lock().unwrap()[0].contains("keep it short"));
    let context = adapter.seen.contexts.lock().unwrap()[1].clone().unwrap();
    assert!(context.contains("They said first and second.") && !context.contains("user: first"), "{context}");
    let dom = lib.load("s1").unwrap();
    let compaction = dom.iter().find(|n| n.kind == K::Compaction).unwrap();
    assert_eq!(compaction.attr(attr::COVERS), Some(&Value::List(turns.iter().map(|t| Value::Int(t.0 as i64)).collect())));
    assert_eq!(root_of(&lib, "s1-c").str_attr(attr::PARENT_SESSION), Some("s1"));

    let advisor = Advisor::new(model);
    let note = advisor.review(&dom, turns[0], Some("Use tabs.")).await.unwrap().unwrap();
    assert!(asked.lock().unwrap()[1].contains("Use tabs.") && asked.lock().unwrap()[1].contains("user: first"));
    let message = hooks::record_note(live.writer.as_ref(), turns[0], &note).unwrap();
    assert_eq!(live.writer.with_dom(|d| d.get(message).unwrap().str_attr(attr::BY).map(str::to_owned)).as_deref(), Some(hooks::ADVISOR));
    assert_eq!(advisor.review(&dom, turns[0], None).await.unwrap(), None, "OK means no note");
}

#[test]
fn rules_feed_the_context_and_each_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (home, cwd) = (dir.path().join("home"), dir.path().join("project"));
    for (path, text) in [
        (home.join(".omp/agent/rules/style.md"), "Use tabs."),
        (cwd.join(".omp/rules/style.md"), "---\nalwaysApply: true\n---\nUse four spaces."),
        (cwd.join(".omp/rules/db.md"), "---\ndescription: \"Database migrations\"\nglobs: migrations/**\n---\nNever drop columns."),
    ] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let rules = hooks::discover_rules(&cwd, &home);
    assert_eq!(rules.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["db", "style"]);
    let text = hooks::rules_context(&rules).unwrap();
    assert!(text.contains("Use four spaces.") && !text.contains("Use tabs."), "project overrides global: {text}");
    assert!(text.contains("db: Database migrations") && !text.contains("Never drop"), "{text}");
    let mut config = config("h1");
    let mut turn_hooks = TurnHooks::start(&mut config, Some(text.clone()));
    assert!(config.context.as_deref().unwrap().contains("Use four spaces."));
    assert_eq!(turn_hooks.before_turn(Some(text), "go"), "go");
    turn_hooks.advise("Mind the rule.".into());
    let sent = turn_hooks.before_turn(Some("Use tabs only.".into()), "next");
    assert!(sent.starts_with("[The project rules changed]\nUse tabs only.") && sent.contains("[Advisor note on your last turn]\nMind the rule.") && sent.ends_with("next"), "{sent}");
}
