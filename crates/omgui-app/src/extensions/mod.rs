mod registry;
mod native;
mod execution;
mod context;
mod storage;
mod workers;
mod services;
#[cfg(test)] mod tests;

use std::{collections::{HashMap, HashSet}, path::Path, sync::{Arc, Mutex, atomic::{AtomicBool, AtomicU64, Ordering}}};
use omgui_bus::SessionId;
use omgui_ext_api::{Capability, CommandResult, EventKind, ExtensionCall, Host, HostCall, JsonRpc, Manifest, PROTOCOL, Request, Response, RpcResult, SessionEvent, Tool, ToolCall, ToolContext, Transport, Trust};
use omgui_harness_api::Prompt;
use omgui_tools_api::{ToolOutput, ToolSpec};
use omgui_util_api::LockExt;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};
use crate::{Application, delegation::{self, Effects, Operation, Reply, Runtime, sessions::Change}};
use storage::Storage;
pub use registry::Approval;
pub use services::Services;
pub(crate) use registry::Registry;

pub(crate) struct Extension {
    pub manifest: Manifest,
    pub grants: Vec<Capability>,
    pub endpoint: Mutex<Box<dyn Transport>>,
}

pub(crate) struct Installed {
    pub(crate) manifest: Manifest,
    grants: Vec<Capability>,
    endpoint: Mutex<Box<dyn Transport>>,
    enabled: AtomicBool,
    schema: Option<jsonschema::Validator>,
    next_id: AtomicU64,
    subscriptions: Mutex<HashSet<Option<String>>>,
    waiting: Mutex<HashSet<String>>,
    digests: Mutex<HashMap<String, String>>,
    reviews: Mutex<HashMap<String, (String, Value)>>,
    storage: Mutex<Storage>,
    policy: Mutex<HashMap<String, (omgui_base_api::delegation::AccessLevel, Vec<String>)>>,
    awaiting: Mutex<HashSet<String>>,
    jobs: Mutex<HashMap<String, tokio::sync::oneshot::Sender<()>>>,
    workers: Mutex<HashMap<String, tokio::sync::oneshot::Sender<()>>>,
}

impl Installed {
    fn new(data: &Path, extension: Extension) -> Result<Self, String> {
        let Extension { manifest, grants, endpoint } = extension;
        let schema = manifest.contributes.settings.as_ref().map(|settings| jsonschema::validator_for(&settings.schema))
            .transpose().map_err(|e| e.to_string())?;
        let storage = Mutex::new(Storage::new(data, &manifest.id));
        Ok(Self { manifest, grants, endpoint, enabled: AtomicBool::new(false), schema, next_id: AtomicU64::new(1),
            subscriptions: Mutex::default(), waiting: Mutex::default(), digests: Mutex::default(), reviews: Mutex::default(), storage, policy: Mutex::default(), awaiting: Mutex::default(), jobs: Mutex::default(), workers: Mutex::default() })
    }

    fn enabled(&self) -> bool { self.enabled.load(Ordering::Acquire) }

    fn validate(&self, settings: &Value) -> Result<(), String> {
        let object = settings.as_object().ok_or("extension settings must be an object")?;
        match &self.schema {
            Some(schema) => schema.validate(settings).map_err(|error| error.to_string()),
            None if object.is_empty() => Ok(()),
            None => Err("extension has no settings schema".into()),
        }
    }

    fn dispatch(&self, runtime: &mut Runtime, call: ExtensionCall) -> RpcResult {
        let transport = &self.endpoint;
        let gesture = match &call {
            ExtensionCall::Action { gesture: true, payload, .. } => Some(payload.clone()),
            _ => None,
        };
        let activating = matches!(&call, ExtensionCall::Activate {});
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = serde_json::to_value(Request { jsonrpc: JsonRpc::V2, id, call }).map_err(|e| e.to_string())?;
        let response = transport.locked().request(frame, &mut services::Broker { runtime, entry: self, gesture, activating, nested: true })?;
        serde_json::from_value::<Response>(response).map_err(|e| e.to_string())?.result(id)
    }

