//! Full-app tests of `omgui_ui_settings::settings::models`.

use omgui_ui_session::sessions::StateAccess as _;
use omgui_contracts::harness::HarnessModel;
use omgui_settings::models::selector::{Catalog, ModelInfo, ModelRef, RoleAssignment};
use omgui_ui_core::app::Message;
use crate::app::Lifecycle as _;
use omgui_ui_settings::settings::models::*;

#[test]
fn refreshing_models_discards_late_provider_results_for_delegation() {
    let mut test = crate::app::tests::TestApp::test("omp");
    test.prompt("Start the provider session");
    let session = test.app.sessions().active().unwrap().harness.clone().unwrap();
    let harness = session.harness().to_owned();
    drop(request_models(&mut test.app, session));
    let old = test.app.models().listing[&harness];
    drop(refresh_models(&mut test.app));
    let current = test.app.models().listing[&harness];
    assert_ne!(old, current);
    let listed = |request, id: &str| Msg::Listed { harness: harness.clone(), request, result: Ok(vec![HarnessModel {
        id: id.into(), name: id.into(), provider: harness.clone(), efforts: Vec::new(),
    }]) };
    drop(update(&mut test.app, listed(old, "obsolete")));
    assert_eq!(test.app.models().listing.get(&harness), Some(&current));
    drop(update(&mut test.app, listed(current, "available")));
    drop(update(&mut test.app, listed(old, "obsolete")));
    assert_eq!(delegation_models(&test.app, &harness), vec!["available"]);
    drop(refresh_models(&mut test.app));
    assert!(!delegation_models(&test.app, &harness).contains(&"available".into()));
}

#[test]
fn the_model_chip_reads_the_new_default_model() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let role = |id: &str| RoleAssignment { role: "default".into(), model: ModelRef::new("anthropic", id) };
    let info = |id: &str, name: &str| ModelInfo { model: ModelRef::new("anthropic", id), name: name.into(), provider_name: String::new() };
    let models = vec![info("sonnet", "Claude Sonnet"), info("opus", "Claude Opus")];
    let cases = [("sonnet", "Sonnet", 4), ("opus", "Opus", 4)];
    for (default, chip, levels) in cases {
        drop(test.app.update(Message::from(Msg::Catalog(Ok(Catalog { models: models.clone(), roles: vec![role(default)] })))));
        assert_eq!((model_label(&test.app), efforts(&test.app).len()), (chip.to_owned(), levels), "{default}");
    }
    drop(pick_model(&mut test.app, 0));
    assert_eq!((model_label(&test.app), test.app.shell.notice.as_deref()), ("Sonnet".to_owned(), Some("The next session starts on anthropic/sonnet")));
}
