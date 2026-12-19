use std::{collections::{HashMap, VecDeque}, sync::{Arc, Mutex}};
use napi::{Error, Result};
use napi_derive::napi;
use omgui_ext_api::{Capability, ExtensionCall, Host, HostCall, PROTOCOL, Request, Response, RpcResult, Transport};
use omgui_node_settings::user_tile_store as store;
use omgui_util_api::LockExt;
use serde_json::{Value, json};
use crate::{extensions, runtime::Lease};

const MAX_FRAME: usize = 1 << 20;
type Inbox = Arc<Mutex<VecDeque<Value>>>;

struct Registration {
    revision: String,
    approved: Vec<Capability>,
    inbox: Inbox,
}

#[derive(Default)]
struct Workers(Mutex<HashMap<String, Registration>>);

#[async_trait::async_trait]
impl omgui_napi::Resource for Workers {
    fn order() -> omgui_napi::Shutdown { omgui_napi::Shutdown::Plans }
    async fn shutdown(&self) -> Result<()> {
        self.0.locked().clear();
        Ok(())
    }
}

struct Worker(Inbox);

impl Transport for Worker {
    fn request(&mut self, frame: Value, host: &mut dyn Host) -> RpcResult {
        let request: Request<ExtensionCall> = serde_json::from_value(frame).map_err(|e| e.to_string())?;
        let result = match request.call {
            ExtensionCall::Initialize { protocol: PROTOCOL, .. } => Ok(json!({"protocol": PROTOCOL})),
            ExtensionCall::Activate {} => Ok(Value::Null),
            ExtensionCall::Deactivate {} => {
                self.0.locked().clear();
                Ok(Value::Null)
            }
            ExtensionCall::Action { gesture: true, payload, .. } => reviewed_exec(host, payload),
            call @ (ExtensionCall::Session(_) | ExtensionCall::Storage { .. } | ExtensionCall::Settings { .. }) => {
                let mut events = self.0.locked();
                if events.len() == 64 { events.pop_front(); }
                events.push_back(serde_json::to_value(call).map_err(|e| e.to_string())?);
                Ok(Value::Null)
            }
            _ => Err("unsupported tile extension call".into()),
        };
        serde_json::to_value(Response::new(request.id, result)).map_err(|e| e.to_string())
    }
}

fn reviewed_exec(host: &mut dyn Host, payload: Value) -> RpcResult {
    let session = payload["session"].as_str().ok_or("missing session")?.to_owned();
    let invocation = json!({"cmd":payload["cmd"].as_str().ok_or("missing command")?});
    let approval = host.call(HostCall::Approval { session: session.clone(), action: invocation.clone() })?;
    let review = approval["review"].as_str().ok_or("missing review")?.to_owned();
    host.call(HostCall::Exec { session, invocation, review })
}

pub(crate) fn load(lease: &Lease, id: &str, revision: &str) -> Result<store::LoadedTile> {
    let loaded = store::load(lease.data_dir(), id).map_err(|e| omgui_napi::operation_error("Load user tile", e))?;
    if loaded.revision() != revision {
        return Err(Error::from_reason("The user tile definition changed. Waiting for the updated catalog."));
    }
    if loaded.definition.outdated || !extensions::enabled(lease.data_dir(), &loaded.definition.manifest, revision).map_err(Error::from_reason)? {
        return Err(Error::from_reason("Tile extension is disabled"));
    }
    Ok(loaded)
}

pub(crate) fn events(lease: &Lease, def: &store::UserTileDef) -> Result<VecDeque<Value>> {
    let workers = lease.state().resource::<Workers>();
    let registrations = workers.0.locked();
    let Some(entry) = registrations.get(&def.manifest.id) else { return Ok(VecDeque::new()); };
    let approved = extensions::approval(lease.data_dir(), &def.manifest, &def.revision).map_err(Error::from_reason)?;
    if entry.revision != def.revision || entry.approved != approved.map(|item| item.grants).unwrap_or_default() {
        return Ok(VecDeque::new());
    }
    Ok(std::mem::take(&mut *entry.inbox.locked()))
}

#[napi]
async fn retire_user_tile(data_dir: String, owner: String) -> Result<()> {
    Lease::acquire(data_dir).await?.user_tiles(move |lease, _| {
        if lease.state().resource::<Workers>().0.locked().remove(&owner).is_some()
            && let Some(app) = lease.application() {
            app.uninstall_extension(&owner).map_err(Error::from_reason)?;
        }
        Ok(())
    }).await
}

#[napi]
async fn user_tile_rpc(data_dir: String, instance: String, revision: String, frame: String) -> Result<String> {
    if frame.len() > MAX_FRAME { return Err(Error::from_reason("RPC request too large")); }
    let request: Request<HostCall> = serde_json::from_str(&frame).map_err(|e| Error::from_reason(e.to_string()))?;
    if matches!(request.call, HostCall::Exec { .. } | HostCall::Approval { .. } | HostCall::Answer { .. }) {
        return Err(Error::from_reason("A reviewed gesture is required"));
    }
    dispatch(data_dir, instance, revision, |app, owner| {
        app.extension_rpc(owner, serde_json::to_value(request).map_err(|e| e.to_string())?)
    }).await
}