    fn activate(&self, runtime: &mut Runtime, settings: &Value) -> Result<(), String> {
        self.validate(settings)?;
        {
            let response = self.dispatch(runtime, ExtensionCall::Initialize {
                protocol: PROTOCOL, manifest: Box::new(self.manifest.clone()), grants: self.grants.clone(), settings: settings.clone(),
            })?;
            if response.get("protocol").and_then(Value::as_u64) != Some(PROTOCOL.into()) {
                return Err("unsupported Host RPC protocol".into());
            }
            self.dispatch(runtime, ExtensionCall::Activate {})?;
        }
        self.enabled.store(true, Ordering::Release);
        Ok(())
    }

    fn deactivate(&self, runtime: &mut Runtime) -> Result<(), String> {
        if !self.enabled.swap(false, Ordering::AcqRel) { return Ok(()); }
        let result = self.dispatch(runtime, ExtensionCall::Deactivate {}).map(drop);
        self.subscriptions.locked().clear();
        self.waiting.locked().clear();
        self.digests.locked().clear();
        self.reviews.locked().clear();
        self.storage.locked().clear();
        self.policy.locked().clear();
        self.awaiting.locked().clear();
        self.jobs.locked().clear();
        self.workers.locked().clear();
        runtime.state.admission.withdraw(&self.manifest.id, None);
        result
    }

    fn hook(&self, runtime: &mut Runtime, session: &str, event: &str, data: Value) -> RpcResult {
        self.dispatch(runtime, ExtensionCall::Hook { session: session.into(), event: event.into(), data })
    }

    fn subscribed(&self, session: &str) -> bool {
        self.enabled() && self.subscriptions.locked().iter().any(|id| id.as_deref().is_none_or(|id| id == session))
    }
}

impl Application {
    pub fn extension_history_dir(&self, manifest: &Manifest, name: &str) -> std::io::Result<std::path::PathBuf> {
        storage::history_dir(self.data_dir(), manifest, name)
    }

    pub fn extension_manifest(&self, id: &str) -> Result<Manifest, String> {
        self.try_orchestration(|runtime| runtime.state.interop.extensions.lookup(id).map(|entry| entry.manifest.clone()))?
    }

    pub fn set_extension_services(&self, services: Arc<dyn Services>) -> Result<(), String> {
        self.try_orchestration(|runtime| runtime.state.interop.extensions.services = Some(services))
    }

    pub fn install_extension(&self, manifest: Manifest, origin: Trust, revision: &str, approval: Option<&Approval>, transport: Box<dyn Transport>) -> Result<(), String> {
        let grants = registry::grants(&manifest, origin, revision, approval)?;
        let mut config = self.config().load().map_err(|e| e.to_string())?;
        let saved = config.extensions.remove(&manifest.id).unwrap_or_default();
        let enabled = saved.enabled.unwrap_or(manifest.enabled_by_default);
        let extension = Extension { manifest, grants, endpoint: Mutex::new(transport) };
        self.try_orchestration(|runtime| {
            let interop = &mut runtime.state.interop;
            let reserved = interop.core_tools();
            let entry = interop.extensions.register(self.data_dir(), extension, &reserved)?;
            let settings = Value::Object(saved.settings);
            let result = if enabled { entry.activate(runtime, &settings) } else { entry.validate(&settings) };
            if result.is_err() { runtime.state.interop.extensions.entries.pop(); }
            result
        })?
    }

