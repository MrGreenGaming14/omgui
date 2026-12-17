use futures::FutureExt;
use omgui_bus::SessionWriter;
use omgui_core::{Dom, Draft, ElementKind, NodeId as DomNodeId, PatchSink, Value, attr};
use omgui_util::time::now_ms;
use omgui_p2p::{AddedProtocol, DriveOutcome, Endpoint, GrantDirection, Node, NodeConfig, NodeEvent, NearbySource, Stream, TransportKind};
use omgui_trust::{Action, GrantId, NodeIdentity, Resource, Scope};
use omgui_util::error::Errc;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, UdpSocket};

#[path = "support/peers.rs"]
mod peers;
use peers::{Peer, addresses, meet, pair, peer, peer_with};

async fn grant(owner: &Node, guest: &Node, resource: Resource, action: Action) -> GrantId {
    owner.issue_grant(&guest.key().to_string(), vec![Scope::new(resource, [action]).unwrap()], None, false).await.unwrap()
}
async fn drive_and_fork(owner: &Node, guest: &Node, id: &str) {
    for action in [Action::Drive, Action::Fork] {
        grant(owner, guest, Resource::Session { id: id.into() }, action).await;
    }
}

fn seed(writer: &SessionWriter, id: &str, node: &Node, title: &str, prompt: &str) -> DomNodeId {
    let ts = now_ms();
    let attrs = [
        (attr::ID, Value::from(id)),
        (attr::HARNESS, Value::from("omp")),
        (attr::NODE, Value::from(node.key().to_string().as_str())),
        (attr::CREATED, Value::Int(ts)),
        (attr::SCHEMA, Value::Int(1)),
        (attr::TITLE, Value::from(title)),
        (attr::PROJECT, Value::from("/home/owner/secret-project")),
    ];
    let root = writer.commit_at(Draft::insert(DomNodeId::DOCUMENT, ElementKind::Session, attrs, ""), ts).unwrap();
    let turn = writer.commit_at(Draft::insert(root.node, ElementKind::Turn, std::iter::empty::<(&str, Value)>(), ""), ts).unwrap();
    writer.commit_at(Draft::insert(turn.node, ElementKind::Message, [(attr::ROLE, Value::from("user"))], prompt), ts).unwrap();
    turn.node
}

fn session(owner: &Peer, id: &str) -> (Arc<SessionWriter>, DomNodeId) {
    let writer = owner.library.create(id).unwrap().writer;
    let turn = seed(&writer, id, &owner.node, "Fix the parser", "Why does it fail?");
    let answer = writer.commit_at(Draft::insert(turn, ElementKind::Message, [(attr::ROLE, Value::from("assistant"))], "Because"), now_ms()).unwrap();
    (writer, answer.node)
}

async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn text_of(dom: &Dom, role: &str) -> Option<String> {
    dom.iter().find(|n| n.kind == ElementKind::Message && n.str_attr(attr::ROLE) == Some(role)).map(|n| n.text.clone())
}

fn first_message(dom: &Dom) -> DomNodeId { dom.iter().find(|n| n.kind == ElementKind::Message).unwrap().id }

