use crate::app::sync_config;
use omgui_ui_chat::chat::StateAccess as _;

#[test]
fn sync_config_adopts_external_chat_line_length() {
    let mut test = crate::app::tests::TestApp::test("fake");
    test.app.services.config.edit(|config| config.chat_line_length = Some(90)).unwrap();
    sync_config(&mut test.app);
    assert_eq!(test.app.chat().line_length(), Some(90));
}

#[test]
fn sync_config_adopts_external_expand_chat_activity() {
    let mut test = crate::app::tests::TestApp::test("fake");
    test.app.services.config.edit(|config| config.expand_chat_activity = true).unwrap();
    sync_config(&mut test.app);
    assert!(test.app.chat().expand_activity());
    test.app.services.config.edit(|config| config.expand_chat_activity = false).unwrap();
    sync_config(&mut test.app);
    assert!(!test.app.chat().expand_activity());
}

#[test]
fn startup_applies_expand_chat_activity() {
    let test = crate::app::tests::TestApp::test("omp");
    test.app.services.config.edit(|c| c.expand_chat_activity = true).unwrap();
    let reopened = test.reopen();
    assert!(reopened.app.chat().expand_activity());
}
