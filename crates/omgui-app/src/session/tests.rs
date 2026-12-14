use super::*;
use omgui_bus::NodeKey;
use omgui_core::Role;
use omgui_harness::testing::ScriptedAdapter;

mod handoff;

#[tokio::test]
async fn restored_head_cannot_lend_its_interval_to_a_new_successor() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([17; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    let id = "restored";
    app.start("scripted", SessionConfig { session_id: id.into(), cwd: data.path().into(),
        mode: Some(SessionMode::Plan), approval_mode: Some("always-ask".into()), ..Default::default() }).await.unwrap();
    let Live { writer, reviews, .. } = app.library().live(id).unwrap();
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
    let text = |parent, value| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], value)).unwrap().node;
    let a = turn(TurnStatus::Done);
    let message = text(a, "A");
    writer.commit(Draft::set_text(message, "")).unwrap();
    writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Cancelled)).unwrap();
    let b = turn(TurnStatus::Running);
    text(b, "B");
    writer.commit(Draft::set(b, attr::STATUS, TurnStatus::Done)).unwrap();
    text(turn(TurnStatus::Done), "C");
    writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Done)).unwrap();
    let wait = || writer.with_dom(|dom| reviews.opportunity(dom, dom.seq()).unwrap());
    let dispatch = |wait| writer.with_dom(|dom| reviews.after_wait(dom, wait).map(|(_, text)| text.to_owned()));
    assert_eq!(dispatch(wait()), None);
    let continuous = wait();
    writer.commit(Draft::set_text(message, "A2")).unwrap();
    let reattached = wait();
    writer.commit(Draft::remove(b)).unwrap();
    writer.commit(Draft::set_text(message, "")).unwrap();
    assert_eq!(dispatch(continuous), None);
    assert_eq!(dispatch(reattached), None);
    let fresh = wait();
    writer.commit(Draft::set_text(message, "A3")).unwrap();
    assert_eq!(dispatch(fresh).as_deref(), Some("A3"));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn pre_step_edits_publish_without_waiting_for_an_answer_and_only_the_new_plan_wins() {
    for remove_oldest in [false, true] {
        check_pre_step_edits(remove_oldest).await;
    }
}

