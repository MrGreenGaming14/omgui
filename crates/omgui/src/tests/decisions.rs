use omgui_ui_decisions::decisions::*;

#[test]
fn unattended_decision_policy_toggles_and_saves() {
    let mut test = crate::app::tests::TestApp::test("fake");
    for (command, on) in [("decisions.unattended.on", true), ("decisions.unattended.off", false)] {
        test.command(command);
        assert_eq!(enabled(&test.app.decisions().policy), on);
        assert_eq!(test.app.read_config(WHAT).map(|c| enabled(&c.unattended)), Some(on), "{command} saves");
    }
}
