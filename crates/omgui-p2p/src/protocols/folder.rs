use crate::auth::{GrantAccess, GrantService};
use crate::node::Node;
use crate::transport::{Connection, SendHalf, Stream};
use crate::wire::{self, Envelope, FolderReply, FolderRequest, WireEntry};
use crate::{NodeId, protocol};
use omgui_trust::{Action, Request, VerifiedGrant};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Error, Result};
use std::collections::HashMap;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use tokio::sync::watch;

#[cfg_attr(unix, path = "folder/unix.rs")]
#[cfg_attr(windows, path = "folder/windows.rs")]
mod confined;
use confined::Root;

const MAX_FILE: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 512 * 1024;
const MAX_LIST_ENTRIES: usize = 4096;
const MAX_LIST_BYTES: usize = 512 * 1024;
const MAX_BLOCKING_GLOBAL: usize = 16;
const MAX_BLOCKING_PER_PEER: usize = 2;
const MAX_TRANSFER_GLOBAL: usize = 64 * 1024 * 1024;
const MAX_TRANSFER_PER_PEER: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
struct BudgetLimits {
    global_blocking: usize,
    peer_blocking: usize,
    global_bytes: usize,
    peer_bytes: usize,
}

impl Default for BudgetLimits {
    fn default() -> Self {
        Self {
            global_blocking: MAX_BLOCKING_GLOBAL,
            peer_blocking: MAX_BLOCKING_PER_PEER,
            global_bytes: MAX_TRANSFER_GLOBAL,
            peer_bytes: MAX_TRANSFER_PER_PEER,
        }
    }
}

#[derive(Default)]
struct BudgetState {
    blocking: usize,
    bytes: usize,
    peers_blocking: HashMap<NodeId, usize>,
    peers_bytes: HashMap<NodeId, usize>,
}

struct Budget {
    limits: BudgetLimits,
    state: Mutex<BudgetState>,
}

impl Budget {
    fn new(limits: BudgetLimits) -> Arc<Self> {
        Arc::new(Self { limits, state: Mutex::default() })
    }

    fn try_acquire(self: &Arc<Self>, peer: NodeId, bytes: usize) -> std::result::Result<Permit, String> {
        let mut state = self.state.locked();
        let peer_blocking = state.peers_blocking.get(&peer).copied().unwrap_or(0);
        let peer_bytes = state.peers_bytes.get(&peer).copied().unwrap_or(0);
        if peer_blocking >= self.limits.peer_blocking
            || state.blocking >= self.limits.global_blocking
            || peer_bytes.checked_add(bytes).is_none_or(|total| total > self.limits.peer_bytes)
            || state.bytes.checked_add(bytes).is_none_or(|total| total > self.limits.global_bytes)
        {
            return Err(budget_error());
        }
        state.blocking += 1;
        state.peers_blocking.insert(peer, peer_blocking + 1);
        state.bytes += bytes;
        state.peers_bytes.insert(peer, peer_bytes + bytes);
        drop(state);
        Ok(Permit {
            inner: Arc::new(PermitInner { budget: Arc::clone(self), peer, bytes: AtomicUsize::new(bytes) }),
        })
    }

    #[cfg(test)]
    fn usage(&self) -> (usize, usize) {
        let state = self.state.locked();
        (state.blocking, state.bytes)
    }

    #[cfg(test)]
    fn peer_usage(&self, peer: NodeId) -> (usize, usize) {
        let state = self.state.locked();
        (
            state.peers_blocking.get(&peer).copied().unwrap_or(0),
            state.peers_bytes.get(&peer).copied().unwrap_or(0),
        )
    }
}

struct PermitInner {
    budget: Arc<Budget>,
    peer: NodeId,
    bytes: AtomicUsize,
}

impl Drop for PermitInner {
    fn drop(&mut self) {
        let bytes = self.bytes.load(Ordering::Acquire);
        let mut state = self.budget.state.locked();
        state.blocking = state.blocking.saturating_sub(1);
        let peer_blocking = state.peers_blocking.get(&self.peer).copied().unwrap_or(0);
        if peer_blocking <= 1 {
            state.peers_blocking.remove(&self.peer);
        } else {
            state.peers_blocking.insert(self.peer, peer_blocking - 1);
        }
        state.bytes = state.bytes.saturating_sub(bytes);
        let peer_bytes = state.peers_bytes.get(&self.peer).copied().unwrap_or(0);
        if peer_bytes <= bytes {
            state.peers_bytes.remove(&self.peer);
        } else {
            state.peers_bytes.insert(self.peer, peer_bytes - bytes);
        }
    }
}

