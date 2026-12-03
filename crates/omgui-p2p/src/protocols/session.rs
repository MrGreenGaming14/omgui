use crate::auth::{GrantAccess, Refuse};
use crate::node::{Node, NodeEvent};
use crate::projection::Projection;
use crate::transport::{Connection, RecvHalf, SendHalf, Stream};
use crate::wire::{self, Ack, Answer, Body, Drive, DriveResult, Envelope, Frame, ListSessions, Prompt, Seed, SessionEntry, SessionList, Subscribe, WireUpdate};
use crate::{NodeId, protocol, refused};
use omgui_bus::{Authorize, Event, NodeKey, Persist, Policy, SessionId, SessionWriter, WriterConfig};
use omgui_core::{Dom, Draft, ElementKind, NodeId as DomNodeId, Patch};
use omgui_trust::{Action, PublicKey, SessionFacts};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Result};
use omgui_util::time::now_ms;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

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

fn key(peer: NodeId) -> NodeKey { PublicKey::from(peer).into() }

async fn send(tx: &mut SendHalf, body: Body) -> Result<()> { wire::send(tx, &Frame::from(body)).await }

fn refusal(error: impl ToString) -> Body { Body::Ack(Ack { error: error.to_string() }) }

fn ack(result: Result<()>) -> Body { refusal(result.err().map(|e| e.to_string()).unwrap_or_default()) }

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream) -> Result<()> {
    let peer = conn.remote();
    let request = wire::expect::<Frame>(&mut stream.recv).await?.body;
    node.0.grants.challenge(peer, &mut stream).await?;
    match request {
        Some(Body::ListSessions(_)) => send(&mut stream.send, Body::SessionList(SessionList { sessions: visible(&node, peer) })).await,
        Some(Body::Prompt(prompt)) => send(&mut stream.send, ack(prompted(&node, peer, prompt))).await,
        Some(Body::Subscribe(subscribe)) => subscription(&node, peer, subscribe, stream).await,
        _ => send(&mut stream.send, refusal("not a request")).await,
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

fn prompted(node: &Node, peer: NodeId, prompt: Prompt) -> Result<()> {
    let writer = node.0.sessions.writer(&prompt.session).ok_or_else(|| refused("no such session"))?;
    if !writer.with_dom(|dom| node.0.grants.access.allows_in(&key(peer), dom, Action::Drive, None)) {
        return Err(refused("the grant does not allow driving this session"));
    }
    if prompt.text.trim().is_empty() {
        return Err(refused("empty prompt"));
    }
    node.emit(NodeEvent::PromptRequested { peer, session: prompt.session, text: prompt.text });
    Ok(())
}

fn answered(node: &Node, peer: NodeId, session: &str, projection: &Projection, writer: &SessionWriter, answer: Answer) -> Result<()> {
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
            node.emit(NodeEvent::AnswerRequested { peer, session: session.to_owned(), decision, values: answer.values, reason: answer.reason });
            Ok(())
        }
    }
}

