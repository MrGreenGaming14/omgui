use omgui_ui_session::sessions::StateAccess as _;
use omgui_ui_session::harness::*;

#[test]
fn switching_to_an_unknown_or_starting_harness_says_why() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let cases = [(false, "nope", "nope is unavailable"), (true, "omp", "A session is already starting")];
    for (starting, id, notice) in cases {
        test.app.sessions_mut().starting = starting.then(|| omgui_bus::SessionId::from("s".to_owned()));
        drop(update(&mut test.app, Msg::Pick(id.to_owned())));
        assert_eq!(test.app.shell.notice.as_deref(), Some(notice));
    }
}
