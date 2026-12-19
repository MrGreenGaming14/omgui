use super::*;
use crate::auth::{Clock, Refuse};
use crate::node::{Node, NodeConfig};
use omgui_bus::{JournalOptions, Store};
use omgui_bus_api::NodeKey;
use omgui_session::library::Library;
#[cfg(any(target_os = "linux", windows))]
use omgui_trust::Narrowing;
use omgui_trust::{GrantId, GrantSpec, GrantStore, KeySource, NodeIdentity, Resource, Scope};
use std::path::PathBuf;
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

#[cfg(any(target_os = "linux", windows))]
struct StageBarrier {
    reached: tokio::sync::oneshot::Receiver<()>,
    release: tokio::sync::oneshot::Sender<()>,
    hook: StageHook,
}

#[cfg(any(target_os = "linux", windows))]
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
    #[cfg(any(target_os = "linux", windows))]
    outside_dir: PathBuf,
}

impl FolderHarness {
    fn new(initial_ms: i64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = omgui_exec::paths::canonicalize(dir.path()).unwrap();
        let share_dir = base.join("share");
        std::fs::create_dir_all(share_dir.join("docs")).unwrap();
        #[cfg(any(target_os = "linux", windows))]
        let outside_dir = {
            let outside_dir = base.join("outside");
            std::fs::create_dir_all(&outside_dir).unwrap();
            std::fs::write(outside_dir.join("secret.txt"), b"outside").unwrap();
            outside_dir
        };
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
            #[cfg(any(target_os = "linux", windows))]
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

    #[cfg(any(target_os = "linux", windows))]
    fn revoke(&self, id: &GrantId) {
        self.owner_store.revoke(&self.owner_identity.public_key(), id, self.clock.now()).unwrap();
    }

    fn spawn_server(&self, server_stream: Stream, cancel: CancelToken, hook: Option<StageHook>) -> tokio::task::JoinHandle<Result<()>> {
        let hooks = Hooks { on_stage: hook, ..Hooks::default() };
        self.spawn_server_with(self.guest_identity.public_key(), server_stream, cancel, hooks)
    }

    fn spawn_server_with(&self, peer: NodeId, mut server_stream: Stream, cancel: CancelToken, hooks: Hooks) -> tokio::task::JoinHandle<Result<()>> {
        let grants = Arc::clone(&self.owner_grants);
        tokio::spawn(async move { serve_inner(&grants, peer, &mut server_stream, cancel, hooks).await })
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
                Ok(reply.done)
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

#[cfg(any(target_os = "linux", windows))]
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

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn list_refuses_data_release_when_grant_expires_or_is_revoked_before_reply() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Read], Some(5_000), false);

    let barrier = stage_barrier(Stage::ListRelease);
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
    assert!(err.message.contains("no grant"), "{err:?}");
    assert!(task.await.unwrap().is_ok());

