use crate::auth::{GrantAccess, GrantLease, Refuse};
use crate::node::{Node, NodeEvent};
use crate::projection::Projection;
use crate::transport::{Connection, RecvHalf, SendHalf, Stream};
use crate::wire::{self, Ack, Answer, Body, Drive, DriveResult, Envelope, Frame, ListSessions, Prompt, Seed, SessionEntry, SessionList, Subscribe, WireUpdate};
use crate::{NodeId, protocol, refused};
use omgui_bus::{Authorize, Event, Journal, NodeKey, Persist, Policy, SessionId, SessionWriter, Store, WriterConfig};
use omgui_core::{Dom, Draft, ElementKind, NodeId as DomNodeId, Patch, attr};
use omgui_trust::{Action, SessionFacts};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::time::now_ms;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const SUBSCRIBER_QUEUE: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSession {
    pub peer: NodeId,
    pub id: String,
    pub title: String,
    pub harness: String,
    pub created_ms: i64,
    pub actions: Vec<Action>,
    pub partial: bool,
    pub last_seq: u64,
}

fn key(peer: NodeId) -> NodeKey { peer.into() }

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) { self.0.abort(); }
}


#[cfg(test)]
async fn send(tx: &mut SendHalf, body: Body) -> Result<()> { wire::send(tx, &Frame::from(body)).await }

async fn send_idle(tx: &mut SendHalf, body: Body, limit: Duration) -> Result<()> {
    wire::send_idle(tx, &Frame::from(body), limit).await
}

fn refusal(error: impl ToString) -> Body { Body::Ack(Ack { error: error.to_string() }) }

fn ack(result: Result<()>) -> Body { refusal(result.err().map(|e| e.to_string()).unwrap_or_default()) }

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream) -> Result<()> {
    let mut closed = conn.closed_watch();
    tokio::select! {
        biased;
        _ = closed.wait_for(Option::is_some) => Err(Error::new(Errc::Cancelled, "session stream closed")),
        result = serve_inner(&node, conn.remote(), &mut stream) => result,
    }
}

async fn serve_inner(node: &Node, peer: NodeId, stream: &mut Stream) -> Result<()> {
    let limits = &node.0.config.limits;
    let request = wire::expect_idle::<Frame>(&mut stream.recv, limits.handshake_idle_timeout).await?.body;
    let lease = tokio::time::timeout(limits.handshake_idle_timeout, node.0.grants.challenge_leased(peer, stream))
        .await
        .map_err(|_| Error::new(Errc::Timeout, "session challenge timed out"))??;
    match request {
        Some(Body::ListSessions(_)) => {
            send_idle(&mut stream.send, Body::SessionList(SessionList { sessions: visible(node, peer) }), limits.io_idle_timeout).await
        }
        Some(Body::Prompt(prompt)) => {
            let result = node
                .0
                .sessions
                .writer(&prompt.session)
                .ok_or_else(|| refused("no such session"))
                .and_then(|writer| prompted(node, peer, &writer, prompt));
            send_idle(&mut stream.send, ack(result), limits.io_idle_timeout).await
        }
        Some(Body::Subscribe(subscribe)) => subscription(node, peer, subscribe, stream, lease).await,
        _ => send_idle(&mut stream.send, refusal("not a request"), limits.io_idle_timeout).await,
    }
}

fn visible(node: &Node, peer: NodeId) -> Vec<SessionEntry> {
    let (access, peer) = (&node.0.grants.access, key(peer));
    let sessions = node.0.sessions.list().into_iter().filter_map(|session| {
        let actions = access.session_actions(&peer, &session.facts);
        let partial = actions.is_empty() && session.turns.iter().any(|t| access.turn_visible(&peer, &session.facts, t.id));
        (!actions.is_empty() || partial).then(|| SessionEntry {
            title: if actions.contains(&Action::View) { session.label() } else { String::new() },
            id: session.facts.id,
            harness: session.harness,
            created_ms: session.facts.created_ms,
            actions: actions.iter().map(|a| a.as_str().to_owned()).collect(),
            partial,
            last_seq: session.last_seq,
        })
    });
    sessions.collect()
}

fn prompted(node: &Node, peer: NodeId, writer: &Arc<SessionWriter>, prompt: Prompt) -> Result<()> {
    if !writer.with_dom(|dom| node.0.grants.access.allows_in(&key(peer), dom, Action::Drive, None)) {
        return Err(refused("the grant does not allow driving this session"));
    }
    if prompt.text.trim().is_empty() {
        return Err(refused("empty prompt"));
    }
    node.emit(NodeEvent::PromptRequested { peer, session: prompt.session, origin: Arc::downgrade(writer), text: prompt.text });
    Ok(())
}

