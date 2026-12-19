use std::{cell::RefCell, collections::BTreeMap, path::PathBuf};
use omgui_ext_api::{Delivery, Host, HostCall, Message, RpcResult};
use omgui_harness_api::Prompt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use crate::{board::{Boards, Event}, run::RunStore, settings::JamSettings};
use super::{State, exec, pings, runner::{self, Key}};

pub(super) struct Services {
    pub boards: Boards,
    pub run_store: RunStore,
    pub settings: JamSettings,
    pub global: PathBuf,
    pub home: PathBuf,
    events: broadcast::Receiver<Event>,
    board_changes: watch::Receiver<u64>,
    run_changes: watch::Receiver<u64>,
}

impl Services {
    pub fn open(host: &mut dyn Host, settings: JamSettings) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Mount { root: PathBuf, global: PathBuf, home: Option<PathBuf> }
        let mount: Mount = serde_json::from_value(host.call(HostCall::Mount {})?).map_err(|e| e.to_string())?;
        let boards = Boards::open(mount.root.join("boards")).map_err(|e| e.to_string())?;
        let run_store = RunStore::open(mount.root.join("runs")).map_err(|e| e.to_string())?;
        Ok(Self { events: boards.subscribe(), board_changes: boards.changes(), run_changes: run_store.changes(),
            boards, run_store, settings, global: mount.global, home: mount.home.unwrap_or_default() })
    }
}

pub(super) struct Runtime<'a> {
    pub host: RefCell<&'a mut dyn Host>,
    pub services: &'a mut Services,
    pub state: &'a mut State,
}

pub(super) struct Effects(Vec<HostCall>);
impl Effects {
    pub fn none() -> Self { Self(Vec::new()) }
    pub fn batch(tasks: impl IntoIterator<Item = Self>) -> Self { Self(tasks.into_iter().flat_map(|e| e.0).collect()) }
    pub fn close(session: &str) -> Self { Self(vec![HostCall::Interrupt { session: session.into(), close: true }]) }
}

impl Runtime<'_> {
    pub fn call(&self, call: HostCall) -> RpcResult { self.host.borrow_mut().call(call) }
    pub fn ancestors(&self, session: &str) -> Result<Vec<String>, String> {
        serde_json::from_value(self.call(HostCall::Ancestors { session: session.into() })?).map_err(|e| e.to_string())
    }
    pub fn context(&self, session: &str) -> RpcResult { self.call(HostCall::Context { session: session.into() }) }
    pub fn unique(&self) -> Result<String, String> {
        serde_json::from_value(self.call(HostCall::Unique {})?).map_err(|e| e.to_string())
    }
    pub fn notify(&self, text: impl Into<String>) { let _ = self.call(HostCall::Notify { message: text.into() }); }
    pub fn report<T, E: std::fmt::Display>(&self, title: &str, result: Result<T, E>) -> Option<T> {
        match result { Ok(value) => Some(value), Err(error) => { self.notify(format!("{title}: {error}")); None } }
    }
    pub fn launch(&self, effects: Effects) {
        for call in effects.0 { self.report("Jam host request", self.call(call)); }
    }
    pub fn notice(&self, session: &str, prompt: Prompt, request: Option<&str>, steer: bool) -> bool {
        let message = Message { session: session.into(), text: prompt.text, context: prompt.context, by: "jam".into(), request: request.map(str::to_owned), steer };
        self.call(HostCall::Notice(message)).ok().and_then(|v| serde_json::from_value(v).ok())
            .is_some_and(|delivery| matches!(delivery, Delivery::Sent | Delivery::Queued | Delivery::Uncertain))
    }
    pub fn flush(&mut self) {
        loop {
            match self.services.events.try_recv() {
                Ok(event) => { let tasks = pings::event(self, event); self.launch(tasks); }
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
        for (path, changes) in [("boards", &mut self.services.board_changes), ("runs", &mut self.services.run_changes)] {
            if changes.has_changed().unwrap_or(false) {
                changes.borrow_and_update();
                let _ = self.host.borrow_mut().call(HostCall::Changed { path: path.into() });
            }
        }
    }
    pub fn queue(&mut self, key: &Key, path: String, program: bool) {
        let request = json!([key,path]).to_string();
        if self.report("Queue Jam launch", self.call(HostCall::Admit { session: key.0.clone(), request: request.clone(), program })).is_some() {
            self.state.admission.0.insert(request, (key.clone(), path));
        }
    }
    pub fn withdraw(&mut self, key: &Key, path: Option<&str>) {
        self.state.admission.0.retain(|request,(queued, node)| {
            if key != queued || path.is_some_and(|p| p != node) { return true; }
            let _ = self.host.borrow_mut().call(HostCall::Withdraw { request: request.clone() });
            false
        });
    }
}

#[derive(Default)]
pub(super) struct Queue(BTreeMap<String, (Key, String)>);
impl Queue {
    pub fn queued(&self, root: &str, id: &str, path: &str) -> bool {
        self.0.values().any(|((r,i),p)| r == root && i == id && p == path)
    }
}

pub(super) enum Attempt { Launched(Effects), Done(Effects), Retry(Effects) }
pub(super) fn admit(app: &mut Runtime, data: Value) -> RpcResult {
    let request = data["request"].as_str().ok_or("missing request")?;
    let Some((key, mut path)) = app.state.admission.0.remove(request) else { return Ok(Value::Null); };
    let room = data["room"] == true;
    let attempt = if data["program"] == true { exec::launch_queued(app, &key, &mut path, room) }
        else { runner::launch_queued(app, &key, &path, room) };
    let (effects, result) = match attempt {
        Attempt::Retry(effects) => { app.state.admission.0.insert(request.into(), (key, path)); (effects, "retry") }
        Attempt::Launched(effects) => (effects, "launched"),
        Attempt::Done(effects) => (effects, "done"),
    };
    app.launch(effects);
    Ok(json!(result))
}
