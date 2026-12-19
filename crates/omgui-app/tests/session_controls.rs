use std::sync::Arc;

use omgui_app::Application;
use omgui_harness_api::workspace::{LaunchChoices, Selection};
use omgui_bus_api::NodeKey;
use omgui_base_api::delegation::AccessLevel;
use omgui_harness_api::{Capabilities, ModelSwitch, Prompt};
use omgui_harness_runtime::SessionConfig;
use omgui_core_api::{ElementKind, attr};
use omgui_harness::testing::ScriptedAdapter;
use omgui_settings::app::ApprovalPreference;
use omgui_util_api::error::Errc;
use serde_json::{Value, json};

const MODES: &[&str] = &["always-ask", "write", "yolo"];

fn application(directory: &std::path::Path) -> (Application, ScriptedAdapter) {
    let app = Application::open_local(directory.to_owned(), NodeKey([5; 32]), "local".into()).unwrap();
    let harness = ScriptedAdapter::new("fixture")
        .with_delegation_access(&AccessLevel::ALL)
        .capabilities(Capabilities::builder().model_switch(ModelSwitch::PerTurn).build())
        .models(&[("example/small", &[]), ("example/large", &[])]);
    app.register_adapter(Arc::new(harness.clone()), MODES);
    (app, harness)
}

async fn controls(app: &Application, id: &str, catalog: bool) -> Value {
    serde_json::to_value(app.session_controls(Some(id), Some("different-harness"), catalog, None, None).await.unwrap()).unwrap()
}

