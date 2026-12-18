use super::{PeerQuota, QuotaReservation, ResourceLimits};
use crate::auth::{GrantAccess, GrantService};
use crate::node::Node;
use crate::transport::{Connection, SendHalf, Stream};
use crate::wire::{self, Envelope, FolderReply, FolderRequest, WireEntry};
use crate::{NodeId, protocol};
use omgui_trust::{Action, Request, VerifiedGrant};
use omgui_util_api::error::{Errc, Error, Result};
use prost::Message;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::watch;

const MAX_FILE: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 512 * 1024;
const LIST_ENTRY_OVERHEAD: usize = 64;

mod fs;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderEntry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedFolder {
    pub peer: NodeId,
    pub path: String,
    pub can_write: bool,
}

omgui_util::str_enum! { Op { List => "list", Read => "read", Write => "write" } }

#[derive(Clone, Default)]
pub(crate) struct CancelToken {
    flag: Arc<AtomicBool>,
    tx: Arc<watch::Sender<bool>>,
    closed: Option<watch::Receiver<Option<String>>>,
}

impl CancelToken {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(false);
        Self { flag: Arc::new(AtomicBool::new(false)), tx: Arc::new(tx), closed: None }
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
        self.tx.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire) || self.closed.as_ref().is_some_and(|rx| rx.borrow().is_some())
    }

    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut rx = self.tx.subscribe();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }
}

#[derive(Clone)]
struct GuardedCancel {
    external: CancelToken,
    dropped: CancelToken,
}

impl GuardedCancel {
    fn is_cancelled(&self) -> bool { self.external.is_cancelled() || self.dropped.is_cancelled() }

    async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        tokio::select! {
            _ = self.external.cancelled() => {}
            _ = self.dropped.cancelled() => {}
        }
    }
}

struct DropCancelGuard(Option<CancelToken>);

impl DropCancelGuard {
    fn disarm(&mut self) { self.0 = None; }
}