#[derive(Clone)]
struct Permit {
    inner: Arc<PermitInner>,
}

impl Permit {
    fn try_add_bytes(&self, extra: usize) -> bool {
        if extra == 0 {
            return true;
        }
        let mut state = self.inner.budget.state.locked();
        let peer_bytes = state.peers_bytes.get(&self.inner.peer).copied().unwrap_or(0);
        if peer_bytes.checked_add(extra).is_none_or(|total| total > self.inner.budget.limits.peer_bytes)
            || state.bytes.checked_add(extra).is_none_or(|total| total > self.inner.budget.limits.global_bytes)
        {
            return false;
        }
        state.bytes += extra;
        state.peers_bytes.insert(self.inner.peer, peer_bytes + extra);
        self.inner.bytes.fetch_add(extra, Ordering::AcqRel);
        true
    }
}

static BUDGET: LazyLock<Arc<Budget>> = LazyLock::new(|| Budget::new(BudgetLimits::default()));

fn acquire_permit(peer: NodeId, bytes: usize) -> std::result::Result<Permit, String> {
    let budget: &Arc<Budget> = &BUDGET;
    budget.try_acquire(peer, bytes)
}

fn budget_error() -> String { "the folder work budget is full; try again later".to_owned() }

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
    BeforeListRelease,
    BeforeReadRelease(usize),
    BeforeWriteCommit,
}

#[cfg(test)]
pub(super) type StageHook = Arc<dyn Fn(Stage) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

#[derive(Clone, Default)]
struct Hooks {
    #[cfg(test)]
    on_stage: Option<StageHook>,
}

impl Hooks {
    async fn hit_list(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.on_stage {
            hook(Stage::BeforeListRelease).await;
        }
    }

    async fn hit_read(&self, chunk: usize) {
        let _ = chunk;
        #[cfg(test)]
        if let Some(hook) = &self.on_stage {
            hook(Stage::BeforeReadRelease(chunk)).await;
        }
    }

    async fn hit_write(&self) {
        #[cfg(test)]
        if let Some(hook) = &self.on_stage {
            hook(Stage::BeforeWriteCommit).await;
        }
    }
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
    root: Root,
    rel: Vec<String>,
    root_path: String,
    path: String,
    size: Option<u64>,
}

impl ResolvedTarget {
    fn list(&self, max_entries: usize, max_bytes: usize) -> std::result::Result<Vec<WireEntry>, String> {
        self.root.list(&self.rel, max_entries, max_bytes).map_err(|error| map_error(&self.path, error))
    }

    fn read(&self, max: u64) -> std::result::Result<Vec<u8>, String> {
        self.root.read(&self.rel, max).map_err(|error| map_error(&self.path, error))
    }

    fn write_atomic(
        &self,
        bytes: &[u8],
        before_commit: &mut dyn FnMut() -> std::io::Result<()>,
    ) -> std::result::Result<(), String> {
        self.root.write_atomic(&self.rel, bytes, before_commit).map_err(|error| {
            let msg = error.to_string();
            if matches!(msg.as_str(), "link" | "outside" | "folder" | "not a regular file" | "name a file to write") {
                map_error(&self.path, error)
            } else {
                msg
            }
        })
    }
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

    fn check_resolve(&self) -> std::result::Result<ResolvedTarget, String> {
        let now = self.access.now_ms();
        let covered = |path: &str| self.allows_path(path, now);
        resolve(&covered, self.write(), &self.folder, &self.path)
    }
}

fn too_big(verb: &str) -> String { format!("files over {} MiB can't be {verb} over the peer link", MAX_FILE >> 20) }

fn cancelled_err() -> Error { Error::new(Errc::Cancelled, "folder request cancelled") }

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
    work: impl FnOnce() -> OpOutcome<T> + Send + 'static,
) -> Result<OpOutcome<T>> {
    let fut = async { tokio::task::spawn_blocking(work).await.map_err(Error::from) };
    run_cancellable(cancel, fut).await
}

async fn send_reply(cancel: &GuardedCancel, tx: &mut SendHalf, msg: &FolderReply) -> Result<()> {
    run_cancellable(cancel, wire::send(tx, msg)).await
}

async fn send_data(cancel: &GuardedCancel, tx: &mut SendHalf, msg: &FolderReply, auth: &FolderAuth, root: &str) -> Result<bool> {
    if let Err(error) = auth.check_effective(root) {
        send_reply(cancel, tx, &reply(error)).await?;
        return Ok(false);
    }
    let send = wire::send_checked(tx, msg, || auth.check_effective(root).map_err(|e| Error::new(Errc::Rejected, e)));
    run_cancellable(cancel, send).await?;
    Ok(true)
}