#[tokio::test]
async fn denied_permission_escalation_never_changes_a_delegated_binding_or_its_resume() {
    let directory = tempfile::tempdir().unwrap();
    let (app, harness) = application(directory.path());
    app.config().edit(|config| {
        config.harness.approval_modes.insert("fixture".into(), ApprovalPreference { mode: "yolo".into(), selection: "global".into() });
    }).unwrap();
    let initial = app.start("fixture", SessionConfig {
        session_id: "worker".into(), cwd: directory.path().to_owned(), delegated_access: Some(AccessLevel::ReadOnly), ..Default::default()
    }).await.unwrap();
    let state = controls(&app, "worker", true).await;
    assert_eq!(state["delegatedAccess"], "read-only");
    assert_eq!(state["permissions"], json!([]));
    assert!(state["permission"].is_null());
    let untouched = app.snapshot("worker").unwrap().seq();
    let error = app.set_session_control("worker", Selection::Permission("yolo".into())).await.unwrap_err();
    assert_eq!(error.code, Errc::PermissionDenied);
    assert!(Arc::ptr_eq(&app.binding("worker").unwrap(), &initial));
    assert_eq!(app.snapshot("worker").unwrap().seq(), untouched);
    assert_eq!(harness.seen().configs.len(), 1);
    app.shutdown().await.unwrap();
    drop(app);

    let (reopened, harness) = application(directory.path());
    let error = reopened.set_session_control("worker", Selection::Permission("write".into())).await.unwrap_err();
    assert_eq!(error.code, Errc::PermissionDenied);
    assert!(harness.seen().configs.is_empty());
    reopened.resume("worker", SessionConfig::default()).await.unwrap();
    let launched = &harness.seen().configs[0];
    assert_eq!(launched.delegated_access, Some(AccessLevel::ReadOnly));
    assert!(launched.approval_mode.is_none());
    assert_eq!(controls(&reopened, "worker", false).await["delegatedAccess"], "read-only");
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn launch_and_permission_picks_are_local_and_offline_model_pick_waits_for_resume() {
    let directory = tempfile::tempdir().unwrap();
    let (app, harness) = application(directory.path());
    let config = |id: &str| SessionConfig { session_id: id.into(), cwd: directory.path().to_owned(), ..Default::default() };
    let mut first = config("first");
    app.configure_session_launch("fixture", &mut first, LaunchChoices {
        model: Some("example/small".into()), permission: Some("write".into()), ..Default::default()
    }).await.unwrap();
    app.start("fixture", first).await.unwrap();
    let second = app.start("fixture", config("second")).await.unwrap();
    let first_controls = controls(&app, "first", true).await;
    assert_eq!(first_controls["model"], "example/small");
    assert_eq!(first_controls["permission"], "write");
    assert_eq!(first_controls["models"][0]["id"], "example/large");
    assert_eq!(controls(&app, "second", false).await["permission"], "always-ask");

    app.set_session_control("first", Selection::Model("example/large".into())).await.unwrap();
    assert_eq!(app.snapshot("first").unwrap().root().unwrap().str_attr(attr::MODEL), Some("example/large"));
    assert_eq!(harness.seen().calls, ["model:example/large"]);
    app.set_session_control("first", Selection::Permission("always-ask".into())).await.unwrap();
    assert!(app.binding("first").is_none());
    assert!(Arc::ptr_eq(&app.binding("second").unwrap(), &second));

    app.set_session_control("first", Selection::Model("example/small".into())).await.unwrap();
    let pending = controls(&app, "first", false).await;
    assert_eq!(pending["model"], "example/small");
    assert_eq!(pending["modelPending"], true);
    assert_eq!(pending["permissionOnResume"], true);
    assert_eq!(app.snapshot("first").unwrap().root().unwrap().str_attr(attr::MODEL), Some("example/large"));
    app.shutdown().await.unwrap();
    drop(app);

    let (reopened, harness) = application(directory.path());
    let pending = controls(&reopened, "first", false).await;
    assert_eq!(pending["modelPending"], true);
    assert!(harness.seen().configs.is_empty());
    reopened.resume("first", SessionConfig::default()).await.unwrap();
    let config = &harness.seen().configs[0];
    assert_eq!(config.model.as_deref(), Some("example/small"));
    assert_eq!(config.approval_mode.as_deref(), Some("always-ask"));
    assert_eq!(controls(&reopened, "first", false).await["modelPending"], false);
    assert!(reopened.config().load().unwrap().harness.approval_modes.is_empty());
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn codex_keeps_the_current_preset_when_forking_an_older_turn_and_resuming() {
    let directory = tempfile::tempdir().unwrap();
    let app = Application::open_local(directory.path().to_owned(), NodeKey([7; 32]), "local".into()).unwrap();
    let harness = ScriptedAdapter::new("codex");
    app.register_adapter(Arc::new(harness.clone()), &["auto", "read-only", "ask", "full"]);
    app.config().edit(|config| {
        config.harness.approval_modes.insert("codex".into(), ApprovalPreference { mode: "full".into(), selection: "global".into() });
    }).unwrap();
    app.start("codex", SessionConfig {
        session_id: "parent".into(), cwd: directory.path().to_owned(), ..Default::default()
    }).await.unwrap();
    app.send("parent", Prompt { text: "Review the notes".into(), ..Default::default() }).await.unwrap();
    let dom = app.snapshot("parent").unwrap();
    let turn = dom.children_of_kind(dom.root().unwrap().id, ElementKind::Turn).next().unwrap().id;
    assert_eq!(app.set_session_control("parent", Selection::Permission("ask".into())).await.unwrap_err().code, Errc::Unsupported);
    app.close("parent", false).await.unwrap();
    assert_eq!(controls(&app, "parent", false).await["permission"], "full");
    app.set_session_control("parent", Selection::Permission("ask".into())).await.unwrap();

    let fork = app.fork_at_turn("parent", turn.0).await.unwrap();
    app.close(&fork, false).await.unwrap();
    app.resume(&fork, SessionConfig::default()).await.unwrap();
    let seen = harness.seen();
    let presets: Vec<_> = seen.configs.iter().map(|config| config.approval_mode.as_deref()).collect();
    assert_eq!(presets, [Some("full"), Some("ask"), Some("ask")]);
    assert!(seen.configs.iter().all(|config| config.cwd == directory.path()));
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn live_effort_is_validated_against_the_selected_model_and_projects_alternatives() {
    let directory = tempfile::tempdir().unwrap();
    let app = Application::open_local(directory.path().to_owned(), NodeKey([6; 32]), "local".into()).unwrap();
    let harness = ScriptedAdapter::new("fixture")
        .capabilities(Capabilities::builder().model_switch(ModelSwitch::PerTurn).effort().build())
        .models(&[("example/reasoner", &["low", "medium", "high"]), ("example/plain", &[])]).effort();
    app.register_adapter(Arc::new(harness.clone()), MODES);
    app.start("fixture", SessionConfig { session_id: "s".into(), cwd: directory.path().to_owned(),
        model: Some("example/reasoner".into()), effort: Some("medium".into()), ..Default::default() }).await.unwrap();
    let state = controls(&app, "s", true).await;
    assert_eq!(state["effort"], "medium");
    assert_eq!(state["models"][1]["efforts"], json!(["low", "medium", "high"]));
    app.set_session_control("s", Selection::Effort("low".into())).await.unwrap();
    assert_eq!(controls(&app, "s", false).await["effort"], "low");
    app.set_session_control("s", Selection::Model("example/plain".into())).await.unwrap();
    let error = app.set_session_control("s", Selection::Effort("high".into())).await.unwrap_err();
    assert_eq!(error.code, Errc::Unsupported);
    assert_eq!(harness.seen().calls, ["effort:low", "model:example/plain"]);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn chat_mode_uses_the_plan_access_gate_without_changing_permissions() {
    let directory = tempfile::tempdir().unwrap();
    let (app, _) = application(directory.path());
    let mut configuration = SessionConfig { session_id: "plan".into(), cwd: directory.path().to_owned(), ..Default::default() };
    app.configure_session_launch("fixture", &mut configuration, LaunchChoices {
        mode: Some("plan".into()), permission: Some("write".into()), ..Default::default()
    }).await.unwrap();
    let error = app.start("fixture", configuration).await.err().expect("Plan cannot launch with Auto-edit access");
    assert_eq!(error.code, Errc::PermissionDenied);
    app.start("fixture", SessionConfig { session_id: "chat".into(), cwd: directory.path().to_owned(), ..Default::default() }).await.unwrap();
    app.set_session_control("chat", Selection::Mode("plan".into())).await.unwrap();
    let state = controls(&app, "chat", false).await;
    assert_eq!(state["mode"], "plan");
    assert_eq!(state["permission"], "always-ask");
    app.set_session_control("chat", Selection::Mode("normal".into())).await.unwrap();
    assert_eq!(controls(&app, "chat", false).await["mode"], "normal");
    app.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn an_omp_role_uses_native_candidates_and_the_next_prompt_announces_the_new_role() {
    use std::os::unix::fs::PermissionsExt as _;
    use omgui_harness_api::Prompt;

    let data = tempfile::tempdir().unwrap();
    let executable = data.path().join("omp");
    let files = data.path().join("agent");
    std::fs::create_dir(&files).unwrap();
    std::fs::write(files.join("config.yml"), "modelRoles:\n  default: example/small\n  build: example/missing, example/large:low\n").unwrap();
    std::fs::write(&executable, format!("#!/bin/sh\n[ \"$1 $2\" = 'config path' ] || exit 2\nprintf '%s\\n' '{}'\n", files.display())).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let app = Application::open_local(data.path().to_owned(), NodeKey([7; 32]), "local".into()).unwrap();
    let harness = ScriptedAdapter::new("omp")
        .capabilities(Capabilities::builder().model_switch(ModelSwitch::PerCall).build())
        .models(&[("example/small", &[]), ("example/large", &["low"])]).effort();
    app.register_adapter(Arc::new(harness.clone()), MODES);
    app.config().edit(|config| { config.harness.executables.insert("omp".into(), executable); }).unwrap();
    let config = SessionConfig { session_id: "s".into(), cwd: data.path().to_owned(), model: Some("example/small".into()), ..Default::default() };
    app.start("omp", config).await.unwrap();
    assert_eq!(controls(&app, "s", true).await["roles"], json!(["default", "build"]));
    app.set_session_control("s", Selection::Role("build".into())).await.unwrap();
    assert_eq!(controls(&app, "s", false).await["role"], "build");
    assert_eq!(controls(&app, "s", false).await["model"], "example/large");
    assert_eq!(harness.seen().calls, ["model:example/large", "effort:low"]);
    app.send("s", Prompt { text: "First request".into(), ..Default::default() }).await.unwrap();
    app.send("s", Prompt { text: "Second request".into(), ..Default::default() }).await.unwrap();
    let seen = harness.seen();
    assert!(seen.prompts[0].contains("`build`") && seen.prompts[0].ends_with("First request"));
    assert_eq!(seen.prompts[1], "Second request");
    app.set_session_control("s", Selection::Model("example/small".into())).await.unwrap();
    assert!(controls(&app, "s", false).await["role"].is_null());
    app.shutdown().await.unwrap();
}