async fn check_pre_step_edits(remove_oldest: bool) {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([1; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    let id = "history";
    let mut feed = app.subscribe();
    app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), approval_mode: Some("always-ask".into()), ..Default::default()
    }).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
    let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
    let filler = turn(TurnStatus::Cancelled);
    let noise = message(filler, "");
    let a = message(turn(TurnStatus::Done), "A");
    app.set_mode(id, SessionMode::Plan).await.unwrap();
    if remove_oldest {
        let step = writer.with_dom(plan::open_step).unwrap();
        writer.commit(Draft::insert(root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Revise the plan")).unwrap();
        turn(TurnStatus::Cancelled);
        app.retire(id, &app.binding(id).unwrap()).unwrap().await.unwrap();
        app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
        writer.commit(Draft::set_text(a, "before removal")).unwrap();
        writer.commit(Draft::remove(step)).unwrap();
    }
    let wait = Duration::from_secs(2);
    let through = writer.seq();
    tokio::time::timeout(wait, async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
    }).await.unwrap();
    let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
    let guard = answers.lock().await;
    for text in ["x", "y", "x"] {
        writer.commit(Draft::set_text(a, text)).unwrap();
        writer.commit(Draft::append(noise, "x")).unwrap();
    }
    let through = writer.seq();
    tokio::time::timeout(wait, async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
    }).await.unwrap();
    drop(guard);
    message(turn(TurnStatus::Done), "B");
    tokio::time::timeout(wait, async {
        while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
    }).await.unwrap();
    writer.with_dom(|dom| assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["B"]));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn waiting_card_does_not_retain_obsolete_alternating_edits() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([2; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    let id = "obsolete";
    let mut feed = app.subscribe();
    app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), approval_mode: Some("always-ask".into()), ..Default::default()
    }).await.unwrap();
    app.set_mode(id, SessionMode::Plan).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = || writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "")).unwrap().node;
    let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
    let first = message(turn(), "first");
    let second = message(turn(), "second");
    let (card, original) = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(card) = writer.with_dom(|dom| dom.iter().find(|n| waiting(n)).map(|n| (n.id, n.text.clone()))) {
                break card;
            }
            feed.recv().await.unwrap();
        }
    }).await.unwrap();
    let order = app.library().live(id).unwrap().reviews;
    let (_, mut projected) = writer.watch(|_| ((), order), Change::project, Revision::apply);
    let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
    let guard = answers.lock().await;
    for (message, text) in [(first, "x"), (second, "x"), (first, "y"), (second, "y")] {
        writer.commit(Draft::set_text(message, text)).unwrap();
    }
    let batch = projected.recv().await.unwrap();
    assert!(batch.reviews.is_empty());
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    }).await.unwrap();
    drop(guard);
    writer.with_dom(|dom| {
        assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| (n.id, n.text.as_str())).collect::<Vec<_>>(),
            [(card, original.as_str())]);
    });
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn seeded_plan_drains_one_turn_not_the_edit_history_or_unrelated_appends() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([3; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("scripted");
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    let id = "seeded";
    let Live { writer, reviews, .. } = app.library().create(id).unwrap();
    let running = omgui_contracts_harness::Adapter::start(&adapter, SessionConfig {
        session_id: id.into(), cwd: data.path().into(), app_plan: true,
        approval_mode: Some("always-ask".into()), ..Default::default()
    }, writer.clone()).await.unwrap();
    let dom = writer.with_dom(Dom::clone);
    plan::begin(&dom, writer.as_ref()).unwrap();
    let root = dom.root().unwrap().id;
    let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
    let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
    let noise = message(turn(TurnStatus::Cancelled), "");
    let text = message(turn(TurnStatus::Done), "A");
    let mut feed = app.subscribe();
    app.bind(id, Arc::from(running)).unwrap();
    let (_, mut projected) = writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
    writer.commit(Draft::set_text(text, "x")).unwrap();
    writer.commit(Draft::append(noise, "first")).unwrap();
    writer.commit(Draft::set_text(text, "y")).unwrap();
    let through = writer.commit(Draft::append(noise, "last")).unwrap().seq;
    assert!(reviews.has_candidates());
    let batch = projected.recv().await.unwrap();
    assert!(matches!(batch.reviews.as_slice(), [Review::Plan(_)]));
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq > through) {}
    }).await.unwrap();
    let snapshot = app.snapshot(id).unwrap();
    assert_eq!(snapshot.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["y"]);
    assert!(!reviews.has_candidates());
    app.shutdown().await.unwrap();
}

async fn approve_and_check(app: &Application, id: &str, card: NodeId, text: &str) {
    app.answer(id, card, omgui_contracts_harness::Answer {
        values: vec![answer::APPROVE.into()], by: "operator".into(), ..Default::default()
    }).await.unwrap();
    let dom = app.snapshot(id).unwrap();
    let mut prompts = dom.iter().filter(|n| n.is_user_message());
    assert!(prompts.next().unwrap().text.ends_with(&format!("\n\n{text}")));
    assert!(prompts.next().is_none());
}

