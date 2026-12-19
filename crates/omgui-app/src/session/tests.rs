use super::*;
use omgui_bus_api::NodeKey;
use omgui_core_api::Role;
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
    for (before, edits) in [(0, 256), (4096, 256), (4096, 4096)] {
        for _ in 0..before { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
        for i in 0..edits {
            writer.commit(Draft::set_text(a, if i % 2 == 0 { "x" } else { "y" })).unwrap();
            if before > 0 { writer.commit(Draft::append(noise, "x")).unwrap(); }
        }
        let through = writer.seq();
        tokio::time::timeout(wait, async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
        }).await.unwrap();
    }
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
    for rebind in [false, true] {
        check_waiting_card_edits(rebind).await;
    }
}

async fn check_waiting_card_edits(rebind: bool) {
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
    tokio::time::timeout(Duration::from_secs(2), async {
        while !app.snapshot(id).unwrap().iter().any(|node| plan::is_app_plan(&app.snapshot(id).unwrap(), node.id)) {
            feed.recv().await.unwrap();
        }
    }).await.unwrap();
    if rebind {
        writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Cancelled)], "")).unwrap();
        app.retire(id, &app.binding(id).unwrap()).unwrap().await.unwrap();
        app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
    }
    let order = app.library().live(id).unwrap().reviews;
    let (_, mut projected) = writer.watch(|_| ((), order), Change::project, Revision::apply);
    let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
    let guard = answers.lock().await;
    for n in 0..if rebind { 1 } else { 8192 } {
        writer.commit(Draft::set_text(if n % 2 == 0 { first } else { second }, if n % 4 < 2 { "x" } else { "y" })).unwrap();
    }
    let batch = projected.recv().await.unwrap();
    assert!(batch.reviews.is_empty());
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    }).await.unwrap();
    drop(guard);
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|node| node.is_waiting_decision() && plan::is_app_plan(&dom, node.id)).count(), 1);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn seeded_plan_drains_one_turn_not_the_edit_history_or_unrelated_appends() {
    for unrelated in [false, true] {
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
        let filler = turn(TurnStatus::Cancelled);
        let noise = message(filler, "");
        let a = turn(TurnStatus::Done);
        let text = message(a, "A");
        let mut feed = app.subscribe();
        app.bind(id, Arc::from(running)).unwrap();
        let (_, mut projected) = writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
        for n in 0..12288 {
            if n == 4096 { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
            writer.commit(if unrelated && n >= 4096 { Draft::append(noise, "z") }
                else { Draft::set_text(text, if n % 2 == 0 { "x" } else { "y" }) }).unwrap();
        }
        assert!(reviews.has_candidates());
        let batch = projected.recv().await.unwrap();
        assert!(matches!(batch.reviews.as_slice(), [Review::Plan(_)]));
        let through = writer.seq();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq > through) {}
        }).await.unwrap();
        let snapshot = app.snapshot(id).unwrap();
        assert_eq!(snapshot.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["y"]);
        assert!(!reviews.has_candidates());
        let card = snapshot.iter().find(|n| waiting(n)).unwrap().id;
        approve_and_check(&app, id, card, "y").await;
        app.shutdown().await.unwrap();
    }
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
    let schedules = ["continuous", "drained", "unpolled", "parked", "withdraw", "return", "expose"];
    let cuts = [0, 4095, 4096].into_iter().flat_map(|n| [(n, true), (n, false)]);
    for (schedule, (fillers, restore)) in schedules.into_iter().flat_map(|s| cuts.clone().map(move |cut| (s, cut))) {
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
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let plan = |text| writer.commit(Draft::insert(turn(TurnStatus::Done), ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        let filler = turn(TurnStatus::Cancelled);
        let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
        let initial = answers.clone().lock_owned().await;
        for _ in 0..fillers { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
        let prior = matches!(schedule, "withdraw" | "return").then(|| {
            let text = plan("prior");
            writer.commit(Draft::set_text(text, "")).unwrap();
            writer.with_dom(|dom| dom.get(text).unwrap().parent)
        });
        if schedule == "return" {
            writer.commit(Draft::set(prior.unwrap(), attr::STATUS, TurnStatus::Cancelled)).unwrap();
            let through = writer.seq();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
            }).await.unwrap();
        }
        let a = plan("A1");
        writer.commit(Draft::set_text(a, "A2")).unwrap();
        let newer = (schedule == "expose").then(|| {
            writer.commit(Draft::insert(root, ElementKind::Todo, [(attr::STATE, "in_progress")], "Revise the plan")).unwrap().node
        });
        if matches!(schedule, "drained" | "withdraw" | "expose" | "return") {
            writer.commit(Draft::set_text(a, "")).unwrap();
            if schedule != "return" {
                let through = writer.seq();
                tokio::time::timeout(Duration::from_secs(2), async {
                    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
                }).await.unwrap();
            }
            plan("B");
            if let Some(prior) = prior {
                let status = if schedule == "return" { TurnStatus::Done } else { TurnStatus::Cancelled };
                writer.commit(Draft::set(prior, attr::STATUS, status)).unwrap();
            }
            if let Some(step) = newer { writer.commit(Draft::remove(step)).unwrap(); }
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
        assert!(!writer.with_dom(|dom| dom.iter().any(waiting)), "premature card: {schedule} {fillers}");
        if restore { writer.commit(Draft::set_text(a, "A3")).unwrap(); }
        drop(second);
        let card = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(card) = writer.with_dom(|dom| dom.iter().find(|n| waiting(n)).map(|n| n.id)) { break card; }
                feed.recv().await.unwrap();
            }
        }).await.unwrap();
        let expected = if restore { "A3" } else { "B" };
        assert_eq!(app.snapshot(id).unwrap().get(card).unwrap().text, expected, "{schedule} {fillers}");
        approve_and_check(&app, id, card, expected).await;
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn committed_plan_order_survives_step_changes_and_ignores_transient_readiness() {
    for schedule in ["drained", "paused", "late", "rebound"] {
        for history in ["reopen", "remove", "done first", "blank first"] {
            check_committed_plan(schedule, history).await;
        }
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
    let card = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(card) = writer.with_dom(|dom| dom.iter().find(|n| waiting(n)).map(|n| n.id)) { break card; }
            feed.recv().await.unwrap();
        }
    }).await.unwrap_or_else(|_| panic!("missing card: {schedule} {history}"));
    let snapshot = app.snapshot(id).unwrap();
    assert_eq!(snapshot.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["B"], "{schedule} {history}");
    approve_and_check(&app, id, card, "B").await;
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
    let messages = (0..64).map(|i| {
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "")).unwrap().node;
        writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], format!("Plan {i}"))).unwrap().node
    }).collect::<Vec<_>>();
    for &message in &messages[..63] { writer.commit(Draft::set_text(message, " ")).unwrap(); }
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq > through) {}
    }).await.unwrap();
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["Plan 63"]);
    approve_and_check(&app, id, dom.iter().find(|n| waiting(n)).unwrap().id, "Plan 63").await;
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
    let mut first = None;
    for _ in 0..64 {
        let node = propose("A");
        first.get_or_insert(node);
        writer.commit(Draft::set(node, attr::STATUS, TurnStatus::Cancelled)).unwrap();
    }
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
    }).await.unwrap();
    let (_, mut projected) = writer.watch(|_| ((), reviews.clone()), Change::project, Revision::apply);
    for i in 0..64 {
        let empty = turn(TurnStatus::Running);
        writer.commit(Draft::set(empty, attr::STATUS, TurnStatus::Done)).unwrap();
        writer.commit(Draft::set(empty, attr::STATUS, TurnStatus::Cancelled)).unwrap();
        writer.commit(Draft::set(newer, attr::STATE, if i % 2 == 0 { "done" } else { "in_progress" })).unwrap();
    }
    let batch = projected.recv().await.unwrap();
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
    }).await.unwrap();
    assert_eq!(batch.reviews.iter().filter(|review| matches!(review, Review::Plan(_))).count(), 0);
    assert!(!reviews.has_candidates());
    propose("B");
    writer.commit(Draft::set(first.unwrap(), attr::STATUS, TurnStatus::Done)).unwrap();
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
    for _ in 0..4096 { message(a, ""); }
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