fn given(node: &Node) -> Vec<GrantId> { node.grants().into_iter().filter(|g| g.direction == GrantDirection::Given && !g.ended).map(|g| g.id).collect() }

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn open_view_tracks_forward_and_removed_call_references() {
    let (owner, guest) = pair("owner", "guest").await;
    let id = "s-forward-call";
    let (writer, _) = session(&owner, id);
    let turn = writer.with_dom(|d| d.iter().find(|n| n.kind == ElementKind::Turn).unwrap().id);
    grant(&owner.node, &guest.node, Resource::Session { id: id.into() }, Action::Drive).await;
    let owner_key = owner.node.key().to_string();
    let view = guest.node.open_remote(&owner_key, id).await.unwrap();
    let replica = Arc::clone(view.writer());
    let next = writer.with_dom(Dom::next_id);
    let future = DomNodeId(next.0 + 2);
    let job = Draft::insert(turn, ElementKind::Job, [(attr::KIND, Value::from("shell")), (attr::CALL, future.into())], "");
    writer.commit(job.clone()).unwrap();
    writer.commit(job).unwrap();
    eventually("the job without its future call", || view.source_seq() == writer.seq()).await;
    let linked_call = |dom: &Dom| {
        dom.iter().filter(|n| n.kind == ElementKind::Job).map(|job|
            job.int_attr(attr::CALL).map(|id| dom.get(DomNodeId(id as u64)).unwrap().kind)
        ).collect::<Vec<_>>()
    };
    assert_eq!(replica.with_dom(linked_call), [None, None]);
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "bash")], "")).unwrap().node;
    assert_eq!(call, future);
    eventually("the forward link on the open view", || view.source_seq() == writer.seq()).await;
    assert_eq!(replica.with_dom(linked_call), [Some(ElementKind::Call); 2]);
    let peer_job = replica.with_dom(|d| d.iter().find(|n| n.kind == ElementKind::Job).unwrap().id);
    let before_removal = view.source_seq();
    writer.commit(Draft::remove(call)).unwrap();
    eventually("the cleared link on the open view", || view.source_seq() == writer.seq()).await;
    assert_eq!(replica.with_dom(linked_call), [None, None]);
    assert_eq!(view.drive_at(before_removal, Draft::set(peer_job, "x-progress", "old")).await.unwrap(), DriveOutcome::Conflict { current: writer.seq() });
    assert!(matches!(view.drive(Draft::set(peer_job, "x-progress", "done")).await.unwrap(), DriveOutcome::Applied { .. }));
    eventually("the peer write on the same view", || replica.with_dom(|d| d.get(peer_job).unwrap().str_attr("x-progress") == Some("done"))).await;
    assert!(view.ended().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn linked_calls_require_current_view_grants_in_both_directions() {
    let (owner, guest) = pair("owner", "guest").await;
    let id = "s-revoked-call";
    let (writer, _) = session(&owner, id);
    let (root, turn) = writer.with_dom(|dom| (dom.root().unwrap().id, dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap().id));
    let call = writer.commit(Draft::insert(turn, ElementKind::Call, [(attr::TOOL, "bash")], "")).unwrap().node;
    let other = writer.commit(Draft::insert(root, ElementKind::Turn, std::iter::empty::<(&str, Value)>(), "")).unwrap().node;
    let job = writer.commit(Draft::insert(other, ElementKind::Job, [(attr::KIND, "shell")], "")).unwrap().node;
    let target_grant = grant(&owner.node, &guest.node, Resource::Prompt { session: id.into(), turn }, Action::View).await;
    grant(&owner.node, &guest.node, Resource::Prompt { session: id.into(), turn: other }, Action::Drive).await;
    let view = guest.node.open_remote(&owner.node.key().to_string(), id).await.unwrap();
    let visible = |kind| view.writer().with_dom(|dom| dom.iter().find(|n| n.kind == kind).unwrap().id);
    let (vjob, vcall) = (visible(ElementKind::Job), visible(ElementKind::Call));
    assert!(view.drive(Draft::set(vjob, attr::CALL, vjob)).await.is_err());
    owner.node.revoke_grant(&target_grant).await.unwrap();
    assert!(view.drive(Draft::set(vjob, attr::CALL, vcall)).await.is_err());
    writer.commit(Draft::set(job, attr::CALL, call)).unwrap();
    eventually("the redacted link update", || view.source_seq() == writer.seq()).await;
    view.writer().with_dom(|dom| assert!(dom.get(vjob).unwrap().attr(attr::CALL).is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn drive_preserves_native_file_identity_and_the_owner_payload() {
    let (owner, guest) = pair("owner", "guest").await;
    let id = "s-native-part";
    let (writer, _) = session(&owner, id);
    let turn = writer.with_dom(|dom| dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap().id);
    let attrs = [(attr::HARNESS, "opencode"), (attr::TYPE, "part")];
    let file = r#"{"type":"file","url":"file:///owner/private.txt"}"#;
    let native = writer.commit(Draft::insert(turn, ElementKind::Ext, attrs, file)).unwrap().node;
    drive_and_fork(&owner.node, &guest.node, id).await;
    let owner_key = owner.node.key().to_string();
    let view = guest.node.open_remote(&owner_key, id).await.unwrap();
    let visible = view.writer().with_dom(|dom| {
        let part = dom.iter().find(|node| node.kind == ElementKind::Ext).unwrap();
        assert_eq!(part.text, r#"{"type":"file"}"#);
        part.id
    });

    let before = writer.seq();
    for edit in [
        Draft::set(visible, attr::HARNESS, "other"),
        Draft::set(visible, attr::TYPE, "annotation"),
        Draft::clear(visible, attr::TYPE),
        Draft::set_text(visible, "replacement"),
        Draft::append(visible, " "),
    ] {
        assert_eq!(view.drive(edit).await.unwrap_err().code, Errc::Rejected);
    }
    assert_eq!(writer.seq(), before);
    assert_eq!(view.drive(Draft::set(visible, "x-label", "reviewed")).await.unwrap(), DriveOutcome::Applied { source_seq: before + 1 });
    writer.with_dom(|dom| assert_eq!(dom.get(native).unwrap().text, file));
    let forked = guest.node.fork_remote(&owner_key, id).await.unwrap();
    let fork = guest.library.store().open(&forked).unwrap().load().unwrap();
    let part = fork.iter().find(|node| node.kind == ElementKind::Ext).unwrap();
    assert_eq!(part.text, r#"{"type":"file"}"#);
    assert_eq!(part.str_attr("x-label"), Some("reviewed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shared_session_is_viewed_driven_prompted_forked_and_revoked() {
    let (owner, guest) = pair("owner-box", "guest-box").await;
    let seen = guest.node.peers();
    assert_eq!((seen.len(), seen[0].online, seen[0].transport), (1, true, Some(TransportKind::Quic)));
    assert_eq!((seen[0].app_version.as_deref(), seen[0].name.as_deref(), seen[0].shared_protocol), (Some("0.4.2"), Some("owner-box"), Some(true)));
    assert_eq!(seen[0].protocols, ["omp/control/1", "omp/session/1", "omp/folder/1"]);

    let (writer, answer) = session(&owner, "s-shared");
    let mut owner_events = owner.node.events();
    drive_and_fork(&owner.node, &guest.node, "s-shared").await;
    let received: Vec<_> = guest.node.grants().into_iter().filter(|g| g.direction == GrantDirection::Received).collect();
    assert_eq!(received.len(), 2, "both grants were delivered over omp/control/1");
    assert!(received.iter().all(|g| g.peer == owner.node.key() && g.renews_at_ms.is_some()));

    let owner_key = owner.node.key().to_string();
    let listed = guest.node.list_remote(&owner_key).await.unwrap();
    assert_eq!((listed.len(), listed[0].title.as_str()), (1, "Fix the parser"));
    assert!(listed[0].actions.contains(&Action::Drive) && listed[0].actions.contains(&Action::Fork));
    assert_eq!(guest.node.remote_sessions().len(), 1, "peer sessions are kept for Recents");

    let view = guest.node.open_remote(&owner_key, "s-shared").await.unwrap();
    assert!(view.can(Action::Drive) && view.can(Action::Fork));
    assert_eq!(view.source_seq(), writer.seq());
    view.writer().with_dom(|dom| {
        assert!(!dom.root().unwrap().attrs.contains_key(attr::PROJECT), "project paths stay with the owner");
        assert_eq!(text_of(dom, "assistant").as_deref(), Some("Because"));
    });

    writer.commit_at(Draft::append(answer, " the lexer drops tokens"), now_ms()).unwrap();
    eventually("the owner's patch on the view", || view.writer().with_dom(|dom| text_of(dom, "assistant").as_deref() == Some("Because the lexer drops tokens"))).await;

    let visible = view.writer().with_dom(|dom| dom.iter().find(|n| n.str_attr(attr::ROLE) == Some("assistant")).unwrap().id);
    let before = view.source_seq();
    assert_eq!(view.drive(Draft::append(visible, ".")).await.unwrap(), DriveOutcome::Applied { source_seq: before + 1 });
    writer.with_dom(|dom| assert_eq!(text_of(dom, "assistant").as_deref(), Some("Because the lexer drops tokens.")));
    eventually("the driven patch back on the view", || view.source_seq() == before + 1).await;
    writer.commit_at(Draft::append(answer, "!"), now_ms()).unwrap();
    assert_eq!(view.drive_at(before, Draft::append(visible, "?")).await.unwrap(), DriveOutcome::Conflict { current: before + 2 });

    view.prompt("Now write a test").await.unwrap();
    let requested = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(NodeEvent::PromptRequested { peer, session, origin, text }) = owner_events.recv().await {
                assert!(origin.ptr_eq(&Arc::downgrade(&writer)));
                break (peer, session, text);
            }
        }
    });
    assert_eq!(requested.await.unwrap(), (guest.node.key(), "s-shared".to_owned(), "Now write a test".to_owned()));

    let forked = guest.node.fork_remote(&owner_key, "s-shared").await.unwrap();
    let dom = guest.library.store().open(&forked).unwrap().load().unwrap();
    let root = dom.root().unwrap();
    assert_eq!((root.str_attr(attr::NODE), root.str_attr(attr::PARENT_SESSION)), (Some(guest.node.key().to_string().as_str()), Some("s-shared")));
    assert_eq!(text_of(&dom, "user").as_deref(), Some("Why does it fail?"));

    for id in given(&owner.node) {
        owner.node.revoke_grant(&id).await.unwrap();
    }
    writer.commit_at(Draft::append(answer, " after revoke"), now_ms()).unwrap();
    eventually("the view to end", || view.ended().is_some()).await;
    view.writer().with_dom(|dom| assert!(!text_of(dom, "assistant").unwrap().contains("after revoke")));
    assert!(guest.node.grants().iter().filter(|g| g.direction == GrantDirection::Received).all(|g| g.ended));
    assert!(guest.node.open_remote(&owner_key, "s-shared").await.is_err());

    let stranger = omgui_p2p::NodeId::try_from(NodeIdentity::generate().unwrap().public_key()).unwrap();
    guest.node.add_peer(&stranger.to_string(), Some(&addresses(&owner.node).0.to_string())).await.unwrap();
    assert!(guest.node.peers().iter().any(|p| p.key == stranger && !p.online));
    guest.node.stop().await;
    assert!(guest.node.peers().iter().all(|p| p.transport.is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_editor_attributes_belong_to_the_owner_even_with_drive_and_fork_grants() {
    let (owner, guest) = pair("owner", "guest").await;
    let id = "s-editor-files";
    let (writer, _) = session(&owner, id);
    let message = writer.with_dom(first_message);
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    writer.commit(Draft::set(message, attr::EDITOR_FILES, "owner file fixture")).unwrap();
    writer.commit(Draft::set(root, attr::PENDING_REWIND, "owner editor fixture")).unwrap();
    use omgui_core::schema::native_attr as native;
    let root_fields = [attr::PENDING_REWIND, attr::NATIVE_ID, "x-omgui-host-offline-native-title", native::CLAUDE_FORK, native::CLAUDE_RESET,
        native::CLAUDE_RESUME_AT, native::OMP_REWIND_ENTRY, native::OMP_SESSION_FILE, native::OPENCODE_REVERT];
    for name in &root_fields[1..] { writer.commit(Draft::set(root, *name, "owner lineage")).unwrap(); }
    let message_fields = [attr::EDITOR_FILES, attr::ID, native::CLAUDE_UUID, native::OMP_ENTRY, "x-omgui-host-future-adapter"];
    for name in &message_fields[1..] { writer.commit(Draft::set(message, *name, "owner checkpoint")).unwrap(); }
    drive_and_fork(&owner.node, &guest.node, id).await;
    let owner_key = owner.node.key().to_string();
    let view = guest.node.open_remote(&owner_key, id).await.unwrap();
    let visible_message = view.writer().with_dom(first_message);
    let visible_root = view.writer().with_dom(|dom| dom.root().unwrap().id);
    let before = writer.seq();
    for (name, node) in message_fields.map(|name| (name, visible_message)).into_iter().chain(root_fields.map(|name| (name, visible_root))) {
        assert!(view.writer().with_dom(|dom| dom.get(node).unwrap().attr(name).is_none()));
        for draft in [
            Draft::insert(visible_root, ElementKind::Message, [(attr::ROLE, "user"), (name, "guest fixture")], "sample"),
            Draft::set(node, name, "guest fixture"),
            Draft::clear(node, name),
        ] {
            assert_eq!(view.drive(draft).await.unwrap_err().code, Errc::Rejected);
        }
    }
    assert_eq!(writer.seq(), before);
    writer.with_dom(|dom| {
        assert_eq!(dom.get(message).unwrap().str_attr(attr::EDITOR_FILES), Some("owner file fixture"));
        assert_eq!(dom.get(root).unwrap().str_attr(attr::PENDING_REWIND), Some("owner editor fixture"));
    });
    assert_eq!(view.drive(Draft::set(visible_message, "x-shared", "public")).await.unwrap(), DriveOutcome::Applied { source_seq: before + 1 });
    let forked = guest.node.fork_remote(&owner_key, id).await.unwrap();
    let fork = guest.library.store().open(&forked).unwrap().load().unwrap();
    assert!(fork.iter().all(|node| node.attrs.keys().all(|name| !omgui_core::schema::is_host_only_attr(name))));
    assert_eq!(fork.get(first_message(&fork)).unwrap().str_attr("x-shared"), Some("public"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn view_only_grants_refuse_drive_and_hide_other_prompts() {
    let (owner, guest) = pair("owner", "guest").await;
    let (writer, _) = session(&owner, "s-view");
    let root = writer.with_dom(|dom| dom.root().unwrap().id);
    let second = writer.commit_at(Draft::insert(root, ElementKind::Turn, std::iter::empty::<(&str, Value)>(), ""), now_ms()).unwrap();
    writer.commit_at(Draft::insert(second.node, ElementKind::Message, [(attr::ROLE, Value::from("user"))], "only this one"), now_ms()).unwrap();

    grant(&owner.node, &guest.node, Resource::Prompt { session: "s-view".into(), turn: second.node }, Action::View).await;
    let owner_key = owner.node.key().to_string();
    let listed = guest.node.list_remote(&owner_key).await.unwrap();
    assert!(listed.len() == 1 && listed[0].partial && listed[0].actions.is_empty() && listed[0].title.is_empty());

    let view = guest.node.open_remote(&owner_key, "s-view").await.unwrap();
    let messages: Vec<_> = view.writer().with_dom(|dom| dom.iter().filter(|n| n.kind == ElementKind::Message).map(|n| n.text.clone()).collect());
    assert_eq!(messages, ["only this one"]);
    let message = view.writer().with_dom(first_message);
    assert!(view.drive(Draft::append(message, "!")).await.is_err(), "view-only grants can't drive");
    assert!(view.prompt("hi").await.is_err());
    assert!(guest.node.fork_remote(&owner_key, "s-view").await.is_err());
}

async fn bind_relay(mut port: u16) -> std::io::Result<(TcpListener, UdpSocket)> {
    let mut retries = 7;
    loop {
        let error = match TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await {
            Ok(listener) => {
                let addr = listener.local_addr()?;
                port = addr.port();
                match UdpSocket::bind(addr).await {
                    Ok(socket) => return Ok((listener, socket)),
                    Err(error) => error,
                }
            }
            Err(error) => error,
        };
        let collision = error.kind() == std::io::ErrorKind::AddrInUse
            || (cfg!(windows) && error.raw_os_error() == Some(10013));
        if !collision || retries == 0 { return Err(error); }
        retries -= 1;
        port = 49152 + (port % 16384 + 2048) % 16384;
    }
}

#[tokio::test]
async fn relay_skips_a_port_already_taken_by_udp() {
    let occupied = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let taken = occupied.local_addr().unwrap();
    let (listener, sink) = bind_relay(taken.port()).await.unwrap();
    assert_ne!(listener.local_addr().unwrap(), taken);
    assert_eq!(listener.local_addr().unwrap(), sink.local_addr().unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn grants_wait_for_offline_holders_renew_over_tcp_and_stop_after_revocation() {
    let owner = peer("owner").await;
    let guest = peer_with("guest", |config| config.renew_margin_ms = 20 * 60_000).await;
    let guest_key = guest.node.key().to_string();
    owner.node.add_peer(&guest_key, Some(&addresses(&guest.node).0.to_string())).await.unwrap();
    assert!(owner.node.peers()[0].online);
    guest.node.stop().await;
    owner.node.refresh_presence().await;
    assert!(!owner.node.peers()[0].online, "a peer that stops answering is offline");

    let id = grant(&owner.node, &guest.node, Resource::Session { id: "s".into() }, Action::View).await;
    assert!(guest.node.grants().is_empty());
    guest.node.start().await.unwrap();
    let owner_tcp = addresses(&owner.node).1;
    let (relay, _blocked_udp) = bind_relay(0).await.unwrap();
    let relay_addr = relay.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut incoming, _)) = relay.accept().await {
            tokio::spawn(async move {
                let mut outgoing = tokio::net::TcpStream::connect(owner_tcp).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await;
            });
        }
    });
    let transport = tokio::time::timeout(Duration::from_secs(5), async {
        guest.node.add_peer(&owner.node.key().to_string(), Some(&relay_addr.to_string())).await.unwrap();
        loop {
            if let Some(transport) = guest.node.peers()[0].transport {
                return transport;
            }
            guest.node.refresh_presence().await;
        }
    }).await.expect("the owner never answered through the relay");
    assert_eq!(transport, TransportKind::Tcp);
    owner.node.remove_peer(&guest_key).unwrap();
    owner.node.add_peer(&guest_key, Some(&addresses(&guest.node).0.to_string())).await.unwrap();
    for _ in 0..5 {
        if !guest.node.grants().is_empty() {
            break;
        }
        owner.node.refresh_presence().await;
    }
    assert_eq!(guest.node.grants().iter().map(|g| &g.id).collect::<Vec<_>>(), [&id], "the waiting grant was delivered once the holder answered");
    let first = guest.node.grants()[0].expires_ms.unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let outcomes = guest.node.renew_due().await;
    assert!(matches!(outcomes.as_slice(), [(_, Ok(_))]), "{outcomes:?}");
    assert!(guest.node.grants()[0].expires_ms.unwrap() > first);

    owner.node.revoke_grant(&id).await.unwrap();
    assert!(guest.node.grants()[0].ended);
    assert!(guest.node.renew_due().await.is_empty(), "a refused grant stops renewing");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn journaled_library_sessions_are_listed_viewed_and_driven_by_peers() {
    let (owner, guest) = pair("owner", "guest").await;
    seed(&owner.library.create("s-journaled").unwrap().writer, "s-journaled", &owner.node, "Journaled", "hello");
    assert!(owner.library.close("s-journaled").unwrap());
    assert!(owner.node.resources().iter().any(|(_, label)| label == "Journaled"), "closed sessions are grant resources");

    grant(&owner.node, &guest.node, Resource::Session { id: "s-journaled".into() }, Action::Drive).await;
    assert_eq!(owner.grants.issued().unwrap().len(), 1, "the node writes into the shared store");
    let owner_key = owner.node.key().to_string();
    let listed = guest.node.list_remote(&owner_key).await.unwrap();
    assert_eq!(listed.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Journaled"]);

    let view = guest.node.open_remote(&owner_key, "s-journaled").await.unwrap();
    let message = view.writer().with_dom(first_message);
    assert!(matches!(view.drive(Draft::append(message, " there")).await.unwrap(), DriveOutcome::Applied { .. }));
    owner.library.close("s-journaled").unwrap();
    assert_eq!(text_of(&owner.library.store().open("s-journaled").unwrap().load().unwrap(), "user").as_deref(), Some("hello there"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn added_protocols_serve_only_peers_with_a_covering_grant() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (owner, guest) = (peer("owner-box").await, peer("guest-box").await);
    let required = (Resource::Sandbox, Action::Exec);
    let echo = |_: omgui_p2p::NodeId, mut stream: Stream| {
        async move {
            let _ = tokio::io::copy(&mut stream.recv, &mut stream.send).await;
            let _ = stream.send.shutdown().await;
        }
        .boxed()
    };
    owner.node.add_protocol(AddedProtocol { name: "omgui-echo", version: 1, handler: omgui_p2p::ProtocolHandler::Fixed { required: required.clone(), serve: Arc::new(echo) } });
    owner.node.stop().await;
    owner.node.start().await.unwrap();
    assert!(owner.node.resources().iter().any(|(resource, label)| *resource == Resource::Sandbox && *label == omgui_p2p::resource_label(&Resource::Sandbox)));
    meet(&owner.node, &guest.node).await;

    let refused = guest.node.open_stream(owner.node.key(), "omgui-echo", 1).await;
    assert!(matches!(&refused, Err(e) if e.code == Errc::Rejected), "{:?}", refused.err());
    grant(&owner.node, &guest.node, Resource::Ssh { host: "box".into() }, Action::Exec).await;
    assert!(guest.node.open_stream(owner.node.key(), "omgui-echo", 1).await.is_err(), "another resource doesn't cover it");

    let id = grant(&owner.node, &guest.node, Resource::Sandbox, Action::Exec).await;
    eventually("the sandbox grant at the guest", || guest.node.granting_peers(&required) == [owner.node.key()]).await;
    let mut stream = guest.node.open_stream(owner.node.key(), "omgui-echo", 1).await.unwrap();
    stream.send.write_all(b"ping").await.unwrap();
    stream.send.shutdown().await.unwrap();
    let mut echoed = Vec::new();
    stream.recv.read_to_end(&mut echoed).await.unwrap();
    assert_eq!(echoed, b"ping");

    owner.node.revoke_grant(&id).await.unwrap();
    assert!(guest.node.open_stream(owner.node.key(), "omgui-echo", 1).await.is_err());

}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn docker_surface_views_require_the_exact_unrevoked_grant() {
    use omgui_contracts_base::surface::SurfaceUri;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (owner, guest) = (peer("owner-box").await, peer("guest-box").await);
    let uri: SurfaceUri = "surface://docker/containers".parse().unwrap();
    let sister: SurfaceUri = "surface://docker/logs/another".parse().unwrap();
    owner.node.add_protocol(AddedProtocol {
        name: "omgui-docker-view", version: 1,
        handler: omgui_p2p::ProtocolHandler::SurfaceView { server: "docker", serve: Arc::new(|_, uri, _, mut stream| async move {
            stream.send.write_all(uri.as_str().as_bytes()).await.unwrap();
            stream.send.shutdown().await.unwrap();
        }.boxed()) },
    });
    owner.node.stop().await;
    owner.node.start().await.unwrap();
    meet(&owner.node, &guest.node).await;
    let open = |uri| guest.node.open_surface_view(owner.node.key(), "omgui-docker-view", 1, uri);
    assert!(open(&uri).await.is_err());
    let id = grant(&owner.node, &guest.node, Resource::Surface { uri: uri.to_string() }, Action::View).await;
    eventually("the Docker view grant at the guest", || guest.node.shared_surfaces() == [(owner.node.key(), uri.clone())]).await;
    assert!(open(&sister).await.is_err(), "a container list grant cannot open logs");
    let mut view = open(&uri).await.unwrap();
    let mut actual = String::new();
    view.recv.read_to_string(&mut actual).await.unwrap();
    assert_eq!(actual, uri.as_str());
    owner.node.revoke_grant(&id).await.unwrap();
    assert!(open(&uri).await.is_err());
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn folder_grants_list_read_and_write_only_inside_the_folder() {
    let (owner, guest) = pair("owner-box", "guest-box").await;
    let files = tempfile::tempdir().unwrap();
    let base = omgui_util::fs::canonicalize(files.path()).unwrap();
    let share = base.join("share");
    std::fs::create_dir_all(share.join("docs")).unwrap();
    std::fs::write(base.join("secret.txt"), "outside").unwrap();
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(share.join("docs/big.bin"), &big).unwrap();
    std::fs::write(share.join("notes.txt"), "hello").unwrap();
    let folder = share.to_str().unwrap().to_owned();
    let (owner_key, g) = (owner.node.key().to_string(), &guest.node);
    assert!(matches!(g.list_folder(&owner_key, &folder, "").await, Err(e) if e.code == Errc::Rejected));

    let id = grant(&owner.node, g, Resource::Folder { path: folder.clone() }, Action::Read).await;
    eventually("the folder grant at the guest", || !g.shared_folders().is_empty()).await;
    assert_eq!(g.shared_folders(), [omgui_p2p::SharedFolder { peer: owner.node.key(), path: folder.clone(), can_write: false }]);
    let entries = g.list_folder(&owner_key, &folder, "").await.unwrap();
    assert_eq!(entries.iter().map(|e| (e.name.as_str(), e.dir)).collect::<Vec<_>>(), [("docs", true), ("notes.txt", false)]);
    assert_eq!(g.read_folder_file(&owner_key, &folder, "docs/big.bin").await.unwrap(), big);
    assert_eq!(g.list_folder(&owner_key, &format!("{folder}/docs"), "").await.unwrap()[0].size, big.len() as u64);
    for escape in ["../secret.txt", "/etc/hostname", "docs/../../secret.txt"] {
        assert!(g.read_folder_file(&owner_key, &folder, escape).await.is_err(), "{escape}");
    }
    assert!(g.list_folder(&owner_key, base.to_str().unwrap(), "").await.is_err(), "the folder above");
    let write = g.write_folder_file(&owner_key, &folder, "notes.txt", b"changed").await;
    assert!(matches!(&write, Err(e) if e.code == Errc::Rejected && e.msg.contains("no grant")), "{write:?}");

    grant(&owner.node, g, Resource::Folder { path: folder.clone() }, Action::Write).await;
    eventually("the write grant at the guest", || g.shared_folders().first().is_some_and(|f| f.can_write)).await;
    g.write_folder_file(&owner_key, &folder, "docs/copy.bin", &big).await.unwrap();
    assert_eq!(std::fs::read(share.join("docs/copy.bin")).unwrap(), big);
    g.write_folder_file(&owner_key, &folder, "empty.txt", b"").await.unwrap();
    assert_eq!(std::fs::read(share.join("empty.txt")).unwrap(), b"");
    g.write_folder_file(&owner_key, &folder, "notes.txt", b"updated").await.unwrap();
    assert_eq!(std::fs::read(share.join("notes.txt")).unwrap(), b"updated");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("notes.txt", share.join("link.txt")).unwrap();
        assert!(g.write_folder_file(&owner_key, &folder, "link.txt", b"changed").await.is_err());
        assert_eq!(std::fs::read(share.join("notes.txt")).unwrap(), b"updated");
        assert!(std::fs::symlink_metadata(share.join("link.txt")).unwrap().file_type().is_symlink());
    }
    assert!(g.write_folder_file(&owner_key, &folder, "../escaped.txt", b"x").await.is_err());
    assert!(!base.join("escaped.txt").exists());
    assert!(owner.node.resources().iter().any(|(resource, label)| *resource == Resource::Folder { path: folder.clone() } && *label == format!("Folder {folder}")));

    owner.node.revoke_grant(&id).await.unwrap();
    assert!(g.list_folder(&owner_key, &folder, "").await.is_ok());
    for id in given(&owner.node) {
        owner.node.revoke_grant(&id).await.unwrap();
    }
    assert!(g.list_folder(&owner_key, &folder, "").await.is_err());
}

#[cfg(not(any(target_os = "linux", windows)))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn folder_operations_fail_closed_on_unsupported_platforms() {
    let (owner, guest) = pair("owner-box", "guest-box").await;
    let files = tempfile::tempdir().unwrap();
    let share = omgui_util::fs::canonicalize(files.path()).unwrap();
    std::fs::write(share.join("notes.txt"), "hello").unwrap();
    let folder = share.to_str().unwrap().to_owned();
    let (owner_key, g) = (owner.node.key().to_string(), &guest.node);

    grant(&owner.node, g, Resource::Folder { path: folder.clone() }, Action::Write).await;
    eventually("the folder grant at the guest", || !g.shared_folders().is_empty()).await;

    let list_err = g.list_folder(&owner_key, &folder, "").await.unwrap_err();
    assert_eq!(list_err.code, Errc::Rejected);
    assert!(list_err.msg.contains("only supported on Linux and Windows"), "{list_err:?}");

    let read_err = g.read_folder_file(&owner_key, &folder, "notes.txt").await.unwrap_err();
    assert_eq!(read_err.code, Errc::Rejected);
    assert!(read_err.msg.contains("only supported on Linux and Windows"), "{read_err:?}");

    let write_err = g.write_folder_file(&owner_key, &folder, "blocked.txt", b"denied").await.unwrap_err();
    assert_eq!(write_err.code, Errc::Rejected);
    assert!(write_err.msg.contains("only supported on Linux and Windows"), "{write_err:?}");
    assert!(!share.join("blocked.txt").exists());
    assert_eq!(std::fs::read(share.join("notes.txt")).unwrap(), b"hello");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_inbound_sighting_saves_a_dial_back_address() {
    let (a, b) = (peer("a").await, peer("b").await);
    a.node.add_peer(&b.node.key().to_string(), Some(&addresses(&b.node).1.to_string())).await.unwrap();
    a.node.refresh_presence().await;
    let a_tcp = addresses(&a.node).1;
    eventually("b saw a connect", || b.node.nearby().iter().any(|n| n.key == a.node.key())).await;
    let seen = b.node.nearby().into_iter().find(|n| n.key == a.node.key()).expect("b saw a connect");
    assert_eq!((seen.source, seen.addresses.clone()), (NearbySource::Incoming, vec![a_tcp]));
    b.node.add_nearby(&a.node.key().to_string()).await.unwrap();
    assert_eq!(b.node.peers().into_iter().find(|p| p.key == a.node.key()).unwrap().addresses, vec![a_tcp]);
    b.node.refresh_presence().await;
    assert!(b.node.peers().iter().any(|p| p.key == a.node.key() && p.online));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn docker_surface_views_send_no_frame_bytes_when_revoked_during_pending_capture() {
    use omgui_contracts_base::surface::SurfaceUri;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (owner, guest) = (peer("owner-box").await, peer("guest-box").await);
    let uri: SurfaceUri = "surface://docker/containers".parse().unwrap();
    let (started_tx, mut started_rx) = tokio::sync::watch::channel(false);
    let (release_tx, release_rx) = tokio::sync::watch::channel(false);
    owner.node.add_protocol(AddedProtocol {
        name: "omgui-docker-view",
        version: 1,
        handler: omgui_p2p::ProtocolHandler::SurfaceView {
            server: "docker",
            serve: Arc::new(move |_, _, allowed, mut stream| {
                let started_tx = started_tx.clone();
                let mut release_rx = release_rx.clone();
                async move {
                    let _ = started_tx.send(true);
                    let _ = release_rx.wait_for(|done| *done).await;
                    if !allowed() {
                        return;
                    }
                    let _ = stream.send.write_all(b"FRAME").await;
                    let _ = stream.send.shutdown().await;
                }
                .boxed()
            }),
        },
    });
    owner.node.stop().await;
    owner.node.start().await.unwrap();
    meet(&owner.node, &guest.node).await;

    let id = grant(&owner.node, &guest.node, Resource::Surface { uri: uri.to_string() }, Action::View).await;
    eventually("the Docker view grant at the guest", || guest.node.shared_surfaces() == [(owner.node.key(), uri.clone())]).await;

    let guest_node = guest.node.clone();
    let owner_key = owner.node.key();
    let open = tokio::spawn(async move { guest_node.open_surface_view(owner_key, "omgui-docker-view", 1, &uri).await });
    started_rx.wait_for(|started| *started).await.unwrap();

    owner.node.revoke_grant(&id).await.unwrap();
    let _ = release_tx.send(true);

    let mut view = open.await.unwrap().unwrap();
    let mut bytes = Vec::new();
    view.recv.read_to_end(&mut bytes).await.unwrap();
    assert!(bytes.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn peer_with_session_drive_is_refused_before_ack_when_answer_guard_blocks_card() {
    let (owner, guest) = pair("owner-box", "guest-box").await;
    let slot = omgui_p2p::NodeSlot::default();
    slot.set(Some(owner.node.clone()));
    let id = "s-local-card";
    let (writer, _) = session(&owner, id);
    let turn = writer.with_dom(|dom| dom.iter().find(|n| n.kind == ElementKind::Turn).unwrap().id);
    let local_card = writer
        .commit(Draft::insert(
            turn,
            ElementKind::Decision,
            [
                (attr::KIND, Value::from("approval")),
                (attr::STATUS, Value::from("waiting")),
                (attr::OPTIONS, Value::List(vec![Value::from("Allow once"), Value::from("Deny")])),
            ],
            "Restart container?",
        ))
        .unwrap()
        .node;
    slot.set_answer_guard(Arc::new(move |_, sess, decision, _, _| {
        (sess == id && decision == local_card).then(|| "Only the local operator can answer this question, once".to_owned())
    }));

    grant(&owner.node, &guest.node, Resource::Session { id: id.into() }, Action::Drive).await;
    let mut events = owner.node.events();
    let view = guest.node.open_remote(&owner.node.key().to_string(), id).await.unwrap();
    let remote_card = view.writer().with_dom(|dom| dom.iter().find(|n| n.kind == ElementKind::Decision).unwrap().id);

    let err = view.answer(remote_card, vec!["Allow once".into()], None).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.msg.contains("local operator"));
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, NodeEvent::AnswerRequested { .. }));
    }

    let normal_card = writer
        .commit(Draft::insert(
            turn,
            ElementKind::Decision,
            [
                (attr::KIND, Value::from("question")),
                (attr::STATUS, Value::from("waiting")),
                (attr::OPTIONS, Value::List(vec![Value::from("Yes"), Value::from("No")])),
            ],
            "Proceed?",
        ))
        .unwrap()
        .node;
    eventually("the ordinary decision reaches the guest", || view.source_seq() == writer.seq()).await;
    let remote_normal = view.writer().with_dom(|dom| dom.iter().filter(|n| n.kind == ElementKind::Decision).last().unwrap().id);
    view.answer(remote_normal, vec!["Yes".into()], None).await.unwrap();
    let requested = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(NodeEvent::AnswerRequested { decision, .. }) = events.recv().await {
                break decision;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(requested, normal_card);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn per_peer_stream_overload_does_not_starve_unrelated_peers_and_reclaims_on_disconnect() {
    let owner = peer_with("owner", |cfg| {
        cfg.limits.max_streams_per_peer = 2;
        cfg.limits.max_streams_global = 4;
        cfg.limits.max_inbound_conns_per_peer = 8;
        cfg.limits.max_inbound_conns_global = 16;
    })
    .await;
    let guest_a = peer("guest-a").await;
    let guest_b = peer("guest-b").await;
    meet(&owner.node, &guest_a.node).await;
    meet(&owner.node, &guest_b.node).await;

    let session_id = "s-overload";
    session(&owner, session_id);

    for g in [&guest_a.node, &guest_b.node] {
        grant(&owner.node, g, Resource::Session { id: session_id.into() }, Action::View).await;
    }

    let owner_key = owner.node.key().to_string();
    let view1 = guest_a.node.open_remote(&owner_key, session_id).await.unwrap();
    let view2 = guest_a.node.open_remote(&owner_key, session_id).await.unwrap();

    assert!(guest_a.node.list_remote(&owner_key).await.is_err());

    let view_b = guest_b.node.open_remote(&owner_key, session_id).await.unwrap();
    let listed_b = guest_b.node.list_remote(&owner_key).await.unwrap();
    assert_eq!(listed_b.len(), 1);
    assert_eq!(listed_b[0].id, session_id);
    drop(view_b);

    drop((view1, view2));
    let mut recovered = false;
    for _ in 0..100 {
        if guest_a.node.list_remote(&owner_key).await.is_ok() {
            recovered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(recovered, "stream slots were not reclaimed after disconnect");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn folder_list_frame_and_entry_caps_work_end_to_end() {
    let owner = peer_with("owner", |cfg| {
        cfg.limits.max_folder_list_frame_bytes = 512;
        cfg.limits.max_folder_list_entries = 8;
    })
    .await;
    let guest = peer("guest").await;
    meet(&owner.node, &guest.node).await;

    let dir = tempfile::tempdir().unwrap();
    let share = omgui_util::fs::canonicalize(dir.path()).unwrap();
    for i in 0..8 {
        std::fs::write(share.join(format!("item_{i:02}_long_filename.txt")), b"data").unwrap();
    }
    let folder = share.to_str().unwrap().to_owned();
    grant(&owner.node, &guest.node, Resource::Folder { path: folder.clone() }, Action::Read).await;

    let owner_key = owner.node.key().to_string();
    let entries = guest.node.list_folder(&owner_key, &folder, "").await.unwrap();
    assert_eq!(entries.len(), 8);

    let wide = share.join("wide");
    std::fs::create_dir(&wide).unwrap();
    for i in 0..3 {
        std::fs::write(wide.join(format!("item_{i}_{}.txt", "x".repeat(180))), b"data").unwrap();
    }
    let err = guest.node.list_folder(&owner_key, &folder, "wide").await.unwrap_err();
    assert!(err.msg.contains("frame budget"), "{err:?}");

    std::fs::remove_dir_all(wide).unwrap();
    std::fs::write(share.join("item_08_long_filename.txt"), b"overflow").unwrap();
    let err = guest.node.list_folder(&owner_key, &folder, "").await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
}
