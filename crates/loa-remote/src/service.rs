//! `RemoteService` (limits, approval, the SSH work, one audit row per call) and the `remote_*` tools over it.

use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use loa_util::exec::shell_quote;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use loa_contracts::tools::{CallCtx, ToolOutput, ToolSpec};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::audit::{Action, Audit, AuditRecord, Outcome};
use crate::hosts::{Host, HostRegistry, normalize, refused, split, within};
use crate::known_hosts::KnownHosts;
use crate::prompts::{Approval, ApprovalRequest, PromptQueue};
use crate::sftp::{Sftp, WriteMode, too_large};
use crate::ssh::{self, Connector, ExecEnd, ExecOutput, Session, Shell};

/// MCP server name.
pub const SERVER_NAME: &str = "remote";
pub const REMOTE_BASH: &str = "remote_bash";
pub const REMOTE_FILE: &str = "remote_file";
/// Session id audit rows of user opened terminals carry.
pub const TERMINAL_SESSION: &str = "terminal";

const MAX_OUTPUT: usize = 256 * 1024;
pub(crate) const MAX_FILE: u64 = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 3600;

/// Arguments of `remote_bash`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct BashArgs {
    /// Host name from the Remote hosts list.
    host: String,
    /// Shell command, run by the remote user's login shell.
    command: String,
    /// Absolute directory to run the command in.
    cwd: Option<String>,
    /// Seconds before the command is stopped.
    timeout_secs: Option<u64>,
}

/// What `remote_file` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum FileOpName {
    Read,
    Write,
    List,
    Edit,
}

/// How `content` is encoded.
#[derive(Debug, Clone, Copy, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Encoding {
    #[default]
    Utf8,
    Base64,
}

/// Arguments of `remote_file`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct FileArgs {
    /// Host name from the Remote hosts list.
    host: String,
    op: FileOpName,
    /// Absolute path on the host.
    path: String,
    /// `write`: the new file content.
    content: Option<String>,
    /// `write`: how `content` is encoded. Defaults to `utf8`.
    encoding: Option<Encoding>,
    /// `edit`: exact text to replace; must occur exactly once.
    old: Option<String>,
    /// `edit`: replacement text.
    new: Option<String>,
}

enum FileOp {
    Read,
    List,
    Write(Vec<u8>),
    Edit { old: String, new: String },
}

