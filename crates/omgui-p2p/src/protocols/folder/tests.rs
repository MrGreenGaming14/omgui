use super::*;
use crate::auth::{Clock, Refuse};
use crate::node::{Node, NodeConfig};
use omgui_bus::{JournalOptions, NodeKey, Store};
use omgui_session::library::Library;
use omgui_trust::{GrantId, GrantSpec, GrantStore, KeySource, Narrowing, NodeIdentity, Resource, Scope};
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use tempfile::TempDir;

#[derive(Clone)]
struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    fn new(now_ms: i64) -> Self { Self(Arc::new(AtomicI64::new(now_ms))) }

    fn clock(&self) -> Clock {
        let now = Arc::clone(&self.0);
        Clock::custom(move || now.load(Ordering::Acquire))
    }

    fn now(&self) -> i64 { self.0.load(Ordering::Acquire) }
    fn set(&self, ms: i64) { self.0.store(ms, Ordering::Release); }
    fn advance(&self, delta_ms: i64) { self.0.fetch_add(delta_ms, Ordering::AcqRel); }
}

fn duplex_pair(buffer: usize) -> (Stream, Stream) {
    let (a_rx, b_tx) = tokio::io::duplex(buffer);
    let (b_rx, a_tx) = tokio::io::duplex(buffer);
    (
        Stream { send: Box::new(a_tx), recv: Box::new(a_rx) },
        Stream { send: Box::new(b_tx), recv: Box::new(b_rx) },
    )
}

struct StageBarrier {
    reached: tokio::sync::oneshot::Receiver<()>,
    release: tokio::sync::oneshot::Sender<()>,
    hook: StageHook,
}

fn stage_barrier(target: Stage) -> StageBarrier {
    let (reached_tx, reached) = tokio::sync::oneshot::channel();
    let (release, release_rx) = tokio::sync::oneshot::channel();
    let state = Arc::new(Mutex::new(Some((reached_tx, release_rx))));
    let hook: StageHook = Arc::new(move |stage| {
        let state = Arc::clone(&state);
        Box::pin(async move {
            if stage != target {
                return;
            }
            let pair = state.lock().unwrap().take();
            if let Some((reached_tx, release_rx)) = pair {
                let _ = reached_tx.send(());
                let _ = release_rx.await;
            }
        })
    });
    StageBarrier { reached, release, hook }
}

struct FolderHarness {
    _dir: TempDir,
    clock: ManualClock,
    owner_identity: NodeIdentity,
    guest_identity: NodeIdentity,
    owner_store: Arc<GrantStore>,
    owner_grants: Arc<GrantService>,
    guest_grants: Arc<GrantService>,
    share_dir: PathBuf,
    outside_dir: PathBuf,
}

impl FolderHarness {
    fn new(initial_ms: i64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = omgui_util::fs::canonicalize(dir.path()).unwrap();
        let share_dir = base.join("share");
        let outside_dir = base.join("outside");
        std::fs::create_dir_all(share_dir.join("docs")).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        std::fs::write(outside_dir.join("secret.txt"), b"outside").unwrap();
        std::fs::write(share_dir.join("notes.txt"), b"original").unwrap();
        std::fs::write(share_dir.join("empty.txt"), b"").unwrap();

        let clock = ManualClock::new(initial_ms);
        let owner_identity = NodeIdentity::generate().unwrap();
        let guest_identity = NodeIdentity::generate().unwrap();
        let owner_store = Arc::new(GrantStore::open(&base.join("owner_grants.db")).unwrap());
        let guest_store = Arc::new(GrantStore::open(&base.join("guest_grants.db")).unwrap());
        let owner_grants = Arc::new(GrantService::with_clock(Arc::clone(&owner_store), owner_identity.clone(), 60_000, clock.clock()));
        let guest_grants = Arc::new(GrantService::with_clock(guest_store, guest_identity.clone(), 60_000, clock.clock()));

        Self {
            _dir: dir,
            clock,
            owner_identity,
            guest_identity,
            owner_store,
            owner_grants,
            guest_grants,
            share_dir,
            outside_dir,
        }
    }

    fn folder(&self) -> String { self.share_dir.to_str().unwrap().to_owned() }

