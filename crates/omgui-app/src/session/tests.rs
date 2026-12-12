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
    let (_, mut projected) = writer.watch(|dom| ((), plan::ReviewWindow::new(dom)), Change::project, Revision::apply);
    let answers = answer_lock(&app.slot(id).unwrap(), &app.binding(id).unwrap()).unwrap();
    let guard = answers.lock().await;
    for n in 0..if rebind { 1 } else { 8192 } {
        writer.commit(Draft::set_text(if n % 2 == 0 { first } else { second }, if n % 4 < 2 { "x" } else { "y" })).unwrap();
    }
    let batch = projected.recv().await.unwrap();
    assert!(batch.reviews.is_empty());
    assert!(batch.replay.is_none());
    let through = writer.seq();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    }).await.unwrap();
    drop(guard);
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|node| node.is_waiting_decision() && plan::is_app_plan(&dom, node.id)).count(), 1);
    app.shutdown().await.unwrap();
}