async fn subscription(node: &Node, peer: NodeId, subscribe: Subscribe, stream: Stream) -> Result<()> {
    let Stream { send: mut tx, recv: mut rx } = stream;
    let access = Arc::clone(&node.0.grants.access);
    let (writer, key) = (node.0.sessions.writer(&subscribe.session), key(peer));
    let allows = |dom: &Dom, action, node| access.allows_in(&key, dom, action, node);
    let readable = |dom: &Dom| allows(dom, Action::View, None) || dom.iter().any(|n| n.kind == ElementKind::Turn && allows(dom, Action::View, Some(n.id)));
    let Some(writer) = writer else { return send(&mut tx, refusal("no such session")).await };
    if !writer.with_dom(readable) {
        return send(&mut tx, refusal(format!("no view grant on {}", subscribe.session))).await;
    }
    let (dom, mut events) = writer.subscribe(Policy::every_patch(SUBSCRIBER_QUEUE));
    let actions = SessionFacts::from_dom(&dom).map(|facts| access.session_actions(&key, &facts)).unwrap_or_default();
    let (mut projection, seed) = Projection::seeded(&dom, &allows, subscribe.supports_continuations)?;
    send(&mut tx, Body::Seed(Seed::new(dom.seq(), &seed, &actions))).await?;
    drop(dom);
    let (requests_tx, mut requests) = tokio::sync::mpsc::channel(16);
    let reader = tokio::spawn(async move {
        while let Ok(Some(Frame { body: Some(body) })) = wire::recv(&mut rx).await {
            if requests_tx.send(body).await.is_err() {
                break;
            }
        }
    });
    let ended = loop {
        let answer = tokio::select! {
            event = events.recv() => match event {
                Some(Event::Patch(patch)) if !access.live_grants(&key, now_ms()).is_empty() => {
                    let mut visible = projection.accept(&patch, &allows)?;
                    // Send one bounded frame per projected patch. Only the last one advances the peer's base sequence.
                    let last = visible.pop();
                    for projected in visible {
                        send(&mut tx, Body::Update(WireUpdate { source_seq: patch.seq, patch: Some((&projected).into()), more: true })).await?;
                    }
                    Body::Update(WireUpdate { source_seq: patch.seq, patch: last.as_ref().map(Into::into), more: false })
                }
                Some(Event::Patch(_)) => break Some("the grant ended"),
                Some(Event::Lagged { .. }) => break Some("fell behind; open the session again"),
                Some(Event::Appends(_)) => unreachable!("every_patch subscribers get single patches"),
                None => break Some("the session closed"),
            },
            request = requests.recv() => match request {
                Some(Body::Drive(drive)) => Body::DriveResult(driven(&writer, &projection, &access, key, drive)),
                Some(Body::Prompt(prompt)) if prompt.session != subscribe.session => refusal("a prompt on this stream must name its session"),
                Some(Body::Prompt(prompt)) => ack(prompted(node, peer, prompt)),
                Some(Body::Answer(answer)) => ack(answered(node, peer, &subscribe.session, &projection, &writer, answer)),
                Some(_) => refusal("not a request on a subscription"),
                None => break None,
            },
        };
        send(&mut tx, answer).await?;
    };
    reader.abort();
    if let Some(reason) = ended {
        let _ = send(&mut tx, refusal(reason)).await;
    }
    let _ = tokio::io::AsyncWriteExt::shutdown(&mut tx).await;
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
    match writer.request(&peer, Some(drive.base_seq), draft, now_ms()) {
        Ok(patch) => DriveResult { patch: Some((&patch).into()), conflict_current: None, error: String::new() },
        Err(error) if error.code == Errc::Conflict => DriveResult { patch: None, conflict_current: Some(writer.seq()), error: "the session moved on".into() },
        Err(error) => failed(error.to_string()),
    }
}

async fn request(node: &Node, peer: NodeId, request: Body) -> Result<(Connection, Stream)> { super::open(node, peer, wire::SESSION, &Frame::from(request)).await }

