//! One owner of the daemon tunnel. Only this task assigns wire IDs or changes
//! document versions. A peer owns neither the upstream initialize nor its lifetime.
use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::path::PathBuf;
use std::task::{Context, Poll};
use std::time::Duration;

use omgui_util::error::{Errc, Error, Result, fail};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};

use super::{read_frame, write_frame};

mod documents;
mod requests;
mod server;
#[cfg(test)]
mod tests;

use documents::Documents;
use requests::{Command, Edit, Request};
use server::Replay;

const DEADLINE: Duration = Duration::from_secs(30);
type Id = u64;

pub(super) struct Router {
    join: mpsc::Sender<Join>,
    task: JoinHandle<()>,
}

struct Join {
    init_id: Value,
    incoming: mpsc::Receiver<Value>,
    outgoing: mpsc::Sender<Value>,
    done: oneshot::Sender<Result<()>>,
}

struct Peer {
    id: Id,
    link: Join,
    ready: bool,
    shutdown: bool,
    failed: bool,
}

impl Peer {
    fn send(&mut self, message: Value) {
        if !self.failed && self.link.outgoing.try_send(message).is_err() {
            self.failed = true;
        }
    }
}

impl Drop for Router {
    fn drop(&mut self) { self.task.abort(); }
}

impl Router {
    pub(super) async fn start<S>(stream: S, root: PathBuf, init: Value) -> Result<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (reader, mut writer) = tokio::io::split(stream);
        let mut reader = BufReader::new(reader);
        let mut state = State::new(root);
        timeout(DEADLINE, state.initialize(&mut reader, &mut writer, init)).await.map_err(|_| timed_out())??;
        let (join, joins) = mpsc::channel(64);
        let task = tokio::spawn(async move {
            if let Err(error) = state.run(reader, writer, joins).await {
                tracing::debug!(%error, "OMP LSP tunnel closed");
            }
        });
        Ok(Self { join, task })
    }

    pub(super) fn healthy(&self) -> bool { !self.join.is_closed() && !self.task.is_finished() }

    pub(super) async fn serve(
        &self,
        init_id: Value,
        incoming: mpsc::Receiver<Value>,
        outgoing: mpsc::Sender<Value>,
    ) -> Result<()> {
        let (done, wait) = oneshot::channel();
        let sender = outgoing.clone();
        self.join.send(Join { init_id, incoming, outgoing, done }).await.map_err(|_| closed())?;
        // Dropping this future also drops `wait`, waking poll_closed even when
        // the peer isn't producing more input and every data queue is full.
        tokio::select! {
            result = wait => result.map_err(|_| closed())?,
            _ = sender.closed() => Ok(()),
        }
    }
}

struct State {
    next: Id,
    initialized: Value,
    folders: Value,
    settings: Option<Value>,
    peers: VecDeque<Peer>,
    documents: Documents,
    replay: Replay,
    pending: HashMap<Id, Request>,
    edits: HashMap<Id, Edit>,
    executing: Option<Command>,
    commands: VecDeque<Value>,
    upstream: Vec<Value>,
}

impl State {
    fn new(root: PathBuf) -> Self {
        Self {
            next: 0,
            initialized: Value::Null,
            folders: Value::Null,
            settings: None,
            peers: VecDeque::new(),
            documents: Documents::new(root),
            replay: Replay::default(),
            pending: HashMap::new(),
            edits: HashMap::new(),
            executing: None,
            commands: VecDeque::new(),
            upstream: Vec::new(),
        }
    }

    fn id(&mut self) -> Id {
        self.next += 1;
        self.next
    }

    async fn initialize(
        &mut self,
        reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
        writer: &mut (impl AsyncWrite + Unpin),
        init: Value,
    ) -> Result<()> {
        self.folders = init["workspaceFolders"].clone();
        let mut request = json!({"jsonrpc":"2.0", "id":0, "method":"initialize"});
        request["params"] = init;
        write_frame(writer, &request).await?;
        loop {
            let mut frame = read_frame(reader).await?;
            if frame.get("method").is_none() {
                if frame["jsonrpc"] != "2.0" || frame["id"] != 0 {
                    return fail(Errc::Protocol, "unexpected LSP initialize response");
                }
                if let Some(error) = frame.get("error") {
                    return fail(Errc::Rejected, format!("LSP initialize failed: {error}"));
                }
                let Some(capabilities) = frame.get_mut("result").and_then(|v| v.get_mut("capabilities")).filter(|v| v.is_object()) else {
                    return fail(Errc::Protocol, "missing LSP capabilities");
                };
                // OMP sends full snapshots. RA accepts range-less changes even
                // when it advertises incremental sync. Never accept deltas here.
                if capabilities["textDocumentSync"].is_object() {
                    capabilities["textDocumentSync"]["change"] = json!(1);
                } else {
                    capabilities["textDocumentSync"] = json!(1);
                }
                if capabilities["workspace"].is_object() {
                    capabilities["workspace"]["workspaceFolders"] = json!({"supported":false, "changeNotifications":false});
                }
                self.initialized = frame;
                return write_frame(writer, &notification("initialized", json!({}))).await;
            }
            // Some servers block initialization on configuration requests.
            self.server(frame).await?;
            self.flush(writer).await?;
        }
    }

