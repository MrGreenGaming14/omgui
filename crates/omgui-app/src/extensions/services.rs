use super::*;
use serde_json::json;
use crate::delegation::sessions;
use omgui_ext_api::{Delivery, Message};
use omgui_harness_api::DeliveryError;

/// Composition-root services that require a host-owned UI/reviewer or a
/// harness-native worker. Implementations must not re-enter orchestration.
pub trait Services: Send + Sync {
    fn push_state(&self, owner: &str, tile: &str, state: Value) -> RpcResult;
    fn review(&self, owner: &str, session: &str, action: &Value) -> Result<String, String>;
}

pub(super) struct Broker<'a, 'b> {
    pub runtime: &'a mut Runtime<'b>,
    pub entry: &'a Installed,
    pub gesture: Option<Value>,
    pub activating: bool,
    pub nested: bool,
}

impl Host for Broker<'_, '_> {
    fn call(&mut self, call: HostCall) -> RpcResult {
        use HostCall::*;
        let owner = &self.entry.manifest.id;
        let bundled = self.entry.manifest.trust == Trust::Bundled;
        if !self.activating && !self.entry.enabled() { return Err("inactive extension".into()); }
        let permission = call.capability();
        if !self.entry.grants.contains(&permission) { return Err(format!("undeclared or ungranted capability: {permission:?}")); }
        let app = &mut *self.runtime;
        let services = || app.state.interop.extensions.services.as_deref().ok_or("host service unavailable");
        match call {
            Unique {} => return Ok(json!(omgui_id::unique("omgui"))),
            Notify { message } if bundled => app.notify(message),
            Context { session } if bundled => return context::read(app, owner, &session),
            Agents { session, source } if bundled => return context::agents(app, &session, source),
            Mount {} if bundled && self.activating => {
                let settings = self.entry.manifest.contributes.settings.as_ref().ok_or("missing native storage declaration")?;
                return self.entry.storage.locked().mount(&settings.schema).map_err(|e| e.to_string());
            }
            Changed { path } if bundled => self.entry.storage.locked().publish(path),
            SaveSettings { settings } if bundled => {
                self.entry.validate(&settings)?;
                app.services.config.edit(|config| config.extensions.entry(owner.clone()).or_default().settings = settings.as_object().unwrap().clone())
                    .map_err(|e| e.to_string())?;
            }
            Card { session, request, card } if bundled => return context::card(app, owner, &session, &request, card),
            Native { session, operation, args } if bundled => return native::call(app, self.entry, &session, &operation, args),
            Policy { session, access, paused } if bundled => {
                let access = omgui_base_api::delegation::AccessLevel::parse(&access).map_err(|e| e.to_string())?;
                self.entry.policy.locked().insert(session, (access, paused));
            }
            Awaiting { session, waiting } if bundled => {
                if waiting { self.entry.awaiting.locked().insert(session); } else { self.entry.awaiting.locked().remove(&session); }
            }
            Admit { session, request, program } if bundled => {
                app.state.admission.push(delegation::admission::Entry::Extension { owner: owner.clone(), session, request, program });
                // The callback runs after the current transport request has returned.
                app.launch(Effects::job(|app| async move {
                    app.with_orchestration(|runtime| {
                        let effects = delegation::admission::drive(runtime);
                        runtime.launch(effects);
                    });
                }));
            }
            Withdraw { request } if bundled => app.state.admission.withdraw(owner, Some(&request)),
            Log { message } => tracing::info!(extension = owner, %message),
            Subscribe { session } => { self.entry.subscriptions.locked().insert(session); }
            List {} => return app.handle.library().ids().map(|ids| json!(ids)).map_err(|error| error.to_string()),
            Read { session } => {
                let dom = app.handle.snapshot(&session).map_err(|error| error.to_string())?;
                return Ok(json!({"seq":dom.seq(), "nodes":dom.iter().collect::<Vec<_>>()}));
            }
            Ancestors { session } => return Ok(json!(delegation::ancestors(app, &session)?)),
            Access { session } => {
                let config = app.services.config.load().map_err(|error| error.to_string())?;
                return Ok(json!(delegation::caller_access(app, &session, Some(&config))?.as_str()));
            }
            Targets { session, probe } => {
                let config = app.services.config.load().map_err(|error| error.to_string())?;
                let access = delegation::caller_access(app, &session, Some(&config))?;
                if let Some(harness) = probe.filter(|name| config.interop.target(name) && app.needs_target_probe(name)) {
                    app.launch(Effects::job(move |app| async move { app.probe_delegation_targets(Some(&harness)).await; }));
                }
                return Ok(delegation::targets(app, &config.interop, access));
            }
            Capacity { session, harness } => {
                let config = app.services.config.load().map_err(|error| error.to_string())?;
                delegation::caller_access(app, &session, Some(&config))?;
                if !config.interop.target(&harness) { return Err("target_disabled".into()); }
                delegation::check_capacity(app, &session, "", &config.interop, false)?;
                return Ok(json!({"ready": app.state.admission.has_task_room(delegation::admission::SESSION_TASKS)}));
            }
            Spawn(spawn) if spawn.native => {
                if self.entry.manifest.trust != Trust::Bundled || spawn.by != *owner { return Err("native worker denied".into()); }
                return native::call(app, self.entry, &spawn.session, "start", spawn.args);
            }
            Spawn(spawn) => return delegation::spawn_extension(app, owner, spawn).map(|session| json!({"session":session})),
            Recover { session } => {
                if self.entry.manifest.trust != Trust::Bundled { return Err("recovery requires bundled trust".into()); }
                delegation::recover_graph_jobs(app, &session);
            }
            Send(message) => return deliver(app, self.entry, message, false),
            Notice(message) => return deliver(app, self.entry, message, true),
            Digest { session, context } => { self.entry.digests.locked().insert(session, context); }
            Interrupt { session, close } => {
                let effects = if close { sessions::interrupt_and_close(app, &session) } else {
                    let harness = app.sessions().get(&session).and_then(|s| s.live_harness()).ok_or("session_not_active")?;
                    sessions::interrupt(app, &SessionId::from(session.as_str()), harness)
                };
                app.launch(effects);
            }
            PushState { tile, state } => {
                if !self.entry.manifest.contributes.tiles.iter().any(|item| item.id == tile) { return Err("unowned tile".into()); }
                return services()?.push_state(owner, &tile, state);
            }
            Approval { session, action } => {
                if bundled && !self.nested { return Err("approval requires an active invocation".into()); }
                if !bundled {
                    let payload = self.gesture.as_ref().ok_or("gesture required")?;
                    if payload["session"].as_str() != Some(&session) || action != json!({"cmd":payload["cmd"]}) || !action["cmd"].is_string() {
                        return Err("review mismatch".into());
                    }
                }
                let token = services()?.review(owner, &session, &action)?;
                self.entry.reviews.locked().insert(token.clone(), (session, action));
                return Ok(json!({"review":token}));
            }
            Answer { session, decision, answer } if bundled && answer == "allow_once" => {
                return context::allow(app, self.entry, &session, decision);
            }
            Exec { session, invocation, review } => {
                if self.gesture.is_none() && (!bundled || !self.entry.reviews.locked().contains_key(&review)) { return Err("gesture required".into()); }
                let Some((target, reviewed)) = self.entry.reviews.locked().remove(&review) else { return Err("approval required".into()); };
                if target != session || reviewed != invocation { return Err("review mismatch".into()); }
                return execution::start(app, self.entry, session, invocation, review);
            }
            Cancel { request } => { self.entry.jobs.locked().remove(&request); }
            Get { .. } | Set { .. } | Delete { .. } | FileRead { .. } | FileWrite { .. } | FileList { .. } | Watch { .. } => {
                let mut storage = self.entry.storage.locked();
                let result = storage.call(call).map_err(|e| e.to_string())?;
                if let Some(path) = storage.take_change() {
                    // A write may be nested inside an extension call. Finish that
                    // response before dispatching back down the same transport.
                    let owner = owner.clone();
                    app.launch(Effects::job(move |app| async move {
                        app.with_orchestration(|runtime| {
                            let Ok(entry) = runtime.state.interop.extensions.lookup(&owner) else { return; };
                            if entry.enabled() && let Err(error) = entry.dispatch(runtime, ExtensionCall::Storage { path }) {
                                runtime.notify(error);
                            }
                        });
                    }));
                }
                return Ok(result);
            }
            _ => return Err("bundled capability required".into()),
        }
        Ok(Value::Null)
    }
}

