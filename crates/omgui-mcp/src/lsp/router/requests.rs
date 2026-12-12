use serde_json::{Value, json};
use tokio::time::Instant;

use super::documents::{Rejection, Snapshot};
use super::{DEADLINE, Id, State, error, notification, success, valid_id};

const TOKENS: [&str; 2] = ["workDoneToken", "partialResultToken"];
const MAX_PENDING: usize = 256;

pub(super) struct Request {
    peer: Id,
    original: Value,
    snapshot: Option<Snapshot>,
    tokens: [Option<Value>; 2],
}

pub(super) struct Command {
    wire: Id,
    pub(super) deadline: Instant,
    reply: Option<Value>,
}

pub(super) struct Edit {
    peer: Id,
    command: Id,
    server_id: Value,
}

fn token(wire: Id, kind: usize) -> Value { Value::String(format!("omgui:{wire}:{kind}")) }

fn rejected(id: Value, reason: Rejection) -> Value {
    match reason {
        Rejection::Outside => error(id, -32602, "LSP target outside the authorized workspace"),
        Rejection::Stale => error(id, -32801, "Document changed; resync before retrying"),
    }
}

fn declined(id: Value) -> Value {
    success(id, json!({"applied":false, "failureReason":"No active command owns this workspace edit"}))
}

impl State {
    pub(super) async fn client(&mut self, peer: Id, mut message: Value) {
        if message["jsonrpc"] != "2.0" || message.get("id").is_some_and(|id| !valid_id(id)) {
            self.peer(peer).failed = true;
            return;
        }
        let Some(method) = message["method"].as_str() else {
            self.edit_response(peer, message).await;
            return;
        };
        if method == "exit" && message.get("id").is_none() {
            self.detach(peer).await;
            return;
        }
        if self.peer(peer).shutdown { return; }
        if message.get("id").is_some() {
            if method == "shutdown" {
                let client = self.peer(peer);
                client.ready = false;
                client.shutdown = true;
                client.send(success(message["id"].take(), Value::Null));
                self.release(peer).await;
            } else if !self.peer(peer).ready {
                self.peer(peer).send(error(message["id"].take(), -32002, "Client not initialized"));
            } else if method.starts_with("omp/") || method.starts_with("textDocument/did")
                || method.starts_with("workspace/did") || matches!(method, "initialize" | "exit" | "initialized" | "workspace/applyEdit")
            {
                self.peer(peer).send(error(message["id"].take(), -32600, "Invalid LSP request"));
            } else {
                self.request(peer, message).await;
            }
            return;
        }
        if method == "initialized" {
            if !self.peer(peer).ready { self.ready(peer); }
            return;
        }
        if !self.peer(peer).ready { return; }
        let params = &message["params"];
        match method {
            "$/cancelRequest" => {
                if let Some(wire) = self.wire(peer, &params["id"]) { self.cancel(wire, true); }
            }
            "window/workDoneProgress/cancel" => {
                if let Some((&wire, _)) = self.pending.iter().find(|(_, request)| {
                    request.peer == peer && request.tokens[0].as_ref() == Some(&params["token"])
                }) {
                    message["params"]["token"] = token(wire, 0);
                    self.upstream.push(message);
                }
            }
            "workspace/didChangeConfiguration" => {
                // OMP sends its settings once after initialized. One shared
                // server cannot honor mutually incompatible configurations.
                if let Some(settings) = &self.settings {
                    if settings != &params["settings"] { self.peer(peer).failed = true; }
                } else {
                    self.settings = Some(params["settings"].clone());
                    self.upstream.push(message);
                }
            }
            "textDocument/didOpen" | "textDocument/didChange" | "textDocument/didSave" | "textDocument/didClose" => {
                let cached = matches!(method, "textDocument/didOpen" | "textDocument/didChange")
                    .then(|| self.replay.diagnostic(&params["textDocument"]["uri"]))
                    .flatten();
                if self.documents.sync(peer, message, &mut self.upstream).await.is_none() {
                    self.peer(peer).failed = true;
                } else if let Some((generation, cached)) = cached
                    && *generation == self.documents.version(&cached["params"]["uri"])
                    && let Some(mapped) = self.documents.diagnostic(peer, cached)
                {
                    self.peer(peer).send(mapped);
                }
                // Even a symbol search or a request on a different file can
                // observe another file's unsaved text through the crate graph.
                if self.documents.dirty() {
                    let blocked: Vec<_> = self.pending.iter().filter_map(|(&wire, request)| {
                        (!self.documents.visible(request.peer)).then_some(wire)
                    }).collect();
                    for wire in blocked { self.cancel(wire, true); }
                }
            }
            "workspace/didChangeWatchedFiles" | "workspace/didRenameFiles" | "workspace/didCreateFiles" | "workspace/didDeleteFiles" => {
                if self.documents.scoped(params).await {
                    self.documents.watched(params, &mut self.upstream).await;
                    self.upstream.push(message);
                }
            }
            // A router is permanently bound to one root. In particular never
            // pass through workspace/didChangeWorkspaceFolders, even on reload.
            _ => {}
        }
    }

