//! Full-app tests of `omgui_ui_settings::settings::models`.

use omgui_ui_session::sessions::StateAccess as _;
use omgui_contracts::harness::HarnessModel;
use omgui_settings::models::selector::{Catalog, ModelInfo, ModelRef, RoleAssignment};
use omgui_ui_core::app::Message;
use crate::app::Lifecycle as _;
use omgui_ui_settings::settings::models::*;

#[test]
fn inner_close_dismisses_the_model_picker() {
    let mut test = crate::app::tests::TestApp::model_test();
    drop(test.app.update(Message::from(Msg::Show(Page::Model))));
    let request = test.app.models().catalog_request();
    test.send(Message::from(Msg::Catalog(request, Ok(Catalog::default()))));
    assert!(test.app.shell.screen.is_some());

    let mut ui = iced_test::Simulator::with_size(iced::Settings::default(), iced::Size::new(1280.0, 800.0), view_screen(&test.app));
    let title = ui.find("Model for this session").unwrap().bounds();
    let search = ui.find(iced_test::selector::id("omgui-model-picker-search")).unwrap().bounds();
    ui.point_at(iced::Point::new(search.x + search.width - 12.0, title.center_y()));
    ui.simulate(iced_test::simulator::click());
    for message in ui.into_messages() { test.send(message); }

    assert!(test.app.shell.screen.is_none(), "the inner Close button dismisses the picker");
}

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
fn omp_catalog_follows_the_active_installation_at_boot_and_after_a_swap() {
    use omgui_harness::testing::{FakeProcess, handshake_v2};
    use omgui_ui_settings::settings::updates;
    use serde_json::json;

    let mut test = crate::app::tests::TestApp::test("omp");
    let root = test.app.services.dirs.data.join("updates/versions/omp");
    let stage = |version: &str, model: &str| {
        let staged = root.join(version);
        let payload = staged.join("payload");
        std::fs::create_dir_all(&payload).unwrap();
        let script = format!(
            "{}< get_available_models models\n> {}\n< get_login_providers providers\n> {}\n",
            handshake_v2(),
            json!({"type":"response","id":"{{models}}","command":"get_available_models","success":true,"data":{"models":[{"id":model,"name":model,"provider":"test"}]}}),
            json!({"type":"response","id":"{{providers}}","command":"get_login_providers","success":true,"data":{"providers":[]}}),
        );
        let fake = FakeProcess::install(&payload, &script).unwrap();
        omgui_util::fs::write_json_atomic(&staged.join("staged.json"), &json!({
            "product": "omp", "version": version, "artifact_name": fake.executable().file_name().unwrap().to_str().unwrap(),
            "sha256": "", "size": 0, "signature_name": null,
        })).unwrap();
    };
    let activate = |current: &str, previous: Option<&str>| {
        omgui_util::fs::write_json_atomic(&root.join("active.json"), &json!({"current": current, "previous": previous})).unwrap()
    };
    stage("19.1.0", "old");
    stage("19.2.0", "new");
    activate("19.1.0", None);
    // Open the updater without running its network checks.
    drop(updates::boot(&mut test.app));
    let task = boot(&mut test.app);
    test.run(task);
    assert_eq!(omp_selectors(&test.app), ["test/old"]);
    let old_request = test.app.models().catalog_request();

    activate("19.2.0", Some("19.1.0"));
    test.send(Message::from(updates::Msg::Applied(Vec::new())));
    let stale_role = RoleAssignment { role: "stale".into(), model: ModelRef::new("test", "old") };
    test.send(Message::from(Msg::Catalog(old_request, Ok(Catalog { models: Vec::new(), roles: vec![stale_role] }))));
    assert_eq!(omp_selectors(&test.app), ["test/new"]);

    activate("19.1.0", Some("19.2.0"));
    test.send(Message::from(updates::Msg::Done(vec!["omp".into()], Default::default())));
    assert_eq!(omp_selectors(&test.app), ["test/old"]);
}

#[test]
fn the_model_chip_reads_the_new_default_model() {
    let mut test = crate::app::tests::TestApp::test("omp");
    let role = |id: &str| RoleAssignment { role: "default".into(), model: ModelRef::new("anthropic", id) };
    let info = |id: &str, name: &str| ModelInfo { model: ModelRef::new("anthropic", id), name: name.into(), provider_name: String::new() };
    let models = vec![info("sonnet", "Claude Sonnet"), info("opus", "Claude Opus")];
    let cases = [("sonnet", "Sonnet", 4), ("opus", "Opus", 4)];
    for (default, chip, levels) in cases {
        let request = test.app.models().catalog_request();
        drop(test.app.update(Message::from(Msg::Catalog(request, Ok(Catalog { models: models.clone(), roles: vec![role(default)] })))));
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