    fn issue(&self, actions: &[Action], until_ms: Option<i64>, reshare: bool) -> GrantId {
        let now = self.clock.now();
        let ttl_ms = until_ms.map_or(omgui_trust::DEFAULT_TTL_MS, |until| (until - now).min(omgui_trust::DEFAULT_TTL_MS));
        let scope = Scope::new(Resource::Folder { path: self.folder() }, actions.iter().copied()).unwrap();
        let issued = self
            .owner_store
            .issue(&self.owner_identity, self.guest_identity.public_key(), GrantSpec { scopes: vec![scope], ttl_ms, reshare, until_ms }, now)
            .unwrap();
        self.guest_grants.receive(self.owner_identity.public_key(), &issued.token, &[]).unwrap();
        issued.id
    }

    fn revoke(&self, id: &GrantId) {
        self.owner_store.revoke(&self.owner_identity.public_key(), id, self.clock.now()).unwrap();
    }

    fn spawn_server(&self, mut server_stream: Stream, cancel: CancelToken, hook: Option<StageHook>) -> tokio::task::JoinHandle<Result<()>> {
        let grants = Arc::clone(&self.owner_grants);
        let peer = self.guest_identity.public_key();
        tokio::spawn(async move { serve_inner(&grants, peer, &mut server_stream, cancel, Hooks { on_stage: hook }).await })
    }

    async fn client_request(
        &self,
        stream: &mut Stream,
        op: Op,
        folder: &str,
        path: &str,
        upload: &[u8],
        mut on_reply: impl FnMut(FolderReply) -> Result<bool>,
    ) -> Result<()> {
        let opening = FolderRequest {
            op: op.as_str().into(),
            folder: folder.into(),
            path: path.into(),
            size: upload.len() as u64,
            data: Vec::new(),
        };
        wire::send(&mut stream.send, &opening).await?;
        self.guest_grants.present(self.owner_identity.public_key(), stream).await?;
        if !wire::expect::<FolderReply>(&mut stream.recv).await?.ready {
            return Err(protocol("expected the owner's go-ahead"));
        }
        for chunk in upload.chunks(CHUNK) {
            if let Err(send_err) = wire::send(&mut stream.send, &FolderRequest { data: chunk.to_vec(), ..FolderRequest::default() }).await {
                if let Ok(Err(server_err)) = tokio::time::timeout(std::time::Duration::from_millis(250), wire::expect::<FolderReply>(&mut stream.recv)).await
                    && server_err.code == Errc::Rejected
                {
                    return Err(server_err);
                }
                return Err(send_err);
            }
        }
        while !on_reply(wire::expect::<FolderReply>(&mut stream.recv).await?)? {}
        Ok(())
    }

    async fn list(&self, path: &str, cancel: CancelToken, hook: Option<StageHook>) -> (Result<Vec<FolderEntry>>, Result<()>) {
        let (mut client, server) = duplex_pair(64 * 1024);
        let task = self.spawn_server(server, cancel, hook);
        let mut entries = Vec::new();
        let folder = self.folder();
        let res = self
            .client_request(&mut client, Op::List, &folder, path, &[], |reply| {
                entries.extend(reply.entries.into_iter().map(|e| FolderEntry { name: e.name, dir: e.dir, size: e.size }));
                Ok(true)
            })
            .await
            .map(|()| entries);
        drop(client);
        (res, task.await.unwrap())
    }

    async fn read(&self, path: &str, cancel: CancelToken, hook: Option<StageHook>) -> (Result<Vec<u8>>, usize, Result<()>) {
        let (mut client, server) = duplex_pair(64 * 1024);
        let task = self.spawn_server(server, cancel, hook);
        let mut bytes = Vec::new();
        let mut chunks_seen = 0usize;
        let folder = self.folder();
        let res = self
            .client_request(&mut client, Op::Read, &folder, path, &[], |reply| {
                chunks_seen += 1;
                bytes.extend_from_slice(&reply.data);
                Ok(reply.done)
            })
            .await
            .map(|()| bytes);
        drop(client);
        (res, chunks_seen, task.await.unwrap())
    }

    async fn write(&self, path: &str, data: &[u8], cancel: CancelToken, hook: Option<StageHook>) -> (Result<()>, Result<()>) {
        let (mut client, server) = duplex_pair(64 * 1024);
        let task = self.spawn_server(server, cancel, hook);
        let folder = self.folder();
        let res = self.client_request(&mut client, Op::Write, &folder, path, data, |_| Ok(true)).await;
        drop(client);
        (res, task.await.unwrap())
    }
}