impl FileArgs {
    fn op(&mut self) -> Result<FileOp> {
        let missing = |field: &str, op: &str| Error::new(Errc::InvalidArgument, format!("`{field}` is required for op `{op}`"));
        Ok(match self.op {
            FileOpName::Read => FileOp::Read,
            FileOpName::List => FileOp::List,
            FileOpName::Write => {
                let content = self.content.take().ok_or_else(|| missing("content", "write"))?;
                FileOp::Write(match self.encoding.unwrap_or_default() {
                    Encoding::Utf8 => content.into_bytes(),
                    Encoding::Base64 => STANDARD.decode(content).map_err(|e| Error::new(Errc::InvalidArgument, format!("`content` is not valid base64: {e}")))?,
                })
            }
            FileOpName::Edit => FileOp::Edit { old: self.old.take().ok_or_else(|| missing("old", "edit"))?, new: self.new.take().ok_or_else(|| missing("new", "edit"))? },
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Debug, Serialize)]
struct DirEntry {
    name: String,
    kind: EntryKind,
    size: Option<u64>,
    mtime: Option<u32>,
    permissions: Option<u32>,
}

/// Result of a `remote_file` call; `path` is the real path acted on, `encoding` is `utf8` or `base64`.
#[derive(Debug, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum FileOutput {
    Read { path: String, encoding: &'static str, content: String, size: u64 },
    List { path: String, entries: Vec<DirEntry> },
    Write { path: String, bytes: u64, mode: WriteMode },
    Edit { path: String, bytes: u64, mode: WriteMode },
}

/// Limits refusals and unknown hosts are `Refused`; a user's no (`Errc::Rejected`) is `Denied`.
fn outcome_of(e: &Error) -> Outcome {
    match e.code {
        Errc::PermissionDenied | Errc::NotFound => Outcome::Refused,
        Errc::Rejected => Outcome::Denied,
        Errc::Cancelled => Outcome::Cancelled,
        _ => Outcome::Error,
    }
}

fn cancelled() -> Error {
    Error::new(Errc::Cancelled, "cancelled")
}

fn preview(s: &str) -> &str {
    s.char_indices().nth(200).map_or(s, |(i, _)| &s[..i])
}

/// Paths the app passes in.
pub struct RemoteServiceConfig {
    pub known_hosts: Vec<PathBuf>,
    /// File accepted host keys are appended to.
    pub known_hosts_write: PathBuf,
    /// Agent socket for hops without `IdentityAgent` (normally `SSH_AUTH_SOCK`).
    pub agent: Option<PathBuf>,
}

impl RemoteServiceConfig {
    /// `~/.ssh/known_hosts`, `~/.ssh/known_hosts2`, the system `ssh_known_hosts` and the SSH agent.
    pub fn from_home(home: &Path) -> Self {
        let user = home.join(".ssh/known_hosts");
        let system = if cfg!(windows) {
            let data = std::env::var_os("ProgramData").filter(|path| !path.is_empty()).map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from);
            data.join("ssh").join("ssh_known_hosts")
        } else {
            PathBuf::from("/etc/ssh/ssh_known_hosts")
        };
        Self { known_hosts: vec![user.clone(), home.join(".ssh/known_hosts2"), system], known_hosts_write: user, agent: ssh::default_agent_from_env() }
    }
}

/// The `remote` server's logic, shared by every session; host keys and approvals are asked through `prompts`.
pub struct RemoteService {
    hosts: HostRegistry,
    connector: Connector,
    audit: Arc<Audit>,
    prompts: Arc<PromptQueue>,
    /// "Allow for session" answers: (session, host, commands?).
    grants: Mutex<HashSet<(String, String, bool)>>,
}

impl RemoteService {
    pub fn new(audit: Audit, prompts: Arc<PromptQueue>, config: RemoteServiceConfig) -> Self {
        let known = KnownHosts::new(config.known_hosts, config.known_hosts_write);
        let connector = Connector::new(known, prompts.clone(), config.agent);
        Self { hosts: HostRegistry::default(), connector, audit: Arc::new(audit), prompts, grants: Mutex::default() }
    }

    pub fn hosts(&self) -> &HostRegistry {
        &self.hosts
    }

    pub fn audit(&self) -> &Arc<Audit> {
        &self.audit
    }

    /// Closes the pooled connection to a host.
    pub async fn disconnect(&self, host: &str) {
        self.connector.disconnect(host).await;
    }

    /// Forgets "allow for session" answers given in `session_id`.
    pub fn end_session(&self, session_id: &str) {
        self.grants.locked().retain(|(s, _, _)| s != session_id);
    }

    /// Records one audit row for `result` (`summary` describes a success) and passes it through.
    fn audited<T>(&self, session: &str, host: &str, action: Action, target: &str, result: Result<T>, summary: impl FnOnce(&T) -> (Outcome, String)) -> Result<T> {
        let (outcome, detail) = match &result {
            Ok(value) => summary(value),
            Err(e) => (outcome_of(e), e.to_string()),
        };
        let (host, session_id, target) = (host.to_owned(), session.to_owned(), target.to_owned());
        self.audit.record(&AuditRecord { id: 0, at: SystemTime::now(), host, session_id, action, target, outcome, detail })?;
        result
    }

    fn host(&self, name: &str) -> Result<Host> {
        self.hosts.get(name).ok_or_else(|| Error::new(Errc::NotFound, format!("host `{name}` is not configured")))
    }

