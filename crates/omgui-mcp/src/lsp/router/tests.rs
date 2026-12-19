use std::sync::Arc;

use super::*;
use tokio::io::{DuplexStream, duplex};
use url::Url;

fn request(id: impl Into<Value>, method: &str, params: Value) -> Value {
    let mut message = notification(method, params);
    message["id"] = id.into();
    message
}

async fn read(reader: &mut BufReader<DuplexStream>) -> Value {
    timeout(Duration::from_secs(2), read_frame(reader)).await.unwrap().unwrap()
}

#[tokio::test]
async fn one_initialize_and_drop_cancels_only_the_disconnected_peer() {
    let root = tempfile::tempdir().unwrap();
    let (client, server) = duplex(4096);
    let mut server = BufReader::new(server);
    let start = Router::start(client, root.path().to_owned(), json!({"capabilities":{}}));
    let handshake = async {
        let init = read(&mut server).await;
        assert_eq!(init["method"], "initialize");
        let capabilities = json!({"capabilities":{"textDocumentSync":{"change":2, "save":true}}});
        write_frame(&mut server, &success(init["id"].clone(), capabilities)).await.unwrap();
        assert_eq!(read(&mut server).await["method"], "initialized");
    };
    let (router, ()) = tokio::join!(start, handshake);
    let router = Arc::new(router.unwrap());
    let mut peers = Vec::new();
    for id in [json!(42), json!("second")] {
        let (input, incoming) = mpsc::channel(64);
        let (outgoing, mut output) = mpsc::channel(64);
        let link = router.clone();
        let init_id = id.clone();
        let task = tokio::spawn(async move { link.serve(init_id, incoming, outgoing).await });
        let reply = timeout(Duration::from_secs(2), output.recv()).await.unwrap().unwrap();
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"]["capabilities"]["textDocumentSync"], json!({"change":1, "save":true}));
        input.send(notification("initialized", json!({}))).await.unwrap();
        input.send(request(1, "workspace/symbol", json!({"query":"item"}))).await.unwrap();
        let frame = read(&mut server).await;
        assert_eq!(frame["method"], "workspace/symbol");
        peers.push((task, input, output, frame["id"].clone()));
    }
    let (second, _input, mut output, surviving) = peers.pop().unwrap();
    let (first, _first_input, _first_output, cancelled) = peers.pop().unwrap();
    assert_ne!(cancelled, surviving);
    first.abort();
    assert_eq!(read(&mut server).await, notification("$/cancelRequest", json!({"id":cancelled})));
    write_frame(&mut server, &success(cancelled, json!(["wrong"]))).await.unwrap();
    write_frame(&mut server, &success(surviving, json!(["right"]))).await.unwrap();
    assert_eq!(timeout(Duration::from_secs(2), output.recv()).await.unwrap(), Some(success(json!(1), json!(["right"]))));
    drop(server);
    assert!(timeout(Duration::from_secs(2), second).await.unwrap().unwrap().is_err());
    assert!(!router.healthy());
}

struct Client {
    id: Id,
    output: mpsc::Receiver<Value>,
    _wait: oneshot::Receiver<Result<()>>,
}

impl Client {
    async fn join(state: &mut State) -> Self {
        let (outgoing, mut output) = mpsc::channel(64);
        let (done, wait) = oneshot::channel();
        state.attach(Join { init_id: json!(1), incoming: mpsc::channel(1).1, outgoing, done });
        let id = state.peers.back().unwrap().id;
        output.try_recv().unwrap();
        state.client(id, notification("initialized", json!({}))).await;
        Self { id, output, _wait: wait }
    }

    fn recv(&mut self) -> Value { self.output.try_recv().unwrap() }
}

#[tokio::test]
async fn colliding_progress_and_cancellation_are_private_and_late_results_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path().to_owned());
    let mut a = Client::join(&mut state).await;
    let mut b = Client::join(&mut state).await;
    for id in [a.id, b.id] {
        state.client(id, request("same", "workspace/symbol", json!({"query":"name", "partialResultToken":1}))).await;
    }
    let first = state.upstream.remove(0);
    let second = state.upstream.remove(0);
    let token = &second["params"]["partialResultToken"];
    assert_ne!(&first["params"]["partialResultToken"], token);
    state.server(notification("$/progress", json!({"token":token,"value":["partial"]}))).await.unwrap();
    assert_eq!(b.recv()["params"], json!({"token":1,"value":["partial"]}));
    state.client(a.id, notification("$/cancelRequest", json!({"id":"same"}))).await;
    assert_eq!(state.upstream.pop().unwrap()["params"]["id"], first["id"]);
    assert_eq!(a.recv()["error"]["code"], -32800);
    state.server(success(first["id"].clone(), json!("late"))).await.unwrap();
    state.server(success(second["id"].clone(), json!("second"))).await.unwrap();
    assert!(a.output.is_empty());
    assert_eq!(b.recv(), success(json!("same"), json!("second")));

    state.client(a.id, request(3, "workspace/symbol", json!({"query":"secret", "partialResultToken":1}))).await;
    let wire = state.upstream.pop().unwrap();
    let outside = Url::from_file_path(dir.path().with_extension("rs")).unwrap();
    state.server(notification("$/progress", json!({
        "token":wire["params"]["partialResultToken"], "value":[{"location":{"uri":outside.as_str()}}]
    }))).await.unwrap();
    assert_eq!(a.recv()["error"]["code"], -32602);
    assert_eq!(state.upstream.pop().unwrap(), notification("$/cancelRequest", json!({"id":wire["id"]})));
    state.server(success(wire["id"].clone(), json!([]))).await.unwrap();
    assert!(a.output.is_empty() && b.output.is_empty());
}

