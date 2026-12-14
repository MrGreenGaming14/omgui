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

#[tokio::test]
async fn a_completed_blank_wait_survives_step_exposure_and_rebinding() {
    for change in ["expose", "reblank", "remove"] {
        for split in [false, true] {
            tokio::time::timeout(Duration::from_secs(3), successor(change, split)).await.unwrap();
        }
    }
}

async fn successor(change: &str, split: bool) {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([12; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    let id = "successor";
    let mut feed = app.subscribe();
    let running = app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
        approval_mode: Some("always-ask".into()), ..Default::default()
    }).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let propose = |text| {
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Running)], "")).unwrap().node;
        let message = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        writer.commit(Draft::set(turn, attr::STATUS, TurnStatus::Done)).unwrap();
        (turn, message)
    };
    let answers = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
    let first = answers.clone().lock_owned().await;
    let (_, a) = propose("A1");
    writer.commit(Draft::set_text(a, "")).unwrap();
    let step = (change == "expose").then(|| writer.commit(Draft::insert(root, ElementKind::Todo,
        [(attr::STATE, "in_progress")], "Revise the plan")).unwrap().node);
    let through = writer.seq();
    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    let (b, _) = propose("B");
    if let Some(step) = step {
        if split { tokio::task::yield_now().await; }
        writer.commit(Draft::remove(step)).unwrap();
    }
    tokio::task::yield_now().await;
    let mut next = Box::pin(answers.clone().lock_owned());
    assert!(futures::poll!(&mut next).is_pending());
    drop(first);
    assert!(futures::poll!(&mut next).is_pending());
    let second = next.await;
    assert!(!writer.with_dom(|dom| dom.iter().any(waiting)));
    if step.is_none() { writer.commit(Draft::set_text(a, "A2")).unwrap(); }
    let (answers, second) = if split && step.is_none() {
        let retiring = app.retire(id, &running).unwrap();
        drop(second);
        retiring.await.unwrap();
        let replacement = app.resume(id, SessionConfig { mode: Some(SessionMode::Plan), ..Default::default() }).await.unwrap();
        assert!(Arc::ptr_eq(&writer, &app.library().live(id).unwrap().writer));
        let answers = answer_lock(&app.slot(id).unwrap(), &replacement).unwrap();
        let guard = answers.clone().lock_owned().await;
        (answers, guard)
    } else { (answers, second) };
    tokio::task::yield_now().await;
    let mut next = Box::pin(answers.lock());
    assert!(futures::poll!(&mut next).is_pending());
    if change == "remove" { writer.commit(Draft::remove(b)).unwrap(); }
    if change == "reblank" { writer.commit(Draft::set_text(a, "")).unwrap(); }
    drop(second);
    assert!(futures::poll!(&mut next).is_pending());
    let third = next.await;
    writer.commit(Draft::set_text(a, "A3")).unwrap();
    drop(third);
    while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
    let dom = app.snapshot(id).unwrap();
    let expected = if change == "remove" { "A2" } else { "B" };
    assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), [expected], "{change} {split}");
    approve_and_check(&app, id, dom.iter().find(|n| waiting(n)).unwrap().id, expected).await;
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_withdrawn_rank_cannot_borrow_a_removed_wake_before_an_advisor() {
    use omgui_settings::app::SessionHook;
    use std::sync::atomic::{AtomicUsize, Ordering};

    for schedule in ["together", "split", "parked"] {
        let data = tempfile::tempdir().unwrap();
        let app = Application::open_local(data.path().into(), NodeKey([13; 32]), "local".into()).unwrap();
        app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
        app.config().edit(|cfg| cfg.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
        let id = "advisor";
        let mut feed = app.subscribe();
        let running = app.start("scripted", SessionConfig {
            session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
            approval_mode: Some("always-ask".into()), ..Default::default()
        }).await.unwrap();
        let writer = app.library().live(id).unwrap().writer;
        let root = writer.with_dom(|dom| dom.root().unwrap().id);
        let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
        let message = |t, text| writer.commit(Draft::insert(t, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        let a = turn(TurnStatus::Done);
        let text = message(a, "A2");
        writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Cancelled)).unwrap();
        let through = writer.seq();
        tokio::time::timeout(Duration::from_secs(2), async {
            while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
        }).await.unwrap();
        let restore = writer.clone();
        let selections = Arc::new(AtomicUsize::new(0));
        let count = selections.clone();
        app.configure_session_services(data.path().into(), Arc::new(move |_| {
            if count.fetch_add(1, Ordering::Relaxed) == 0 { restore.commit(Draft::set_text(text, "A3")).unwrap(); }
            (Arc::new(|_, _| Box::pin(async { Ok("reviewed".into()) })), None)
        }));
        let serial = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
        let guard = serial.lock().await;
        let b = turn(TurnStatus::Done);
        message(b, "B");
        if schedule == "parked" { tokio::task::yield_now().await; }
        writer.commit(Draft::remove(b)).unwrap();
        if schedule == "split" {
            let through = writer.seq();
            tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
            }).await.unwrap();
        }
        writer.commit(Draft::set(turn(TurnStatus::Running), attr::STATUS, TurnStatus::Done)).unwrap();
        writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Done)).unwrap();
        drop(guard);
        tokio::time::timeout(Duration::from_secs(2), async {
            while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
        }).await.unwrap();
        let dom = app.snapshot(id).unwrap();
        assert_eq!(selections.load(Ordering::Relaxed), 2);
        assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), ["A3"]);
        approve_and_check(&app, id, dom.iter().find(|n| waiting(n)).unwrap().id, "A3").await;
        app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn reinstatement_keeps_rank_but_cannot_pass_an_advisor_or_denial() {
    let mut failures = Vec::new();
    for effect in ["advisor", "empty advisor", "denial", "none"] {
        for parked in [false, true] {
            let sent = tokio::time::timeout(Duration::from_secs(3), reinstated(effect, parked)).await.unwrap();
            let expected = if effect == "none" { "A2" } else { "A3" };
            if sent != expected { failures.push((effect, parked, sent)); }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

async fn reinstated(effect: &str, parked: bool) -> String {
    use omgui_settings::app::SessionHook;
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([14; 32]), "local".into()).unwrap();
    let adapter = ScriptedAdapter::new("scripted");
    app.register_adapter(Arc::new(adapter.clone()), &["always-ask"]);
    let id = "reinstated";
    let mut feed = app.subscribe();
    let running = app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
        approval_mode: Some("always-ask".into()), ..Default::default()
    }).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let turn = |status| writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, status)], "")).unwrap().node;
    let a = turn(if effect == "advisor" { TurnStatus::Running } else { TurnStatus::Done });
    let through = writer.seq();
    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    let serial = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
    let first = serial.lock().await;
    let text = writer.commit(Draft::insert(a, ElementKind::Message, [(attr::ROLE, Role::Assistant)], "A2")).unwrap().node;
    let advisor = matches!(effect, "advisor" | "empty advisor");
    if advisor {
        app.config().edit(|cfg| cfg.set_session_hook("scripted", SessionHook::Advisor, true)).unwrap();
        let edit = writer.clone();
        app.configure_session_services(data.path().into(), Arc::new(move |_| {
            edit.commit(Draft::set_text(text, "A3")).unwrap();
            (Arc::new(|_, _| Box::pin(async { Ok("reviewed".into()) })), None)
        }));
    }
    if effect == "advisor" { writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Done)).unwrap(); }
    if parked { tokio::task::yield_now().await; }
    writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Cancelled)).unwrap();
    match effect {
        "empty advisor" => { writer.commit(Draft::set(turn(TurnStatus::Running), attr::STATUS, TurnStatus::Done)).unwrap(); }
        "denial" => running.send(Prompt { text: "ask".into(), ..Default::default() }).await.unwrap(),
        _ => {}
    }
    writer.commit(Draft::set(a, attr::STATUS, TurnStatus::Done)).unwrap();
    if !advisor {
        tokio::task::yield_now().await;
        let mut next = Box::pin(serial.lock());
        assert!(futures::poll!(&mut next).is_pending());
        drop(first);
        assert!(futures::poll!(&mut next).is_pending());
        let _second = next.await;
        writer.commit(Draft::set_text(text, "A3")).unwrap();
    } else {
        drop(first);
        assert_eq!(serial.try_lock().is_err(), parked);
    }
    let card = loop {
        if let Some(card) = writer.with_dom(|dom| {
            if dom.iter().any(|n| n.is_waiting_approval()) { return None; }
            dom.iter().find(|n| n.is_waiting_decision() && plan::is_app_plan(dom, n.id)).map(|n| (n.id, n.text.clone()))
        }) { break card; }
        feed.recv().await.unwrap();
    };
    if effect == "denial" {
        writer.with_dom(|dom| assert!(dom.iter().any(|n| n.str_attr(attr::BY) == Some("plan-mode")
            && n.attr(attr::ANSWER).unwrap().str_items().eq([answer::DENY]))));
    }
    app.answer(id, card.0, omgui_contracts_harness::Answer {
        values: vec![answer::APPROVE.into()], by: "operator".into(), ..Default::default()
    }).await.unwrap();
    let prompts = adapter.seen().prompts;
    assert_eq!(prompts.len(), if effect == "denial" { 2 } else { 1 });
    assert!(prompts.last().unwrap().ends_with(&format!("\n\n{}", card.1)));
    app.shutdown().await.unwrap();
    card.1
}