    async fn approve(&self, session_id: &str, host: &Host, action: Action, target: &str, detail: String) -> Result<()> {
        if host.limits.auto_approve {
            return Ok(());
        }
        let key = (session_id.to_owned(), host.name.clone(), action == Action::Command);
        if self.grants.locked().contains(&key) {
            return Ok(());
        }
        let request = ApprovalRequest { session_id: session_id.to_owned(), host: host.name.clone(), action, target: target.to_owned(), detail };
        match self.prompts.approve(request).await {
            Approval::AllowOnce => Ok(()),
            Approval::AllowSession => {
                self.grants.locked().insert(key);
                Ok(())
            }
            Approval::Deny { reason } => fail(Errc::Rejected, format!("denied by the user{}", reason.map(|r| format!(": {r}")).unwrap_or_default())),
        }
    }

    async fn bash(&self, session_id: &str, args: &BashArgs, cancel: &CancellationToken) -> Result<ExecOutput> {
        let command = match &args.cwd {
            Some(cwd) => format!("cd {} && {}", shell_quote(cwd), args.command),
            None => args.command.clone(),
        };
        let result = self.bash_inner(session_id, args, &command, cancel).await;
        self.audited(session_id, &args.host, Action::Command, &command, result, |out| {
            let outcome = match out.end {
                ExecEnd::Exited => Outcome::Ok,
                ExecEnd::TimedOut => Outcome::TimedOut,
                ExecEnd::Cancelled => Outcome::Cancelled,
            };
            let status = match (&out.exit_status, &out.exit_signal) {
                (Some(s), _) => format!("exit {s}"),
                (None, Some(sig)) => format!("signal {sig}"),
                (None, None) => "no exit status".to_owned(),
            };
            let (stdout, stderr) = (out.stdout.len() as u64 + out.stdout_dropped, out.stderr.len() as u64 + out.stderr_dropped);
            (outcome, format!("{status}; stdout {stdout} bytes, stderr {stderr} bytes"))
        })
    }

    async fn bash_inner(&self, session_id: &str, args: &BashArgs, command: &str, cancel: &CancellationToken) -> Result<ExecOutput> {
        let host = self.host(&args.host)?;
        host.limits.check_action(Action::Command)?;
        if args.command.trim().is_empty() {
            return fail(Errc::InvalidArgument, "command is empty");
        }
        if let Some(cwd) = &args.cwd {
            host.limits.check_path(&normalize(cwd)?)?;
        }
        let secs = args.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS);
        let detail = match &args.cwd {
            Some(cwd) => format!("in {cwd}, timeout {secs}s"),
            None => format!("timeout {secs}s"),
        };
        let session = tokio::select! {
            r = async {
                self.approve(session_id, &host, Action::Command, &args.command, detail).await?;
                self.connector.session(&host).await
            } => r?,
            () = cancel.cancelled() => return Err(cancelled()),
        };
        if let Some(cwd) = &args.cwd
            && !host.limits.allows_every_path()
        {
            real_target(&host, &*session.sftp().await?, cwd, false, &mut String::new()).await?;
        }
        ssh::exec(&session, command, MAX_OUTPUT, Duration::from_secs(secs), cancel).await
    }

    /// A login shell for the terminal pane: host keys are checked, limits and approvals don't apply.
    pub async fn open_shell(&self, host: &str, cols: u16, rows: u16) -> Result<Shell> {
        let result = async { ssh::open_shell(self.connector.session(&self.host(host)?).await?, cols, rows).await };
        self.audited(TERMINAL_SESSION, host, Action::Terminal, "login shell", result.await, |_| (Outcome::Ok, format!("{cols}x{rows}")))
    }

