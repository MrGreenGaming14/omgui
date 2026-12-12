use super::*;
use omgui_bus::NodeKey;
use omgui_core::Role;
use omgui_harness::testing::ScriptedAdapter;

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
        assert_eq!(reviews.seed(), [a]);
        let batch = projected.recv().await.unwrap();
        assert!(matches!(batch.reviews.as_slice(), [Review::Plan(turn)] if *turn == a));
        let through = writer.seq();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq > through) {}
        }).await.unwrap();
        let snapshot = app.snapshot(id).unwrap();
        assert_eq!(snapshot.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["y"]);
        assert!(reviews.seed().is_empty());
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
    for (fillers, restore) in [0, 4095, 4096].into_iter().flat_map(|n| [(n, true), (n, false)]) {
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
        let initial = answers.lock().await;
        for _ in 0..fillers { writer.commit(Draft::set(filler, attr::STATUS, TurnStatus::Cancelled)).unwrap(); }
        let a = plan("A1");
        writer.commit(Draft::set_text(a, "A2")).unwrap();
        plan("B");
        writer.commit(Draft::set_text(a, "")).unwrap();
        tokio::task::yield_now().await;
        let mut next = Box::pin(answers.lock());
        assert!(futures::poll!(&mut next).is_pending());
        drop(initial);
        assert!(futures::poll!(&mut next).is_pending(), "observer must be first in the FIFO");
        let second = tokio::time::timeout(Duration::from_secs(2), next).await.unwrap();
        assert!(!writer.with_dom(|dom| dom.iter().any(waiting)));
        if restore { writer.commit(Draft::set_text(a, "A3")).unwrap(); }
        drop(second);
        let card = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(card) = writer.with_dom(|dom| dom.iter().find(|n| waiting(n)).map(|n| n.id)) { break card; }
                feed.recv().await.unwrap();
            }
        }).await.unwrap();
        let expected = if restore { "A3" } else { "B" };
        assert_eq!(app.snapshot(id).unwrap().get(card).unwrap().text, expected);
        approve_and_check(&app, id, card, expected).await;
        app.shutdown().await.unwrap();
    }
}
