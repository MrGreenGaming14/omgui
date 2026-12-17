use crate::auth::{GrantAccess, GrantService};
use crate::node::Node;
use crate::transport::{Connection, SendHalf, Stream};
use crate::wire::{self, Envelope, FolderReply, FolderRequest, WireEntry};
use crate::{NodeId, protocol};
use omgui_trust::{Action, Request, VerifiedGrant};
use omgui_util_api::error::{Errc, Error, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::watch;

const MAX_FILE: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 512 * 1024;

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
    target: PathBuf,
    root: String,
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
    work: impl FnOnce() -> OpOutcome<T> + Send + 'static,
) -> Result<OpOutcome<T>> {
    let fut = async { tokio::task::spawn_blocking(work).await.map_err(omgui_util::error::join_error) };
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
    let send = wire::send_checked(tx, msg, || auth.check_effective(root).map_err(|e| omgui_util::error::err(Errc::Rejected, e)));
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
    let (op, auth, resolved) = match op {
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
            let auth_check = auth.clone();
            let cancel_check = cancel.clone();
            let checked = run_blocking(&cancel, move || {
                if cancel_check.is_cancelled() {
                    return OpOutcome::Cancelled;
                }
                auth_check.check_resolve().into()
            })
            .await?;
            match checked {
                OpOutcome::Ok(resolved) => (op, auth, resolved),
                OpOutcome::Denied(error) => {
                    let result = send_reply(&cancel, &mut stream.send, &reply(error)).await;
                    if result.is_ok() {
                        drop_guard.disarm();
                    }
                    return result;
                }
                OpOutcome::Cancelled => return Err(cancelled_err()),
            }
        }
    };

    send_reply(&cancel, &mut stream.send, &FolderReply::ack(None)).await?;
    let result = match op {
        Op::List => serve_list(&cancel, &mut stream.send, &auth, &hooks).await,
        Op::Read => serve_read(&cancel, &mut stream.send, &auth, &hooks).await,
        Op::Write => serve_write(&cancel, stream, &auth, resolved, request.size as usize, &hooks).await,
    };
    if result.is_ok() {
        drop_guard.disarm();
    }
    result
}

async fn serve_list(cancel: &GuardedCancel, tx: &mut SendHalf, auth: &FolderAuth, hooks: &Hooks) -> Result<()> {
    let auth_check = auth.clone();
    let cancel_check = cancel.clone();
    let outcome = run_blocking(cancel, move || {
        if cancel_check.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        let resolved = match auth_check.check_resolve() {
            Ok(resolved) => resolved,
            Err(error) => return OpOutcome::Denied(error),
        };
        match list(&resolved.target) {
            Ok(entries) => OpOutcome::Ok((resolved, entries)),
            Err(error) => OpOutcome::Denied(error),
        }
    })
    .await?;

    let (resolved, entries) = match outcome {
        OpOutcome::Ok(ok) => ok,
        OpOutcome::Denied(error) => return send_reply(cancel, tx, &reply(error)).await,
        OpOutcome::Cancelled => return Err(cancelled_err()),
    };

    hooks.hit_list().await;
    send_data(cancel, tx, &done_reply(entries, Vec::new()), auth, &resolved.root).await.map(drop)
}