#[tokio::test]
async fn authorized_list_read_and_write_succeed_before_expiry() {
    let h = FolderHarness::new(1_000);
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
    h.issue(&[Action::Write], Some(10_000), false);

    h.clock.set(9_999);
    let (listed, srv) = h.list("", CancelToken::new(), None).await;
    assert!(srv.is_ok());
    let listed = listed.unwrap();
    assert_eq!(listed.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["docs", "empty.txt", "notes.txt"]);

    let (empty, _, srv) = h.read("empty.txt", CancelToken::new(), None).await;
    assert!(srv.is_ok());
    assert_eq!(empty.unwrap(), b"");

    let (read_big, chunks, srv) = h.read("docs/big.bin", CancelToken::new(), None).await;
    assert!(srv.is_ok());
    assert_eq!(chunks, 3);
    assert_eq!(read_big.unwrap(), big);

    let (written, srv) = h.write("sub/copied.bin", &big, CancelToken::new(), None).await;
    assert!(srv.is_ok());
    written.unwrap();
    assert_eq!(std::fs::read(h.share_dir.join("sub/copied.bin")).unwrap(), big);

    let (written_empty, srv) = h.write("empty_out.txt", b"", CancelToken::new(), None).await;
    assert!(srv.is_ok());
    written_empty.unwrap();
    assert_eq!(std::fs::read(h.share_dir.join("empty_out.txt")).unwrap(), b"");
}

#[tokio::test]
async fn list_refuses_data_release_when_grant_expires_or_is_revoked_before_reply() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Read], Some(5_000), false);

    let barrier = stage_barrier(Stage::BeforeListRelease);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "list".into(), folder, path: String::new(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    h.clock.set(5_000);
    let _ = barrier.release.send(());

    let err = client_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.msg.contains("no grant"), "{err:?}");
    assert!(task.await.unwrap().is_ok());

    let h = FolderHarness::new(1_000);
    let id = h.issue(&[Action::Read], Some(5_000), false);
    let barrier = stage_barrier(Stage::BeforeListRelease);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "list".into(), folder, path: String::new(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    h.revoke(&id);
    let _ = barrier.release.send(());

    let err = client_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.msg.contains("no grant"), "{err:?}");
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn read_refuses_data_release_when_grant_expires_before_first_chunk_or_empty_file() {
    for path in ["empty.txt", "notes.txt"] {
        let h = FolderHarness::new(1_000);
        h.issue(&[Action::Read], Some(5_000), false);
        let barrier = stage_barrier(Stage::BeforeReadRelease(0));
        let (mut client, server) = duplex_pair(64 * 1024);
        let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
        let folder = h.folder();
        let path_owned = path.to_owned();
        let client_task = tokio::spawn({
            let guest = Arc::clone(&h.guest_grants);
            let owner_key = h.owner_identity.public_key();
            async move {
                wire::send(&mut client.send, &FolderRequest { op: "read".into(), folder, path: path_owned, size: 0, data: Vec::new() }).await?;
                guest.present(owner_key, &mut client).await?;
                assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
                wire::expect::<FolderReply>(&mut client.recv).await
            }
        });

        barrier.reached.await.unwrap();
        h.clock.set(5_000);
        let _ = barrier.release.send(());

        let err = client_task.await.unwrap().unwrap_err();
        assert_eq!(err.code, Errc::Rejected);
        assert!(err.msg.contains("no grant"), "{err:?}");
        assert!(task.await.unwrap().is_ok());
    }
}