#[tokio::test]
async fn answer_lock_handoff_rechecks_the_earlier_plan_before_the_competitor() {
    for (schedule, restore) in [("continuous", true), ("drained", false), ("unpolled", true), ("parked", false)] {
        let data = tempfile::tempdir().unwrap();
        let app = Application::open_local(data.path().into(), NodeKey([4; 32]), "local".into()).unwrap();
        app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
        let id = "handoff";
        let mut feed = app.subscribe();
        let running = app.start("scripted", SessionConfig {
            session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
            approval_mode: Some("always-ask".into()), ..Default::default()
        }).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let plan = |text| {
            let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "")).unwrap().node;
            writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node
        };
        let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
        let initial = answers.clone().lock_owned().await;
        let a = plan("A1");
        writer.commit(Draft::set_text(a, "A2")).unwrap();
        if schedule == "drained" {
            let through = writer.commit(Draft::set_text(a, "")).unwrap().seq;
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
            }).await.unwrap();
            plan("B");
        } else {
            plan("B");
            writer.commit(Draft::set_text(a, "")).unwrap();
        }
        let (answers, initial) = if !matches!(schedule, "unpolled" | "parked") {
            (answers, initial)
        } else {
            if schedule == "parked" { tokio::task::yield_now().await; }
            let retiring = app.retire(id, &running).unwrap();
            drop(initial);
            assert_eq!(answers.try_lock().is_err(), schedule == "parked");
            retiring.await.unwrap();
            let replacement = app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
            assert!(Arc::ptr_eq(&writer, &app.library().live(id).unwrap().writer));
            let answers = answer_lock(&app.slot(id).unwrap(), &replacement).unwrap();
            let guard = answers.clone().lock_owned().await;
            (answers, guard)
        };
        tokio::task::yield_now().await;
        let mut next = Box::pin(answers.lock());
        assert!(futures::poll!(&mut next).is_pending());
        drop(initial);
        assert!(futures::poll!(&mut next).is_pending(), "observer must be first in the FIFO");
        let second = tokio::time::timeout(Duration::from_secs(2), next).await.unwrap();
        assert!(!writer.with_dom(|dom| dom.iter().any(waiting)), "premature card: {schedule}, restore={restore}");
        if restore { writer.commit(Draft::set_text(a, "A3")).unwrap(); }
        drop(second);
        let card = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(card) = writer.with_dom(|dom| dom.iter().find(|n| waiting(n)).map(|n| n.id)) { break card; }
                feed.recv().await.unwrap();
            }
        }).await.unwrap();
        let expected = if restore { "A3" } else { "B" };
        assert_eq!(app.snapshot(id).unwrap().get(card).unwrap().text, expected, "{schedule}, restore={restore}");
        if schedule == "parked" { approve_and_check(&app, id, card, expected).await; }
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn committed_plan_order_survives_step_changes_and_ignores_transient_readiness() {
    for (schedule, history) in [("drained", "reopen"), ("paused", "remove"), ("late", "done first"), ("rebound", "blank first")] {
        check_committed_plan(schedule, history).await;
    }
}

