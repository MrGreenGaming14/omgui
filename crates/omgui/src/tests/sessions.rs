use omgui_ui_session::sessions::StateAccess as _;

#[test]
fn new_access_retires_the_omp_binding_after_confirmed_or_rejected_rewinds() {
    use omgui_contracts::harness::{Prompt, RewindBinding, RewindReceipt};
    use omgui_session::rewind as journal;

    use omgui_ui_session::harness::set_access;
    use omgui_ui_session::sessions::{Msg, rewind::Finished, turns};

    for confirmed in [true, false] {
        let mut test = crate::app::tests::TestApp::test("omp");
        let caps = omgui_contracts::harness::Capabilities::builder().features(&[omgui_contracts::harness::Feature::SubagentMessages]).build();
        test.app.services.harnesses.add_adapter(std::sync::Arc::new(test.harness.clone().capabilities(caps)), "OMP", true, None, None);
        let access = set_access(&mut test.app, "yolo".into());
        test.run(access);
        let id = omgui_bus::SessionId::from(test.session("an earlier prompt"));
        let child = omgui_bus::SessionId::from(format!("subagent:{id}:worker"));
        let open = omgui_ui_panels::panels::subagents::open_child(&mut test.app, "worker".into());
        test.run(open);
        assert!(omgui_ui_session::sessions::can_send(&test.app, Some(&child)).is_ok());
        let live = test.app.services.library.live(id.as_str()).unwrap();
        let dom = live.writer.with_dom(omgui_core::Dom::clone);
        let turn = turns(&dom).next().unwrap().id;
        let target = omgui_ui_session::sessions::branch::target_user(&dom, turn).unwrap().id;
        let operation = journal::begin(&live, dom.seq(), target, "an earlier prompt").unwrap();
        let session = test.app.sessions_mut().get_mut(id.as_str()).unwrap();
        let old = session.harness.as_ref().unwrap().clone();
        session.rewinding = true;

        let access = set_access(&mut test.app, "always-ask".into());
        test.run(access);
        assert!(test.app.shell.notice.as_deref().is_some_and(|notice| notice.contains("pending")));
        let early_callback = omgui_ui_session::sessions::maybe_restart(&mut test.app, &id);
        test.run(early_callback);
        let session = test.app.sessions().get(id.as_str()).unwrap();
        assert!(session.restart_for_access);
        assert!(std::sync::Arc::ptr_eq(session.harness.as_ref().unwrap(), &old));

        assert!(omgui_ui_session::sessions::can_send(&test.app, Some(&child)).is_err());
        let send = omgui_ui_session::sessions::send(&mut test.app, child.clone(), Prompt { text: "blocked".into(), ..Prompt::default() });
        test.run(send);
        assert!(test.harness.seen().child_messages.is_empty());

        let result = if confirmed {
            let receipt = RewindReceipt {
                binding: RewindBinding { session_id: id.to_string(), operation_id: operation.to_string(), target },
                editor_text: "an earlier prompt".into(),
                root_attrs: Vec::new(),
            };
            journal::confirm(&live, operation, &receipt).unwrap();
            Finished::Recover { retire: false, reason: None }
        } else {
            journal::reject(&live, operation).unwrap();
            Finished::Rejected { reason: "declined".into(), checkpoint: None }
        };
        if !confirmed {
            let deactivate = omgui_ui_session::sessions::activate(&mut test.app, None);
            test.run(deactivate);
        }
        test.send(omgui_ui_core::app::Message::from(Msg::Rewound { session: id.clone(), writer: live.writer.clone(), result }));
        let session = test.app.sessions().get(id.as_str()).unwrap();
        assert_eq!(session.rewind_block(), None, "confirmed={confirmed}, journal={:?}", journal::recover(&live));
        assert!(!session.busy(), "confirmed={confirmed}");
        assert!(!session.restart_for_access, "confirmed={confirmed}");
        assert!(session.harness.is_none(), "confirmed={confirmed}");

        let send = omgui_ui_session::sessions::send(&mut test.app, id, Prompt { text: "the next prompt".into(), ..Prompt::default() });
        test.run(send);
        let seen = test.harness.seen();
        assert_eq!(seen.configs.len(), 2);
        assert_eq!(seen.configs[0].approval_mode.as_deref(), Some("yolo"));
        assert_eq!(seen.configs[1].approval_mode.as_deref(), Some("always-ask"));
        assert_eq!(seen.prompts, ["an earlier prompt", "the next prompt"]);
        assert!(omgui_ui_session::sessions::can_send(&test.app, Some(&child)).is_ok());
        let send = omgui_ui_session::sessions::send(&mut test.app, child, Prompt { text: "new binding".into(), ..Prompt::default() });
        test.run(send);
        assert_eq!(test.harness.seen().child_messages, [("worker".into(), "new binding".into())]);
    }
}

#[test]
fn new_access_applies_to_the_prompt_waiting_for_an_earlier_launch() {
    use omgui_contracts::harness::Prompt;

    use omgui_ui_session::harness::set_access;

    let mut test = crate::app::tests::TestApp::test("omp");
    let access = set_access(&mut test.app, "yolo".into());
    test.run(access);
    let launch = omgui_ui_session::sessions::start(&mut test.app, Some(Prompt { text: "first prompt".into(), ..Prompt::default() }));
    let access = set_access(&mut test.app, "always-ask".into());
    test.run(access);
    test.run(launch);

    let seen = test.harness.seen();
    assert_eq!(seen.configs.len(), 2);
    assert_eq!(seen.configs[0].approval_mode.as_deref(), Some("yolo"));
    assert_eq!(seen.configs[1].approval_mode.as_deref(), Some("always-ask"));
    assert_eq!(seen.prompts, ["first prompt"]);
}