fn answered(node: &Node, peer: NodeId, session: &str, projection: &Projection, writer: &Arc<SessionWriter>, answer: Answer) -> Result<()> {
    let refuse = |text: &str| Err(refused(text));
    if answer.session != session {
        return refuse("an answer on this stream must name its session");
    }
    let Some(decision) = projection.source_node(DomNodeId(answer.decision)) else { return refuse("the decision is outside the grant") };
    let (allowed, waiting) = writer.with_dom(|dom| {
        let waiting = dom.get(decision).is_some_and(|n| n.is_waiting_decision());
        (node.0.grants.access.allows_in(&key(peer), dom, Action::Drive, Some(decision)), waiting)
    });
    match (allowed, waiting) {
        (false, _) => refuse("the grant does not allow answering this decision"),
        (_, false) => refuse("the decision is no longer waiting"),
        _ => {
            if let Some(reason) = node.answer_refusal(peer, session, decision, &answer.values, answer.reason.as_deref()) {
                return refuse(&reason);
            }
            node.emit(NodeEvent::AnswerRequested { peer, session: session.to_owned(), origin: Arc::downgrade(writer), decision, values: answer.values, reason: answer.reason });
            Ok(())
        }
    }
}

async fn subscription(node: &Node, peer: NodeId, subscribe: Subscribe, stream: &mut Stream, _lease: GrantLease) -> Result<()> {
    let (tx, rx) = (&mut stream.send, &mut stream.recv);
    let io_limit = node.0.config.limits.io_idle_timeout;
    let access = Arc::clone(&node.0.grants.access);
    let (writer, key) = (node.0.sessions.writer(&subscribe.session), key(peer));
    let allows = |dom: &Dom, action, node| access.allows_in(&key, dom, action, node);
    let readable = |dom: &Dom| allows(dom, Action::View, None) || dom.iter().any(|n| n.kind == ElementKind::Turn && allows(dom, Action::View, Some(n.id)));
    let Some(writer) = writer else { return send_idle(tx, refusal("no such session"), io_limit).await };
    if !writer.with_dom(readable) {
        return send_idle(tx, refusal(format!("no view grant on {}", subscribe.session)), io_limit).await;
    }
    let (dom, mut events) = writer.subscribe(Policy::every_patch(SUBSCRIBER_QUEUE));
    let actions = SessionFacts::from_dom(&dom).map(|facts| access.session_actions(&key, &facts)).unwrap_or_default();
    let (mut projection, seed) = Projection::seeded(dom, &allows, subscribe.supports_continuations, &actions)?;
    send_idle(tx, Body::Seed(seed), io_limit).await?;
    let (requests_tx, mut requests) = tokio::sync::mpsc::channel(16);
    let mut rx = std::mem::replace(rx, Box::new(tokio::io::empty()));
    let _reader = AbortOnDrop(tokio::spawn(async move {
        while let Ok(Some(Frame { body: Some(body) })) = wire::recv_framed_idle(&mut rx, io_limit).await {
            if requests_tx.send(body).await.is_err() {
                break;
            }
        }
    }));
    let ended = loop {
        let answer = tokio::select! {
            event = events.recv() => match event {
                Some(Event::Patch(patch)) if !access.live_grants(&key, access.now_ms()).is_empty() => {
                    let mut visible = projection.accept(&patch, &allows)?;
                    let last = visible.pop();
                    for projected in visible {
                        send_idle(tx, Body::Update(WireUpdate { source_seq: patch.seq, patch: Some((&projected).into()), more: true }), io_limit).await?;
                    }
                    Body::Update(WireUpdate { source_seq: patch.seq, patch: last.as_ref().map(Into::into), more: false })
                }
                Some(Event::Patch(_)) => break Some("the grant ended"),
                Some(Event::Lagged { .. }) => break Some("fell behind; open the session again"),
                Some(Event::Appends(_)) => unreachable!("every_patch subscribers get single patches"),
                None => break Some("the session closed"),
            },
            request = requests.recv() => match request {
                Some(Body::Drive(drive)) => {
                    #[cfg(test)]
                    test_hooks::pause_drive(&subscribe.session).await;
                    Body::DriveResult(driven(&writer, &projection, &access, key, drive))
                }
                Some(Body::Prompt(prompt)) if prompt.session != subscribe.session => refusal("a prompt on this stream must name its session"),
                Some(Body::Prompt(prompt)) => ack(prompted(node, peer, &writer, prompt)),
                Some(Body::Answer(answer)) => ack(answered(node, peer, &subscribe.session, &projection, &writer, answer)),
                Some(_) => refusal("not a request on a subscription"),
                None => break None,
            },
        };
        send_idle(tx, answer, io_limit).await?;
    };
    if let Some(reason) = ended {
        let _ = send_idle(tx, refusal(reason), io_limit).await;
    }
    let _ = tokio::time::timeout(io_limit, tokio::io::AsyncWriteExt::shutdown(tx)).await;
    Ok(())
}