    /// Reads, lists, writes or edits a file on a host (`remote_file`).
    async fn file(&self, session_id: &str, host: &str, path: &str, op: FileOp, cancel: &CancellationToken) -> Result<FileOutput> {
        let action = match op {
            FileOp::Read => Action::Read,
            FileOp::List => Action::List,
            FileOp::Write(_) => Action::Write,
            FileOp::Edit { .. } => Action::Edit,
        };
        let mut target = path.to_owned();
        let result = tokio::select! {
            r = self.file_inner(session_id, host, path, &op, action, &mut target) => r,
            () = cancel.cancelled() => Err(cancelled()),
        };
        self.audited(session_id, host, action, &target, result, |out| {
            let detail = match out {
                FileOutput::Read { size, .. } => format!("{size} bytes"),
                FileOutput::List { entries, .. } => format!("{} entries", entries.len()),
                FileOutput::Write { bytes, mode, .. } | FileOutput::Edit { bytes, mode, .. } => format!("{bytes} bytes, {mode:?}"),
            };
            (Outcome::Ok, detail)
        })
    }

    async fn file_inner(&self, session_id: &str, host: &str, path: &str, op: &FileOp, action: Action, target: &mut String) -> Result<FileOutput> {
        let host = self.host(host)?;
        host.limits.check_action(action)?;
        let path = normalize(path)?;
        target.clone_from(&path);
        host.limits.check_path(&path)?;
        match op {
            FileOp::Write(content) if content.len() as u64 > MAX_FILE => return Err(too_large(&path, content.len() as u64)),
            FileOp::Edit { old, .. } if old.is_empty() => return fail(Errc::InvalidArgument, "edit needs a non-empty `old` string"),
            _ => {}
        }
        let session = self.connector.session(&host).await?;
        let result = self.file_on(session_id, &host, &session, op, &path, target).await;
        if result.as_ref().is_err_and(|e| matches!(e.code, Errc::Closed | Errc::Protocol)) {
            // The channel itself failed; open a fresh one next time.
            session.reset_sftp().await;
        }
        result
    }

    async fn file_on(&self, session_id: &str, host: &Host, session: &Session, op: &FileOp, path: &str, target: &mut String) -> Result<FileOutput> {
        let sftp = session.sftp().await?;
        let path = real_target(host, &sftp, path, matches!(op, FileOp::Write(_)), target).await?;
        match op {
            FileOp::Read => {
                let bytes = sftp.read(&path).await?;
                let size = bytes.len() as u64;
                let (encoding, content) = match String::from_utf8(bytes) {
                    Ok(s) => ("utf8", s),
                    Err(e) => ("base64", STANDARD.encode(e.as_bytes())),
                };
                Ok(FileOutput::Read { path, encoding, content, size })
            }
            FileOp::List => {
                let entries = sftp.list(&path).await?.into_iter().map(|(name, a)| {
                    let kind = match (a.is_symlink(), a.is_dir(), a.is_regular()) {
                        (true, _, _) => EntryKind::Symlink,
                        (_, true, _) => EntryKind::Dir,
                        (_, _, true) => EntryKind::File,
                        _ => EntryKind::Other,
                    };
                    DirEntry { name, kind, size: a.size, mtime: a.mtime, permissions: a.permissions.map(|p| p & 0o7777) }
                });
                Ok(FileOutput::List { path, entries: entries.collect() })
            }
            FileOp::Write(content) => {
                self.approve(session_id, host, Action::Write, &path, format!("{} bytes", content.len())).await?;
                let mode = sftp.write(&path, content).await?;
                Ok(FileOutput::Write { bytes: content.len() as u64, path, mode })
            }
            FileOp::Edit { old, new } => {
                let edit_err = |message: String| Error::new(Errc::InvalidArgument, format!("edit of {path}: {message}"));
                let text = String::from_utf8(sftp.read(&path).await?).map_err(|_| edit_err("file is not UTF-8 text".to_owned()))?;
                let edited = match text.match_indices(old.as_str()).count() {
                    0 => return Err(edit_err("`old` string not found".to_owned())),
                    1 => text.replacen(old.as_str(), new, 1),
                    n => return Err(edit_err(format!("`old` string occurs {n} times; it must be unique"))),
                };
                if edited.len() as u64 > MAX_FILE {
                    return Err(too_large(&path, edited.len() as u64));
                }
                self.approve(session_id, host, Action::Edit, &path, format!("replace {:?} with {:?}", preview(old), preview(new))).await?;
                let mode = sftp.write(&path, edited.as_bytes()).await?;
                Ok(FileOutput::Edit { bytes: edited.len() as u64, path, mode })
            }
        }
    }
}