    pub fn configure_extension(&self, id: &str, enabled: bool, settings: Value) -> Result<(), String> {
        self.try_orchestration(|runtime| {
            let entry = runtime.state.interop.extensions.lookup(id)?;
            entry.validate(&settings)?;
            let starting = enabled && !entry.enabled();
            if starting { entry.activate(runtime, &settings)?; }
            let result = self.config().edit(|config| {
                let saved = config.extensions.entry(id.into()).or_default();
                saved.enabled = Some(enabled);
                saved.settings = settings.as_object().unwrap().clone();
            });
            if let Err(error) = result {
                if starting { let _ = entry.deactivate(runtime); }
                return Err(error.to_string());
            }
            if !enabled { return entry.deactivate(runtime); }
            if !starting {
                entry.dispatch(runtime, ExtensionCall::Settings { settings })?;
            }
            Ok(())
        })?
    }

    pub fn extension_rpc(&self, id: &str, frame: Value) -> RpcResult {
        let request: Request<HostCall> = serde_json::from_value(frame).map_err(|e| e.to_string())?;
        let result = self.try_orchestration(|runtime| {
            let entry = runtime.state.interop.extensions.lookup(id)?;
            if !entry.enabled() { return Err("extension disabled".into()); }
            services::Broker { runtime, entry: &entry, gesture: None, activating: false, nested: false }.call(request.call)
        })?;
        serde_json::to_value(Response::new(request.id, result)).map_err(|e| e.to_string())
    }

    pub fn extension_action(&self, id: &str, tile: String, action: String, payload: Value, gesture: bool) -> RpcResult {
        self.try_orchestration(|runtime| {
            let entry = runtime.state.interop.extensions.lookup(id)?;
            if !entry.enabled() || !entry.manifest.contributes.tiles.iter().any(|item| item.id == tile) {
                return Err("unknown or disabled extension tile".into());
            }
            let gated = entry.manifest.contributes.gated_actions.iter().find(|gate| gate.action == action);
            if gated.is_some_and(|gate| !gesture || !gate.tiles.contains(&tile)) { return Err("gesture required".into()); }
            entry.dispatch(runtime, ExtensionCall::Action { tile, action, payload, gesture: gesture && gated.is_some() })
        })?
    }

    pub fn extension_changes(&self, id: &str) -> Result<broadcast::Receiver<String>, String> {
        self.try_orchestration(|runtime| {
            let entry = runtime.state.interop.extensions.lookup(id)?;
            Ok(entry.storage.locked().subscribe())
        })?
    }
}

fn tool_spec(entry: &Installed, tool: &Tool, requests: &mpsc::Sender<delegation::Request>) -> ToolSpec {
    let id = entry.manifest.id.clone();
    let name = tool.name.clone();
    let send = requests.clone();
    ToolSpec {
        name: name.clone(), description: tool.description.clone(), input_schema: tool.input_schema.clone(),
        read_only: tool.read_only, destructive: tool.destructive,
        run: Arc::new(move |ctx, args| {
            let call = ToolCall { name: name.clone(), args, ctx: ToolContext { session: ctx.session_id.clone(), caller: ctx.harness, parent: ctx.parent } };
            let request = delegation::submit(send.clone(), ctx.session_id, Operation::Extension { id: id.clone(), call });
            Box::pin(async move { Ok(match request.await {
                Some(Reply::Extension(output)) => output,
                _ => delegation::problem("interop_busy"),
            }) })
        }),
    }
}

pub(crate) fn tool(runtime: &mut Runtime, id: &str, session: &str, call: ToolCall) -> (ToolOutput, Effects) {
    let Ok(entry) = runtime.state.interop.extensions.lookup(id) else { return (ToolOutput::error("unknown extension"), Effects::none()); };
    if !entry.enabled() || session != call.ctx.session || !entry.grants.contains(&Capability::ToolsRegister)
        || !entry.manifest.contributes.tools.iter().any(|tool| tool.name == call.name) {
        return (ToolOutput::error("extension tool unavailable"), Effects::none());
    }
            let output = entry.dispatch(runtime, ExtensionCall::Tool(call)).and_then(|value| {
                serde_json::from_value(value).map(omgui_mcp::to_output).map_err(|error| error.to_string())
            });
    (output.unwrap_or_else(ToolOutput::error), Effects::none())
}