#[tokio::test]
async fn a_drain_between_adjacent_plan_wakes_cannot_change_the_approved_prompt() {
    for restore_b in [false, true] {
        for early in [false, true] {
            tokio::time::timeout(Duration::from_secs(3), adjacent_wakes(restore_b, early)).await.unwrap();
        }
    }
}

async fn adjacent_wakes(restore_b: bool, early: bool) {
    let data = tempfile::tempdir().unwrap();
    let app = Application::open_local(data.path().into(), NodeKey([15; 32]), "local".into()).unwrap();
    app.register_adapter(Arc::new(ScriptedAdapter::new("scripted")), &["always-ask"]);
    let id = "adjacent";
    let mut feed = app.subscribe();
    let running = app.start("scripted", SessionConfig {
        session_id: id.into(), cwd: data.path().into(), mode: Some(SessionMode::Plan),
        approval_mode: Some("always-ask".into()), ..Default::default()
    }).await.unwrap();
    let writer = app.library().live(id).unwrap().writer;
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let through = writer.seq();
    while !matches!(feed.recv().await.unwrap(), AppEvent::Journal { seq, .. } if seq >= through) {}
    let propose = |text| {
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, [(attr::STATUS, TurnStatus::Done)], "")).unwrap().node;
        let msg = writer.commit(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Role::Assistant)], text)).unwrap().node;
        (turn, msg)
    };
    let serial = answer_lock(&app.slot(id).unwrap(), &running).unwrap();
    let first = serial.lock().await;
    let (a, ma) = propose("A");
    if !restore_b { writer.commit(Draft::set_text(ma, "")).unwrap(); }
    let (b, mb) = propose("B2");
    if restore_b {
        writer.commit(Draft::set(b, attr::STATUS, TurnStatus::Cancelled)).unwrap();
        propose("C");
        if early { tokio::task::yield_now().await; }
        writer.commit(Draft::remove(a)).unwrap();
    } else {
        if early { tokio::task::yield_now().await; }
        propose("C");
    }
    tokio::task::yield_now().await;
    let mut next = Box::pin(serial.lock());
    assert!(futures::poll!(&mut next).is_pending());
    if restore_b { writer.commit(Draft::set(b, attr::STATUS, TurnStatus::Done)).unwrap(); }
    drop(first);
    assert!(futures::poll!(&mut next).is_pending());
    let second = next.await;
    let expected = if restore_b {
        // Removing A cannot invalidate the wait that covers B and C.
        writer.commit(Draft::set_text(mb, "B3")).unwrap();
        drop(second);
        "B2"
    } else {
        // A already yielded. Removing B must not make C wait behind A3.
        let mut third = Box::pin(serial.lock());
        assert!(futures::poll!(&mut third).is_pending());
        writer.commit(Draft::remove(b)).unwrap();
        drop(second);
        assert!(futures::poll!(&mut third).is_pending());
        let _guard = third.await;
        writer.commit(Draft::set_text(ma, "A3")).unwrap();
        "C"
    };
    while !writer.with_dom(|dom| dom.iter().any(waiting)) { feed.recv().await.unwrap(); }
    let dom = app.snapshot(id).unwrap();
    assert_eq!(dom.iter().filter(|n| waiting(n)).map(|n| n.text.as_str()).collect::<Vec<_>>(), [expected], "{restore_b} {early}");
    approve_and_check(&app, id, dom.iter().find(|n| waiting(n)).unwrap().id, expected).await;
    app.shutdown().await.unwrap();
}
