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

#[test]
fn a_disk_change_warns_instead_of_clobbering_unsaved_edits() {
    use omgui_models::service::{SettingsLoad, SettingsStamp};
    use omgui_settings::models::settings::{ModelSettings, RoleChain};
    use omgui_ui_settings::settings::models::settings::Msg as SettingsMsg;
    use std::time::{Duration, SystemTime};

    let stamp = |secs| SettingsStamp { config: Some((SystemTime::UNIX_EPOCH + Duration::from_secs(secs), 10)), models: None };
    let settings = ModelSettings { roles: vec![RoleChain { role: "default".into(), chain: vec!["anthropic/a".into()] }], ..ModelSettings::default() };
    let load = |stamp| SettingsLoad { settings: settings.clone(), known_models: vec!["anthropic/a".into()], model_efforts: Default::default(), stamp };
    let mut test = crate::app::tests::TestApp::test("omp");
    let request = test.app.models().settings_request();
    drop(update(&mut test.app, Msg::SettingsLoaded(request, None, Ok(load(stamp(1))))));
    drop(update(&mut test.app, Msg::Settings(SettingsMsg::ChainModel(0, 0, "anthropic/b".into()))));
    drop(update(&mut test.app, Msg::Stamped(request, Some(stamp(2)))));
    let Load::Ready(state) = test.app.models().settings_state() else { panic!("the draft was kept") };
    assert!(state.conflict(), "an outside edit warns instead of replacing the draft");
    assert!(state.has_pending());
}

#[test]
fn a_disk_change_with_no_edits_reloads_the_panel() {
    use omgui_models::service::{SettingsLoad, SettingsStamp};
    use omgui_settings::models::settings::ModelSettings;
    use std::time::{Duration, SystemTime};

    let stamp = |secs| SettingsStamp { config: Some((SystemTime::UNIX_EPOCH + Duration::from_secs(secs), 10)), models: None };
    let load = |stamp| SettingsLoad { settings: ModelSettings::default(), known_models: Vec::new(), model_efforts: Default::default(), stamp };
    let mut test = crate::app::tests::TestApp::test("omp");
    let request = test.app.models().settings_request();
    drop(update(&mut test.app, Msg::SettingsLoaded(request, None, Ok(load(stamp(1))))));
    drop(update(&mut test.app, Msg::Stamped(request, Some(stamp(2)))));
    assert!(matches!(test.app.models().settings_state(), Load::Loading), "a clean panel re-reads the saved file");
}
