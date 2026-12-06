//! Full-app tests of the subagents panel (`omgui_ui_panels::panels::subagents`).

use omgui_core::{ElementKind, JobStatus, attr};
use omgui_ui_session::sessions::subagents::selected;

use omgui_ui_panels::panels::subagents::*;
use omgui_ui_session::sessions::StateAccess as _;

#[test]
fn resumed_job_drives_open_tab_polling_after_an_old_job_patch() {
    let mut test = crate::app::tests::TestApp::test("fake");
    let parent = test.session("launch agent");
    let session = test.app.sessions().get(&parent).unwrap();
    let sink = session.writer.clone().unwrap();
    let writer = omgui_core::DomWriter::new(&*sink);
    let root = session.dom.root().unwrap().id;
    let job = |status: &str| writer.insert(root, ElementKind::Job,
        [(attr::KIND, "subagent"), (attr::ID, "worker"), (attr::STATUS, status)], "").unwrap();
    let old = job("done");
    let resumed = job("running");
    test.until("both agent executions arrived", |app| app.sessions().get(&parent).unwrap().dom.contains(resumed));
    let open = open_child(&mut test.app, "worker".into());
    test.run(open);
    let tab = selected(&test.app, &parent).unwrap();
    assert_eq!(tab.job, Some(resumed));
    assert!(tab.live());
    writer.set(old, attr::TITLE, "Old execution").unwrap();
    test.until("the old execution updated", |app| app.sessions().get(&parent).unwrap().dom.get(old).unwrap().str_attr(attr::TITLE).is_some());
    let tab = selected(&test.app, &parent).unwrap();
    assert_eq!(tab.status, Some(JobStatus::Running));
    assert_ne!(tab.title, "Old execution");
}

#[test]
fn agents_panel_splits_native_agents_by_presence_with_running_first() {
    use iced_test::selector::Candidate;
    use omgui_ui_panels::panels::agents::{self, Presence};
    let mut test = crate::app::tests::TestApp::test("fake");
    let parent = test.session("launch agents");
    let session = test.app.sessions().get(&parent).unwrap();
    let sink = session.writer.clone().unwrap();
    let writer = omgui_core::DomWriter::new(&*sink);
    let root = session.dom.root().unwrap().id;
    let job = |id: &str, status: &str| writer.insert(root, ElementKind::Job,
        [(attr::KIND, "subagent"), (attr::ID, id), (attr::TITLE, id), (attr::STATUS, status)], "").unwrap();
    job("resumed", "done");
    let blocked = job("blocked", "running");
    writer.set(blocked, attr::WAITING_FOR_INPUT, true).unwrap();
    job("finished", "done");
    job("worker", "running");
    let resumed = job("resumed", "running");
    test.until("all agent jobs arrived", |app| app.sessions().get(&parent).unwrap().dom.contains(resumed));
    let shown = |test: &mut crate::app::tests::TestApp, presence| {
        test.send(omgui_ui_core::app::Message::from(agents::Msg::Show(presence)));
        let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(800.0, 2000.0), agents::view_tab(&test.app, "agents").unwrap());
        let mut rows: Vec<(f32, &str)> = ["resumed", "blocked", "finished", "worker"].into_iter().filter_map(|id| {
            let y = ui.find(|candidate: Candidate<'_>| match candidate {
                Candidate::Text { bounds, content, .. } if content == id => Some(bounds.y),
                _ => None,
            }).ok()?;
            Some((y, id))
        }).collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
    };
    assert_eq!(shown(&mut test, Presence::Live), ["resumed", "worker", "blocked"]);
    assert!(shown(&mut test, Presence::Idle).is_empty());
    assert_eq!(shown(&mut test, Presence::Asleep), ["finished"]);
}