/// The real `path` (a new file's parent resolved), refused unless under a resolved allowed prefix: no symlink escapes.
async fn real_target(host: &Host, sftp: &Sftp, path: &str, creating: bool, target: &mut String) -> Result<String> {
    let real = if creating && sftp.stat(path, true).await?.is_none() {
        let (dir, name) = split(path);
        let dir = sftp.realpath(dir).await?;
        format!("{}/{name}", dir.trim_end_matches('/'))
    } else {
        sftp.realpath(path).await?
    };
    let unusable = |e: Error| Error::new(Errc::Protocol, format!("sftp on {}: server returned an unusable real path: {e}", host.name));
    let real = normalize(&real).map_err(unusable)?;
    if real != path {
        *target = format!("{path} -> {real}");
    }
    if host.limits.allows_every_path() {
        return Ok(real);
    }
    let mut prefixes = Vec::new();
    for prefix in host.limits.prefixes() {
        match sftp.realpath(&prefix).await {
            Ok(p) => prefixes.extend(normalize(&p).ok()),
            Err(e) if e.code == Errc::Io => {}
            Err(e) => return Err(e),
        }
        prefixes.push(prefix);
    }
    match prefixes.iter().any(|p| within(&real, p)) {
        true => Ok(real),
        false => Err(refused(format!("{path} resolves to {real}, outside the allowed paths"))),
    }
}

/// Runs `work` in its own task; dropping the call cancels its token, so the cancellation is still audited.
async fn detached<T: Send + 'static, F: Future<Output = Result<T>> + Send + 'static>(work: impl FnOnce(CancellationToken) -> F) -> Result<T> {
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    tokio::spawn(work(cancel)).await?
}

fn output<T: Serialize>(result: Result<T>, failed: impl FnOnce(&T) -> bool) -> Result<ToolOutput> {
    Ok(match result {
        Ok(value) => {
            let text = serde_json::to_string_pretty(&value)?;
            if failed(&value) { ToolOutput::error(text) } else { ToolOutput::text(text) }
        }
        Err(e) => ToolOutput::error(e.to_string()),
    })
}

/// `remote_bash` and `remote_file` over `service`.
pub fn tools(service: Arc<RemoteService>) -> Vec<ToolSpec> {
    let for_bash = service.clone();
    let bash = move |ctx: CallCtx, args: BashArgs| {
        let service = for_bash.clone();
        async move {
            let result = detached(|cancel| async move { service.bash(&ctx.session_id, &args, &cancel).await }).await;
            output(result, |out| out.exit_status != Some(0))
        }
    };
    let file = move |ctx: CallCtx, mut args: FileArgs| {
        let service = service.clone();
        async move {
            let op = args.op()?;
            let result = detached(|cancel| async move { service.file(&ctx.session_id, &args.host, &args.path, op, &cancel).await }).await;
            output(result, |_| false)
        }
    };
    let bash_text = "Run a shell command on a configured SSH host. Returns stdout, stderr and the exit status. Subject to the host's limits and the user's approval.";
    let file_text = "Read, list, write or edit a file on a configured SSH host. `edit` replaces one exact, unique occurrence of `old` with `new`. Writes are atomic where the server allows.";
    vec![ToolSpec::typed(REMOTE_BASH, bash_text, bash).destructive(), ToolSpec::typed(REMOTE_FILE, file_text, file).destructive()]
}