#[tokio::test]
async fn read_stops_releasing_chunks_when_grant_expires_or_revokes_between_chunks() {
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();

    let h = FolderHarness::new(1_000);
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
    h.issue(&[Action::Read], Some(5_000), false);

    let barrier = stage_barrier(Stage::BeforeReadRelease(1));
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "read".into(), folder, path: "docs/big.bin".into(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            let first = wire::expect::<FolderReply>(&mut client.recv).await?;
            assert_eq!(first.data.len(), CHUNK);
            assert!(!first.done);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    h.clock.set(5_000);
    let _ = barrier.release.send(());

    let err = client_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(task.await.unwrap().is_ok());

    let h = FolderHarness::new(1_000);
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
    let id = h.issue(&[Action::Read], Some(5_000), false);
    let barrier = stage_barrier(Stage::BeforeReadRelease(1));
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "read".into(), folder, path: "docs/big.bin".into(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            let first = wire::expect::<FolderReply>(&mut client.recv).await?;
            assert_eq!(first.data.len(), CHUNK);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    h.revoke(&id);
    let _ = barrier.release.send(());

    let err = client_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn revoking_root_grant_of_reshared_chain_stops_read_release() {
    let h = FolderHarness::new(1_000);
    let mid_identity = NodeIdentity::generate().unwrap();
    let mid_store = Arc::new(GrantStore::open(&h.outside_dir.join("mid_grants.db")).unwrap());
    let scope = Scope::new(Resource::Folder { path: h.folder() }, [Action::Read]).unwrap();
    let root_issued = h
        .owner_store
        .issue(&h.owner_identity, mid_identity.public_key(), GrantSpec { scopes: vec![scope], ttl_ms: 10_000, reshare: true, until_ms: Some(11_000) }, 1_000)
        .unwrap();
    mid_store.receive(&mid_identity.public_key(), &h.owner_identity.public_key(), &root_issued.token).unwrap();
    let reshared = mid_store
        .reshare(&mid_identity, &root_issued.id, h.guest_identity.public_key(), Narrowing { scopes: None, ttl_ms: 10_000, reshare: false }, 1_000)
        .unwrap();
    h.guest_grants.receive(mid_identity.public_key(), &reshared.token, h.owner_identity.public_key().as_bytes()).unwrap();

    let barrier = stage_barrier(Stage::BeforeReadRelease(0));
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "read".into(), folder, path: "notes.txt".into(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    h.revoke(&root_issued.id);
    let _ = barrier.release.send(());

    let err = client_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn write_refuses_commit_when_grant_expires_or_revokes_without_partial_mutation() {
    let h = FolderHarness::new(1_000);
    let payload: Vec<u8> = (0..700_000u32).map(|i| (i % 239) as u8).collect();
    h.issue(&[Action::Write], Some(5_000), false);

    let barrier = stage_barrier(Stage::BeforeWriteCommit);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let upload = payload.clone();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder, path: "notes.txt".into(), size: upload.len() as u64, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            for chunk in upload.chunks(CHUNK) {
                wire::send(&mut client.send, &FolderRequest { data: chunk.to_vec(), ..FolderRequest::default() }).await?;
            }
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    h.clock.set(5_000);
    let _ = barrier.release.send(());

    let err = client_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.msg.contains("no grant"), "{err:?}");
    assert!(task.await.unwrap().is_ok());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let h = FolderHarness::new(1_000);
    let id = h.issue(&[Action::Write], Some(5_000), false);
    let barrier = stage_barrier(Stage::BeforeWriteCommit);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder, path: "never_created/file.bin".into(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    h.revoke(&id);
    let _ = barrier.release.send(());

    let err = client_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(task.await.unwrap().is_ok());
    assert!(!h.share_dir.join("never_created").exists());
}

#[tokio::test]
async fn cancellation_aborts_list_and_read_before_data_release() {
    let h = FolderHarness::new(1_000);
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
    h.issue(&[Action::Read], Some(10_000), false);

    let cancel = CancelToken::new();
    let barrier = stage_barrier(Stage::BeforeListRelease);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, cancel.clone(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "list".into(), folder, path: String::new(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    cancel.cancel();
    let _ = barrier.release.send(());

    assert!(client_task.await.unwrap().is_err());
    assert_eq!(task.await.unwrap().unwrap_err().code, Errc::Cancelled);

    let cancel = CancelToken::new();
    let barrier = stage_barrier(Stage::BeforeReadRelease(1));
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, cancel.clone(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "read".into(), folder, path: "docs/big.bin".into(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            let first = wire::expect::<FolderReply>(&mut client.recv).await?;
            assert_eq!(first.data.len(), CHUNK);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    cancel.cancel();
    let _ = barrier.release.send(());

    assert!(client_task.await.unwrap().is_err());
    assert_eq!(task.await.unwrap().unwrap_err().code, Errc::Cancelled);
}

#[tokio::test]
async fn cancellation_and_abort_prevent_write_commit_without_partial_mutation() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);

    let cancel = CancelToken::new();
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, cancel.clone(), None);
    let folder = h.folder();
    wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder: folder.clone(), path: "notes.txt".into(), size: 1024, data: Vec::new() }).await.unwrap();
    h.guest_grants.present(h.owner_identity.public_key(), &mut client).await.unwrap();
    assert!(wire::expect::<FolderReply>(&mut client.recv).await.unwrap().ready);
    wire::send(&mut client.send, &FolderRequest { data: vec![b'x'; 256], ..FolderRequest::default() }).await.unwrap();
    cancel.cancel();
    assert_eq!(task.await.unwrap().unwrap_err().code, Errc::Cancelled);
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let (close_tx, closed) = watch::channel(None);
    let cancel = CancelToken { closed: Some(closed), ..CancelToken::new() };
    let barrier = stage_barrier(Stage::BeforeWriteCommit);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, cancel.clone(), Some(barrier.hook));
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder, path: "new_sub/out.txt".into(), size: 5, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::send(&mut client.send, &FolderRequest { data: b"hello".to_vec(), ..FolderRequest::default() }).await?;
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });
    barrier.reached.await.unwrap();
    close_tx.send_replace(Some("disconnected".into()));
    let _ = barrier.release.send(());
    assert!(client_task.await.unwrap().is_err());
    assert_eq!(task.await.unwrap().unwrap_err().code, Errc::Cancelled);
    assert!(!h.share_dir.join("new_sub").exists());

    let barrier = stage_barrier(Stage::BeforeWriteCommit);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder, path: "notes.txt".into(), size: 7, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::send(&mut client.send, &FolderRequest { data: b"changed".to_vec(), ..FolderRequest::default() }).await?;
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });
    barrier.reached.await.unwrap();
    task.abort();
    let _ = task.await;
    assert!(client_task.await.unwrap().is_err());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), None);
    let folder = h.folder();
    wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder, path: "notes.txt".into(), size: 100, data: Vec::new() }).await.unwrap();
    h.guest_grants.present(h.owner_identity.public_key(), &mut client).await.unwrap();
    assert!(wire::expect::<FolderReply>(&mut client.recv).await.unwrap().ready);
    wire::send(&mut client.send, &FolderRequest { data: b"part".to_vec(), ..FolderRequest::default() }).await.unwrap();
    drop(client.send);
    let reply = wire::expect::<FolderReply>(&mut client.recv).await;
    assert!(matches!(reply, Err(e) if e.code == Errc::Rejected));
    assert!(task.await.unwrap().is_ok());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

