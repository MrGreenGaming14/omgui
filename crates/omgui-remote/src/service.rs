use omgui_util_api::LockExt;
use omgui_util_api::error::{Errc, Error, Result, fail};
use omgui_exec::exec::shell_quote;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use omgui_tools_api::{CallCtx, ToolOutput, ToolSpec};
use omgui_task::detached;
use tokio_util::sync::CancellationToken;
use serde::{Deserialize, Serialize};
use omgui_net::NetdSlot;
use omgui_bus_api::trust::{Action as SshAction, TlsVerifySigner};
use crate::netd::Signer;

use crate::audit::{Action, Audit, AuditRecord, Outcome};
use crate::hosts::{Host, HostRegistry, Limits, normalize, refused, split, within};
use crate::netd::{Connector, ExecEnd, ExecOutput, FileAttributes, Session, Shell, WriteMode, too_large};
use crate::prompts::{Approval, ApprovalRequest, PromptQueue};

pub const SERVER_NAME: &str = "remote";
pub const REMOTE_BASH: &str = "remote_bash";
pub const REMOTE_FILE: &str = "remote_file";
pub const TERMINAL_SESSION: &str = "terminal";

pub(crate) const MAX_FILE: u64 = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 3600;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct BashArgs {
    host: String,
    command: String,
    cwd: Option<String>,
    timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum FileOpName {
    Read,
    Write,
    List,
    Edit,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Encoding {
    #[default]
    Utf8,
    Base64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct FileArgs {
    host: String,
    op: FileOpName,
    path: String,
    content: Option<String>,
    encoding: Option<Encoding>,
    old: Option<String>,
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
        let missing = |field: &str, op: &str| omgui_util_api::error::err(Errc::InvalidArgument, format!("`{field}` is required for op `{op}`"));
        Ok(match self.op {
            FileOpName::Read => FileOp::Read,
            FileOpName::List => FileOp::List,
            FileOpName::Write => {
                let content = self.content.take().ok_or_else(|| missing("content", "write"))?;
                FileOp::Write(match self.encoding.unwrap_or_default() {
                    Encoding::Utf8 => content.into_bytes(),
                    Encoding::Base64 => STANDARD.decode(content).map_err(|e| omgui_util_api::error::err(Errc::InvalidArgument, format!("`content` is not valid base64: {e}")))?,
                })
            }
            FileOpName::Edit => FileOp::Edit { old: self.old.take().ok_or_else(|| missing("old", "edit"))?, new: self.new.take().ok_or_else(|| missing("new", "edit"))? },
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}
#[derive(Debug, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum FileOutput {
    Read { path: String, encoding: &'static str, content: String, size: u64 },
    List { path: String, entries: Vec<FileAttributes> },
    Write { path: String, bytes: u64, mode: WriteMode },
    Edit { path: String, bytes: u64, mode: WriteMode },
}

fn ssh_action(action: Action) -> SshAction {
    match action {
        Action::Read | Action::List => SshAction::Read,
        Action::Write | Action::Edit => SshAction::Write,
        Action::Command | Action::Terminal => SshAction::Exec,
    }
}

fn outcome_of(e: &Error) -> Outcome {
    match e.code {
        Errc::PermissionDenied | Errc::NotFound => Outcome::Refused,
        Errc::Rejected => Outcome::Denied,
        Errc::Cancelled => Outcome::Cancelled,
        _ => Outcome::Error,
    }
}

fn cancelled() -> Error {
    omgui_util_api::error::err(Errc::Cancelled, "cancelled")
}

fn preview(s: &str) -> String { omgui_util_api::text::ellipsize(s, 200) }

pub struct RemoteServiceConfig {
    pub known_hosts: Vec<PathBuf>,
    pub known_hosts_write: PathBuf,
    pub agent: Option<PathBuf>,
}

impl RemoteServiceConfig {
    pub fn from_home(home: &Path) -> Self {
        let user = home.join(".ssh/known_hosts");
        let system = crate::platform::system_known_hosts();
        Self { known_hosts: vec![user.clone(), home.join(".ssh/known_hosts2"), system], known_hosts_write: user, agent: crate::platform::default_agent_from_env() }
    }
}

type GrantKey = (String, String, bool);
type PeerAuthority = Arc<dyn Fn(&str, &str, SshAction) -> bool + Send + Sync>;

pub struct RemoteService {
    hosts: HostRegistry,
    connector: Connector,
    audit: Arc<Audit>,
    prompts: Arc<PromptQueue>,
    grants: Mutex<HashMap<GrantKey, (Host, u64)>>,
    peer_authority: Mutex<Option<PeerAuthority>>,
}

impl RemoteService {
    pub fn new(audit: Audit, prompts: Arc<PromptQueue>, config: RemoteServiceConfig, generate: fn() -> Result<Arc<dyn TlsVerifySigner>>) -> Self {
        Self::connect(audit, prompts, config, NetdSlot::default(), Signer::Standalone(std::sync::LazyLock::new(generate)))
    }

    pub fn with_netd(audit: Audit, prompts: Arc<PromptQueue>, config: RemoteServiceConfig, slot: NetdSlot, signer: Arc<dyn TlsVerifySigner>) -> Self {
        Self::connect(audit, prompts, config, slot, Signer::Shared(signer))
    }

    fn connect(audit: Audit, prompts: Arc<PromptQueue>, config: RemoteServiceConfig, slot: NetdSlot, signer: Signer) -> Self {
        let connector = Connector::new(config, &prompts, slot, signer);
        Self { hosts: HostRegistry::default(), connector, audit: Arc::new(audit), prompts, grants: Mutex::default(), peer_authority: Mutex::default() }
    }

    pub fn set_peer_authority(&self, check: impl Fn(&str, &str, SshAction) -> bool + Send + Sync + 'static) {
        *self.peer_authority.locked() = Some(Arc::new(check));
    }

    fn peer_allows(&self, session_id: &str, host: &str, action: Action) -> Result<()> {
        let check = self.peer_authority.locked().clone();
        if let Some(check) = check && !check(session_id, host, ssh_action(action)) {
            return omgui_util_api::error::fail(Errc::PermissionDenied, format!("the peer driving this session has no live SSH grant for `{host}`"));
        }
        Ok(())
    }

    fn check_peer_access(&self, session_id: &str, host: &str, action: Action, path: Option<&str>) -> Result<Host> {
        let current = self.host(host)?;
        current.entry.check_action(action)?;
        if let Some(path) = path {
            current.entry.check_path(&normalize(path)?)?;
        }
        self.peer_allows(session_id, &current.name, action)?;
        Ok(current)
    }

    pub fn hosts(&self) -> &HostRegistry {
        &self.hosts
    }

    pub fn audit(&self) -> &Arc<Audit> {
        &self.audit
    }

    pub async fn disconnect(&self, host: &str) {
        self.connector.disconnect(host).await;
    }

    pub fn end_session(&self, session_id: &str) {
        self.grants.locked().retain(|(session, _, _), _| session.as_str() != session_id);
    }

    fn audited<T>(&self, session: &str, host: &str, action: Action, target: &str, result: Result<T>, summary: impl FnOnce(&T) -> (Outcome, String)) -> Result<T> {
        let (outcome, detail) = match &result {
            Ok(value) => summary(value),
            Err(e) => (outcome_of(e), e.to_string()),
        };
        let (host, session_id, target) = (host.to_owned(), session.to_owned(), target.to_owned());
        self.audit.record(&AuditRecord { id: 0, at_ms: omgui_util_api::time::now_ms(), host, session_id, action, target, outcome, detail })?;
        result
    }

    fn host(&self, name: &str) -> Result<Host> {
        self.hosts.get(name).ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, format!("host `{name}` is not configured")))
    }

    fn snapshot(&self, name: &str) -> Result<(Host, u64)> {
        self.hosts.snapshot(name).ok_or_else(|| omgui_util_api::error::err(Errc::NotFound, format!("host `{name}` is not configured")))
    }

    async fn approve(&self, session_id: &str, host: &Host, generation: u64, action: Action, target: &str, detail: String) -> Result<()> {
        let (current, current_generation) = self.snapshot(&host.name)?;
        if current_generation != generation || current != *host {
            return fail(Errc::Rejected, format!("host `{}` changed before approval; ask again", host.name));
        }
        if host.entry.auto_approve {
            return Ok(());
        }
        let key = (session_id.to_owned(), host.name.clone(), action == Action::Command);
        {
            let mut grants = self.grants.locked();
            if let Some((granted, granted_generation)) = grants.get(&key) {
                if *granted_generation == generation && granted == host {
                    return Ok(());
                }
                grants.remove(&key);
            }
        }
        let request = ApprovalRequest { session_id: session_id.to_owned(), host: host.name.clone(), action, target: target.to_owned(), detail };
        match self.prompts.approve(request).await {
            Approval::AllowOnce => Ok(()),
            Approval::AllowSession => {
                self.grants.locked().insert(key, (host.clone(), generation));
                Ok(())
            }
            Approval::Deny { reason } => fail(Errc::Rejected, format!("denied by the user{}", reason.map(|r| format!(": {r}")).unwrap_or_default())),
        }
    }

    fn approved_host(&self, approved: &Host, generation: u64, action: Action, path: Option<&str>) -> Result<Host> {
        let (current, current_generation) = self.snapshot(&approved.name)?;
        if current_generation != generation || current != *approved {
            return fail(Errc::Rejected, format!("host `{}` changed while approval was pending; ask again", approved.name));
        }
        current.entry.check_action(action)?;
        if let Some(path) = path {
            current.entry.check_path(&normalize(path)?)?;
        }
        Ok(current)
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
        let (host, generation) = self.snapshot(&args.host)?;
        host.entry.check_action(Action::Command)?;
        if args.command.trim().is_empty() {
            return fail(Errc::InvalidArgument, "command is empty");
        }
        if let Some(cwd) = args.cwd.as_deref() {
            host.entry.check_path(&normalize(cwd)?)?;
        }
        self.check_peer_access(session_id, &host.name, Action::Command, args.cwd.as_deref())?;
        let secs = args.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS);
        let detail = match &args.cwd {
            Some(cwd) => format!("in {cwd}, timeout {secs}s"),
            None => format!("timeout {secs}s"),
        };
        let session = tokio::select! {
            r = async {
                self.approve(session_id, &host, generation, Action::Command, &args.command, detail).await?;
                let host = self.approved_host(&host, generation, Action::Command, args.cwd.as_deref())?;
                self.check_peer_access(session_id, &host.name, Action::Command, args.cwd.as_deref())?;
                self.connector.session(&host).await
            } => r?,
            () = cancel.cancelled() => return Err(cancelled()),
        };
        let current = self.check_peer_access(session_id, &host.name, Action::Command, args.cwd.as_deref())?;
        if let Some(cwd) = args.cwd.as_deref() {
            let prefixes = current.entry.check_path(&normalize(cwd)?)?;
            if !prefixes.iter().any(|p| p == "/") {
                real_target(&current, &session, cwd, false, &prefixes, &mut String::new()).await?;
            }
        }
        let output = session.exec(command, secs, cancel).await?;
        self.check_peer_access(session_id, &host.name, Action::Command, args.cwd.as_deref())?;
        Ok(output)
    }

    pub async fn open_shell(&self, host: &str, cols: u16, rows: u16) -> Result<Shell> {
        let result = async {
            let host = self.host(host)?;
            host.entry.check_action(Action::Terminal)?;
            self.connector.session(&host).await?.open_shell(cols, rows).await
        };
        self.audited(TERMINAL_SESSION, host, Action::Terminal, "login shell", result.await, |_| (Outcome::Ok, format!("{cols}x{rows}")))
    }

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
        let (host, generation) = self.snapshot(host)?;
        host.entry.check_action(action)?;
        let path = normalize(path)?;
        let requested = path.clone();
        target.clone_from(&path);
        host.entry.check_path(&path)?;
        match op {
            FileOp::Write(content) if content.len() as u64 > MAX_FILE => return Err(too_large(&path, content.len() as u64)),
            FileOp::Edit { old, .. } if old.is_empty() => return fail(Errc::InvalidArgument, "edit needs a non-empty `old` string"),
            _ => {}
        }
        self.check_peer_access(session_id, &host.name, action, Some(&requested))?;
        let sftp = self.connector.session(&host).await?;
        let current = self.check_peer_access(session_id, &host.name, action, Some(&requested))?;
        let prefixes = current.entry.check_path(&requested)?;
        let path = real_target(&current, &sftp, &path, matches!(op, FileOp::Write(_)), &prefixes, target).await?;
        match op {
            FileOp::Read => {
                let bytes = sftp.read(&path).await?;
                let size = bytes.len() as u64;
                let (encoding, content) = match String::from_utf8(bytes) {
                    Ok(s) => ("utf8", s),
                    Err(e) => ("base64", STANDARD.encode(e.as_bytes())),
                };
                self.check_peer_access(session_id, &host.name, action, Some(&requested))?;
                Ok(FileOutput::Read { path, encoding, content, size })
            }
            FileOp::List => {
                let entries = sftp.list(&path).await?;
                self.check_peer_access(session_id, &host.name, action, Some(&requested))?;
                Ok(FileOutput::List { entries, path })
            }
            FileOp::Write(content) => {
                self.approve(session_id, &host, generation, Action::Write, &path, format!("{} bytes", content.len())).await?;
                self.approved_host(&host, generation, Action::Write, Some(&requested))?;
                self.check_peer_access(session_id, &host.name, Action::Write, Some(&requested))?;
                let mode = sftp.write(&path, content).await?;
                self.check_peer_access(session_id, &host.name, Action::Write, Some(&requested))?;
                Ok(FileOutput::Write { bytes: content.len() as u64, path, mode })
            }
            FileOp::Edit { old, new } => {
                let edit_err = |message: String| omgui_util_api::error::err(Errc::InvalidArgument, format!("edit of {path}: {message}"));
                let text = String::from_utf8(sftp.read(&path).await?).map_err(|_| edit_err("file is not UTF-8 text".to_owned()))?;
                let edited = match text.match_indices(old.as_str()).count() {
                    0 => return Err(edit_err("`old` string not found".to_owned())),
                    1 => text.replacen(old.as_str(), new, 1),
                    n => return Err(edit_err(format!("`old` string occurs {n} times; it must be unique"))),
                };
                if edited.len() as u64 > MAX_FILE {
                    return Err(too_large(&path, edited.len() as u64));
                }
                self.approve(session_id, &host, generation, Action::Edit, &path, format!("replace {:?} with {:?}", preview(old), preview(new))).await?;
                self.approved_host(&host, generation, Action::Edit, Some(&requested))?;
                self.check_peer_access(session_id, &host.name, Action::Edit, Some(&requested))?;
                let mode = sftp.write(&path, edited.as_bytes()).await?;
                self.check_peer_access(session_id, &host.name, Action::Edit, Some(&requested))?;
                Ok(FileOutput::Edit { bytes: edited.len() as u64, path, mode })
            }
        }
    }
}

async fn real_target(host: &Host, sftp: &Session, path: &str, creating: bool, prefixes: &[String], target: &mut String) -> Result<String> {
    let real = if creating && sftp.stat(path, true).await?.is_none() {
        if sftp.stat(path, false).await?.is_some() {
            return Err(refused(format!("{path} references an unresolved target")));
        }
        let (dir, name) = split(path);
        let dir = sftp.realpath(dir).await?;
        format!("{}/{name}", dir.trim_end_matches('/'))
    } else {
        sftp.realpath(path).await?
    };
    let unusable = |e: Error| omgui_util_api::error::err(Errc::Protocol, format!("sftp on {}: server returned an unusable real path: {e}", host.name));
    let real = normalize(&real).map_err(unusable)?;
    if real != path {
        *target = format!("{path} -> {real}");
    }
    if prefixes.iter().any(|p| p == "/") {
        return Ok(real);
    }
    let mut allowed = false;
    for prefix in prefixes {
        allowed |= within(&real, prefix);
        match sftp.realpath(prefix).await {
            Ok(p) => allowed |= normalize(&p).is_ok_and(|p| within(&real, &p)),
            Err(e) if e.code == Errc::Io => {}
            Err(e) => return Err(e),
        }
    }
    match allowed {
        true => Ok(real),
        false => Err(refused(format!("{path} resolves to {real}, outside the allowed paths"))),
    }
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
    vec![omgui_tools::typed(REMOTE_BASH, bash_text, bash).destructive(), omgui_tools::typed(REMOTE_FILE, file_text, file).destructive()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use omgui_settings_api::RemoteHost;

    use crate::{AgentSocket, Endpoint, Prompt};

    fn entry() -> RemoteHost {
        RemoteHost {
            host: "127.0.0.1".into(), user: Some("tester".into()), port: Some(1), proxy_jump: None,
            allowed_paths: Vec::new(), read_only: false, commands: true, auto_approve: false,
        }
    }

    fn host(entry: RemoteHost) -> Host {
        Host {
            name: "build".into(),
            target: Endpoint { alias: "build".into(), hostname: "127.0.0.1".into(), port: 1, user: "tester".into(), agent: AgentSocket::Default },
            jumps: Vec::new(),
            entry,
        }
    }

    fn service(prompts: Arc<PromptQueue>) -> Arc<RemoteService> {
        Arc::new(RemoteService::new(
            Audit::memory(),
            prompts,
            RemoteServiceConfig { known_hosts: Vec::new(), known_hosts_write: std::path::PathBuf::from("known_hosts"), agent: None },
            || omgui_trust::NodeIdentity::generate().map(|id| Arc::new(id) as _),
        ))
    }

    async fn approval_id(prompts: &PromptQueue) -> u64 {
        for _ in 0..200 {
            if let Some(view) = prompts.pending().into_iter().find(|view| matches!(&view.prompt, Prompt::Approval(_))) {
                return view.id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no approval prompt appeared");
    }

    fn bash(host: &str) -> BashArgs {
        BashArgs { host: host.to_owned(), command: "true".into(), cwd: None, timeout_secs: Some(5) }
    }

    #[tokio::test]
    async fn session_approval_is_bound_to_the_host_identity_and_policy() {
        let prompts = Arc::new(PromptQueue::new());
        let service = service(prompts.clone());
        let host = host(entry());
        service.hosts().replace_all([host.clone()]);
        let (host, generation) = service.hosts().snapshot("build").unwrap();

        let first = tokio::spawn({
            let service = Arc::clone(&service);
            let host = host.clone();
            async move { service.approve("s", &host, generation, Action::Command, "true", String::new()).await }
        });
        let id = approval_id(&prompts).await;
        assert!(prompts.answer(id, Approval::AllowSession));
        first.await.unwrap().unwrap();

        service.approve("s", &host, generation, Action::Command, "true", String::new()).await.unwrap();
        assert!(prompts.pending().is_empty());

        let mut tightened = host;
        tightened.entry.commands = false;
        service.hosts().replace_all([tightened]);
        let (tightened, tightened_generation) = service.hosts().snapshot("build").unwrap();
        let second = tokio::spawn({
            let service = Arc::clone(&service);
            async move { service.approve("s", &tightened, tightened_generation, Action::Command, "true", String::new()).await }
        });
        let id = tokio::time::timeout(Duration::from_secs(5), approval_id(&prompts))
            .await.expect("a changed host must ask again");
        assert!(prompts.answer(id, Approval::Deny { reason: Some("changed".into()) }));
        assert!(second.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn removing_a_host_while_approval_is_pending_refuses_before_connecting() {
        let prompts = Arc::new(PromptQueue::new());
        let service = service(prompts.clone());
        service.hosts().replace_all([host(entry())]);
        let task = tokio::spawn({
            let service = Arc::clone(&service);
            let args = bash("build");
            let cancel = CancellationToken::new();
            async move { service.bash("s", &args, &cancel).await }
        });
        let id = approval_id(&prompts).await;
        service.hosts().replace_all(Vec::<Host>::new());
        assert!(prompts.answer(id, Approval::AllowOnce));
        let error = task.await.unwrap().expect_err("a removed host must be refused");
        assert!(error.message.contains("not configured") || error.message.contains("changed"), "unexpected error: {}", error.message);
    }

    #[tokio::test]
    async fn removing_and_readding_an_identical_host_requires_a_new_approval() {
        let prompts = Arc::new(PromptQueue::new());
        let service = service(prompts.clone());
        let host = host(entry());
        service.hosts().replace_all([host.clone()]);
        let (host, generation) = service.hosts().snapshot("build").unwrap();

        let first = tokio::spawn({
            let service = Arc::clone(&service);
            let host = host.clone();
            async move { service.approve("s", &host, generation, Action::Command, "true", String::new()).await }
        });
        let id = approval_id(&prompts).await;
        assert!(prompts.answer(id, Approval::AllowSession));
        first.await.unwrap().unwrap();

        service.hosts().replace_all(Vec::<Host>::new());
        service.hosts().replace_all([host.clone()]);
        let (readded, readded_generation) = service.hosts().snapshot("build").unwrap();
        assert_eq!(readded, host, "the regression must re-add an identical host");
        assert_ne!(readded_generation, generation, "a re-added entry must take a new generation");

        let second = tokio::spawn({
            let service = Arc::clone(&service);
            async move { service.approve("s", &readded, readded_generation, Action::Command, "true", String::new()).await }
        });
        let id = tokio::time::timeout(Duration::from_secs(5), approval_id(&prompts))
            .await.expect("a re-added host must ask again");
        assert!(prompts.answer(id, Approval::Deny { reason: Some("re-added".into()) }));
        assert!(second.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn removing_and_readding_an_identical_host_while_pending_refuses() {
        let prompts = Arc::new(PromptQueue::new());
        let service = service(prompts.clone());
        let host = host(entry());
        service.hosts().replace_all([host.clone()]);
        let task = tokio::spawn({
            let service = Arc::clone(&service);
            let args = bash("build");
            let cancel = CancellationToken::new();
            async move { service.bash("s", &args, &cancel).await }
        });
        let id = approval_id(&prompts).await;
        service.hosts().replace_all(Vec::<Host>::new());
        service.hosts().replace_all([host]);
        assert!(prompts.answer(id, Approval::AllowOnce));
        let error = task.await.unwrap().expect_err("a re-added host must not honor the old approval");
        assert!(error.message.contains("changed while approval was pending"), "unexpected error: {}", error.message);
    }

    #[tokio::test]
    async fn tightening_a_host_while_approval_is_pending_refuses_before_connecting() {
        let prompts = Arc::new(PromptQueue::new());
        let service = service(prompts.clone());
        let host = host(entry());
        service.hosts().replace_all([host.clone()]);
        let task = tokio::spawn({
            let service = Arc::clone(&service);
            let args = bash("build");
            let cancel = CancellationToken::new();
            async move { service.bash("s", &args, &cancel).await }
        });
        let id = approval_id(&prompts).await;
        let mut tightened = host;
        tightened.entry.commands = false;
        service.hosts().replace_all([tightened]);
        assert!(prompts.answer(id, Approval::AllowSession));
        let error = task.await.unwrap().expect_err("a tightened host must be refused");
        assert!(error.message.contains("changed while approval was pending"), "unexpected error: {}", error.message);
    }

    #[test]
    fn remote_actions_map_to_ssh_grant_actions() {
        assert_eq!(ssh_action(Action::Read), SshAction::Read);
        assert_eq!(ssh_action(Action::List), SshAction::Read);
        assert_eq!(ssh_action(Action::Write), SshAction::Write);
        assert_eq!(ssh_action(Action::Edit), SshAction::Write);
        assert_eq!(ssh_action(Action::Command), SshAction::Exec);
        assert_eq!(ssh_action(Action::Terminal), SshAction::Exec);
    }

    #[tokio::test]
    async fn peer_driven_remote_calls_require_a_live_grant_and_recheck_after_approval() {
        let prompts = Arc::new(PromptQueue::new());
        let service = service(prompts.clone());
        let allowed = Arc::new(AtomicBool::new(false));
        let permit = Arc::clone(&allowed);
        service.set_peer_authority(move |_, _, _| permit.load(Ordering::SeqCst));
        service.hosts().replace_all([host(entry())]);
        let args = bash("build");
        let error = service.bash("s", &args, &CancellationToken::new()).await.expect_err("no live grant");
        assert_eq!(error.code, Errc::PermissionDenied);
        assert!(prompts.pending().is_empty(), "no approval is asked without a grant");

        allowed.store(true, Ordering::SeqCst);
        let task = tokio::spawn({
            let service = Arc::clone(&service);
            let args = bash("build");
            async move { service.bash("s", &args, &CancellationToken::new()).await }
        });
        let id = approval_id(&prompts).await;
        allowed.store(false, Ordering::SeqCst);
        assert!(prompts.answer(id, Approval::AllowOnce));
        let error = task.await.unwrap().expect_err("a grant revoked during approval must refuse before connecting");
        assert_eq!(error.code, Errc::PermissionDenied);
        assert!(error.message.contains("live SSH grant"), "unexpected error: {}", error.message);
    }

    #[tokio::test]
    async fn peer_checks_use_the_matching_host_action_and_current_host_policy() {
        let remote = service(Arc::new(PromptQueue::new()));
        let allowed = Arc::new(AtomicBool::new(true));
        let permit = Arc::clone(&allowed);
        remote.set_peer_authority(move |session, host, action| {
            permit.load(Ordering::SeqCst) && session == "s" && host == "build" && action == SshAction::Read
        });
        let mut restricted = entry();
        restricted.allowed_paths = vec!["/srv".into()];
        restricted.read_only = true;
        restricted.commands = false;
        remote.hosts().replace_all([host(restricted.clone())]);
        remote.check_peer_access("s", "build", Action::Read, Some("/srv/x")).unwrap();
        remote.check_peer_access("s", "build", Action::List, Some("/srv")).unwrap();
        assert!(remote.check_peer_access("s", "build", Action::Read, Some("/etc/x")).is_err());
        assert!(remote.check_peer_access("s", "build", Action::Write, Some("/srv/x")).is_err());
        assert!(remote.check_peer_access("s", "build", Action::Command, None).is_err());
        assert!(remote.check_peer_access("other", "build", Action::Read, Some("/srv/x")).is_err());
        assert!(remote.check_peer_access("s", "other", Action::Read, None).is_err());

        let mut open = restricted;
        open.read_only = false;
        open.commands = true;
        remote.hosts().replace_all([host(open)]);
        assert!(remote.check_peer_access("s", "build", Action::Write, Some("/srv/x")).is_err(), "the grant must match the action");
        let mut retargeted = entry();
        retargeted.allowed_paths = vec!["/other".into()];
        retargeted.commands = true;
        remote.hosts().replace_all([host(retargeted)]);
        assert!(remote.check_peer_access("s", "build", Action::Read, Some("/srv/x")).is_err(), "current host paths apply");

        allowed.store(false, Ordering::SeqCst);
        assert!(remote.check_peer_access("s", "build", Action::Read, None).is_err(), "a revoked grant stops access");

        let local = service(Arc::new(PromptQueue::new()));
        let mut open = entry();
        open.allowed_paths = vec!["/srv".into()];
        local.hosts().replace_all([host(open)]);
        local.check_peer_access("local", "build", Action::Command, Some("/srv/x")).unwrap();
    }

    #[tokio::test]
    async fn peer_driven_file_operations_are_refused_before_connecting_without_a_grant() {
        let prompts = Arc::new(PromptQueue::new());
        let service = service(prompts.clone());
        service.set_peer_authority(|_, _, _| false);
        let mut open = entry();
        open.allowed_paths = vec!["/srv".into()];
        service.hosts().replace_all([host(open)]);
        let mut target = String::new();
        let error = service.file_inner("s", "build", "/srv/x", &FileOp::Read, Action::Read, &mut target).await.expect_err("read needs a grant");
        assert_eq!(error.code, Errc::PermissionDenied);
        assert!(error.message.contains("live SSH grant"), "unexpected error: {}", error.message);
        let error = service.file_inner("s", "build", "/srv/x", &FileOp::Write(b"x".to_vec()), Action::Write, &mut target).await.expect_err("write needs a grant");
        assert_eq!(error.code, Errc::PermissionDenied);
        assert!(error.message.contains("live SSH grant"), "unexpected error: {}", error.message);
        assert!(prompts.pending().is_empty(), "writes must not ask for approval without a grant");
    }
}