async fn check_committed_plan(schedule: &str, history: &str) {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([5; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("scripted");
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    let id = "committed";
    let config = SessionConfig {
        session_id: id.into(), cwd: data.path().into(), app_plan: true, mode: Some(SessionMode::Plan),
        approval_mode: Some("always-ask".into()), ..Default::default()
    };
    let writer = app.library().create(id).unwrap().writer;
    let running = Arc::from(omgui_contracts_harness::Adapter::start(&adapter, config.clone(), writer.clone()).await.unwrap());
    let dom = writer.with_dom(Dom::clone);
    let root = dom.root().unwrap().id;
    let step = plan::begin(&dom, writer.as_ref()).unwrap();
    let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
    let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
    let mut feed = app.subscribe();
    if schedule != "late" { app.bind(id, Arc::clone(&running)).unwrap(); }
    let split = matches!(history, "reopen" | "remove");
    let change = if split {
        if history == "reopen" { writer.commit(Draft::set(step, attr::STATE, "done")).unwrap(); }
        let b = turn(TurnStatus::Running);
        message(b, "B");
        let newer = writer.commit(Draft::insert(root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Revise the plan")).unwrap().node;
        writer.commit(Draft::set(b, attr::STATUS, TurnStatus::Done)).unwrap();
        newer
    } else {
        let a = turn(TurnStatus::Running);
        let text = message(a, "x");
        let mut batch = [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(text, "")];
        if history == "blank first" { batch.reverse(); }
        writer.commit_batch_if_revision(writer.seq(), batch).unwrap();
        text
    };
    if schedule == "drained" {
        let through = writer.seq();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
        }).await.unwrap();
    }
    if schedule == "rebound" { app.retire(id, &running).unwrap().await.unwrap(); }
    if split {
        if history == "reopen" { writer.commit(Draft::set(step, attr::STATE, "in_progress")).unwrap(); }
        writer.commit(Draft::remove(change)).unwrap();
    } else {
        message(turn(TurnStatus::Done), "B");
        writer.commit(Draft::set_text(change, "A2")).unwrap();
    }
    if schedule == "late" { app.bind(id, running).unwrap(); }
    if schedule == "rebound" { app.resume(id, config).await.unwrap(); }
    tokio::time::timeout(Duration::from_secs(2), async {
        while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
    }).await.unwrap_or_else(|_| panic!("missing card: {schedule} {history}"));
    writer.with_dom(|dom| {
        assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["B"], "{schedule} {history}");
    });
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn unusable_plan_does_not_hold_up_journal_publication_on_attach() {
    for atomic in [true, false] {
        let data = tempfile::tempdir().unwrap();
        let app = Application::open_local(data.path().into(), NodeKey([6; 32]), "local".into()).unwrap();
        let adapter = ScriptedAdapter::new("scripted");
        app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
        let id = "empty";
        let writer = app.library().create(id).unwrap().writer;
        let running = omgui_contracts_harness::Adapter::start(&adapter, SessionConfig {
            session_id: id.into(), cwd: data.path().into(), app_plan: true,
            approval_mode: Some("always-ask".into()), ..Default::default()
        }, writer.clone()).await.unwrap();
        let dom = writer.with_dom(Dom::clone);
        plan::begin(&dom, writer.as_ref()).unwrap();
        let root = dom.root().unwrap().id;
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        let a = turn(TurnStatus::Running);
        let text = message(a, "x");
        let changes = [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(text, "")];
        if atomic { writer.commit_batch_if_revision(writer.seq(), changes).unwrap(); }
        else { for draft in changes { writer.commit(draft).unwrap(); } }
        let noise = message(turn(TurnStatus::Cancelled), "");
        let mut feed = app.subscribe();
        app.bind(id, Arc::from(running)).unwrap();
        let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
        let guard = answers.lock().await;
        let through = writer.commit(Draft::append(noise, "noise")).unwrap().seq;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
        }).await.unwrap_or_else(|_| panic!("Journal stalled: atomic={atomic}"));
        assert!(!writer.with_dom(|dom| dom.iter().any(waiting)));
        drop(guard);
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn blank_predecessors_leave_one_executable_plan() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([7; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    let id = "prefix";
    let mut feed = app.subscribe();
    app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
        approval_mode: Some("always-ask".into()), ..Default::default()
    }).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
    }).await.unwrap();
    let [first, second, _] = ["Plan 0", "Plan 1", "Plan 2"].map(|text| {
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "")).unwrap().node;
        writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node
    });
    for message in [first, second] { writer.commit(Draft::set_text(message, " ")).unwrap(); }
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq > through) {}
    }).await.unwrap();
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["Plan 2"]);
    approve_and_check(&app, id, dom.iter().find(|n| waiting(n)).unwrap().id, "Plan 2").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_plans_stay_out_of_step_replay_but_recover_their_order_when_done() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([8; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    let id = "withdrawn";
    let mut feed = app.subscribe();
    app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
        approval_mode: Some("always-ask".into()), ..Default::default()
    }).await.unwrap();
    let Live { writer, reviews, .. } = app.library().live(id).unwrap();
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let newer = writer.commit(Draft::insert(root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Revise the plan")).unwrap().node;
    let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
    let propose = |text| {
        let node = turn(TurnStatus::Done);
        writer.commit(Draft::insert(node, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap();
        node
    };
    let [first, other] = ["A", "discarded"].map(propose);
    for node in [first, other] { writer.commit(Draft::set(node, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
    }).await.unwrap();
    let (_, mut projected) = writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
    for state in ["done", "in_progress"] {
        let empty = turn(TurnStatus::Running);
        writer.commit(Draft::set(empty, attr::STATUS, TurnStatus::Done)).unwrap();
        writer.commit(Draft::set(empty, attr::STATUS, TurnStatus::Cancelled)).unwrap();
        writer.commit(Draft::set(newer, attr::STATE, state)).unwrap();
    }
    let batch = projected.recv().await.unwrap();
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
    }).await.unwrap();
    assert_eq!(batch.reviews.iter().filter(|review| matches!(review, Review::Plan(_))).count(), 0);
    assert!(!reviews.has_candidates());
    propose("B");
    writer.commit(Draft::set(first, attr::STATUS, TurnStatus::Done)).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
    }).await.unwrap();
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["A"]);
    approve_and_check(&app, id, dom.iter().find(|n| waiting(n)).unwrap().id, "A").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn blank_tail_on_late_attach_uses_the_surviving_assistant_message() {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([9; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("scripted");
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    let id = "siblings";
    let writer = app.library().create(id).unwrap().writer;
    let running = omgui_contracts_harness::Adapter::start(&adapter, SessionConfig {
        session_id: id.into(), cwd: data.path().into(), app_plan: true,
        approval_mode: Some("always-ask".into()), ..Default::default()
    }, writer.clone()).await.unwrap();
    let dom = writer.with_dom(Dom::clone);
    plan::begin(&dom, writer.as_ref()).unwrap();
    let root = dom.root().unwrap().id;
    let turn = || writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
    let message = |parent, text| writer.commit(Draft::insert(parent, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
    let b = turn();
    message(b, "B");
    let a = turn();
    message(a, "A-base");
    message(a, "");
    message(a, "");
    let draft = message(a, "draft");
    writer.commit_batch_if_revision(writer.seq(), [Draft::set(a, attr::STATUS, TurnStatus::Done), Draft::set_text(draft, "")]).unwrap();
    writer.commit(Draft::set(b, attr::STATUS, TurnStatus::Done)).unwrap();
    let mut feed = app.subscribe();
    app.bind(id, Arc::from(running)).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
    }).await.unwrap();
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["A-base"]);
    approve_and_check(&app, id, dom.iter().find(|n| waiting(n)).unwrap().id, "A-base").await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn parked_plan_rechecks_withdrawal_and_the_active_step_before_submitting() {
    for change in ["cancel", "advance", "restore", "restore after cancel"] {
        let data = tempfile::tempdir().unwrap();
        let app = Application::open_local(data.path().into(), NodeKey([10; 32]), "local".into()).unwrap();
        app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
        let id = "permission";
        let mut feed = app.subscribe();
        let running = app.start("scripted", SessionConfig {
            session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
            approval_mode: Some("always-ask".into()), ..Default::default()
        }).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let propose = |text| {
            let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
            writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap();
            writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
            turn
        };
        let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
        let guard = answers.lock().await;
        let a = propose("A");
        tokio::task::yield_now().await;
        let mut next = Box::pin(answers.lock());
        assert!(futures::poll!(&mut next).is_pending());
        let newer = (change != "cancel").then(|| {
            writer.commit(Draft::insert(root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Revise the plan")).unwrap().node
        });
        if matches!(change, "cancel" | "restore after cancel") {
            writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Cancelled)).unwrap();
        }
        propose("B");
        propose("C");
        if let Some(step) = newer && change != "advance" { writer.commit(Draft::remove(step)).unwrap(); }
        drop(guard);
        assert!(futures::poll!(&mut next).is_pending(), "observer must be first in the FIFO");
        drop(next);
        let through = writer.seq();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq > through) {}
        }).await.unwrap();
        let dom = app.snapshot(id).unwrap();
        let expected = if change == "restore" { "A" } else { "B" };
        assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), [expected], "{change}");
        approve_and_check(&app, id, dom.iter().find(|n| waiting(n)).unwrap().id, expected).await;
        app.shutdown().await.unwrap();
    }
}