    fn wire(&self, peer: Id, original: &Value) -> Option<Id> {
        self.pending.iter().find_map(|(&wire, request)| {
            (request.peer == peer && &request.original == original).then_some(wire)
        })
    }

    async fn request(&mut self, peer: Id, mut message: Value) {
        let original = message["id"].take();
        if self.wire(peer, &original).is_some() || self.pending.values().filter(|r| r.peer == peer).count() >= MAX_PENDING {
            self.peer(peer).failed = true;
            return;
        }
        let snapshot = match self.documents.request(peer, &mut message["params"], &mut self.upstream).await {
            Ok(snapshot) => snapshot,
            Err(reason) => {
                self.peer(peer).send(rejected(original, reason));
                return;
            }
        };
        let wire = self.id();
        message["id"] = Value::from(wire);
        let tokens = std::array::from_fn(|index| {
            let field = message["params"].get_mut(TOKENS[index])?;
            valid_id(field).then(|| std::mem::replace(field, token(wire, index)))
        });
        self.pending.insert(wire, Request { peer, original, snapshot, tokens });
        if message["method"] == "workspace/executeCommand" {
            // applyEdit has no parent request ID. Serialize only the operations
            // allowed to originate it, leaving semantic reads concurrent.
            self.commands.push_back(message);
            self.next_command();
        } else {
            self.upstream.push(message);
        }
    }

    fn next_command(&mut self) {
        if self.executing.is_none() && let Some(message) = self.commands.pop_front() {
            self.executing = Some(Command {
                wire: message["id"].as_u64().unwrap(), deadline: Instant::now() + DEADLINE, reply: None,
            });
            self.upstream.push(message);
        }
    }

    fn cancel(&mut self, wire: Id, reply: bool) {
        let request = self.pending.remove(&wire).unwrap();
        if let Some(index) = self.commands.iter().position(|message| message["id"] == wire) {
            self.commands.remove(index);
        } else if !self.executing.as_ref().is_some_and(|command| command.wire == wire && command.reply.is_some()) {
            self.upstream.push(notification("$/cancelRequest", json!({"id":wire})));
        }
        // Leave an executing command fenced until its upstream response. Any
        // late applyEdit is declined instead of being sent to the next peer.
        for (&id, edit) in &self.edits {
            if edit.command == wire && let Some(peer) = self.peers.iter_mut().find(|peer| peer.id == edit.peer && peer.ready) {
                peer.send(notification("$/cancelRequest", json!({"id":id})));
            }
        }
        if reply { self.peer(request.peer).send(error(request.original, -32800, "Request cancelled")); }
    }