fn driven(writer: &SessionWriter, projection: &Projection, access: &GrantAccess, peer: NodeKey, drive: Drive) -> DriveResult {
    let failed = |error: String| DriveResult { patch: None, conflict_current: None, error };
    let draft = match serde_json::from_slice::<Draft>(&drive.draft) {
        Ok(draft) => draft,
        Err(error) => return failed(error.to_string()),
    };
    let Some(draft) = projection.source_draft(draft) else { return failed("the change names a node outside the grant".into()) };
    if let Err(error) = writer.with_dom(|dom| access.authorize(writer.session(), &peer, &draft, dom)) {
        return failed(error.to_string());
    }
    match writer.request(&peer, Some(drive.base_seq), draft, access.now_ms()) {
        Ok(patch) => DriveResult { patch: Some((&patch).into()), conflict_current: None, error: String::new() },
        Err(error) if error.code == Errc::Conflict => DriveResult { patch: None, conflict_current: Some(writer.seq()), error: "the session moved on".into() },
        Err(error) => failed(error.to_string()),
    }
}

async fn request(node: &Node, peer: NodeId, request: Body) -> Result<(Connection, Stream)> { super::open(node, peer, wire::SESSION, &Frame::from(request)).await }

pub(crate) async fn list(node: &Node, peer: NodeId) -> Result<Vec<RemoteSession>> {
    let (conn, mut stream) = request(node, peer, Body::ListSessions(ListSessions {})).await?;
    let answer = wire::expect_idle::<Frame>(&mut stream.recv, node.0.config.limits.io_idle_timeout).await;
    conn.close(0, b"done");
    let Some(Body::SessionList(list)) = answer?.body else { return Err(protocol("expected the session list")) };
    Ok(list.sessions.into_iter().map(|entry| RemoteSession {
        peer,
        actions: wire::actions(&entry.actions),
        id: entry.id,
        title: entry.title,
        harness: entry.harness,
        created_ms: entry.created_ms,
        partial: entry.partial,
        last_seq: entry.last_seq,
    }).collect())
}

struct ReplicaLog(Option<Arc<Journal>>);

impl Persist for ReplicaLog {
    fn append(&mut self, patch: &Patch) -> Result<()> {
        if let Some(journal) = &mut self.0 { journal.append(patch)?; }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DriveOutcome {
    Applied { source_seq: u64 },
    Conflict { current: u64 },
}

type Pending = Arc<Mutex<VecDeque<oneshot::Sender<Result<Body>>>>>;

pub struct RemoteView {
    peer: NodeId,
    session: String,
    actions: Vec<Action>,
    writer: Arc<SessionWriter>,
    source_seq: Arc<AtomicU64>,
    send: tokio::sync::Mutex<SendHalf>,
    pending: Pending,
    ended: Arc<Mutex<Option<String>>>,
    pump: tokio::task::JoinHandle<()>,
    conn: Connection,
    io_limit: Duration,
}

impl Drop for RemoteView {
    fn drop(&mut self) {
        self.pump.abort();
        self.conn.close(0, b"closed");
    }
}

impl std::fmt::Debug for RemoteView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteView").field("peer", &self.peer).field("session", &self.session).field("actions", &self.actions).finish_non_exhaustive()
    }
}

