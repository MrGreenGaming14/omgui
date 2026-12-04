use omgui_core::{ElementKind, attr};

use omgui_ui_core::app::App;
use omgui_ui_decisions::decisions::*;
use omgui_ui_session::sessions::StateAccess as _;

#[test]
fn approval_cards_answer_by_key_and_the_policy_toggles_and_saves() {
    let mut test = crate::app::tests::TestApp::test("fake");
    test.session("hello");
    test.prompt("ask");
    test.until("the approval card takes keys", focused);
    test.send(own(Msg::Key(Shortcut::Pick(0))));
    test.send(own(Msg::Key(Shortcut::Confirm)));
    let answered = |app: &App| app.sessions().active().is_some_and(|s| s.dom.iter().any(|n| n.kind == ElementKind::Decision && n.str_attr(attr::STATUS) == Some("answered")));
    test.until("the approval is answered", |app| !focused(app) && answered(app));
    for (command, on) in [("decisions.unattended.on", true), ("decisions.unattended.off", false)] {
        test.command(command);
        assert_eq!(enabled(&test.app.decisions().policy), on);
        assert_eq!(test.app.read_config(WHAT).map(|c| enabled(&c.unattended)), Some(on), "{command} saves");
    }
}