pub(crate) async fn serve(node: Node, conn: Connection, mut stream: Stream) -> Result<()> {
    let mut closed = conn.closed_watch();
    let cancel = CancelToken { closed: Some(closed.clone()), ..CancelToken::new() };
    tokio::select! {
        biased;
        _ = closed.wait_for(Option::is_some) => Err(cancelled_err()),
        result = serve_inner(&node.0.grants, conn.remote(), &mut stream, cancel, Hooks::default()) => result,
    }
}

async fn serve_inner(grants: &GrantService, peer: NodeId, stream: &mut Stream, external_cancel: CancelToken, hooks: Hooks) -> Result<()> {
    let dropped = CancelToken::new();
    let mut drop_guard = DropCancelGuard(Some(dropped.clone()));
    let cancel = GuardedCancel { external: external_cancel, dropped };

    let request = run_cancellable(&cancel, wire::recv::<FolderRequest>(&mut stream.recv))
        .await?
        .ok_or_else(|| protocol("no request"))?;
    let proven = Arc::new(run_cancellable(&cancel, grants.challenge(peer, stream)).await?);

    let op = Op::parse(&request.op);
    let (op, auth, resolved, permit, reserved) = match op {
        None => {
            let result = send_reply(&cancel, &mut stream.send, &reply("unknown folder request".to_owned())).await;
            if result.is_ok() {
                drop_guard.disarm();
            }
            return result;
        }
        Some(Op::Write) if request.size > MAX_FILE => {
            let result = send_reply(&cancel, &mut stream.send, &reply(too_big("written"))).await;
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
            let reserved = match op {
                Op::Write => request.size as usize,
                Op::List => MAX_LIST_BYTES,
                Op::Read => 0,
            };
            let permit = match acquire_permit(peer, reserved) {
                Ok(permit) => permit,
                Err(error) => {
                    let result = send_reply(&cancel, &mut stream.send, &reply(error)).await;
                    if result.is_ok() {
                        drop_guard.disarm();
                    }
                    return result;
                }
            };
            let auth_check = auth.clone();
            let cancel_check = cancel.clone();
            let permit_check = permit.clone();
            let checked = run_blocking(&cancel, move || {
                let _permit = permit_check;
                if cancel_check.is_cancelled() {
                    return OpOutcome::Cancelled;
                }
                auth_check.check_resolve().into()
            })
            .await?;
            let resolved = match checked {
                OpOutcome::Ok(resolved) => resolved,
                OpOutcome::Denied(error) => {
                    let result = send_reply(&cancel, &mut stream.send, &reply(error)).await;
                    if result.is_ok() {
                        drop_guard.disarm();
                    }
                    return result;
                }
                OpOutcome::Cancelled => return Err(cancelled_err()),
            };
            let reserved = if op == Op::Read {
                let size = resolved.size.unwrap_or(0).min(MAX_FILE) as usize;
                if !permit.try_add_bytes(size) {
                    let result = send_reply(&cancel, &mut stream.send, &reply(budget_error())).await;
                    if result.is_ok() {
                        drop_guard.disarm();
                    }
                    return result;
                }
                size
            } else {
                reserved
            };
            (op, auth, resolved, permit, reserved)
        }
    };

    send_reply(&cancel, &mut stream.send, &FolderReply::ack(None)).await?;
    let result = match op {
        Op::List => serve_list(&cancel, &mut stream.send, &auth, &hooks, permit).await,
        Op::Read => serve_read(&cancel, &mut stream.send, &auth, &hooks, permit, reserved).await,
        Op::Write => serve_write(&cancel, stream, &auth, resolved, request.size as usize, &hooks, permit).await,
    };
    if result.is_ok() {
        drop_guard.disarm();
    }
    result
}

async fn serve_list(
    cancel: &GuardedCancel,
    tx: &mut SendHalf,
    auth: &FolderAuth,
    hooks: &Hooks,
    permit: Permit,
) -> Result<()> {
    let auth_check = auth.clone();
    let cancel_check = cancel.clone();
    let permit_check = permit.clone();
    let outcome = run_blocking(cancel, move || {
        let _permit = permit_check;
        if cancel_check.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        let resolved = match auth_check.check_resolve() {
            Ok(resolved) => resolved,
            Err(error) => return OpOutcome::Denied(error),
        };
        match resolved.list(MAX_LIST_ENTRIES, MAX_LIST_BYTES) {
            Ok(entries) => OpOutcome::Ok((resolved.root_path, entries)),
            Err(error) => OpOutcome::Denied(error),
        }
    })
    .await?;

    let (root, entries) = match outcome {
        OpOutcome::Ok(ok) => ok,
        OpOutcome::Denied(error) => return send_reply(cancel, tx, &reply(error)).await,
        OpOutcome::Cancelled => return Err(cancelled_err()),
    };

    hooks.hit_list().await;
    let _permit = permit;
    send_data(cancel, tx, &done_reply(entries, Vec::new()), auth, &root).await.map(drop)
}