impl Drop for DropCancelGuard {
    fn drop(&mut self) {
        if let Some(token) = self.0.take() {
            token.cancel();
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    ListRelease,
    ReadRelease(usize),
    WriteCommit,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockingStage {
    List,
    Read,
    Write,
}

#[cfg(test)]
pub(super) type StageHook = Arc<dyn Fn(Stage) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

#[cfg(test)]
pub(super) type BlockingHook = Arc<dyn Fn(BlockingStage) + Send + Sync>;

#[derive(Clone)]
struct Hooks {
    limits: ResourceLimits,
    transfer_memory: Arc<PeerQuota>,
    blocking_jobs: Arc<PeerQuota>,
    #[cfg(test)]
    on_stage: Option<StageHook>,
    #[cfg(test)]
    on_blocking: Option<BlockingHook>,
}

impl Default for Hooks {
    fn default() -> Self {
        let limits = ResourceLimits::default();
        let transfer_memory = PeerQuota::new(
            limits.max_transfer_bytes_per_peer,
            limits.max_transfer_bytes_global,
            "transfer memory",
        );
        let blocking_jobs = PeerQuota::new(
            limits.max_blocking_jobs_per_peer,
            limits.max_blocking_jobs_global,
            "blocking work",
        );
        Self {
            limits,
            transfer_memory,
            blocking_jobs,
            #[cfg(test)]
            on_stage: None,
            #[cfg(test)]
            on_blocking: None,
        }
    }
}

impl Hooks {
    #[cfg(all(test, any(target_os = "linux", windows)))]
    fn with_budget(limits: ResourceLimits, transfer_memory: Arc<PeerQuota>) -> Self {
        let blocking_jobs = PeerQuota::new(
            limits.max_blocking_jobs_per_peer,
            limits.max_blocking_jobs_global,
            "blocking work",
        );
        Self::with_budgets(limits, transfer_memory, blocking_jobs)
    }

    fn with_budgets(limits: ResourceLimits, transfer_memory: Arc<PeerQuota>, blocking_jobs: Arc<PeerQuota>) -> Self {
        Self {
            limits,
            transfer_memory,
            blocking_jobs,
            #[cfg(test)]
            on_stage: None,
            #[cfg(test)]
            on_blocking: None,
        }
    }

    async fn hit_list(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.on_stage {
            hook(Stage::ListRelease).await;
        }
    }

    async fn hit_read(&self, chunk: usize) {
        let _ = chunk;
        #[cfg(test)]
        if let Some(hook) = &self.on_stage {
            hook(Stage::ReadRelease(chunk)).await;
        }
    }

    async fn hit_write(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.on_stage {
            hook(Stage::WriteCommit).await;
        }
    }

    fn hit_blocking(&self, stage: BlockingStage) {
        let _ = stage;
        #[cfg(test)]
        if let Some(hook) = &self.on_blocking {
            hook(stage);
        }
    }
}

#[cfg(not(test))]
#[derive(Clone, Copy)]
enum BlockingStage {
    List,
    Read,
    Write,
}

enum OpOutcome<T> {
    Ok(T),
    Denied(String),
    Cancelled,
}

impl<T> From<std::result::Result<T, String>> for OpOutcome<T> {
    fn from(result: std::result::Result<T, String>) -> Self {
        match result {
            Ok(value) => Self::Ok(value),
            Err(error) => Self::Denied(error),
        }
    }
}

struct ResolvedTarget {
    anchored: fs::Root,
    relative: fs::RelativePath,
    root: String,
}

struct ReservedBytes {
    data: Vec<u8>,
    _reservation: QuotaReservation,
}

struct WriteReservation {
    size: usize,
    reservation: QuotaReservation,
}

#[derive(Clone)]
struct FolderAuth {
    access: Arc<GrantAccess>,
    grants: Arc<Vec<VerifiedGrant>>,
    action: Action,
    folder: String,
    path: String,
}

impl FolderAuth {
    fn write(&self) -> bool { self.action == Action::Write }

    fn allows_path(&self, path: &str, now: i64) -> bool {
        self.access.allows_grants(&self.grants, &Request::folder(self.action, path), now)
    }

    fn check_effective(&self, root: &str) -> std::result::Result<(), String> {
        let now = self.access.now_ms();
        let verb = if self.write() { "write to" } else { "read" };
        if !self.allows_path(&self.folder, now) {
            return Err(format!("no grant lets this node {verb} {}", self.folder));
        }
        if !self.allows_path(root, now) {
            return Err(format!("{} leads outside the shared folder", self.folder));
        }
        Ok(())
    }

    fn check_resolve(&self, op: Op) -> std::result::Result<ResolvedTarget, String> {
        let now = self.access.now_ms();
        let covered = |path: &str| self.allows_path(path, now);
        resolve(&covered, op, &self.folder, &self.path)
    }
}

fn too_big(verb: &str) -> String { format!("files over {} MiB can't be {verb} over the peer link", MAX_FILE >> 20) }

fn cancelled_err() -> Error { omgui_util::error::err(Errc::Cancelled, "folder request cancelled") }

fn reply(error: String) -> FolderReply { FolderReply::ack(Some(error)) }

fn done_reply(entries: Vec<WireEntry>, data: Vec<u8>) -> FolderReply {
    FolderReply { entries, data, done: true, ..FolderReply::default() }
}

async fn run_cancellable<T>(cancel: &GuardedCancel, fut: impl Future<Output = Result<T>>) -> Result<T> {
    if cancel.is_cancelled() {
        return Err(cancelled_err());
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(cancelled_err()),
        res = fut => res,
    }
}

async fn run_blocking<T: Send + 'static>(
    cancel: &GuardedCancel,
    peer: NodeId,
    blocking_jobs: &Arc<PeerQuota>,
    work: impl FnOnce() -> OpOutcome<T> + Send + 'static,
) -> Result<OpOutcome<T>> {
    if cancel.is_cancelled() {
        return Err(cancelled_err());
    }
    let job_permit = blocking_jobs.try_reserve(peer, 1)?;
    struct AbortQueued(tokio::task::AbortHandle);
    impl Drop for AbortQueued {
        fn drop(&mut self) { self.0.abort(); }
    }

    let fut = async {
        let task = tokio::task::spawn_blocking(move || {
            let _job_permit = job_permit;
            work()
        });
        let _abort = AbortQueued(task.abort_handle());
        task.await.map_err(omgui_util::error::join_error)
    };
    run_cancellable(cancel, fut).await
}

async fn send_reply(cancel: &GuardedCancel, tx: &mut SendHalf, msg: &FolderReply, limit: Duration) -> Result<()> {
    run_cancellable(cancel, wire::send_idle(tx, msg, limit)).await
}

async fn send_data(cancel: &GuardedCancel, tx: &mut SendHalf, msg: &FolderReply, auth: &FolderAuth, root: &str, limit: Duration) -> Result<bool> {
    if let Err(error) = auth.check_effective(root) {
        send_reply(cancel, tx, &reply(error), limit).await?;
        return Ok(false);
    }
    let send = wire::send_checked_idle(tx, msg, || auth.check_effective(root).map_err(|e| omgui_util::error::err(Errc::Rejected, e)), limit);
    run_cancellable(cancel, send).await?;
    Ok(true)
}

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream) -> Result<()> {
    let mut closed = conn.closed_watch();
    let cancel = CancelToken { closed: Some(closed.clone()), ..CancelToken::new() };
    let hooks = Hooks::with_budgets(
        node.0.config.limits.clone(),
        Arc::clone(&node.0.protocols.transfer_memory),
        Arc::clone(&node.0.protocols.blocking_jobs),
    );
    tokio::select! {
        biased;
        _ = closed.wait_for(Option::is_some) => Err(cancelled_err()),
        result = serve_inner(&node.0.grants, conn.remote(), &mut stream, cancel, hooks) => result,
    }
}

async fn serve_inner(grants: &GrantService, peer: NodeId, stream: &mut Stream, external_cancel: CancelToken, hooks: Hooks) -> Result<()> {
    let dropped = CancelToken::new();
    let mut drop_guard = DropCancelGuard(Some(dropped.clone()));
    let cancel = GuardedCancel { external: external_cancel, dropped };
    let handshake_limit = hooks.limits.handshake_idle_timeout;
    let io_limit = hooks.limits.io_idle_timeout;

    let request = run_cancellable(&cancel, wire::recv_idle::<FolderRequest>(&mut stream.recv, handshake_limit))
        .await?
        .ok_or_else(|| protocol("no request"))?;
    let proven = Arc::new(
        run_cancellable(&cancel, async {
            tokio::time::timeout(handshake_limit, grants.challenge(peer, stream))
                .await
                .map_err(|_| omgui_util::error::err(Errc::Timeout, "folder challenge timed out"))?
        })
        .await?,
    );

    let op = Op::parse(&request.op);
    let (op, auth, resolved) = match op {
        None => {
            let result = send_reply(&cancel, &mut stream.send, &reply("unknown folder request".to_owned()), io_limit).await;
            if result.is_ok() {
                drop_guard.disarm();
            }
            return result;
        }
        Some(Op::Write) if request.size > MAX_FILE => {
            let result = send_reply(&cancel, &mut stream.send, &reply(too_big("written")), io_limit).await;
            if result.is_ok() {
                drop_guard.disarm();
            }
            return result;
        }
        Some(op) => {
            let action = if op == Op::Write { Action::Write } else { Action::Read };
            let auth = FolderAuth {
                access: Arc::clone(&grants.access),
                grants: proven,
                action,
                folder: request.folder,
                path: request.path,
            };
            let auth_check = auth.clone();
            let cancel_check = cancel.clone();
            let checked = match run_blocking(&cancel, peer, &hooks.blocking_jobs, move || {
                if cancel_check.is_cancelled() {
                    return OpOutcome::Cancelled;
                }
                auth_check.check_resolve(op).into()
            })
            .await
            {
                Ok(outcome) => outcome,
                Err(error) if error.code == Errc::Busy => {
                    let result = send_reply(&cancel, &mut stream.send, &reply(error.message), io_limit).await;
                    if result.is_ok() {
                        drop_guard.disarm();
                    }
                    return result;
                }
                Err(error) => return Err(error),
            };
            match checked {
                OpOutcome::Ok(resolved) => (op, auth, resolved),
                OpOutcome::Denied(error) => {
                    let result = send_reply(&cancel, &mut stream.send, &reply(error), io_limit).await;
                    if result.is_ok() {
                        drop_guard.disarm();
                    }
                    return result;
                }
                OpOutcome::Cancelled => return Err(cancelled_err()),
            }
        }
    };

    let write_reservation = if op == Op::Write {
        let size = request.size as usize;
        match hooks.transfer_memory.try_reserve(peer, size) {
            Ok(reservation) => Some(WriteReservation { size, reservation }),
            Err(error) => {
                let result = send_reply(&cancel, &mut stream.send, &reply(error.message), io_limit).await;
                if result.is_ok() {
                    drop_guard.disarm();
                }
                return result;
            }
        }
    } else {
        None
    };

    send_reply(&cancel, &mut stream.send, &FolderReply::ack(None), io_limit).await?;
    let result = match op {
        Op::List => serve_list(&cancel, &mut stream.send, peer, &auth, resolved, &hooks).await,
        Op::Read => serve_read(&cancel, &mut stream.send, peer, &auth, resolved, &hooks).await,
        Op::Write => serve_write(&cancel, stream, peer, &auth, resolved, write_reservation.expect("write reservation"), &hooks).await,
    };
    if result.is_ok() {
        drop_guard.disarm();
    }
    result
}

async fn serve_list(cancel: &GuardedCancel, tx: &mut SendHalf, peer: NodeId, auth: &FolderAuth, resolved: ResolvedTarget, hooks: &Hooks) -> Result<()> {
    let auth_check = auth.clone();
    let cancel_check = cancel.clone();
    let budget = Arc::clone(&hooks.transfer_memory);
    let limits = hooks.limits.clone();
    let hooks_blocking = hooks.clone();
    let io_limit = hooks.limits.io_idle_timeout;
    let outcome = match run_blocking(cancel, peer, &hooks.blocking_jobs, move || {
        if cancel_check.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        if let Err(error) = auth_check.check_effective(&resolved.root) {
            return OpOutcome::Denied(error);
        }
        match list_reserved(peer, &resolved, &budget, &limits, &hooks_blocking, &cancel_check) {
            Ok((entries, reservation)) => OpOutcome::Ok((resolved, entries, reservation)),
            Err(error) => OpOutcome::Denied(error),
        }
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(error) if error.code == Errc::Busy => return send_reply(cancel, tx, &reply(error.message), io_limit).await,
        Err(error) => return Err(error),
    };
    let (resolved, entries, _reservation) = match outcome {
        OpOutcome::Ok(ok) => ok,
        OpOutcome::Denied(error) => return send_reply(cancel, tx, &reply(error), io_limit).await,
        OpOutcome::Cancelled => return Err(cancelled_err()),
    };

    let frame = done_reply(entries, Vec::new());
    if frame.encoded_len() > hooks.limits.max_folder_list_frame_bytes.min(wire::MAX_FRAME_SIZE) {
        return send_reply(cancel, tx, &reply("folder listing exceeds frame budget".into()), io_limit).await;
    }
    hooks.hit_list().await;
    send_data(cancel, tx, &frame, auth, &resolved.root, io_limit).await.map(drop)
}

async fn serve_read(cancel: &GuardedCancel, tx: &mut SendHalf, peer: NodeId, auth: &FolderAuth, resolved: ResolvedTarget, hooks: &Hooks) -> Result<()> {
    let auth_check = auth.clone();
    let cancel_check = cancel.clone();
    let budget = Arc::clone(&hooks.transfer_memory);
    let hooks_blocking = hooks.clone();
    let io_limit = hooks.limits.io_idle_timeout;
    let outcome = match run_blocking(cancel, peer, &hooks.blocking_jobs, move || {
        if cancel_check.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        if let Err(error) = auth_check.check_effective(&resolved.root) {
            return OpOutcome::Denied(error);
        }
        match read_reserved(peer, &resolved, &budget, &hooks_blocking, &cancel_check) {
            Ok(bytes) => OpOutcome::Ok((resolved, bytes)),
            Err(error) => OpOutcome::Denied(error),
        }
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(error) if error.code == Errc::Busy => return send_reply(cancel, tx, &reply(error.message), io_limit).await,
        Err(error) => return Err(error),
    };
    let (resolved, bytes) = match outcome {
        OpOutcome::Ok(ok) => ok,
        OpOutcome::Denied(error) => return send_reply(cancel, tx, &reply(error), io_limit).await,
        OpOutcome::Cancelled => return Err(cancelled_err()),
    };

    if bytes.data.is_empty() {
        hooks.hit_read(0).await;
        return send_data(cancel, tx, &done_reply(Vec::new(), Vec::new()), auth, &resolved.root, io_limit).await.map(drop);
    }

    let mut chunks = bytes.data.chunks(CHUNK).enumerate().peekable();
    while let Some((index, chunk)) = chunks.next() {
        hooks.hit_read(index).await;
        let frame = FolderReply { data: chunk.to_vec(), done: chunks.peek().is_none(), ..FolderReply::default() };
        if !send_data(cancel, tx, &frame, auth, &resolved.root, io_limit).await? { break; }
    }
    Ok(())
}

async fn serve_write(
    cancel: &GuardedCancel,
    stream: &mut Stream,
    peer: NodeId,
    auth: &FolderAuth,
    resolved: ResolvedTarget,
    write: WriteReservation,
    hooks: &Hooks,
) -> Result<()> {
    let WriteReservation { size, reservation } = write;
    let io_limit = hooks.limits.io_idle_timeout;
    let mut bytes = Vec::with_capacity(size);
    while bytes.len() < size {
        if cancel.is_cancelled() {
            return Err(cancelled_err());
        }
        if let Err(error) = auth.check_effective(&resolved.root) {
            return send_reply(cancel, &mut stream.send, &reply(error), io_limit).await;
        }
        let chunk = run_cancellable(cancel, wire::recv_idle::<FolderRequest>(&mut stream.recv, io_limit))
            .await?
            .unwrap_or_default();
        if chunk.data.is_empty() || bytes.len() + chunk.data.len() > size {
            return send_reply(cancel, &mut stream.send, &reply("the file's bytes don't match its size".into()), io_limit).await;
        }
        bytes.extend_from_slice(&chunk.data);
    }

    hooks.hit_write().await;
    if cancel.is_cancelled() {
        return Err(cancelled_err());
    }
    if let Err(error) = auth.check_effective(&resolved.root) {
        return send_reply(cancel, &mut stream.send, &reply(error), io_limit).await;
    }

    let auth_commit = auth.clone();
    let cancel_commit = cancel.clone();
    let hooks_blocking = hooks.clone();
    let written = match run_blocking(cancel, peer, &hooks.blocking_jobs, move || {
        let _reservation = reservation;
        hooks_blocking.hit_blocking(BlockingStage::Write);
        if cancel_commit.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        if let Err(error) = auth_commit.check_effective(&resolved.root) {
            return OpOutcome::Denied(error);
        }
        let written = resolved.anchored.write_atomic_checked(&resolved.relative, &bytes, || {
            use std::io::{Error, ErrorKind};
            auth_commit.check_effective(&resolved.root).map_err(|error| Error::new(ErrorKind::PermissionDenied, error))?;
            if cancel_commit.is_cancelled() {
                return Err(Error::new(ErrorKind::Interrupted, "folder request cancelled"));
            }
            Ok(())
        });
        match written {
            Ok(()) => OpOutcome::Ok(()),
            Err(_) if cancel_commit.is_cancelled() => OpOutcome::Cancelled,
            Err(error) => OpOutcome::Denied(error.format_op(&auth_commit.path)),
        }
    })
    .await
    {
        Ok(outcome) => outcome,
        Err(error) if error.code == Errc::Busy => return send_reply(cancel, &mut stream.send, &reply(error.message), io_limit).await,
        Err(error) => return Err(error),
    };

    match written {
        OpOutcome::Ok(()) => send_reply(cancel, &mut stream.send, &done_reply(Vec::new(), Vec::new()), io_limit).await,
        OpOutcome::Denied(error) => send_reply(cancel, &mut stream.send, &reply(error), io_limit).await,
        OpOutcome::Cancelled => Err(cancelled_err()),
    }
}

fn resolve(covered: &dyn Fn(&str) -> bool, op: Op, folder: &str, path: &str) -> std::result::Result<ResolvedTarget, String> {
    let verb = if op == Op::Write { "write to" } else { "read" };
    if !covered(folder) {
        return Err(format!("no grant lets this node {verb} {folder}"));
    }
    let folder_path = Path::new(folder);
    let anchor = folder_path.ancestors().take_while(|path| {
        path.is_absolute() && path.to_str().is_some_and(covered)
    }).last().ok_or_else(|| format!("{folder} is not an absolute shared folder"))?;
    let anchored = fs::Root::open(anchor).map_err(|err| match err {
        fs::FsError::Link | fs::FsError::Outside => format!("{folder} leads outside the shared folder"),
        other => format!("{folder} can't be opened: {}", other.format_op(folder)),
    })?;
    let root = anchored.canonical().to_owned();
    if !covered(&root) {
        return Err(format!("{folder} leads outside the shared folder"));
    }
    let requested = fs::RelativePath::parse(path, op != Op::List).map_err(|err| err.format_resolve(path))?;
    let base = folder_path.strip_prefix(anchor).map_err(|_| format!("{folder} leads outside the shared folder"))?;
    let relative = fs::RelativePath::parse(base.to_str().ok_or_else(|| format!("invalid folder: {folder}"))?, false)
        .map_err(|e| e.format_resolve(folder))?.join(requested);
    match op {
        Op::List => anchored.check_list(&relative),
        Op::Read => anchored.check_read(&relative),
        Op::Write => anchored.check_write(&relative),
    }.map_err(|err| err.format_resolve(path))?;
    Ok(ResolvedTarget { anchored, relative, root })
}

fn list_reserved(
    peer: NodeId,
    resolved: &ResolvedTarget,
    budget: &Arc<PeerQuota>,
    limits: &ResourceLimits,
    hooks: &Hooks,
    cancel: &GuardedCancel,
) -> Result<(Vec<WireEntry>, QuotaReservation), String> {
    let mut reservation = budget.try_reserve(peer, 0).map_err(|e| e.message)?;
    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    let mut scanned = 0usize;
    let denied = |message| fs::FsError::Io(std::io::Error::other(message));
    resolved.anchored.visit(&resolved.relative, |entry| {
        if cancel.is_cancelled() { return Err(denied("folder request cancelled".to_owned())); }
        let Some(entry) = entry else {
            scanned += 1;
            if scanned > limits.max_folder_list_entries.saturating_mul(2).saturating_add(2) {
                return Err(denied("folder scan exceeds the size limit".to_owned()));
            }
            return Ok(());
        };
        if entries.len() >= limits.max_folder_list_entries {
            return Err(denied(format!("folder has more than {} entries", limits.max_folder_list_entries)));
        }
        let entry_bytes = entry.name.len().saturating_add(LIST_ENTRY_OVERHEAD);
        total_bytes = total_bytes.saturating_add(entry_bytes);
        if total_bytes > limits.max_folder_list_bytes {
            return Err(denied("folder listing exceeds the size limit".to_owned()));
        }
        reservation.grow(entry_bytes).map_err(|e| denied(e.message))?;
        entries.push(entry);
        Ok(())
    }).map_err(|e| e.format_op(""))?;
    hooks.hit_blocking(BlockingStage::List);
    fs::sort_entries(&mut entries);
    Ok((entries, reservation))
}

fn read_reserved(peer: NodeId, resolved: &ResolvedTarget, budget: &Arc<PeerQuota>, hooks: &Hooks, cancel: &GuardedCancel) -> Result<ReservedBytes, String> {
    let mut file = resolved.anchored.open_read(&resolved.relative).map_err(|e| e.format_op(""))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a file".into());
    }
    if meta.len() > MAX_FILE {
        return Err(too_big("opened"));
    }
    let len = meta.len() as usize;
    let mut reservation = budget.try_reserve(peer, len).map_err(|e| e.message)?;
    hooks.hit_blocking(BlockingStage::Read);
    let mut buf = Vec::with_capacity(len);
    let mut chunk = [0; 8192];
    let mut reserved = len;
    loop {
        if cancel.is_cancelled() { return Err("folder request cancelled".into()); }
        let count = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.to_string()),
        };
        let end = buf.len() + count;
        if end as u64 > MAX_FILE { return Err(too_big("opened")); }
        if end > reserved {
            reservation.grow(end - reserved).map_err(|e| e.message)?;
            reserved = end;
            buf.reserve_exact(count);
        }
        buf.extend_from_slice(&chunk[..count]);
    }
    Ok(ReservedBytes { data: buf, _reservation: reservation })
}