    let h = FolderHarness::new(1_000);
    let id = h.issue(&[Action::Read], Some(5_000), false);
    let barrier = stage_barrier(Stage::ListRelease);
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
    assert!(err.message.contains("no grant"), "{err:?}");
    assert!(task.await.unwrap().is_ok());
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn read_refuses_data_release_when_grant_expires_before_first_chunk_or_empty_file() {
    for path in ["empty.txt", "notes.txt"] {
        let h = FolderHarness::new(1_000);
        h.issue(&[Action::Read], Some(5_000), false);
        let barrier = stage_barrier(Stage::ReadRelease(0));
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
        assert!(err.message.contains("no grant"), "{err:?}");
        assert!(task.await.unwrap().is_ok());
    }
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn read_stops_releasing_chunks_when_grant_expires_or_revokes_between_chunks() {
    let big: Vec<u8> = (0..1_300_000u32).map(|i| (i % 251) as u8).collect();

    let h = FolderHarness::new(1_000);
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
    h.issue(&[Action::Read], Some(5_000), false);

    let barrier = stage_barrier(Stage::ReadRelease(1));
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
    let barrier = stage_barrier(Stage::ReadRelease(1));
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

#[cfg(any(target_os = "linux", windows))]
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

    let barrier = stage_barrier(Stage::ReadRelease(0));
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

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_reports_busy_when_commit_admission_is_exhausted_after_upload() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);
    let peer = h.guest_identity.public_key();
    let blocking_jobs = PeerQuota::new(1, 1, "blocking work");
    let barrier = stage_barrier(Stage::WriteCommit);
    let hooks = Hooks { blocking_jobs: Arc::clone(&blocking_jobs), on_stage: Some(barrier.hook), ..Hooks::default() };
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server_with(peer, server, CancelToken::new(), hooks);
    let folder = h.folder();
    let (result, _permit) = tokio::join!(
        h.client_request(&mut client, Op::Write, &folder, "notes.txt", b"updated", |_| Ok(true)),
        async {
            tokio::time::timeout(std::time::Duration::from_secs(5), barrier.reached).await.unwrap().unwrap();
            let permit = blocking_jobs.try_reserve(peer, 1).unwrap();
            barrier.release.send(()).unwrap();
            permit
        },
    );
    let err = result.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("blocking work"), "{err:?}");
    assert!(task.await.unwrap().is_ok());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_refuses_commit_when_grant_expires_or_revokes_without_partial_mutation() {
    let h = FolderHarness::new(1_000);
    let payload: Vec<u8> = (0..700_000u32).map(|i| (i % 239) as u8).collect();
    h.issue(&[Action::Write], Some(5_000), false);

    let barrier = stage_barrier(Stage::WriteCommit);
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
    assert!(err.message.contains("no grant"), "{err:?}");
    assert!(task.await.unwrap().is_ok());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");

    let h = FolderHarness::new(1_000);
    let id = h.issue(&[Action::Write], Some(5_000), false);
    let barrier = stage_barrier(Stage::WriteCommit);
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

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn cancellation_aborts_list_and_read_before_data_release() {
    let h = FolderHarness::new(1_000);
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(h.share_dir.join("docs/big.bin"), &big).unwrap();
    h.issue(&[Action::Read], Some(10_000), false);

    let cancel = CancelToken::new();
    let barrier = stage_barrier(Stage::ListRelease);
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
    let barrier = stage_barrier(Stage::ReadRelease(1));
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

#[cfg(any(target_os = "linux", windows))]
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
    let barrier = stage_barrier(Stage::WriteCommit);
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

    let barrier = stage_barrier(Stage::WriteCommit);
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

#[cfg(target_os = "linux")]
#[tokio::test]
async fn write_rejects_symlink_introduced_before_commit_without_mutating_target() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);
    let barrier = stage_barrier(Stage::WriteCommit);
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

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn write_stays_anchored_to_retained_root_when_folder_is_renamed_before_commit() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);
    let barrier = stage_barrier(Stage::WriteCommit);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server(server, CancelToken::new(), Some(barrier.hook));
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder, path: "anchored.txt".into(), size: 7, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::send(&mut client.send, &FolderRequest { data: b"changed".to_vec(), ..FolderRequest::default() }).await?;
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    barrier.reached.await.unwrap();
    let moved = h.share_dir.parent().unwrap().join("share_moved");
    std::fs::rename(&h.share_dir, &moved).unwrap();
    #[cfg(target_os = "linux")]
    std::os::unix::fs::symlink(&h.outside_dir, &h.share_dir).unwrap();
    #[cfg(windows)]
    std::fs::create_dir(&h.share_dir).unwrap();
    let _ = barrier.release.send(());