    async fn flush(&mut self, writer: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
        for message in self.upstream.drain(..) {
            write_frame(writer, &message).await?;
        }
        Ok(())
    }

    async fn run(
        &mut self,
        mut reader: impl tokio::io::AsyncBufRead + Unpin,
        mut writer: impl AsyncWrite + Unpin,
        mut joins: mpsc::Receiver<Join>,
    ) -> Result<()> {
        loop {
            // Keep even a partially consumed frame alive across client events.
            let mut frame = std::pin::pin!(read_frame(&mut reader));
            loop {
                let deadline = self.executing.as_ref().map(|command| command.deadline);
                let received = tokio::select! {
                    result = &mut frame => {
                        self.server(result?).await?;
                        true
                    }
                    join = joins.recv() => {
                        let Some(join) = join else { return Ok(()) };
                        self.attach(join);
                        false
                    }
                    (peer, input) = poll_fn(|cx| self.poll_peer(cx)) => {
                        match input {
                            Some(message) => self.client(peer, message).await,
                            None => self.detach(peer).await,
                        }
                        false
                    }
                    _ = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                        // A later command must never inherit a wedged one's applyEdit.
                        return Err(timed_out());
                    }
                };
                if !self.upstream.is_empty() {
                    timeout(DEADLINE, self.flush(&mut writer)).await.map_err(|_| timed_out())??;
                }
                if received { break; }
            }
        }
    }

    fn attach(&mut self, mut link: Join) {
        if link.done.is_closed() { return; }
        let id = self.id();
        let mut reply = self.initialized.clone();
        reply["id"] = link.init_id.take();
        let mut peer = Peer { id, link, ready: false, shutdown: false, failed: false };
        peer.send(reply);
        self.peers.push_back(peer);
    }

    fn poll_peer(&mut self, cx: &mut Context<'_>) -> Poll<(Id, Option<Value>)> {
        // Round-robin without a task or an unbounded control queue per peer.
        for _ in 0..self.peers.len() {
            let peer = self.peers.front_mut().unwrap();
            let id = peer.id;
            let message = if peer.failed || peer.link.done.poll_closed(cx).is_ready() {
                Poll::Ready(None)
            } else {
                peer.link.incoming.poll_recv(cx)
            };
            self.peers.rotate_left(1);
            if let Poll::Ready(message) = message { return Poll::Ready((id, message)); }
        }
        Poll::Pending
    }

    fn peer(&mut self, id: Id) -> &mut Peer {
        self.peers.iter_mut().find(|peer| peer.id == id).unwrap()
    }

    async fn release(&mut self, id: Id) {
        self.cancel_all(id);
        self.documents.release(id, &mut self.upstream).await;
    }

    async fn detach(&mut self, id: Id) {
        self.release(id).await;
        let index = self.peers.iter().position(|peer| peer.id == id).unwrap();
        let peer = self.peers.remove(index).unwrap();
        let result = if peer.failed { fail(Errc::Rejected, "invalid or stalled LSP peer") } else { Ok(()) };
        let _ = peer.link.done.send(result);
    }
}

fn notification(method: &str, params: Value) -> Value {
    let mut message = json!({"jsonrpc":"2.0", "method":method});
    message["params"] = params;
    message
}

fn success(id: Value, result: Value) -> Value {
    let mut message = json!({"jsonrpc":"2.0", "id":id});
    message["result"] = result;
    message
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code, "message":message}})
}

fn valid_id(id: &Value) -> bool { id.is_string() || id.is_i64() }
fn closed() -> Error { Error::new(Errc::Closed, "OMP LSP tunnel closed") }
fn timed_out() -> Error { Error::new(Errc::Timeout, "OMP LSP tunnel timed out") }