    pub(super) fn cancel_all(&mut self, peer: Id) {
        let ids: Vec<_> = self.pending.iter().filter_map(|(&wire, request)| (request.peer == peer).then_some(wire)).collect();
        for wire in ids { self.cancel(wire, false); }
        for (_, edit) in self.edits.extract_if(|_, edit| edit.peer == peer) {
            self.upstream.push(declined(edit.server_id));
        }
        if self.edits.is_empty() && self.executing.as_ref().is_some_and(|command| {
            command.reply.is_some() && !self.pending.contains_key(&command.wire)
        }) {
            self.executing = None;
            self.next_command();
        }
    }

    pub(super) async fn response(&mut self, mut message: Value) {
        let Some(wire) = message["id"].as_u64() else { return };
        if let Some(command) = self.executing.as_mut().filter(|command| command.wire == wire) {
            // A server may complete executeCommand before it receives the
            // applyEdit acknowledgements. Both halves must finish before the
            // command result or another command can cross this boundary.
            if !self.edits.is_empty() {
                command.reply = Some(message);
                return;
            }
            self.executing = None;
            self.next_command();
        }
        let Some(request) = self.pending.remove(&wire) else { return };
        let peer = request.peer;
        if let Some(result) = message.get_mut("result")
            && let Err(reason) = self.documents.output(peer, request.snapshot.as_ref(), result).await
        {
            self.peer(peer).send(rejected(request.original, reason));
            return;
        }
        message["id"] = request.original;
        self.peer(peer).send(message);
    }

    pub(super) async fn private_progress(&mut self, message: &mut Value) -> bool {
        let Some(key) = message["params"]["token"].as_str().and_then(|s| s.strip_prefix("omgui:")) else { return false };
        let Some((wire, index)) = key.split_once(':') else { return false };
        let (Ok(wire), Ok(index)) = (wire.parse::<Id>(), index.parse::<usize>()) else { return false };
        if let Some(request) = self.pending.get(&wire)
            && let Some(Some(original)) = request.tokens.get(index)
        {
            let peer = request.peer;
            if let Err(reason) = self.documents.output(peer, request.snapshot.as_ref(), &mut message["params"]["value"]).await {
                let original = request.original.clone();
                self.cancel(wire, false);
                self.peer(peer).send(rejected(original, reason));
                return true;
            }
            message["params"]["token"] = original.clone();
            self.peer(peer).send(message.take());
        }
        true
    }

    pub(super) async fn apply_edit(&mut self, mut message: Value) {
        let server_id = message["id"].take();
        let Some(command) = self.executing.as_ref().map(|command| command.wire) else {
            self.upstream.push(declined(server_id));
            return;
        };
        let owner = self.pending.get(&command).map(|request| request.peer);
        let edit = &mut message["params"]["edit"];
        if let Some(peer) = owner && edit.is_object() && self.documents.output(peer, None, edit).await.is_ok()
            && !self.peer(peer).link.done.is_closed()
        {
            let id = self.id();
            self.edits.insert(id, Edit { peer, command, server_id });
            message["id"] = Value::from(id);
            self.peer(peer).send(message);
        } else {
            self.upstream.push(declined(server_id));
        }
    }

    async fn edit_response(&mut self, peer: Id, mut message: Value) {
        let Some(id) = message["id"].as_u64() else { return };
        if self.edits.get(&id).is_none_or(|edit| edit.peer != peer) { return; }
        let edit = self.edits.remove(&id).unwrap();
        if message["result"]["applied"].is_boolean() || message.get("error").is_some() {
            message["id"] = edit.server_id;
            self.upstream.push(message);
        } else {
            self.upstream.push(declined(edit.server_id));
        }
        if self.edits.is_empty() && let Some(reply) = self.executing.as_mut().and_then(|command| command.reply.take()) {
            self.response(reply).await;
        }
    }

    pub(super) fn cancel_edit(&mut self, original: &Value) {
        if let Some((&id, edit)) = self.edits.iter().find(|(_, edit)| &edit.server_id == original) {
            let peer = edit.peer;
            self.peer(peer).send(notification("$/cancelRequest", json!({"id":id})));
        }
    }
}