    assert!(client_task.await.unwrap().unwrap().done);
    assert!(task.await.unwrap().is_ok());
    assert_eq!(std::fs::read(moved.join("anchored.txt")).unwrap(), b"changed");
    assert!(!h.outside_dir.join("anchored.txt").exists());
    #[cfg(windows)]
    assert!(!h.share_dir.join("anchored.txt").exists());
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
    let folder = omgui_exec::paths::canonicalize(&share).unwrap().to_str().unwrap().to_owned();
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

#[cfg(any(target_os = "linux", windows))]
fn blocking_barrier(target: BlockingStage) -> (tokio::sync::oneshot::Receiver<()>, std::sync::mpsc::Sender<()>, tokio::sync::oneshot::Receiver<()>, BlockingHook) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let state = Arc::new(Mutex::new(Some((entered_tx, release_rx, done_tx))));
    struct NotifyDone(Option<tokio::sync::oneshot::Sender<()>>);
    impl Drop for NotifyDone {
        fn drop(&mut self) {
            if let Some(tx) = self.0.take() {
                let _ = tx.send(());
            }
        }
    }
    let hook: BlockingHook = Arc::new(move |stage| {
        if stage != target {
            return;
        }
        let Some((entered_tx, release_rx, done_tx)) = state.lock().unwrap().take() else { return };
        let _done = NotifyDone(Some(done_tx));
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });
    (entered_rx, release_tx, done_rx, hook)
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn folder_list_enforces_frame_entry_and_byte_caps() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Read], Some(10_000), false);
    let sub = h.share_dir.join("many");
    std::fs::create_dir_all(&sub).unwrap();
    for i in 0..12 {
        std::fs::write(sub.join(format!("entry_{i:02}_with_a_longer_name.txt")), b"x").unwrap();
    }

    let budget = PeerQuota::new(1024 * 1024, 2 * 1024 * 1024, "transfer memory");
    let mut limits = ResourceLimits {
        max_folder_list_frame_bytes: 128,
        ..ResourceLimits::default()
    };
    let hooks = Hooks::with_budget(limits.clone(), Arc::clone(&budget));
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server_with(h.guest_identity.public_key(), server, CancelToken::new(), hooks);
    let folder = h.folder();
    let err = h.client_request(&mut client, Op::List, &folder, "many", &[], |_| panic!("partial listing")).await.unwrap_err();
    assert!(err.message.contains("frame budget"), "{err:?}");
    drop(client);
    assert!(task.await.unwrap().is_ok());
    assert_eq!(budget.used(), (0, 0));

    limits.max_folder_list_frame_bytes = 1024;
    limits.max_folder_list_entries = 5;
    let hooks = Hooks::with_budget(limits.clone(), Arc::clone(&budget));
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server_with(h.guest_identity.public_key(), server, CancelToken::new(), hooks);
    let err = h.client_request(&mut client, Op::List, &folder, "many", &[], |_| Ok(true)).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("entries"), "{err:?}");
    drop(client);
    assert!(task.await.unwrap().is_ok());
    assert_eq!(budget.used(), (0, 0));

    limits.max_folder_list_entries = 100;
    limits.max_folder_list_bytes = 256;
    let hooks = Hooks::with_budget(limits, Arc::clone(&budget));
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server_with(h.guest_identity.public_key(), server, CancelToken::new(), hooks);
    let err = h.client_request(&mut client, Op::List, &folder, "many", &[], |_| Ok(true)).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("size limit"), "{err:?}");
    drop(client);
    assert!(task.await.unwrap().is_ok());
    assert_eq!(budget.used(), (0, 0));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn per_peer_memory_limit_isolates_unrelated_peers_and_reclaims_on_completion() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);
    let payload_a = vec![b'a'; 1024];
    std::fs::write(h.share_dir.join("a.bin"), &payload_a).unwrap();

    let guest_b_id = NodeIdentity::generate().unwrap();
    let guest_b_store = Arc::new(GrantStore::open(&h.outside_dir.join("guest_b.db")).unwrap());
    let guest_b_grants = Arc::new(GrantService::with_clock(guest_b_store, guest_b_id.clone(), 60_000, h.clock.clock()));
    let scope = Scope::new(Resource::Folder { path: h.folder() }, [Action::Read]).unwrap();
    let issued_b = h
        .owner_store
        .issue(&h.owner_identity, guest_b_id.public_key(), GrantSpec { scopes: vec![scope], ttl_ms: 9_000, reshare: false, until_ms: Some(10_000) }, 1_000)
        .unwrap();
    guest_b_grants.receive(h.owner_identity.public_key(), &issued_b.token, &[]).unwrap();
    let payload_b = vec![b'b'; 512];
    std::fs::write(h.share_dir.join("b.bin"), &payload_b).unwrap();

    let limits = ResourceLimits {
        max_transfer_bytes_per_peer: 1024,
        max_transfer_bytes_global: 1536,
        ..ResourceLimits::default()
    };
    let budget = PeerQuota::new(limits.max_transfer_bytes_per_peer, limits.max_transfer_bytes_global, "transfer memory");

    let barrier = stage_barrier(Stage::ReadRelease(0));
    let mut hooks_a = Hooks::with_budget(limits.clone(), Arc::clone(&budget));
    hooks_a.on_stage = Some(barrier.hook);
    let (mut client_a1, server_a1) = duplex_pair(64 * 1024);
    let task_a1 = h.spawn_server_with(h.guest_identity.public_key(), server_a1, CancelToken::new(), hooks_a);
    let folder = h.folder();
    let client_a1_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        let folder = folder.clone();
        async move {
            wire::send(&mut client_a1.send, &FolderRequest { op: "read".into(), folder, path: "a.bin".into(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client_a1).await?;
            assert!(wire::expect::<FolderReply>(&mut client_a1.recv).await?.ready);
            let reply = wire::expect::<FolderReply>(&mut client_a1.recv).await?;
            Ok::<_, Error>(reply.data)
        }
    });

    barrier.reached.await.unwrap();
    assert_eq!(budget.peer_used(&h.guest_identity.public_key()), 1024);

    let (mut client_a2, server_a2) = duplex_pair(64 * 1024);
    let task_a2 = h.spawn_server_with(h.guest_identity.public_key(), server_a2, CancelToken::new(), Hooks::with_budget(limits.clone(), Arc::clone(&budget)));
    let err = h.client_request(&mut client_a2, Op::Write, &folder, "blocked.bin", &[b'x'; 512], |_| Ok(true)).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("peer"), "{err:?}");
    drop(client_a2);
    assert!(task_a2.await.unwrap().is_ok());

    let (mut client_b, server_b) = duplex_pair(64 * 1024);
    let task_b = h.spawn_server_with(guest_b_id.public_key(), server_b, CancelToken::new(), Hooks::with_budget(limits.clone(), Arc::clone(&budget)));
    wire::send(&mut client_b.send, &FolderRequest { op: "read".into(), folder: folder.clone(), path: "b.bin".into(), size: 0, data: Vec::new() }).await.unwrap();
    guest_b_grants.present(h.owner_identity.public_key(), &mut client_b).await.unwrap();
    assert!(wire::expect::<FolderReply>(&mut client_b.recv).await.unwrap().ready);
    let got_b = wire::expect::<FolderReply>(&mut client_b.recv).await.unwrap();
    assert_eq!(got_b.data, payload_b);
    drop(client_b);
    assert!(task_b.await.unwrap().is_ok());

    let _ = barrier.release.send(());
    assert_eq!(client_a1_task.await.unwrap().unwrap(), payload_a);
    assert!(task_a1.await.unwrap().is_ok());
    assert_eq!(budget.used(), (0, 0));

    let (mut client_a3, server_a3) = duplex_pair(64 * 1024);
    let task_a3 = h.spawn_server_with(h.guest_identity.public_key(), server_a3, CancelToken::new(), Hooks::with_budget(limits, Arc::clone(&budget)));
    h.client_request(&mut client_a3, Op::Write, &folder, "ok.bin", &[b'z'; 512], |_| Ok(true)).await.unwrap();
    drop(client_a3);
    assert!(task_a3.await.unwrap().is_ok());
    assert_eq!(budget.used(), (0, 0));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn detached_blocking_work_retains_owned_memory_reservation_until_finish() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);
    std::fs::write(h.share_dir.join("detached.bin"), vec![b'd'; 1024]).unwrap();

    let limits = ResourceLimits {
        max_transfer_bytes_per_peer: 1024,
        max_transfer_bytes_global: 2048,
        ..ResourceLimits::default()
    };
    let budget = PeerQuota::new(limits.max_transfer_bytes_per_peer, limits.max_transfer_bytes_global, "transfer memory");

    let (entered, release, done, blocking_hook) = blocking_barrier(BlockingStage::Read);
    let mut hooks = Hooks::with_budget(limits.clone(), Arc::clone(&budget));
    hooks.on_blocking = Some(blocking_hook);

    let cancel = CancelToken::new();
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server_with(h.guest_identity.public_key(), server, cancel.clone(), hooks);
    let folder = h.folder();
    let client_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        let folder = folder.clone();
        async move {
            wire::send(&mut client.send, &FolderRequest { op: "read".into(), folder, path: "detached.bin".into(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client).await?;
            assert!(wire::expect::<FolderReply>(&mut client.recv).await?.ready);
            wire::expect::<FolderReply>(&mut client.recv).await
        }
    });

    entered.await.unwrap();
    cancel.cancel();
    assert_eq!(task.await.unwrap().unwrap_err().code, Errc::Cancelled);
    assert!(client_task.await.unwrap().is_err());

    assert_eq!(budget.peer_used(&h.guest_identity.public_key()), 1024);
    let (mut client2, server2) = duplex_pair(64 * 1024);
    let task2 = h.spawn_server_with(h.guest_identity.public_key(), server2, CancelToken::new(), Hooks::with_budget(limits.clone(), Arc::clone(&budget)));
    let err = h.client_request(&mut client2, Op::Write, &folder, "over.bin", &[b'x'; 128], |_| Ok(true)).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("peer"), "{err:?}");
    drop(client2);
    assert!(task2.await.unwrap().is_ok());

    let _ = release.send(());
    done.await.unwrap();
    for _ in 0..200 {
        if budget.used() == (0, 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(budget.used(), (0, 0));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn idle_deadlines_timeout_stalls_but_allow_active_slow_progress() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);
    let folder = h.folder();

    let mut limits = ResourceLimits {
        handshake_idle_timeout: Duration::from_millis(60),
        io_idle_timeout: Duration::from_millis(60),
        ..ResourceLimits::default()
    };
    let budget = PeerQuota::new(4 * 1024 * 1024, 8 * 1024 * 1024, "transfer memory");

    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server_with(h.guest_identity.public_key(), server, CancelToken::new(), Hooks::with_budget(limits.clone(), Arc::clone(&budget)));
    wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder: folder.clone(), path: "stalled.bin".into(), size: 1024, data: Vec::new() }).await.unwrap();
    h.guest_grants.present(h.owner_identity.public_key(), &mut client).await.unwrap();
    assert!(wire::expect::<FolderReply>(&mut client.recv).await.unwrap().ready);
    wire::send(&mut client.send, &FolderRequest { data: vec![b's'; 256], ..FolderRequest::default() }).await.unwrap();
    let srv_err = task.await.unwrap().unwrap_err();
    assert_eq!(srv_err.code, Errc::Timeout);
    drop(client);
    assert_eq!(budget.used(), (0, 0));
    assert!(!h.share_dir.join("stalled.bin").exists());

    limits.io_idle_timeout = Duration::from_millis(120);
    let (mut client, server) = duplex_pair(64 * 1024);
    let task = h.spawn_server_with(h.guest_identity.public_key(), server, CancelToken::new(), Hooks::with_budget(limits, Arc::clone(&budget)));
    wire::send(&mut client.send, &FolderRequest { op: "write".into(), folder, path: "paced.bin".into(), size: 400, data: Vec::new() }).await.unwrap();
    h.guest_grants.present(h.owner_identity.public_key(), &mut client).await.unwrap();
    assert!(wire::expect::<FolderReply>(&mut client.recv).await.unwrap().ready);
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(45)).await;
        wire::send(&mut client.send, &FolderRequest { data: vec![b'p'; 100], ..FolderRequest::default() }).await.unwrap();
    }
    assert!(wire::expect::<FolderReply>(&mut client.recv).await.unwrap().done);
    drop(client);
    assert!(task.await.unwrap().is_ok());
    assert_eq!(std::fs::read(h.share_dir.join("paced.bin")).unwrap(), vec![b'p'; 400]);
    assert_eq!(budget.used(), (0, 0));
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn detached_blocking_jobs_are_bounded_per_peer_without_starving_unrelated_peers() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Read], Some(10_000), false);

    let guest_b_id = NodeIdentity::generate().unwrap();
    let guest_b_store = Arc::new(GrantStore::open(&h.outside_dir.join("guest_b_jobs.db")).unwrap());
    let guest_b_grants = Arc::new(GrantService::with_clock(guest_b_store, guest_b_id.clone(), 60_000, h.clock.clock()));
    let scope = Scope::new(Resource::Folder { path: h.folder() }, [Action::Read]).unwrap();
    let issued_b = h
        .owner_store
        .issue(&h.owner_identity, guest_b_id.public_key(), GrantSpec { scopes: vec![scope], ttl_ms: 9_000, reshare: false, until_ms: Some(10_000) }, 1_000)
        .unwrap();
    guest_b_grants.receive(h.owner_identity.public_key(), &issued_b.token, &[]).unwrap();

    let limits = ResourceLimits::default();
    let transfer_memory = PeerQuota::new(1024 * 1024, 2 * 1024 * 1024, "transfer memory");
    let blocking_jobs = PeerQuota::new(1, 2, "blocking work");

    let (entered, release, done, blocking_hook) = blocking_barrier(BlockingStage::Read);
    let mut hooks_a = Hooks::with_budgets(limits.clone(), Arc::clone(&transfer_memory), Arc::clone(&blocking_jobs));
    hooks_a.on_blocking = Some(blocking_hook);

    let cancel = CancelToken::new();
    let (mut client_a1, server_a1) = duplex_pair(64 * 1024);
    let task_a1 = h.spawn_server_with(h.guest_identity.public_key(), server_a1, cancel.clone(), hooks_a);
    let folder = h.folder();
    let client_a1_task = tokio::spawn({
        let guest = Arc::clone(&h.guest_grants);
        let owner_key = h.owner_identity.public_key();
        let folder = folder.clone();
        async move {
            wire::send(&mut client_a1.send, &FolderRequest { op: "read".into(), folder, path: "empty.txt".into(), size: 0, data: Vec::new() }).await?;
            guest.present(owner_key, &mut client_a1).await?;
            assert!(wire::expect::<FolderReply>(&mut client_a1.recv).await?.ready);
            wire::expect::<FolderReply>(&mut client_a1.recv).await
        }
    });

    entered.await.unwrap();
    cancel.cancel();
    assert_eq!(task_a1.await.unwrap().unwrap_err().code, Errc::Cancelled);
    assert!(client_a1_task.await.unwrap().is_err());

    assert_eq!(blocking_jobs.peer_used(&h.guest_identity.public_key()), 1);
    let (mut client_a2, server_a2) = duplex_pair(64 * 1024);
    let hooks_a2 = Hooks::with_budgets(limits.clone(), Arc::clone(&transfer_memory), Arc::clone(&blocking_jobs));
    let task_a2 = h.spawn_server_with(h.guest_identity.public_key(), server_a2, CancelToken::new(), hooks_a2);
    let err = h.client_request(&mut client_a2, Op::Read, &folder, "empty.txt", &[], |_| Ok(true)).await.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("blocking work"), "{err:?}");
    drop(client_a2);
    assert!(task_a2.await.unwrap().is_ok());

    let (mut client_b, server_b) = duplex_pair(64 * 1024);
    let hooks_b = Hooks::with_budgets(limits, Arc::clone(&transfer_memory), Arc::clone(&blocking_jobs));
    let task_b = h.spawn_server_with(guest_b_id.public_key(), server_b, CancelToken::new(), hooks_b);
    wire::send(&mut client_b.send, &FolderRequest { op: "read".into(), folder, path: "notes.txt".into(), size: 0, data: Vec::new() }).await.unwrap();
    guest_b_grants.present(h.owner_identity.public_key(), &mut client_b).await.unwrap();
    assert!(wire::expect::<FolderReply>(&mut client_b.recv).await.unwrap().ready);
    assert_eq!(wire::expect::<FolderReply>(&mut client_b.recv).await.unwrap().data, b"original");
    drop(client_b);
    assert!(task_b.await.unwrap().is_ok());

    let _ = release.send(());
    done.await.unwrap();
    for _ in 0..200 {
        if blocking_jobs.used() == (0, 0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(blocking_jobs.used(), (0, 0));
}

#[cfg(not(any(target_os = "linux", windows)))]
#[tokio::test]
async fn unsupported_platform_folder_requests_fail_closed_without_mutating_files() {
    let h = FolderHarness::new(1_000);
    h.issue(&[Action::Write], Some(10_000), false);

    let (listed, srv) = h.list("", CancelToken::new(), None).await;
    assert!(srv.is_ok());
    let err = listed.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("only supported on Linux and Windows"), "{err:?}");

    let (read, _, srv) = h.read("notes.txt", CancelToken::new(), None).await;
    assert!(srv.is_ok());
    let err = read.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("only supported on Linux and Windows"), "{err:?}");

    let (written, srv) = h.write("blocked.txt", b"denied", CancelToken::new(), None).await;
    assert!(srv.is_ok());
    let err = written.unwrap_err();
    assert_eq!(err.code, Errc::Rejected);
    assert!(err.message.contains("only supported on Linux and Windows"), "{err:?}");
    assert!(!h.share_dir.join("blocked.txt").exists());
    assert_eq!(std::fs::read(h.share_dir.join("notes.txt")).unwrap(), b"original");
}

#[cfg(any(target_os = "linux", windows))]
impl Hooks {
    fn with_budget(limits: ResourceLimits, transfer_memory: Arc<PeerQuota>) -> Self {
        let blocking_jobs = PeerQuota::new(
            limits.max_blocking_jobs_per_peer,
            limits.max_blocking_jobs_global,
            "blocking work",
        );
        Self::with_budgets(limits, transfer_memory, blocking_jobs)
    }
}