async fn request(node: &Node, peer: NodeId, op: Op, folder: &str, path: &str, upload: &[u8], mut on_reply: impl FnMut(FolderReply) -> Result<bool>) -> Result<()> {
    let io_limit = node.0.config.limits.io_idle_timeout;
    let opening = FolderRequest { op: op.as_str().into(), folder: folder.into(), path: path.into(), size: upload.len() as u64, data: Vec::new() };
    let (conn, mut stream) = super::open(node, peer, wire::FOLDER, &opening).await?;
    let result = async {
        if !wire::expect_idle::<FolderReply>(&mut stream.recv, io_limit).await?.ready {
            return Err(protocol("expected the owner's go-ahead"));
        }
        if !upload.is_empty() {
            let send = async {
                for chunk in upload.chunks(CHUNK) {
                    wire::send_idle(&mut stream.send, &FolderRequest { data: chunk.to_vec(), ..FolderRequest::default() }, io_limit).await?;
                }
                Ok::<(), Error>(())
            };
            let receive = async {
                wire::recv_framed_idle::<FolderReply>(&mut stream.recv, io_limit).await?
                    .ok_or_else(|| protocol("the stream ended early"))?.into_ack()
            };
            tokio::pin!(receive);
            let first = tokio::select! {
                biased;
                sent = send => {
                    sent?;
                    tokio::time::timeout(io_limit, receive).await
                        .map_err(|_| omgui_util::error::err(Errc::Timeout, "folder upload acknowledgement timed out"))?
                }
                reply = &mut receive => {
                    reply?;
                    return Err(protocol("the owner ended the upload before all bytes were sent"));
                }
            }?;
            if on_reply(first)? { return Ok(()); }
        }
        while !on_reply(wire::expect_idle::<FolderReply>(&mut stream.recv, io_limit).await?)? {}
        Ok(())
    }
    .await;
    conn.close(0, b"done");
    result
}