#[napi]
async fn user_tile_action(data_dir: String, instance: String, revision: String, session: String, cmd: String) -> Result<String> {
    omgui_napi::validate_session_id(&session)?;
    dispatch(data_dir, instance, revision, move |app, owner| {
        app.extension_action(owner, owner.into(), format!("{owner}.exec"), json!({"session":session,"cmd":cmd}), true)
    }).await
}

async fn dispatch(data_dir: String, instance: String, revision: String,
    run: impl FnOnce(&omgui_app::Application, &str) -> RpcResult + Send + 'static) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let app = lease.load_application().await?.clone();
    lease.user_tiles(move |lease, _| {
        let key = store::parse_instance(&instance).map_err(|e| omgui_napi::operation_error("Open user tile instance", e))?;
        let manifest = *load(lease, key.id, &revision)?.definition.manifest;
        let owner = manifest.id.clone();
        let approval = extensions::approval(lease.data_dir(), &manifest, &revision).map_err(Error::from_reason)?;
        let approved = approval.as_ref().map_or(&[][..], |a| a.grants.as_slice());
        let workers = lease.state().resource::<Workers>();
        let mut registrations = workers.0.locked();
        if registrations.get(&owner).is_none_or(|item| item.revision != revision || item.approved != approved) {
            let inbox = Inbox::default();
            let origin = manifest.trust;
            registrations.remove(&owner);
            app.replace_extension(manifest, origin, &revision, approval.as_ref(), Box::new(Worker(inbox.clone())))
                .map_err(Error::from_reason)?;
            registrations.insert(owner.clone(), Registration { revision, approved: approved.to_vec(), inbox });
        }
        drop(registrations);
        let response = run(&app, &owner).map_err(Error::from_reason)?.to_string();
        if response.len() > MAX_FRAME { return Err(Error::from_reason("RPC response too large")); }
        Ok(response)
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_worker_cannot_claim_grants_or_keep_them_after_revocation() {
        use crate::runtime::test_host::{install_local, with_workspace};
        with_workspace(async |dir| {
            install_local(dir, &omgui_trust::NodeIdentity::generate().unwrap()).await;
            let data = std::path::Path::new(dir);
            let input = json!({"id":"feed","title":"Feed","source":"function view(){return ui.text('Feed')}",
                "sessionRead":false,"permissions":["sessions.read"]});
            store::save(data, &input.to_string()).unwrap();
            let def = store::load(data, "feed").unwrap().definition;
            let instance = "user:feed:00000000-0000-4000-8000-000000000001";
            let list = || user_tile_rpc(dir.into(), instance.into(), def.revision.clone(), json!({
                "jsonrpc":"2.0","id":8,"method":"sessions.list","params":{},"grants":["sessions.read"],"gesture":true
            }).to_string());
            let change = |action: &str| extensions::extension_grant(dir.into(), serde_json::to_string(&def.manifest).unwrap(),
                def.revision.clone(), action.into());
            assert!(list().await.is_err());
            change("approve").await.unwrap();
            let result: Value = serde_json::from_str(&list().await.unwrap()).unwrap();
            assert_eq!(result["id"], 8);
            assert!(result["result"].is_array());
            assert!(user_tile_action(dir.into(), instance.into(), def.revision.clone(), "chat".into(), "pwd".into()).await.is_err());
            retire_user_tile(dir.into(), def.manifest.id.clone()).await.unwrap();
            let lease = Lease::acquire(dir.into()).await.unwrap();
            assert!(lease.application().unwrap().extension_manifest(&def.manifest.id).is_err());
            drop(lease);
            assert!(list().await.is_ok());
            change("revoke").await.unwrap();
            assert!(list().await.is_err());
        }).await;
    }

    struct Reviewer(Vec<HostCall>);
    impl Host for Reviewer {
        fn call(&mut self, call: HostCall) -> RpcResult {
            self.0.push(call);
            Ok(json!({"review":"once"}))
        }
    }

    #[test]
    fn an_unverified_action_cannot_request_or_consume_a_review() {
        let mut host = Reviewer(vec![]);
        let mut worker = Worker(Inbox::default());
        let action = |gesture: bool| json!({"jsonrpc":"2.0","id":3,"method":"ui/action","params":{
            "tile":"sample","action":"sample.exec","gesture":gesture,"payload":{"session":"chat","cmd":"pwd"}
        }});
        assert!(worker.request(action(false), &mut host).unwrap().get("error").is_some());
        assert!(host.0.is_empty());
        worker.request(action(true), &mut host).unwrap();
        let [HostCall::Approval { session, action }, HostCall::Exec { session: target, invocation, review }] = host.0.as_slice() else { panic!() };
        assert_eq!(session, target);
        assert_eq!(action, invocation);
        assert_eq!(review, "once");
    }
}