#[tokio::test]
async fn shared_documents_preserve_versions_fence_unsaved_text_and_resume_on_disk_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = omgui_exec::paths::canonicalize(dir.path()).unwrap();
    let file = root.join("lib.rs");
    let uri = Url::from_file_path(&file).unwrap().to_string();
    std::fs::write(&file, "old").unwrap();
    let mut state = State::new(root);
    let mut a = Client::join(&mut state).await;
    let mut b = Client::join(&mut state).await;
    for (peer, version) in [(a.id, 7), (b.id, 19)] {
        state.client(peer, notification("textDocument/didOpen", json!({"textDocument":{
            "uri":uri, "languageId":"rust", "version":version, "text":"old"
        }}))).await;
    }
    let open = state.upstream.remove(0);
    assert!(state.upstream.is_empty());
    let publish = |version: Value| notification("textDocument/publishDiagnostics", json!({
        "uri":uri, "version":version, "diagnostics":[{"message":"report"}]
    }));
    state.server(publish(open["params"]["textDocument"]["version"].clone())).await.unwrap();
    assert_eq!(a.recv()["params"]["version"], 7);
    assert_eq!(b.recv()["params"]["version"], 19);
    let change = |version, text: &str| notification("textDocument/didChange", json!({
        "textDocument":{"uri":uri, "version":version}, "contentChanges":[{"text":text}]
    }));
    state.client(a.id, change(8, "pending")).await;
    let pending = state.upstream.remove(0);
    state.client(a.id, change(7, "stale")).await;
    state.client(b.id, change(20, "conflict")).await;
    assert!(state.upstream.is_empty());
    state.server(publish(pending["params"]["textDocument"]["version"].clone())).await.unwrap();
    assert_eq!(a.recv()["params"]["version"], 8);
    state.client(b.id, request(9, "workspace/symbol", json!({"query":"pending"}))).await;
    assert_eq!(b.recv()["error"]["code"], -32801);
    std::fs::write(&file, "saved").unwrap();
    state.client(b.id, change(21, "saved")).await;
    assert_eq!(state.upstream.remove(0)["params"]["contentChanges"][0]["text"], "saved");
    state.detach(a.id).await;
    assert!(state.upstream.is_empty());
    state.client(b.id, request(10, "textDocument/hover", json!({"textDocument":{"uri":uri}}))).await;
    assert_eq!(state.upstream.remove(0)["method"], "textDocument/hover");
    state.detach(b.id).await;
    assert_eq!(state.upstream.pop().unwrap()["method"], "textDocument/didClose");
    let observer = Client::join(&mut state).await;
    assert!(observer.output.is_empty());
    state.server(publish(pending["params"]["textDocument"]["version"].clone())).await.unwrap();
    assert!(observer.output.is_empty());
    let late = Client::join(&mut state).await;
    assert!(late.output.is_empty());
}