async fn serve_read(
    cancel: &GuardedCancel,
    tx: &mut SendHalf,
    auth: &FolderAuth,
    hooks: &Hooks,
    permit: Permit,
    reserved: usize,
) -> Result<()> {
    let auth_check = auth.clone();
    let cancel_check = cancel.clone();
    let permit_check = permit.clone();
    let outcome = run_blocking(cancel, move || {
        let _permit = permit_check;
        if cancel_check.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        let resolved = match auth_check.check_resolve() {
            Ok(resolved) => resolved,
            Err(error) => return OpOutcome::Denied(error),
        };
        match resolved.read(MAX_FILE) {
            Ok(bytes) => OpOutcome::Ok((resolved.root_path, bytes)),
            Err(error) => OpOutcome::Denied(error),
        }
    })
    .await?;

    let (root, bytes) = match outcome {
        OpOutcome::Ok(ok) => ok,
        OpOutcome::Denied(error) => return send_reply(cancel, tx, &reply(error)).await,
        OpOutcome::Cancelled => return Err(cancelled_err()),
    };
    let extra = bytes.len().saturating_sub(reserved);
    if extra > 0 && !permit.try_add_bytes(extra) {
        return send_reply(cancel, tx, &reply(budget_error())).await;
    }

    let _permit = permit;
    if bytes.is_empty() {
        hooks.hit_read(0).await;
        return send_data(cancel, tx, &done_reply(Vec::new(), Vec::new()), auth, &root).await.map(drop);
    }

    let mut chunks = bytes.chunks(CHUNK).enumerate().peekable();
    while let Some((index, chunk)) = chunks.next() {
        hooks.hit_read(index).await;
        let frame = FolderReply { data: chunk.to_vec(), done: chunks.peek().is_none(), ..FolderReply::default() };
        if !send_data(cancel, tx, &frame, auth, &root).await? { break; }
    }
    Ok(())
}

async fn serve_write(
    cancel: &GuardedCancel,
    stream: &mut Stream,
    auth: &FolderAuth,
    resolved: ResolvedTarget,
    size: usize,
    hooks: &Hooks,
    permit: Permit,
) -> Result<()> {
    let ResolvedTarget { root_path, .. } = resolved;
    let mut bytes = Vec::with_capacity(size.min(CHUNK));
    while bytes.len() < size {
        if cancel.is_cancelled() {
            return Err(cancelled_err());
        }
        if let Err(error) = auth.check_effective(&root_path) {
            return send_reply(cancel, &mut stream.send, &reply(error)).await;
        }
        let chunk = run_cancellable(cancel, wire::recv::<FolderRequest>(&mut stream.recv))
            .await?
            .unwrap_or_default();
        if chunk.data.is_empty() || bytes.len() + chunk.data.len() > size {
            return send_reply(cancel, &mut stream.send, &reply("the file's bytes don't match its size".into())).await;
        }
        bytes.extend_from_slice(&chunk.data);
    }

    hooks.hit_write().await;
    if cancel.is_cancelled() {
        return Err(cancelled_err());
    }
    if let Err(error) = auth.check_effective(&root_path) {
        return send_reply(cancel, &mut stream.send, &reply(error)).await;
    }

    let auth_commit = auth.clone();
    let cancel_commit = cancel.clone();
    let permit_commit = permit.clone();
    let written = run_blocking(cancel, move || {
        let _permit = permit_commit;
        if cancel_commit.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        let resolved = match auth_commit.check_resolve() {
            Ok(resolved) => resolved,
            Err(error) => return OpOutcome::Denied(error),
        };
        if cancel_commit.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        let mut before_commit = || {
            use std::io::{Error, ErrorKind};
            auth_commit.check_effective(&resolved.root_path).map_err(|error| Error::new(ErrorKind::PermissionDenied, error))?;
            if cancel_commit.is_cancelled() {
                return Err(Error::new(ErrorKind::Interrupted, "folder request cancelled"));
            }
            Ok(())
        };
        match resolved.write_atomic(&bytes, &mut before_commit) {
            Ok(()) => OpOutcome::Ok(()),
            Err(_) if cancel_commit.is_cancelled() => OpOutcome::Cancelled,
            Err(error) => OpOutcome::Denied(error),
        }
    })
    .await?;

    let _permit = permit;
    match written {
        OpOutcome::Ok(()) => send_reply(cancel, &mut stream.send, &done_reply(Vec::new(), Vec::new())).await,
        OpOutcome::Denied(error) => send_reply(cancel, &mut stream.send, &reply(error)).await,
        OpOutcome::Cancelled => Err(cancelled_err()),
    }
}