pub(crate) async fn subscribe(node: &Node, peer: NodeId, session: &str) -> Result<(Connection, Stream, Seed)> {
    let (conn, mut stream) = request(node, peer, Body::Subscribe(Subscribe { session: session.to_owned(), after_source_seq: 0, supports_continuations: true })).await?;
    let answer = wire::expect_idle::<Frame>(&mut stream.recv, node.0.config.limits.io_idle_timeout).await;
    let body = match answer {
        Ok(frame) => frame.body,
        Err(error) => {
            conn.close(0, b"subscribe failed");
            return Err(error);
        }
    };
    let Some(Body::Seed(seed)) = body else {
        conn.close(0, b"subscribe failed");
        return Err(protocol("expected the session seed"));
    };
    Ok((conn, stream, seed))
}

impl Seed {
    fn replica(self, session: &str, peer: NodeId, local: NodeId, log: ReplicaLog) -> Result<SessionWriter> {
        let writer = SessionWriter::new(WriterConfig {
            session: SessionId::from(session),
            owner: key(peer),
            local: key(local),
            dom: Dom::new(),
            persist: Box::new(log),
            authorize: Arc::new(Refuse),
        });
        for patch in self.patches { replicate(&writer, patch)?; }
        Ok(writer)
    }

    pub(crate) fn fork(self, store: &Store, new_id: &str, peer: NodeId, local: NodeId) -> Result<Arc<Journal>> {
        let allowed = self.actions.iter().any(|name| Action::parse(name) == Some(Action::Fork));
        let staged = allowed.then(|| store.stage(new_id)).transpose()?;
        let log = ReplicaLog(staged.as_ref().map(|stage| Arc::clone(stage.journal())));
        let mut dom = self.replica(new_id, peer, local, log)?.into_dom();
        let Some(staged) = staged else { return fail(Errc::PermissionDenied, "the grant does not allow forking this session") };
        let root = dom.root().ok_or_else(|| protocol("the session has no root"))?;
        let parent = root.str_attr(attr::ID).unwrap_or_default();
        let lineage = omgui_bus::lineage(root.id, new_id, parent, dom.seq());
        let owner = Draft::set(root.id, attr::NODE, local.to_string());
        let ts = now_ms();
        for draft in lineage.into_iter().chain([owner]) {
            let patch = dom.commit(draft, ts)?;
            staged.journal().append_applied(&patch, &dom)?;
        }
        staged.journal().write_snapshot(&dom)?;
        staged.publish()
    }
}

pub(crate) async fn open(node: &Node, peer: NodeId, session: &str) -> Result<RemoteView> {
    let io_limit = node.0.config.limits.io_idle_timeout;
    let (conn, Stream { send: tx, recv: rx }, seed) = subscribe(node, peer, session).await?;
    let (source_seq, pending, ended) = (Arc::new(AtomicU64::new(seed.source_seq)), Pending::default(), Arc::new(Mutex::new(None)));
    let actions = wire::actions(&seed.actions);
    let writer = Arc::new(seed.replica(session, peer, node.key(), ReplicaLog(None))?);
    let pump = tokio::spawn(pump_idle(rx, Arc::clone(&writer), Arc::clone(&source_seq), Arc::clone(&pending), Arc::clone(&ended), io_limit));
    Ok(RemoteView { peer, session: session.to_owned(), actions, writer, source_seq, send: tokio::sync::Mutex::new(tx), pending, ended, pump, conn, io_limit })
}

fn replicate(writer: &SessionWriter, patch: omgui_bus::proto::Patch) -> Result<()> {
    let patch = writer.with_dom(|dom| wire::replica_patch(dom, patch))?;
    writer.replicate(patch)
}

#[cfg(test)]
async fn pump(rx: RecvHalf, writer: Arc<SessionWriter>, source: Arc<AtomicU64>, pending: Pending, ended: Arc<Mutex<Option<String>>>) {
    pump_idle(rx, writer, source, pending, ended, Duration::from_secs(30)).await
}

async fn pump_idle(
    mut rx: RecvHalf,
    writer: Arc<SessionWriter>,
    source: Arc<AtomicU64>,
    pending: Pending,
    ended: Arc<Mutex<Option<String>>>,
    frame_limit: Duration,
) {
    let reason = loop {
        let body = match wire::recv_framed_idle::<Frame>(&mut rx, frame_limit).await {
            Ok(Some(Frame { body: Some(body) })) => body,
            Ok(_) => break "the owner closed the session".to_owned(),
            Err(error) => break error.to_string(),
        };
        if let Body::Update(update) = body {
            let last = source.load(Ordering::Acquire);
            if update.source_seq != last + 1 {
                break format!("patch {} is not next after {last}", update.source_seq);
            }
            if let Some(patch) = update.patch && let Err(error) = replicate(&writer, patch) {
                break error.to_string();
            }
            if !update.more { source.store(update.source_seq, Ordering::Release); }
            continue;
        }
        let answer = Frame::from(body).into_ack().map(|frame| frame.body.expect("an ack has a body"));
        match (pending.locked().pop_front(), answer) {
            (Some(waiter), answer) => drop(waiter.send(answer)),
            (None, Err(error)) => break error.to_string(),
            (None, Ok(_)) => break "unexpected answer".to_owned(),
        }
    };
    *ended.locked() = Some(reason);
    pending.locked().clear();
    writer.close();
}

