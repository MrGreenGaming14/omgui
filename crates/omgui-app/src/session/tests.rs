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
