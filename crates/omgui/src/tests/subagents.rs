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