pub(crate) fn prepare_send(runtime: &mut Runtime, session: &SessionId, prompt: &mut Prompt) {
    let id = session.as_str();
    let native = prompt.text.trim_start().starts_with('/') && runtime.sessions().writer(id)
        .is_some_and(|writer| writer.with_dom(|dom| crate::turn_policy::native_command(dom, &prompt.text)));
    if native { return; }
    let registry = &runtime.state.interop.extensions;
    let command = if prompt.by.is_empty() || prompt.by == "user" { registry.command(&prompt.text) } else { None };
    for index in 0..registry.entries.len() {
        let entry = &runtime.state.interop.extensions.entries[index];
        if !entry.enabled() { continue; }
        if let Some(context) = entry.digests.locked().remove(id) { append_context(prompt, &context); }
        if entry.subscribed(id) && entry.subscriptions.locked().contains(&None) && entry.manifest.trust == Trust::Bundled && entry.manifest.id != prompt.by
            && !command.as_ref().is_some_and(|(owner, ..)| Arc::ptr_eq(entry, owner)) {
            let entry = entry.clone();
            if let Ok(Value::String(text)) = entry.hook(runtime, id, "prompt", Value::Null) { append_context(prompt, &text); }
        }
    }
    let Some((entry, name, args)) = command else { return; };
    let call = ExtensionCall::Command { name, args, text: prompt.text.clone(), session: id.into(), origin: prompt.by.clone() };
    let result = entry.dispatch(runtime, call).and_then(|value| serde_json::from_value::<CommandResult>(value).map_err(|e| e.to_string()));
    match result {
        Ok(result) if result.handled => {
            if let Some(text) = result.prompt { prompt.text = text; }
            if let Some(context) = result.context { append_context(prompt, &context); }
        }
        Ok(_) => {}
        Err(error) => runtime.notify(error),
    }
}

fn append_context(prompt: &mut Prompt, text: &str) {
    let context = prompt.context.get_or_insert_with(String::new);
    if !context.is_empty() { context.push_str("\n\n"); }
    context.push_str(text);
}

pub(crate) fn owner_event(runtime: &mut Runtime, owner: &str, session: &str, kind: EventKind) {
    let Ok(entry) = runtime.state.interop.extensions.lookup(owner) else { return; };
    if !entry.subscribed(session) { return; }
    let event = SessionEvent { session: session.to_owned(), kind };
    if let Err(error) = entry.dispatch(runtime, ExtensionCall::Session(event)) { runtime.notify(error); }
}

pub(crate) fn ready(runtime: &mut Runtime, id: &SessionId) {
    for index in 0..runtime.state.interop.extensions.entries.len() {
        let entry = &runtime.state.interop.extensions.entries[index];
        let waiting = entry.waiting.locked().remove(id.as_str());
        if (waiting || (entry.manifest.trust == Trust::Bundled && entry.subscriptions.locked().contains(&None))) && entry.subscribed(id.as_str()) {
            let entry = entry.clone();
            let event = SessionEvent { session: id.to_string(), kind: EventKind::Ready };
            if let Err(error) = entry.dispatch(runtime, ExtensionCall::Session(event)) { runtime.notify(error); }
        }
    }
}

pub(crate) fn shutdown(runtime: &mut Runtime) {
    for index in 0..runtime.state.interop.extensions.entries.len() {
        let entry = runtime.state.interop.extensions.entries[index].clone();
        if let Err(error) = entry.deactivate(runtime) { runtime.notify(error); }
    }
}

pub(crate) fn changed(runtime: &mut Runtime, id: &SessionId, change: Change) {
    let entries: Vec<_> = runtime.state.interop.extensions.entries.iter().filter(|entry| entry.subscribed(id.as_str())).cloned().collect();
    for entry in entries {
        let kind = match change {
            Change::Loaded => EventKind::Loaded,
            Change::Closed => EventKind::Closed,
            Change::TurnStarted => EventKind::TurnStarted,
            Change::TurnEnded { turn, status } => EventKind::TurnEnded { turn: turn.0, status: status.as_str().into() },
            Change::DecisionWaiting(node) => EventKind::DecisionWaiting { decision: node.0 },
            Change::DecisionAnswered => EventKind::DecisionAnswered,
        };
        let call = ExtensionCall::Session(SessionEvent { session: id.to_string(), kind });
        if let Err(error) = entry.dispatch(runtime, call) { runtime.notify(error); }
    }
}