fn relative_parts(path: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(name) => {
                let Some(name) = name.to_str() else {
                    return Err(format!("{path} is outside the shared folder"));
                };
                if name.is_empty() || name.contains('\0') {
                    return Err(format!("{path} is outside the shared folder"));
                }
                parts.push(name.to_owned());
            }
            Component::CurDir => {}
            _ => return Err(format!("{path} is outside the shared folder")),
        }
    }
    Ok(parts)
}

fn map_error(path: &str, error: std::io::Error) -> String {
    match error.to_string().as_str() {
        "link" => format!("{path} is a symlink"),
        "outside" => format!("{path} is outside the shared folder"),
        "folder" => format!("{path} is a folder"),
        "not a file" => "not a file".to_owned(),
        "too_big" => too_big("opened"),
        "listing too large" => "folder listing is too large".to_owned(),
        "name a file to write" => "name a file to write".to_owned(),
        _ => format!("{path}: {error}"),
    }
}

fn resolve(covered: &dyn Fn(&str) -> bool, write: bool, folder: &str, path: &str) -> Result<ResolvedTarget, String> {
    let verb = if write { "write to" } else { "read" };
    if !covered(folder) {
        return Err(format!("no grant lets this node {verb} {folder}"));
    }
    let root = omgui_util::fs::canonicalize(folder).map_err(|e| format!("{folder} can't be opened: {e}"))?;
    let Some(root_str) = root.to_str().filter(|s| covered(s)).map(str::to_owned) else {
        return Err(format!("{folder} leads outside the shared folder"));
    };
    let rel = relative_parts(path)?;
    let root = Root::open(&root, write).map_err(|e| format!("{folder} can't be opened: {e}"))?;
    let size = root.validate(&rel, write).map_err(|error| map_error(path, error))?;
    Ok(ResolvedTarget { root, rel, root_path: root_str, path: path.to_owned(), size })
}

async fn request(node: &Node, peer: NodeId, op: Op, folder: &str, path: &str, upload: &[u8], mut on_reply: impl FnMut(FolderReply) -> Result<bool>) -> Result<()> {
    let opening = FolderRequest { op: op.as_str().into(), folder: folder.into(), path: path.into(), size: upload.len() as u64, data: Vec::new() };
    let (conn, mut stream) = super::open(node, peer, wire::FOLDER, &opening).await?;
    let result = async {
        if !wire::expect::<FolderReply>(&mut stream.recv).await?.ready {
            return Err(protocol("expected the owner's go-ahead"));
        }
        if !upload.is_empty() {
            let send = async {
                for chunk in upload.chunks(CHUNK) {
                    wire::send(&mut stream.send, &FolderRequest { data: chunk.to_vec(), ..FolderRequest::default() }).await?;
                }
                Ok::<(), Error>(())
            };
            let response = wire::expect::<FolderReply>(&mut stream.recv);
            tokio::pin!(response);
            let first = tokio::select! {
                biased;
                reply = &mut response => reply,
                sent = send => {
                    sent?;
                    response.await
                }
            }?;
            if on_reply(first)? { return Ok(()); }
        }
        while !on_reply(wire::expect::<FolderReply>(&mut stream.recv).await?)? {}
        Ok(())
    }
    .await;
    conn.close(0, b"done");
    result
}

pub(crate) async fn list_remote(node: &Node, peer: NodeId, folder: &str, path: &str) -> Result<Vec<FolderEntry>> {
    let mut out = Vec::new();
    request(node, peer, Op::List, folder, path, &[], |reply| {
        out.extend(reply.entries.into_iter().map(|e| FolderEntry { name: e.name, dir: e.dir, size: e.size }));
        Ok(true)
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
        return Err(Error::new(Errc::InvalidArgument, too_big("written")));
    }
    request(node, peer, Op::Write, folder, path, bytes, |_| Ok(true)).await
}

#[cfg(test)]
mod tests;