#[cfg(unix)]
#[tokio::test]
async fn write_rejects_symlink_introduced_before_commit_without_mutating_target() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);
    let barrier = stage_barrier(Stage::BeforeWriteCommit);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder, path: "late_link.txt".into(), size: 7, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::send(&mut client.send, &FolderRequest { data: b"changed".to_vec(), ..FolderRequest::default() }).await?;
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    std::os::unix::fs::symlink(h.outside_dir.join("secret.txt"), h.share_dir.join("late_link.txt")).unwrap();
    let _ = barrier.release.send(());

    let err = client_task.await.unwrap().unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(task.await.unwrap().is_ok());
    assert_eq!(std::fs::read(h.outside_dir.join("secret.txt")).unwrap(), b"outside");
}

#[tokio::test]
async fn node_open_with_clock_respects_injected_clock_for_grants_and_shared_folders() {
    let dir = tempfile::tempdir().unwrap();
    let clock = ManualClock::new(1_000);
    let owner_id = NodeIdentity::generate().unwrap();
    let guest_id = NodeIdentity::generate().unwrap();

    let open_node = |sub: &str, id: &NodeIdentity| {
        let root = dir.path().join(sub);
        let store = Store::new(root.join("sessions"), JournalOptions::default()).unwrap();
        let lib = Arc::new(Library::new(store, NodeKey(id.public_key().0), Arc::new(Refuse)));
        let grants = Arc::new(GrantStore::open(&root.join("grants.db")).unwrap());
        let cfg = NodeConfig::new(root.join("node"), sub, "0.4.2");
        Node::open_with_clock(cfg, id, KeySource::Keychain, lib, grants, clock.clock()).unwrap()
    };

    let owner = open_node("owner", &owner_id);
    let guest = open_node("guest", &guest_id);
    let share = dir.path().join("shared");
    std::fs::create_dir_all(&share).unwrap();
    let folder = omgui_util::fs::canonicalize(&share).unwrap().to_str().unwrap().to_owned();
    let scope = Scope::new(Resource::Folder { path: folder.clone() }, [Action::Read]).unwrap();

    let id = owner.issue_grant(&guest.key().to_string(), vec![scope], Some(5_000), false).await.unwrap();
    let issued = owner.grant_store().issued().unwrap();
    assert_eq!(issued[0].created_ms, 1_000);
    let raw_token = owner.grant_store().renew(&owner_id, &id, &guest.key(), 1_000).unwrap().token;
    guest.grant_store().receive(&guest.key(), &owner.key(), &raw_token).unwrap();

    clock.set(4_999);
    assert_eq!(guest.shared_folders(), [SharedFolder { peer: owner.key(), path: folder, can_write: false }]);

    clock.advance(1);
    assert!(guest.shared_folders().is_empty());

    clock.advance(500);
    owner.revoke_grant(&id).await.unwrap();
    assert_eq!(owner.grant_store().issued().unwrap()[0].revoked_ms, Some(5_500));
}
