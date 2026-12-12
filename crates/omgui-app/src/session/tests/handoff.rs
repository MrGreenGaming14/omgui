use super::*;

#[tokio::test]
async fn only_a_still_permitted_head_can_spend_an_answer_wait() {
    let mut failures = Vec::new();
    for change in ["blank A", "remove B", "remove A"] {
        for schedule in ["together", "split", "rebind"] {
            for restore in [false, true] {
                let (early, actual) = parked(change, schedule, restore).await;
                let expected = match change {
                    "remove B" => "A2",
                    "remove A" => if restore { "B3" } else { "C" },
                    _ => if restore { "A3" } else { "B" },
                };
                if early != (change == "remove B") || actual != expected {
                    failures.push((change, schedule, restore, early, actual));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

async fn parked(change: &str, schedule: &str, restore: bool) -> (bool, String) {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([11; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    let id = "handoff";
    let mut feed = app.subscribe();
    let running = app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
        approval_mode: Some("always-ask".into()), ..Default::default()
    }).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let propose = |text| {
        let status = if change == "remove B" { TurnStatus::Done } else { TurnStatus::Running };
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let msg = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        if status == TurnStatus::Running { writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap(); }
        (turn, msg)
    };
    let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
    let first = answers.clone().lock_owned().await;
    let (a, ma) = propose("A1");
    if change != "remove A" {
        writer.commit(Draft::set_text(ma, "")).unwrap();
        if schedule == "split" {
            let through = writer.seq();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq == through) {}
            }).await.unwrap();
        }
    } else if schedule == "split" {
        tokio::task::yield_now().await;
    }
    let (b, mb) = propose("B");
    if change == "remove A" {
        writer.commit(Draft::set_text(mb, "")).unwrap();
        propose("C");
    } else {
        writer.commit(Draft::set_text(ma, "A2")).unwrap();
    }
    let (answers, first) = if schedule == "rebind" {
        let retiring = app.retire(id, &running).unwrap();
        drop(first);
        retiring.await.unwrap();
        let replacement = app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
        assert!(Arc::ptr_eq(&writer, &app.library().live(id).unwrap().writer));
        let answers = answer_lock(&app.slot(id).unwrap(), &replacement).unwrap();
        let guard = answers.clone().lock_owned().await;
        (answers, guard)
    } else { (answers, first) };
    tokio::task::yield_now().await;
    let mut next = Box::pin(answers.lock());
    assert!(futures::poll!(&mut next).is_pending());
    writer.commit(match change {
        "remove A" => Draft::remove(a),
        "remove B" => Draft::remove(b),
        _ => Draft::set_text(ma, ""),
    }).unwrap();
    drop(first);
    assert!(futures::poll!(&mut next).is_pending(), "observer must already be parked");
    let second = next.await;
    let guard = if change == "remove A" {
        // A disappeared during the first wait. B is now the blank head.
        let mut third = Box::pin(answers.lock());
        assert!(futures::poll!(&mut third).is_pending());
        drop(second);
        third.await
    } else { second };
    let early = writer.with_dom(|dom| dom.iter().any(waiting));
    if restore {
        let (msg, text) = if change == "remove A" { (mb, "B3") } else { (ma, "A3") };
        writer.commit(Draft::set_text(msg, text)).unwrap();
    }
    drop(guard);
    let (card, text) = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(card) = writer.with_dom(|dom| dom.iter().find(|n| waiting(n)).map(|n| (n.id, n.text.clone()))) { break card; }
            feed.recv().await.unwrap();
        }
    }).await.unwrap();
    approve_and_check(&app, id, card, &text).await;
    app.shutdown().await.unwrap();
    (early, text)
}