pub(crate) async fn list_remote(node: &Node, peer: NodeId, folder: &str, path: &str) -> Result<Vec<FolderEntry>> {
    let limits = &node.0.config.limits;
    let mut out = Vec::new();
    let mut total_bytes = 0usize;
    request(node, peer, Op::List, folder, path, &[], |reply| {
        if out.len().saturating_add(reply.entries.len()) > limits.max_folder_list_entries {
            return Err(protocol("folder listing exceeds entry limit"));
        }
        for entry in reply.entries {
            total_bytes = total_bytes.saturating_add(entry.name.len().saturating_add(LIST_ENTRY_OVERHEAD));
            if total_bytes > limits.max_folder_list_bytes {
                return Err(protocol("folder listing exceeds size limit"));
            }
            out.push(FolderEntry { name: entry.name, dir: entry.dir, size: entry.size });
        }
        Ok(reply.done)
    })
    .await?;
    Ok(out)
}

pub(crate) async fn read_remote(node: &Node, peer: NodeId, folder: &str, path: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    request(node, peer, Op::Read, folder, path, &[], |reply| {
        bytes.extend_from_slice(&reply.data);
        if bytes.len() as u64 > MAX_FILE {
            return Err(protocol("the file is larger than the owner said"));
        }
        Ok(reply.done)
    })
    .await?;
    Ok(bytes)
}

pub(crate) async fn write_remote(node: &Node, peer: NodeId, folder: &str, path: &str, bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 > MAX_FILE {
        return Err(omgui_util::error::err(Errc::InvalidArgument, too_big("written")));
    }
    request(node, peer, Op::Write, folder, path, bytes, |reply| {
        if reply.done && !reply.ready && reply.data.is_empty() && reply.entries.is_empty() {
            Ok(true)
        } else {
            Err(protocol("expected a terminal upload acknowledgement"))
        }
    }).await
}

#[cfg(test)]
mod tests;