impl Registry {
    pub(crate) fn native_count(&self) -> usize {
        self.entries.iter().map(|entry| entry.workers.locked().len()).sum()
    }

    pub(crate) fn awaiting(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| entry.awaiting.locked().contains(id))
    }

    pub(crate) fn access(&self, owner: &str, session: &str) -> Result<omgui_base_api::delegation::AccessLevel, &'static str> {
        let entry = self.lookup(owner).map_err(|_| "extension_disabled")?;
        if !entry.enabled() { return Err("extension_disabled"); }
        entry.policy.locked().get(session).map(|(access, _)| *access).ok_or("extension_policy_unavailable")
    }

    pub(crate) fn paused(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| entry.policy.locked().values().any(|(_, ids)| ids.iter().any(|child| child == id)))
    }
}

pub(crate) fn hooks(runtime: &mut Runtime, session: &str, event: &str, data: Value) -> Vec<String> {
    let mut contexts = Vec::new();
    for index in 0..runtime.state.interop.extensions.entries.len() {
        let entry = &runtime.state.interop.extensions.entries[index];
        if entry.manifest.trust != Trust::Bundled || !entry.subscribed(session) { continue; }
        match entry.clone().hook(runtime, session, event, data.clone()) {
            Ok(Value::String(text)) => contexts.push(text),
            Ok(_) => {},
            Err(error) => runtime.notify(error),
        }
    }
    contexts
}

pub(crate) fn admit(runtime: &mut Runtime, owner: &str, session: &str, request: &str, program: bool) -> delegation::admission::Attempt {
    use delegation::admission::{Attempt, PROGRAM_TASKS, SESSION_TASKS};
    let Ok(entry) = runtime.state.interop.extensions.lookup(owner) else { return Attempt::Done(Effects::none()); };
    if !entry.enabled() { return Attempt::Done(Effects::none()); }
    let room = runtime.state.admission.has_task_room(if program { PROGRAM_TASKS } else { SESSION_TASKS });
    let data = serde_json::json!({"request":request,"room":room,"program":program});
    match entry.hook(runtime, session, "admit", data) {
        Ok(Value::String(result)) if result == "retry" => Attempt::Retry(Effects::none()),
        Ok(Value::String(result)) if result == "launched" => Attempt::Launched(Effects::none()),
        Err(error) => { runtime.notify(error); Attempt::Done(Effects::none()) }
        _ => Attempt::Done(Effects::none()),
    }
}

pub(crate) fn card_owner(request: &str) -> Option<&str> {
    request.strip_prefix("extension:").and_then(|s| s.split_once(':').map(|(id, _)| id))
        .or_else(|| request.split_once("-incident:").map(|(owner, _)| owner))
}

pub(crate) fn answer_card(runtime: &mut Runtime, session: &SessionId, decision: omgui_core_api::NodeId, answer: &omgui_harness_api::Answer) -> Option<Result<(), String>> {
    let request = runtime.sessions().writer(session.as_str())?.with_dom(|dom| {
        dom.get(decision)?.str_attr(omgui_core_api::attr::REQUEST_ID).map(str::to_owned)
    })?;
    let owner = card_owner(&request)?;
    Some((|| {
        let entry = runtime.state.interop.extensions.lookup(owner)?;
        if !entry.enabled() { return Err("extension disabled".into()); }
        let data = serde_json::json!({"decision":decision.0,"request":request,"values":answer.values,"by":answer.by,"reason":answer.reason});
        entry.hook(runtime, session.as_str(), "answer", data).map(drop)
    })())
}
