use super::*;
use omgui_bus::{Authorize, JournalOptions, Store};
use omgui_bus_api::NodeKey;
use omgui_core_api::{Dom, Draft};
use omgui_ext_api::{ExtensionHandle, InProcess};
use omgui_session::library::Library;
use omgui_settings::app::ConfigStore;
use serde_json::json;

struct LocalOnly;
impl Authorize for LocalOnly {
    fn authorize(&self, _: &SessionId, _: &NodeKey, _: &Draft, _: &Dom) -> omgui_util_api::error::Result<()> {
        omgui_util_api::error::fail(omgui_util_api::error::Errc::PermissionDenied, "local only")
    }
}

fn application(path: &Path) -> Application {
    let store = Store::new(path.join("sessions"), JournalOptions::default()).unwrap();
    let library = Library::new(store, NodeKey([1; 32]), Arc::new(LocalOnly));
    Application::new(Arc::new(library), path.to_owned(), "fixture".into())
}

fn manifest(id: &str) -> Manifest {
    serde_json::from_value(json!({
        "manifest":1, "id":id, "title":"Fixture", "version":"1.0", "enabledByDefault":true,
        "permissions":["sessions.read", "commands.register", "tools.register"], "trust":"bundled",
        "entry":{"runtime":"native","main":"fixture"},
        "contributes":{
            "commands":[{"name":"draw","aliases":["paint"],"match":"leadingKeyword","description":"Draw"}],
            "tools":[{"name":"draw_shape","description":"Draw","inputSchema":{},"readOnly":false,"destructive":true}],
            "settings":{"schema":{"type":"object","properties":{"size":{"type":"integer","minimum":1}},"additionalProperties":false},"scopes":["user"]}
        }
    })).unwrap()
}

struct Fixture(Arc<Mutex<Vec<String>>>);
impl ExtensionHandle for Fixture {
    fn dispatch(&mut self, call: ExtensionCall, host: &mut dyn Host) -> RpcResult {
        match call {
            ExtensionCall::Initialize { protocol, .. } => return Ok(json!({"protocol":protocol})),
            ExtensionCall::Activate {} => { host.call(HostCall::Subscribe { session: Some("mine".into()) })?; }
            ExtensionCall::Command { name, args, .. } => return Ok(json!({"handled":true,"prompt":format!("{name}:{args}")})),
            ExtensionCall::Session(event) => self.0.locked().push(event.session),
            ExtensionCall::Settings { settings } => self.0.locked().push(settings.to_string()),
            ExtensionCall::Deactivate {} => self.0.locked().push("disabled".into()),
            _ => panic!("unexpected extension method"),
        }
        Ok(Value::Null)
    }
}

fn install(app: &Application, manifest: Manifest, events: Arc<Mutex<Vec<String>>>) -> Result<(), String> {
    let transport = InProcess::new(Box::new(Fixture(events))).unwrap();
    app.install_extension(manifest, Trust::Bundled, "rev", None, Box::new(transport))
}

#[test]
fn grants_are_declared_bound_to_revision_and_not_self_attested() {
    use Capability::*;
    let mut item = manifest("sample");
    assert!(registry::grants(&item, Trust::Imported, "r1", None).is_err());
    item.trust = Trust::Imported;
    item.entry.runtime = omgui_ext_api::Runtime::Js;
    item.permissions = vec![StorageExtension, SessionsRead];
    let approval = Approval { id: item.id.clone(), version: item.version.clone(), revision: "r1".into(), grants: vec![StorageExtension, SessionsRead, ExecGated] };
    assert_eq!(registry::grants(&item, item.trust, "r1", Some(&approval)).unwrap(), [Ui, StorageExtension, SessionsRead]);
    assert_eq!(registry::grants(&item, item.trust, "r2", Some(&approval)).unwrap(), [Ui, StorageExtension]);
    item.trust = Trust::Local;
    assert!(registry::grants(&item, item.trust, "r1", None).is_err());
    item.version = "2.0".into();
    assert!(registry::grants(&item, item.trust, "r1", Some(&approval)).is_err());
}

#[test]
fn aliases_collide_at_registration_and_commands_only_match_at_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    install(&app, manifest("first"), Arc::default()).unwrap();
    let mut other = manifest("second");
    other.contributes.tools.clear();
    other.contributes.commands[0].name = "new".into();
    assert!(install(&app, other, Arc::default()).unwrap_err().contains("paint"));
    for (text, expected) in [("  /paint red", "draw:red"), ("DRAW x", "draw:x"), ("please draw", "please draw"), ("draw_more", "draw_more")] {
        let mut prompt = Prompt { text: text.into(), by: "user".into(), ..Default::default() };
        app.try_orchestration(|runtime| prepare_send(runtime, &SessionId::from("mine"), &mut prompt)).unwrap();
        assert_eq!(prompt.text, expected);
    }
    let tool = app.interop_tools().into_iter().find(|tool| tool.name == "draw_shape").unwrap();
    assert!(!tool.read_only && tool.destructive);
    let mut duplicate = manifest("second");
    duplicate.contributes.commands.clear();
    assert!(install(&app, duplicate, Arc::default()).unwrap_err().contains("draw_shape"));
}

#[test]
fn an_exec_grant_and_a_claimed_review_are_not_a_gesture() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let mut item = manifest("sample");
    item.permissions.push(Capability::ExecGated);
    install(&app, item, Arc::default()).unwrap();
    let reply = app.extension_rpc("sample", json!({
        "jsonrpc":"2.0","id":3,"method":"exec.request",
        "params":{"session":"mine","invocation":["echo","test"],"review":"claimed"}
    })).unwrap();
    assert_eq!(reply["error"]["message"], "gesture required");
}

#[test]
fn settings_are_validated_before_persisting_and_disable_stops_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let app = application(dir.path());
    let events = Arc::default();
    install(&app, manifest("sample"), Arc::clone(&events)).unwrap();
    let event = |session: &str| app.try_orchestration(|runtime| changed(runtime, &SessionId::from(session), Change::DecisionAnswered)).unwrap();
    event("other");
    event("mine");
    let denied = app.extension_rpc("sample", json!({"jsonrpc":"2.0","id":2,"method":"storage.kv.get","params":{"key":"x"}})).unwrap();
    assert!(denied.get("error").is_some());
    assert!(app.configure_extension("sample", true, json!({"size":0})).is_err());
    app.configure_extension("sample", true, json!({"size":3})).unwrap();
    app.configure_extension("sample", false, json!({"size":3})).unwrap();
    event("mine");
    assert_eq!(*events.locked(), ["mine", r#"{"size":3}"#, "disabled"]);
    let loaded = ConfigStore::in_dir(dir.path()).load().unwrap();
    assert_eq!(loaded.extensions["sample"].enabled, Some(false));
    assert_eq!(loaded.extensions["sample"].settings["size"], 3);
    assert!(!app.interop_tools().iter().any(|tool| tool.name == "draw_shape"));
}