#[tokio::test]
async fn workspace_edits_remain_with_command_owner_and_cannot_escape_root() {
    let dir = tempfile::tempdir().unwrap();
    let base = omgui_exec::paths::canonicalize(dir.path()).unwrap();
    let root = base.join("workspace");
    std::fs::create_dir(&root).unwrap();
    let file = root.join("lib.rs");
    std::fs::write(&file, "text").unwrap();
    let uri = Url::from_file_path(&file).unwrap().to_string();
    let outside = Url::from_file_path(base.join("other.rs")).unwrap().to_string();
    let mut state = State::new(root.clone());
    let mut a = Client::join(&mut state).await;
    let mut b = Client::join(&mut state).await;
    state.client(a.id, notification("textDocument/didOpen", json!({"textDocument":{
        "uri":uri, "version":30, "text":"text", "languageId":"rust"
    }}))).await;
    let version = state.upstream.remove(0)["params"]["textDocument"]["version"].clone();
    let apply = |uri: &str| request("from-server", "workspace/applyEdit", json!({"edit":{"documentChanges":[{
        "textDocument":{"uri":uri,"version":version}, "edits":[]
    }]}}));
    state.server(apply(&uri)).await.unwrap();
    assert_eq!(state.upstream.pop().unwrap()["result"]["applied"], false);
    for id in [a.id, b.id] {
        state.client(id, request(2, "workspace/executeCommand", json!({"command":"edit"}))).await;
    }
    let command = state.upstream.remove(0);
    assert!(state.upstream.is_empty());
    state.server(apply(&outside)).await.unwrap();
    assert_eq!(state.upstream.pop().unwrap()["result"]["applied"], false);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&base, root.join("link")).unwrap();
        let target = Url::from_file_path(root.join("link/new.rs")).unwrap().to_string();
        let create = request(3, "workspace/applyEdit", json!({"edit":{"documentChanges":[{"kind":"create","uri":target}]}}));
        state.server(create).await.unwrap();
        assert_eq!(state.upstream.pop().unwrap()["result"]["applied"], false);
    }
    state.server(apply(&uri)).await.unwrap();
    let edit = a.recv();
    assert_eq!(edit["params"]["edit"]["documentChanges"][0]["textDocument"]["version"], 30);
    assert!(b.output.is_empty());
    state.client(b.id, success(edit["id"].clone(), json!({"applied":true}))).await;
    assert!(state.upstream.is_empty());
    let mut another = apply(&uri);
    another["id"] = json!("another");
    state.server(another).await.unwrap();
    let second_edit = a.recv();
    state.server(success(command["id"].clone(), Value::Null)).await.unwrap();
    assert!(state.upstream.is_empty() && a.output.is_empty());
    state.client(a.id, success(edit["id"].clone(), json!({"applied":false}))).await;
    assert_eq!(state.upstream.remove(0), success(json!("from-server"), json!({"applied":false})));
    assert!(state.upstream.is_empty() && a.output.is_empty());
    state.client(a.id, success(second_edit["id"].clone(), json!({"applied":true}))).await;
    assert_eq!(state.upstream.remove(0), success(json!("another"), json!({"applied":true})));
    assert_eq!(a.recv()["id"], 2);
    assert_eq!(state.upstream.pop().unwrap()["method"], "workspace/executeCommand");
    state.server(apply(&uri)).await.unwrap();
    assert_eq!(b.recv()["method"], "workspace/applyEdit");
}

#[tokio::test]
async fn replay_tracks_active_and_finished_progress_and_dynamic_registrations() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path().to_owned());
    let progress = |kind: &str| notification("$/progress", json!({"token":"index", "value":{"kind":kind}}));
    state.server(progress("begin")).await.unwrap();
    let mut cold = Client::join(&mut state).await;
    assert_eq!(cold.recv(), progress("begin"));
    assert!(cold.output.is_empty());
    state.server(progress("end")).await.unwrap();
    let register = request(5, "client/registerCapability", json!({"registrations":[{"id":"pull", "method":"textDocument/diagnostic"}]}));
    state.server(register).await.unwrap();
    assert_eq!(state.upstream.pop().unwrap(), success(json!(5), Value::Null));
    let mut warm = Client::join(&mut state).await;
    assert_eq!(warm.recv()["params"]["registrations"][0]["id"], "pull");
    assert_eq!(warm.recv(), progress("begin"));
    assert_eq!(warm.recv(), progress("end"));
    state.client(warm.id, notification("workspace/didChangeWorkspaceFolders", json!({"event":{"added":[{"uri":"file:///outside"}]}}))).await;
    state.client(warm.id, notification("omp/muxRestartServer", Value::Null)).await;
    assert!(state.upstream.is_empty());
}

#[tokio::test]
async fn client_shutdown_does_not_reset_shared_settings_or_interrupt_reload() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = State::new(dir.path().to_owned());
    let mut a = Client::join(&mut state).await;
    let mut b = Client::join(&mut state).await;
    let configure = notification("workspace/didChangeConfiguration", json!({"settings":{"rust-analyzer":{"cargo":{"allTargets":false}}}}));
    for peer in [a.id, b.id] { state.client(peer, configure.clone()).await; }
    assert_eq!(state.upstream.remove(0), configure);
    state.client(b.id, request(4, "rust-analyzer/reloadWorkspace", json!({}))).await;
    let reload = state.upstream.remove(0);
    state.client(a.id, request(4, "shutdown", Value::Null)).await;
    assert_eq!(a.recv(), success(json!(4), Value::Null));
    state.client(a.id, notification("exit", Value::Null)).await;
    assert!(state.upstream.is_empty());
    state.server(request(reload["id"].clone(), "workspace/configuration", json!({"items":[{"section":"rust-analyzer"}]}))).await.unwrap();
    assert_eq!(state.upstream.remove(0)["result"][0]["cargo"]["allTargets"], false);
    state.server(success(reload["id"].clone(), Value::Null)).await.unwrap();
    assert_eq!(b.recv(), success(json!(4), Value::Null));
}