async fn serve_read(cancel: &GuardedCancel, tx: &mut SendHalf, auth: &FolderAuth, hooks: &Hooks) -> Result<()> {
    let auth_check = auth.clone();
    let cancel_check = cancel.clone();
    let outcome = run_blocking(cancel, move || {
        if cancel_check.is_cancelled() {
            return OpOutcome::Cancelled;
        }
        let resolved = match auth_check.check_resolve() {
            Ok(resolved) => resolved,
            Err(error) => return OpOutcome::Denied(error),
        };
        match read(&resolved.target) {
            Ok(bytes) => OpOutcome::Ok((resolved, bytes)),
            Err(error) => OpOutcome::Denied(error),
        }
    })
    .await?;

    let (resolved, bytes) = match outcome {
        OpOutcome::Ok(ok) => ok,
        OpOutcome::Denied(error) => return send_reply(cancel, tx, &reply(error)).await,
        OpOutcome::Cancelled => return Err(cancelled_err()),
    };

    if bytes.is_empty() {
        hooks.hit_read(0).await;
        return send_data(cancel, tx, &done_reply(Vec::new(), Vec::new()), auth, &resolved.root).await.map(drop);
    }

    let mut chunks = bytes.chunks(CHUNK).enumerate().peekable();
    while let Some((index, chunk)) = chunks.next() {
        hooks.hit_read(index).await;
        let frame = FolderReply { data: chunk.to_vec(), done: chunks.peek().is_none(), ..FolderReply::default() };
        if !send_data(cancel, tx, &frame, auth, &resolved.root).await? { break; }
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
) -> Result<()> {
    let mut bytes = Vec::with_capacity(size.min(CHUNK));
    while bytes.len() < size {
        if cancel.is_cancelled() {
            return Err(cancelled_err());
        }
        if let Err(error) = auth.check_effective(&resolved.root) {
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
    if let Err(error) = auth.check_effective(&resolved.root) {
        return send_reply(cancel, &mut stream.send, &reply(error)).await;
    }

    let auth_commit = auth.clone();
    let cancel_commit = cancel.clone();
    let written = run_blocking(cancel, move || {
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
        let written = omgui_util::fs::write_atomic_checked(&resolved.target, &bytes, None, || {
            use std::io::{Error, ErrorKind};
            auth_commit.check_effective(&resolved.root).map_err(|error| Error::new(ErrorKind::PermissionDenied, error))?;
            if cancel_commit.is_cancelled() {
                return Err(Error::new(ErrorKind::Interrupted, "folder request cancelled"));
            }
            Ok(())
        });
        match written {
            Ok(()) => OpOutcome::Ok(()),
            Err(error) => OpOutcome::Denied(error.to_string()),
        }
    })
    .await?;

    match written {
        OpOutcome::Ok(()) => send_reply(cancel, &mut stream.send, &done_reply(Vec::new(), Vec::new())).await,
        OpOutcome::Denied(error) => send_reply(cancel, &mut stream.send, &reply(error)).await,
        OpOutcome::Cancelled => Err(cancelled_err()),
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
    if write {
        match std::fs::symlink_metadata(root.join(path)) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(format!("{path} is a symlink")),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{path}: {e}")),
            _ => {}
        }
    }
    let target = omgui_util::fs::confine(&root, Path::new(path)).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => format!("{path} is outside the shared folder"),
        _ => format!("{path}: {e}"),
    })?;
    if write && std::fs::symlink_metadata(&target).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(format!("{path} is a symlink"));
    }
    match (write, std::fs::metadata(&target)) {
        (true, _) if target == root => Err("name a file to write".into()),
        (true, Ok(meta)) if meta.is_dir() => Err(format!("{path} is a folder")),
        (false, Err(e)) => Err(format!("{path}: {e}")),
        _ => Ok(ResolvedTarget { target, root: root_str }),
    }
}

fn list(dir: &Path) -> Result<Vec<WireEntry>, String> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let meta = std::fs::metadata(entry.path()).or_else(|_| entry.metadata()).map_err(|e| e.to_string())?;
        entries.push(WireEntry { name, dir: meta.is_dir(), size: if meta.is_dir() { 0 } else { meta.len() } });
    }
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(entries)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    match () {
        _ if !meta.is_file() => Err("not a file".into()),
        _ if meta.len() > MAX_FILE => Err(too_big("opened")),
        _ => std::fs::read(path).map_err(|e| e.to_string()),
    }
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
        return Err(omgui_util::error::err(Errc::InvalidArgument, too_big("written")));
    }
    request(node, peer, Op::Write, folder, path, bytes, |_| Ok(true)).await
}

#[cfg(test)]
mod tests;