fn deliver(app: &mut Runtime, entry: &Installed, message: Message, notice: bool) -> RpcResult {
    let owner = entry.manifest.id.as_str();
    if message.by != owner || message.text.trim().is_empty() { return Err("invalid extension message".into()); }
    let id = SessionId::from(message.session.as_str());
    let session = app.sessions().get(id.as_str()).ok_or("session_not_active")?;
    let blocked = || {
        if entry.subscribed(id.as_str()) { entry.waiting.locked().insert(id.to_string()); }
        Ok(json!(Delivery::Blocked))
    };
    if sessions::notice_blocked(app, &id) { return blocked(); }
    let busy = session.busy() || session.with_journal(sessions::dom_busy);
    if busy && !(message.steer && sessions::steerable(app, Some(&id))) { return blocked(); }
    let prompt = Prompt { text: message.text, by: message.by, context: message.context, ..Default::default() };
    if notice && !busy {
        let sender = match sessions::reserve_notice(app, &id) {
            Ok(sender) => sender,
            Err(wait) => { app.launch(wait); return blocked(); }
        };
        if delegation::reserve_turn(app, id.as_str()).is_err() { return blocked(); }
        let sender: omgui_harness_api::NoticeSender = if let Some(request) = message.request {
            let handle = app.handle.clone();
            let owner = owner.to_owned();
            Box::new(move |prompt| Box::pin(async move {
                let result = sender(prompt).await;
                let outcome = if result.is_ok() { Delivery::Sent } else { Delivery::Rejected };
                handle.with_orchestration(|runtime| {
                    owner_event(runtime, &owner, &message.session, EventKind::Delivered { request, outcome });
                });
                result
            }))
        } else { sender };
        let effects = sessions::send_notice(app, id, prompt, sender);
        app.launch(effects);
    } else {
        let owner = owner.to_owned();
        app.launch(Effects::job(move |app| async move {
            let outcome = match app.send_with_delivery(id.as_str(), prompt).await {
                Ok(()) => Delivery::Sent,
                Err(DeliveryError::Rejected(_)) => Delivery::Rejected,
                Err(DeliveryError::Uncertain(_)) => Delivery::Uncertain,
            };
            if let Some(request) = message.request {
                app.with_orchestration(|runtime| {
                    owner_event(runtime, &owner, id.as_str(), EventKind::Delivered { request, outcome });
                });
            }
        }));
    }
    Ok(json!(Delivery::Queued))
}
