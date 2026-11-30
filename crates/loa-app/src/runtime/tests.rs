//! The headless lifecycle against a scripted omp2 child: start with a prompt, stream a turn, close, reopen.

use std::sync::Arc;

use loa_bus::{Authorize, Bus, JournalOptions, NodeKey, Policy, SessionId, Store};
use loa_contracts::harness::{HarnessTraits, Prompt};
use loa_core::{Dom, Draft, ElementKind, TurnStatus, attr};
use loa_harness::kit::EngineAdapter;
use loa_harness::testing::FakeProcess;
use loa_session::library::Library;
use loa_util::error::{Errc, Result, fail};

use super::feed::Source;
use super::harnesses::{Harness, Harnesses};
use super::lifecycle::{Command, RuntimeEvent, Transition};
use super::session::{SessionEvent, WriterFeed};
use super::{Runtime, RuntimeParts};

const SCRIPT: &str = r#"< set_dom_subscription sub
> {"type":"response","id":{{sub}},"success":true}
< get_state st
> {"type":"response","id":{{st}},"success":true,"data":{"sessionId":"native-1"}}
< prompt p
> {"type":"response","id":{{p}},"success":true}
> {"kind":"patch@1","data":{"ops":[["ins",3,null,{"tag":"turn","props":[["id","t1"]]}],["ins",5,null,{"tag":"user","props":[["text","hi"]]}],["ins",5,6,{"tag":"assistant"}],["ins",7,null,{"tag":"assistant-content","props":[["kind","text"],["text","Hello"]]}]]}}
> {"type":"agent_end"}
"#;

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> Result<()> { fail(Errc::PermissionDenied, "local only") }
}

/// Runs every effect of `transition` and dispatches its completion; the events of all of it, in order.
async fn settle(runtime: &mut Runtime, transition: Transition) -> Vec<RuntimeEvent> {
    let (mut events, mut effects) = (transition.events, transition.effects);
    while let Some(effect) = effects.pop() {
        let next = runtime.dispatch(Command::Completed(effect.await));
        effects.extend(next.effects);
        events.extend(next.events);
    }
    events
}

fn turn_done(dom: &Dom) -> bool {
    dom.iter().any(|n| n.kind == ElementKind::Turn && n.str_attr(attr::STATUS).and_then(TurnStatus::parse) == Some(TurnStatus::Done))
}

#[tokio::test]
async fn a_prompted_start_streams_its_turn_closes_and_reopens_from_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProcess::install(dir.path(), SCRIPT).unwrap();
    let store = Store::new(dir.path().join("sessions"), JournalOptions::default()).unwrap();
    let library = Arc::new(Library::new(store, Arc::new(Bus::new()), NodeKey([1; 32]), Arc::new(LocalOnly)));
    let adapter = Arc::new(EngineAdapter { dialect: &loa_harness::omp2::DIALECT, executable: fake.executable().to_owned() });
    let mut harnesses = Harnesses::default();
    harnesses.add(Harness {
        id: loa_harness::omp2::HARNESS.into(), label: "omp2".into(), adapter, available: true, detail: None, executable: Some(fake.executable().to_owned()),
        configured: None, availability: None, traits: HarnessTraits::default(), program: "omp",
    });
    let parts = RuntimeParts { library, harnesses, node: "owner".into(), cwd: dir.path().into(), project: None, access: None };
    let mut runtime = Runtime::new(parts);
    runtime.sessions_mut().harness = Some(loa_harness::omp2::HARNESS.into());

    let prompt = Prompt { text: "hi".into(), by: "owner".into(), ..Prompt::default() };
    let prepared = runtime.dispatch(Command::Start { prompt: Some(prompt) });
    let Some(RuntimeEvent::PrepareSession { operation, config, .. }) = prepared.events.into_iter().next() else { panic!("a start prepares its config") };
    let launched = runtime.dispatch(Command::Prepared { operation, config });
    let events = settle(&mut runtime, launched).await;
    let id = events.iter().find_map(|e| if let RuntimeEvent::SessionStarted(id) = e { Some(id.clone()) } else { None }).expect("the session started");
    let send = events.into_iter().find_map(|e| if let RuntimeEvent::SendRequested { prompt, .. } = e { Some(prompt) } else { None }).expect("the prompt follows");
    let sent = runtime.dispatch(Command::Send(send));
    assert!(!settle(&mut runtime, sent).await.iter().any(|e| matches!(e, RuntimeEvent::Notice(_))));
    assert!(runtime.sessions().is_active(id.as_str()) && runtime.sessions().get(id.as_str()).unwrap().is_busy());

    let mut feed = WriterFeed::new(Arc::clone(runtime.sessions().get(id.as_str()).unwrap().writer()), Policy::every_patch(256));
    while runtime.sessions().get(id.as_str()).unwrap().is_busy() {
        let mut batch = runtime.begin_feed(id.clone(), feed.next().await.expect("the feed runs until the turn ends"));
        while runtime.advance_feed(&mut batch).is_some() {}
    }
    assert!(turn_done(runtime.sessions().get(id.as_str()).unwrap().dom()), "the streamed turn ended");

    let close = runtime.dispatch(Command::Close { id: id.clone(), delete: false });
    let closed = settle(&mut runtime, close).await;
    assert!(closed.iter().any(|e| matches!(e, RuntimeEvent::Session(SessionEvent::Closed(_)))));
    assert!(!closed.iter().any(|e| matches!(e, RuntimeEvent::Notice(_))), "the harness shut down cleanly");
    assert_eq!(fake.received().last().map(|f| f["type"].clone()), Some("quit".into()));

    let reopened = runtime.dispatch(Command::Open(id.clone()));
    assert!(matches!(reopened.events.as_slice(), [RuntimeEvent::Session(SessionEvent::Activated(Some(_)))]));
    assert!(turn_done(runtime.sessions().active().unwrap().dom()), "the journal kept the turn");
}
