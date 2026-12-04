use crate::app::sync_config;
use omgui_ui_session::chat::StateAccess as _;

#[test]
fn sync_config_adopts_external_chat_line_length() {
    let mut test = crate::app::tests::TestApp::test("fake");
    test.app.services.config.edit(|config| config.chat_line_length = Some(90)).unwrap();
    sync_config(&mut test.app);
    assert_eq!(test.app.chat().line_length(), Some(90));
}