pub(crate) async fn list(node: &Node, peer: NodeId) -> Result<Vec<RemoteSession>> {
    let (conn, mut stream) = request(node, peer, Body::ListSessions(ListSessions {})).await?;
    let answer = wire::expect::<Frame>(&mut stream.recv).await;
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

struct Recorder(Arc<Mutex<Vec<Patch>>>);

impl Persist for Recorder {
    fn append(&mut self, patch: &Patch) -> Result<()> {
        self.0.locked().push(patch.clone());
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
    patches: Arc<Mutex<Vec<Patch>>>,
    source_seq: Arc<AtomicU64>,
    send: tokio::sync::Mutex<SendHalf>,
    pending: Pending,
    ended: Arc<Mutex<Option<String>>>,
    pump: tokio::task::JoinHandle<()>,
    conn: Connection,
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

pub(crate) async fn open(node: &Node, peer: NodeId, session: &str) -> Result<RemoteView> {
    let (conn, stream) = request(node, peer, Body::Subscribe(Subscribe { session: session.to_owned(), after_source_seq: 0, supports_continuations: true })).await?;
    let Stream { send: tx, recv: mut rx } = stream;
    let Some(Body::Seed(seed)) = wire::expect::<Frame>(&mut rx).await?.body else { return Err(protocol("expected the session seed")) };
    let patches = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::new(SessionWriter::new(WriterConfig {
        session: SessionId::from(session),
        owner: key(peer),
        local: key(node.key()),
        dom: Dom::new(),
        persist: Box::new(Recorder(Arc::clone(&patches))),
        authorize: Arc::new(Refuse),
    }));
    for patch in seed.patches {
        replicate(&writer, patch)?;
    }
    let (source_seq, pending, ended) = (Arc::new(AtomicU64::new(seed.source_seq)), Pending::default(), Arc::new(Mutex::new(None)));
    let pump = tokio::spawn(pump(rx, Arc::clone(&writer), Arc::clone(&source_seq), Arc::clone(&pending), Arc::clone(&ended)));
    let actions = wire::actions(&seed.actions);
    Ok(RemoteView { peer, session: session.to_owned(), actions, writer, patches, source_seq, send: tokio::sync::Mutex::new(tx), pending, ended, pump, conn })
}

fn replicate(writer: &SessionWriter, patch: omgui_bus::proto::Patch) -> Result<()> {
    let patch = writer.with_dom(|dom| wire::replica_patch(dom, patch))?;
    writer.replicate(patch)
}

async fn pump(mut rx: RecvHalf, writer: Arc<SessionWriter>, source: Arc<AtomicU64>, pending: Pending, ended: Arc<Mutex<Option<String>>>) {
    let reason = loop {
        let body = match wire::recv::<Frame>(&mut rx).await {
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
    pub(crate) fn patches(&self) -> Vec<Patch> { self.patches.locked().clone() }

    async fn call(&self, body: Body) -> Result<Body> {
        let (tx, rx) = oneshot::channel();
        {
            let mut send_half = self.send.lock().await;
            if let Some(reason) = self.ended() {
                return Err(refused(reason));
            }
            self.pending.locked().push_back(tx);
            send(&mut send_half, body).await?;
        }
        rx.await.map_err(|_| refused(self.ended().unwrap_or_else(|| "the view closed".into())))?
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
mod tests {
    use super::*;
    use omgui_core::{Attrs, PatchSink, Value, attr};
    use omgui_trust::{Resource, Scope};
    use std::time::Duration;

    async fn next(rx: &mut RecvHalf) -> Body {
        tokio::time::timeout(Duration::from_secs(5), wire::expect::<Frame>(rx)).await.unwrap().unwrap().body.unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn legacy_subscription_keeps_decisions_and_updates_after_call_link_changes() {
        let (owner, guest) = crate::test_peers::pair("owner", "legacy").await;
        let session = "legacy-calls";
        let writer = owner.library.create(session).unwrap().writer;
        let attrs = [(attr::ID, Value::from(session)), (attr::HARNESS, "omp".into()),
            (attr::NODE, owner.node.key().to_string().as_str().into()), (attr::CREATED, 1i64.into())];
        let root = writer.commit(Draft::insert(DomNodeId::DOCUMENT, ElementKind::Session, attrs, "")).unwrap().node;
        let turn = writer.commit(Draft::insert(root, ElementKind::Turn, Attrs::new(), "")).unwrap().node;
        let add_call = || writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "bash")], "")).unwrap();
        let initial = add_call().node;
        let decision = writer.commit(Draft::insert(turn, ElementKind::Decision, [
            (attr::KIND, Value::from("approval")), (attr::STATUS, "waiting".into()), (attr::CALL, initial.into())
        ], "allow?")).unwrap().node;
        let scope = Scope::new(Resource::Session { id: session.into() }, [Action::Drive]).unwrap();
        owner.node.issue_grant(&guest.node.key().to_string(), vec![scope], None, false).await.unwrap();
        assert_eq!(owner.grants.issued().unwrap().len(), 1);
        // Default protobuf fields encode the original two-field Subscribe on the wire.
        let request_body = Body::Subscribe(Subscribe { session: session.into(), ..Default::default() });
        let (_conn, mut stream) = request(&guest.node, owner.node.key(), request_body).await.unwrap();
        let Body::Seed(seed) = next(&mut stream.recv).await else { panic!("expected seed") };
        let mut replica = Dom::new();
        for patch in seed.patches {
            replica.apply(&wire::replica_patch(&replica, patch).unwrap()).unwrap();
        }
        let visible = replica.iter().find(|n| n.kind == ElementKind::Decision).unwrap().id;
        assert!(replica.get(visible).unwrap().attr(attr::CALL).is_none());

        let future = writer.with_dom(Dom::next_id);
        let retarget = writer.commit(Draft::set(decision, attr::CALL, future)).unwrap();
        let call = add_call();
        assert_eq!(call.node, future);
        let remove = writer.commit(Draft::remove(call.node)).unwrap();
        let later = writer.commit(Draft::set(decision, attr::TITLE, "Review request")).unwrap();
        for seq in [retarget.seq, call.seq, remove.seq, later.seq] {
            let Body::Update(update) = next(&mut stream.recv).await else { panic!("expected a legacy Update") };
            assert_eq!(update.source_seq, seq);
            assert!(!update.more);
            if let Some(patch) = update.patch {
                replica.apply(&wire::replica_patch(&replica, patch).unwrap()).unwrap();
            }
            assert!(replica.get(visible).unwrap().attr(attr::CALL).is_none());
        }
        assert_eq!(replica.get(visible).unwrap().str_attr(attr::TITLE), Some("Review request"));
        let mut events = owner.node.events();
        send(&mut stream.send, Body::Answer(Answer { session: session.into(), decision: visible.0,
            values: vec!["allow".into()], reason: None })).await.unwrap();
        assert!(matches!(next(&mut stream.recv).await, Body::Ack(Ack { error }) if error.is_empty()));
        let answered = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let NodeEvent::AnswerRequested { decision, .. } = events.recv().await.unwrap() { break decision; }
            }
        }).await.unwrap();
        assert_eq!(answered, decision);
    }
}