impl RemoteView {
    pub fn peer(&self) -> NodeId { self.peer }
    pub fn session(&self) -> &str { &self.session }
    pub fn writer(&self) -> &Arc<SessionWriter> { &self.writer }
    pub fn actions(&self) -> &[Action] { &self.actions }
    pub fn can(&self, action: Action) -> bool { self.actions.contains(&action) }
    pub fn source_seq(&self) -> u64 { self.source_seq.load(Ordering::Acquire) }
    pub fn ended(&self) -> Option<String> { self.ended.locked().clone() }

    async fn call(&self, body: Body) -> Result<Body> {
        struct InFlight<'a>(Option<&'a RemoteView>);
        impl Drop for InFlight<'_> {
            fn drop(&mut self) {
                if let Some(view) = self.0 {
                    *view.ended.locked() = Some("the remote call ended without a reply".into());
                    view.pending.locked().clear();
                    view.conn.close(0, b"call cancelled");
                }
            }
        }

        let mut send_half = self.send.lock().await;
        if let Some(reason) = self.ended() { return Err(refused(reason)); }
        let (tx, rx) = oneshot::channel();
        self.pending.locked().push_back(tx);
        let mut in_flight = InFlight(Some(self));
        send_idle(&mut send_half, body, self.io_limit).await?;
        let reply = tokio::time::timeout(self.io_limit, rx).await
            .map_err(|_| Error::new(Errc::Timeout, "remote call reply timed out"))?
            .map_err(|_| refused(self.ended().unwrap_or_else(|| "the view closed".into())))?;
        in_flight.0 = None;
        reply
    }

    pub async fn drive(&self, draft: Draft) -> Result<DriveOutcome> { self.drive_at(self.source_seq(), draft).await }

    pub async fn drive_at(&self, base_seq: u64, draft: Draft) -> Result<DriveOutcome> {
        let draft = serde_json::to_vec(&draft)?;
        match self.call(Body::Drive(Drive { session: self.session.clone(), base_seq, draft, ts: now_ms() })).await? {
            Body::DriveResult(DriveResult { conflict_current: Some(current), .. }) => Ok(DriveOutcome::Conflict { current }),
            Body::DriveResult(DriveResult { patch: Some(patch), .. }) => Ok(DriveOutcome::Applied { source_seq: patch.seq }),
            Body::DriveResult(result) => Err(refused(result.error)),
            _ => Err(protocol("expected a drive result")),
        }
    }

    pub async fn prompt(&self, text: &str) -> Result<()> {
        self.call(Body::Prompt(Prompt { session: self.session.clone(), text: text.to_owned() })).await.map(drop)
    }

    pub async fn answer(&self, decision: DomNodeId, values: Vec<String>, reason: Option<String>) -> Result<()> {
        self.call(Body::Answer(Answer { session: self.session.clone(), decision: decision.0, values, reason })).await.map(drop)
    }
}

#[cfg(test)]
mod test_hooks {
    use omgui_util::LockExt;
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use tokio::sync::oneshot;

    type DriveBarrier = (oneshot::Sender<()>, oneshot::Receiver<()>);

    fn drive_barriers() -> &'static Mutex<HashMap<String, DriveBarrier>> {
        static BARRIERS: OnceLock<Mutex<HashMap<String, DriveBarrier>>> = OnceLock::new();
        BARRIERS.get_or_init(Default::default)
    }

    pub(super) fn install_drive_barrier(session: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        drive_barriers().locked().insert(session.to_owned(), (entered_tx, release_rx));
        (entered_rx, release_tx)
    }

    pub(super) async fn pause_drive(session: &str) {
        let barrier = drive_barriers().locked().remove(session);
        if let Some((entered_tx, release_rx)) = barrier {
            let _ = entered_tx.send(());
            let _ = release_rx.await;
        }
    }
}

#[cfg(test)]
mod tests;
