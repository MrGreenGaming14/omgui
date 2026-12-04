//! Full-app tests of `omgui_ui_settings::settings::workflows`.

use omgui_contracts::harness::SessionConfig;
use omgui_ui_session::sessions::Target;
use omgui_ui_settings::settings::workflows::*;
use omgui_bus::SessionId;
use omgui_contracts::harness::Capabilities;

#[test]
fn omp_sessions_follow_their_role() {
    let test = crate::app::tests::TestApp::test("omp");
    let session = SessionId::from("s".to_owned());
    let cases = [("omp", Some("DEEP"), Some("The active model role is `DEEP`. Follow the RULES.md section for that role.")), ("omp", None, None), ("codex", Some("DEEP"), None)];
    for (harness, role, want) in cases {
        let mut config = SessionConfig { model_role: role.map(str::to_owned), ..SessionConfig::default() };
        contribute(&test.app, &mut config, &Target { session: &session, harness, capabilities: Capabilities::default(), resume: false });
        assert_eq!(config.instructions.as_deref(), want, "{harness} {role:?}");
    }
}
