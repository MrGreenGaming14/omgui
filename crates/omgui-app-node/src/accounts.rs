use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_harness::omp::{
    HARNESS as OMP_HARNESS, OmpProgram,
    account::{OmpAccount, OmpLaunch, OmpService, OmpSettingsValidator},
};
use omgui_harness::registry::HARNESSES;
use omgui_models::service::{Backend, FilesSource, Parts};
use omgui_settings::app::{Config, ConfigStore};
use omgui_settings::models::login::{
    Auth, Credential, LoginUpdate, ProviderEntry, ProviderKey, Removal, UrlOpener,
};
use omgui_util::LockExt;
use omgui_util::error::{Errc, Result as UtilResult, fail};
use omgui_util::text::{is_http_url, random_hex};
use serde::Serialize;
use tokio::sync::{Mutex as AsyncMutex, watch};

use crate::operation_error;
use crate::runtime::{Lease, blocking};

const MAX_WAIT_MS: u32 = 30_000;
const MAX_FINISHED_SESSIONS: usize = 16;
const MAX_INPUT_BYTES: usize = 16_384;
const MAX_URL_BYTES: usize = 8_192;

static WORKSPACES: LazyLock<Mutex<HashMap<PathBuf, Arc<WorkspaceAccounts>>>> =
    LazyLock::new(Mutex::default);

struct CachedBackend {
    executables: BTreeMap<String, PathBuf>,
    backend: Backend,
}

struct TicketEntry {
    backend: Backend,
    entry: ProviderEntry,
    credential: Credential,
}

#[derive(Default)]
struct WorkspaceAccounts {
    backend: AsyncMutex<Option<CachedBackend>>,
    providers: Mutex<Vec<ProviderEntry>>,
    logins: Mutex<HashMap<String, Arc<LoginSession>>>,
    tickets: Mutex<HashMap<String, TicketEntry>>,
}

struct LoginSession {
    key: ProviderKey,
    backend: Backend,
    tx: watch::Sender<LoginState>,
    created_order: u64,
}

struct HostUrlOpener;

impl UrlOpener for HostUrlOpener {
    fn open_url(&self, url: &str) -> UtilResult<()> {
        if sanitized_http_url(url).is_none() {
            return fail(Errc::InvalidArgument, "Refusing to open a non-web URL");
        }
        Ok(())
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportProviderKey {
    harness: String,
    provider: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum RemovalKind {
    Listed,
    Command,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum ExportAuth {
    Login {
        signed_in: bool,
        account: Option<String>,
    },
    ApiKey {
        configured_via: Option<String>,
        instructions: String,
    },
    Unavailable {
        reason: String,
    },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportProviderEntry {
    key: ExportProviderKey,
    name: String,
    harness_name: String,
    removal: RemovalKind,
    auth: ExportAuth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum LoginPhase {
    Starting,
    Browser,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginPrompt {
    message: String,
    placeholder: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct LoginState {
    session_id: String,
    seq: u32,
    phase: LoginPhase,
    url: Option<String>,
    copy_url: Option<String>,
    url_seq: Option<u32>,
    auto_open: bool,
    instructions: Option<String>,
    progress: Option<String>,
    prompt: Option<LoginPrompt>,
    account: Option<String>,
    error: Option<String>,
}

impl LoginState {
    fn new(session_id: String, auto_open: bool) -> Self {
        Self {
            session_id,
            seq: 1,
            phase: LoginPhase::Starting,
            url: None,
            copy_url: None,
            url_seq: None,
            auto_open,
            instructions: None,
            progress: None,
            prompt: None,
            account: None,
            error: None,
        }
    }

    fn is_running(&self) -> bool {
        matches!(self.phase, LoginPhase::Starting | LoginPhase::Browser)
    }

    fn is_terminal(&self) -> bool {
        !self.is_running()
    }

    fn apply(&mut self, update: LoginUpdate) -> bool {
        if !self.is_running() {
            return false;
        }
        match update {
            LoginUpdate::Url {
                url,
                launch_url,
                instructions,
            } => {
                let safe_url = sanitized_http_url(&url);
                let safe_copy = launch_url
                    .as_deref()
                    .and_then(sanitized_http_url)
                    .or_else(|| safe_url.clone());
                self.seq = self.seq.saturating_add(1);
                self.phase = LoginPhase::Browser;
                self.url = safe_url.clone();
                self.copy_url = safe_copy;
                self.url_seq = safe_url.map(|_| self.seq);
                self.instructions = instructions;
                self.progress = None;
                self.prompt = None;
                true
            }
            LoginUpdate::Progress(message) => {
                self.seq = self.seq.saturating_add(1);
                self.progress = Some(message);
                true
            }
            LoginUpdate::Prompt {
                message,
                placeholder,
            } => {
                if self.phase != LoginPhase::Browser {
                    return false;
                }
                self.seq = self.seq.saturating_add(1);
                self.prompt = Some(LoginPrompt {
                    message,
                    placeholder,
                });
                true
            }
            LoginUpdate::Succeeded { account } => {
                self.seq = self.seq.saturating_add(1);
                self.phase = LoginPhase::Succeeded;
                self.account = account;
                self.prompt = None;
                true
            }
            LoginUpdate::Failed(message) => {
                self.seq = self.seq.saturating_add(1);
                self.phase = LoginPhase::Failed;
                self.error = Some(message);
                self.prompt = None;
                true
            }
            LoginUpdate::Cancelled => {
                self.seq = self.seq.saturating_add(1);
                self.phase = LoginPhase::Cancelled;
                self.prompt = None;
                true
            }
        }
    }

    fn submit_input(&mut self) -> bool {
        if self.phase != LoginPhase::Browser || self.prompt.is_none() {
            return false;
        }
        self.seq = self.seq.saturating_add(1);
        self.prompt = None;
        true
    }

    fn cancel(&mut self) -> bool {
        if !self.is_running() {
            return false;
        }
        self.seq = self.seq.saturating_add(1);
        self.phase = LoginPhase::Cancelled;
        self.prompt = None;
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportCredential {
    ticket: String,
    label: String,
    detail: String,
    active: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SignOutResult {
    remaining_source: Option<String>,
}

fn sanitized_http_url(raw: &str) -> Option<String> {
    (raw.len() <= MAX_URL_BYTES && is_http_url(raw) && !raw.chars().any(char::is_control))
        .then(|| raw.to_owned())
}

fn removal_kind(removal: &Removal) -> RemovalKind {
    match removal {
        Removal::Listed => RemovalKind::Listed,
        Removal::Command(_) => RemovalKind::Command,
        Removal::Unsupported => RemovalKind::Unsupported,
    }
}

fn export_provider(entry: &ProviderEntry) -> ExportProviderEntry {
    let auth = match &entry.auth {
        Auth::Login { signed_in, account } => ExportAuth::Login {
            signed_in: *signed_in,
            account: account.clone(),
        },
        Auth::ApiKey {
            configured_via,
            instructions,
        } => ExportAuth::ApiKey {
            configured_via: configured_via.clone(),
            instructions: instructions.clone(),
        },
        Auth::Unavailable { reason } => ExportAuth::Unavailable {
            reason: reason.clone(),
        },
    };
    ExportProviderEntry {
        key: ExportProviderKey {
            harness: entry.key.harness.clone(),
            provider: entry.key.provider.clone(),
        },
        name: entry.name.clone(),
        harness_name: entry.harness_name.clone(),
        removal: removal_kind(&entry.removal),
        auth,
    }
}

fn export_providers(entries: &[ProviderEntry]) -> Result<String> {
    let exported: Vec<ExportProviderEntry> = entries.iter().map(export_provider).collect();
    serde_json::to_string(&exported).map_err(|e| operation_error("Serialize account providers", e))
}

fn export_credentials(
    credentials: Vec<Credential>,
    mut issue_ticket: impl FnMut() -> String,
) -> (Vec<ExportCredential>, Vec<(String, Credential)>) {
    let mut exported = Vec::with_capacity(credentials.len());
    let mut issued = Vec::with_capacity(credentials.len());
    for credential in credentials {
        let ticket = issue_ticket();
        exported.push(ExportCredential {
            ticket: ticket.clone(),
            label: credential.label.clone(),
            detail: credential.detail.clone(),
            active: credential.active,
        });
        issued.push((ticket, credential));
    }
    (exported, issued)
}

fn validate_key_part(kind: &str, value: &str) -> Result<()> {
    if !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, format!("Invalid {kind} identifier")))
    }
}

fn validate_session_id(kind: &str, value: &str) -> Result<()> {
    if value.len() == 32
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, format!("Invalid {kind}")))
    }
}

fn validate_login_input(text: &str) -> Result<()> {
    if !text.trim().is_empty() && text.len() <= MAX_INPUT_BYTES && !text.contains('\0') {
        Ok(())
    } else {
        Err(Error::new(Status::InvalidArg, "Invalid login input"))
    }
}

fn workspace_accounts(data_dir: &Path) -> Arc<WorkspaceAccounts> {
    WORKSPACES
        .locked()
        .entry(data_dir.to_path_buf())
        .or_default()
        .clone()
}

fn load_config(data: &Path) -> Result<Config> {
    ConfigStore::in_dir(data)
        .load()
        .map_err(|e| operation_error("Load account settings", e))
}

fn build_backend(config: &Config) -> Backend {
    let omp_path = config
        .harness
        .executables
        .get(OMP_HARNESS)
        .cloned()
        .unwrap_or_else(|| PathBuf::from(OMP_HARNESS));
    let launch = OmpLaunch {
        executable: OmpProgram::from(omp_path),
        ..OmpLaunch::default()
    };
    let rpc = Arc::new(OmpService::new(launch.clone()));
    let omp_account = Arc::new(OmpAccount {
        rpc: rpc.clone(),
        opener: Arc::new(HostUrlOpener),
        launch: launch.clone(),
    });
    let validator = Arc::new(OmpSettingsValidator::new(launch.executable.clone()));
    let harnesses: Vec<_> = HARNESSES
        .iter()
        .filter_map(|row| (row.account)(config.harness.executables.get(row.id).cloned()))
        .collect();
    Backend::new(Parts {
        rpc,
        omp_account,
        files: FilesSource::Resolve(Arc::new(launch)),
        validator,
        harnesses,
    })
}

async fn workspace_backend(workspace: &WorkspaceAccounts, data_dir: &Path) -> Result<Backend> {
    let dir = data_dir.to_owned();
    let config = blocking(move || load_config(&dir)).await?;
    let mut cached = workspace.backend.lock().await;
    if let Some(current) = cached.as_ref()
        && current.executables == config.harness.executables
    {
        return Ok(current.backend.clone());
    }
    let backend = build_backend(&config);
    *workspace.providers.locked() = Vec::new();
    *cached = Some(CachedBackend {
        executables: config.harness.executables,
        backend: backend.clone(),
    });
    Ok(backend)
}

pub(crate) async fn models_backend(lease: &Lease) -> Result<Backend> {
    workspace_backend(&workspace_accounts(lease.data_dir()), lease.data_dir()).await
}

async fn provider_entry(
    workspace: &WorkspaceAccounts,
    backend: &Backend,
    key: &ProviderKey,
) -> ProviderEntry {
    let cached = workspace
        .providers
        .locked()
        .iter()
        .find(|entry| &entry.key == key)
        .cloned();
    if let Some(entry) = cached {
        return entry;
    }
    let refreshed = backend.providers().await;
    let found = refreshed.iter().find(|entry| &entry.key == key).cloned();
    *workspace.providers.locked() = refreshed;
    found.unwrap_or_else(|| ProviderEntry {
        removal: Removal::Unsupported,
        key: key.clone(),
        name: key.provider.clone(),
        harness_name: key.harness.clone(),
        auth: Auth::Unavailable {
            reason: "Provider is not available".into(),
        },
    })
}

fn next_order() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[napi]
pub(crate) async fn accounts_list(data_dir: String) -> Result<String> {
    let lease = Lease::acquire(data_dir).await?;
    let data = lease.data_dir().to_owned();
    let workspace = workspace_accounts(&data);
    drop(lease);
    let backend = workspace_backend(&workspace, &data).await?;
    let entries = backend.providers().await;
    let encoded = export_providers(&entries)?;
    *workspace.providers.locked() = entries;
    Ok(encoded)
}

#[napi]
pub(crate) async fn accounts_login(
    data_dir: String,
    harness: String,
    provider: String,
) -> Result<String> {
    validate_key_part("harness", &harness)?;
    validate_key_part("provider", &provider)?;
    let lease = Lease::acquire(data_dir).await?;
    let data = lease.data_dir().to_owned();
    let workspace = workspace_accounts(&data);
    drop(lease);

    let backend = workspace_backend(&workspace, &data).await?;
    let key = ProviderKey::new(&harness, &provider);
    let entry = provider_entry(&workspace, &backend, &key).await;
    if !matches!(entry.auth, Auth::Login { .. }) {
        return Err(Error::from_reason("This provider does not support sign in."));
    }

    let session_id = random_hex(16);
    let initial = LoginState::new(session_id.clone(), harness == OMP_HARNESS);
    let (tx, _) = watch::channel(initial.clone());
    let session = Arc::new(LoginSession {
        key: key.clone(),
        backend: backend.clone(),
        tx,
        created_order: next_order(),
    });

    {
        let mut logins = workspace.logins.locked();
        if logins
            .values()
            .any(|existing| existing.key == key && existing.tx.borrow().is_running())
        {
            return Err(Error::from_reason(
                "A sign in is already running for this provider.",
            ));
        }
        // Evict older finished sessions while preserving active ones.
        let mut finished: Vec<(String, u64)> = logins
            .iter()
            .filter(|(_, s)| {
                s.key == key || s.tx.borrow().is_terminal()
            })
            .map(|(id, s)| (id.clone(), s.created_order))
            .collect();
        finished.sort_by_key(|(_, order)| *order);
        let remove_count = finished.len().saturating_sub(MAX_FINISHED_SESSIONS);
        for (id, _) in finished.into_iter().take(remove_count) {
            logins.remove(&id);
        }
        logins.retain(|_, s| !(s.key == key && s.tx.borrow().is_terminal()));
        logins.insert(session_id.clone(), session.clone());
    }

    let mut updates = backend.login(key.clone());
    let watcher_workspace = workspace.clone();
    let watcher_session = session.clone();
    tokio::spawn(async move {
        while let Some(update) = updates.recv().await {
            if let LoginUpdate::Succeeded { account } = &update {
                let mut providers = watcher_workspace.providers.locked();
                if let Some(entry) = providers
                    .iter_mut()
                    .find(|e| e.key == key && matches!(e.auth, Auth::Login { .. }))
                {
                    entry.auth = Auth::Login {
                        signed_in: true,
                        account: account.clone(),
                    };
                }
            }
            watcher_session.tx.send_if_modified(|state| state.apply(update));
            if watcher_session.tx.borrow().is_terminal() {
                break;
            }
        }
        watcher_session.tx.send_if_modified(|state| {
            if state.is_running() {
                state.apply(LoginUpdate::Failed("Sign in ended unexpectedly".into()))
            } else {
                false
            }
        });
    });

    serde_json::to_string(&initial).map_err(|e| operation_error("Serialize login state", e))
}

#[napi]
pub(crate) async fn accounts_login_updates(
    data_dir: String,
    session_id: String,
    known_seq: Option<u32>,
    wait_ms: Option<u32>,
) -> Result<Option<String>> {
    validate_session_id("login session id", &session_id)?;
    let lease = Lease::acquire(data_dir).await?;
    let workspace = workspace_accounts(lease.data_dir());
    drop(lease);

    let Some(session) = workspace.logins.locked().get(&session_id).cloned() else {
        return Ok(None);
    };
    let mut rx = session.tx.subscribe();
    let ready = |state: &LoginState| {
        known_seq.is_none_or(|seq| state.seq > seq) || state.is_terminal()
    };
    let current_ready = ready(&rx.borrow_and_update());
    let wait = Duration::from_millis(u64::from(wait_ms.unwrap_or(0).min(MAX_WAIT_MS)));
    if !current_ready && !wait.is_zero() {
        let _ = tokio::time::timeout(wait, rx.wait_for(ready)).await;
    }
    let snapshot = rx.borrow().clone();
    serde_json::to_string(&snapshot)
        .map(Some)
        .map_err(|e| operation_error("Serialize login state", e))
}

#[napi]
pub(crate) async fn accounts_login_input(
    data_dir: String,
    session_id: String,
    text: String,
) -> Result<()> {
    validate_session_id("login session id", &session_id)?;
    validate_login_input(&text)?;
    let lease = Lease::acquire(data_dir).await?;
    let workspace = workspace_accounts(lease.data_dir());
    drop(lease);

    let session = workspace
        .logins
        .locked()
        .get(&session_id)
        .cloned()
        .ok_or_else(|| Error::from_reason("Sign in session is no longer active."))?;
    let mut accepted = false;
    session.tx.send_if_modified(|state| {
        accepted = state.submit_input();
        accepted
    });
    if !accepted {
        return Err(Error::from_reason("No login prompt is waiting for input."));
    }
    session.backend.submit_input(&session.key, text);
    Ok(())
}

#[napi]
pub(crate) async fn accounts_login_cancel(data_dir: String, session_id: String) -> Result<()> {
    validate_session_id("login session id", &session_id)?;
    let lease = Lease::acquire(data_dir).await?;
    let workspace = workspace_accounts(lease.data_dir());
    drop(lease);

    let Some(session) = workspace.logins.locked().get(&session_id).cloned() else {
        return Ok(());
    };
    let mut cancelled = false;
    session.tx.send_if_modified(|state| {
        cancelled = state.cancel();
        cancelled
    });
    if cancelled {
        session.backend.cancel(&session.key);
    }
    Ok(())
}

#[napi]
pub(crate) async fn accounts_credentials(
    data_dir: String,
    harness: String,
    provider: String,
) -> Result<String> {
    validate_key_part("harness", &harness)?;
    validate_key_part("provider", &provider)?;
    let lease = Lease::acquire(data_dir).await?;
    let data = lease.data_dir().to_owned();
    let workspace = workspace_accounts(&data);
    drop(lease);

    let backend = workspace_backend(&workspace, &data).await?;
    let key = ProviderKey::new(&harness, &provider);
    let entry = provider_entry(&workspace, &backend, &key).await;
    if entry.removal == Removal::Unsupported || !matches!(entry.auth, Auth::Login { signed_in: true, .. }) {
        return Err(Error::from_reason("This provider has no removable sign in."));
    }
    let credentials = backend
        .credentials(&entry)
        .await
        .map_err(|e| operation_error("Read stored sign ins", e))?;
    let (exported, issued) = export_credentials(credentials, || random_hex(16));
    {
        let mut tickets = workspace.tickets.locked();
        tickets.retain(|_, item| item.entry.key != key);
        for (ticket, credential) in issued {
            tickets.insert(
                ticket,
                TicketEntry {
                    backend: backend.clone(),
                    entry: entry.clone(),
                    credential,
                },
            );
        }
    }
    serde_json::to_string(&exported).map_err(|e| operation_error("Serialize credentials", e))
}

#[napi]
pub(crate) async fn accounts_sign_out(
    data_dir: String,
    harness: String,
    provider: String,
    ticket: String,
) -> Result<String> {
    validate_key_part("harness", &harness)?;
    validate_key_part("provider", &provider)?;
    validate_session_id("sign-out ticket", &ticket)?;
    let lease = Lease::acquire(data_dir).await?;
    let workspace = workspace_accounts(lease.data_dir());
    drop(lease);

    let key = ProviderKey::new(&harness, &provider);
    let found = {
        let mut tickets = workspace.tickets.locked();
        let taken = tickets
            .get(&ticket)
            .is_some_and(|item| item.entry.key == key)
            .then(|| tickets.remove(&ticket))
            .flatten();
        tickets.retain(|_, item| item.entry.key != key);
        taken
    };
    let Some(TicketEntry {
        backend,
        entry,
        credential,
    }) = found
    else {
        return Err(Error::from_reason(
            "The stored sign in confirmation expired. Check the account again.",
        ));
    };

    let remaining_source = backend
        .sign_out(&entry, &credential)
        .await
        .map_err(|e| operation_error("Sign out", e))?;
    serde_json::to_string(&SignOutResult { remaining_source })
        .map_err(|e| operation_error("Serialize sign-out result", e))
}

/// Exercise file-backed screens without resolving paths through the installed omp.
#[cfg(test)]
pub(crate) async fn with_model_files(run: impl AsyncFnOnce(&str)) {
    use omgui_settings::models::files::OmpFiles;

    crate::runtime::test_host::with_workspace(async |dir| {
        let root = Path::new(dir);
        let launch = OmpLaunch {
            executable: root.join("uninstalled-omp").into(),
            ..OmpLaunch::default()
        };
        let rpc = Arc::new(OmpService::new(launch.clone()));
        let backend = Backend::new(Parts {
            files: FilesSource::Fixed(OmpFiles::new(root)),
            harnesses: Vec::new(),
            validator: Arc::new(OmpSettingsValidator::new(launch.executable.clone())),
            omp_account: Arc::new(OmpAccount { rpc: rpc.clone(), opener: Arc::new(HostUrlOpener), launch }),
            rpc,
        });
        *workspace_accounts(root).backend.lock().await = Some(CachedBackend {
            executables: Config::default().harness.executables,
            backend,
        });
        run(dir).await;
        WORKSPACES.locked().remove(root);
    }).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::test_host::response;

    #[tokio::test]
    async fn stale_provider_fails_login_and_cannot_be_used_for_sign_out() {
        with_model_files(async |dir| {
            // A provider can still be displayed after its harness becomes unavailable.
            let harness = "removed";
            let provider = "example";
            workspace_accounts(Path::new(dir)).providers.locked().push(ProviderEntry {
                key: ProviderKey::new(harness, provider),
                name: "Example".into(),
                harness_name: "Removed".into(),
                removal: Removal::Listed,
                auth: Auth::Login { signed_in: false, account: None },
            });
            let initial = response(accounts_login(dir.into(), harness.into(), provider.into()).await);
            let id = initial["sessionId"].as_str().unwrap();
            let seq = initial["seq"].as_u64().unwrap() as u32;
            let update = accounts_login_updates(dir.into(), id.into(), Some(seq), Some(2000)).await.unwrap().unwrap();
            let failed: serde_json::Value = serde_json::from_str(&update).unwrap();
            assert_eq!(failed["phase"], "failed");
            assert!(failed["error"].as_str().unwrap().contains("unknown harness"));
            assert!(failed["seq"].as_u64().unwrap() > u64::from(seq));
            assert_eq!(accounts_login_input(dir.into(), id.into(), "late".into()).await.unwrap_err().reason,
                "No login prompt is waiting for input.");
            accounts_login_cancel(dir.into(), id.into()).await.unwrap();
            let after = accounts_login_updates(dir.into(), id.into(), None, None).await.unwrap();
            assert_eq!(after, Some(update));

            let error = accounts_credentials(dir.into(), harness.into(), provider.into()).await.unwrap_err();
            assert!(error.reason.contains("no removable sign in"));
            let error = accounts_sign_out(dir.into(), harness.into(), provider.into(), id.into()).await.unwrap_err();
            assert!(error.reason.contains("confirmation expired"));

            std::fs::write(Path::new(dir).join("config.toml"), "[").unwrap();
            assert!(accounts_list(dir.into()).await.unwrap_err().reason.starts_with("Load account settings:"));
        }).await;
    }

    #[test]
    fn maps_provider_entries_without_exposing_raw_tokens_or_unsupported_removal() {
        let login = export_provider(&ProviderEntry {
            removal: Removal::Listed,
            key: ProviderKey::new("omp", "anthropic"),
            name: "Anthropic".into(),
            harness_name: "omp".into(),
            auth: Auth::Login {
                signed_in: true,
                account: Some("a•••@e•••.org".into()),
            },
        });
        assert_eq!(login.removal, RemovalKind::Listed);
        assert_eq!(
            login.auth,
            ExportAuth::Login {
                signed_in: true,
                account: Some("a•••@e•••.org".into()),
            }
        );

        let api_key = export_provider(&ProviderEntry {
            removal: Removal::Unsupported,
            key: ProviderKey::new("omp", "openai"),
            name: "openai".into(),
            harness_name: "omp API keys".into(),
            auth: Auth::ApiKey {
                configured_via: Some("OPENAI_API_KEY".into()),
                instructions: "Configured through OPENAI_API_KEY.".into(),
            },
        });
        assert_eq!(api_key.removal, RemovalKind::Unsupported);
        assert_eq!(
            api_key.auth,
            ExportAuth::ApiKey {
                configured_via: Some("OPENAI_API_KEY".into()),
                instructions: "Configured through OPENAI_API_KEY.".into(),
            }
        );

        let unavailable = export_provider(&ProviderEntry {
            removal: Removal::Unsupported,
            key: ProviderKey::new("codex", "codex"),
            name: "Codex".into(),
            harness_name: "Codex".into(),
            auth: Auth::Unavailable {
                reason: "codex not found".into(),
            },
        });
        assert_eq!(
            unavailable.auth,
            ExportAuth::Unavailable {
                reason: "codex not found".into(),
            }
        );
    }

    #[test]
    fn login_state_transitions_match_signin_lifecycle_and_reject_unsafe_urls() {
        let mut state = LoginState::new("0123456789abcdef0123456789abcdef".into(), true);
        assert_eq!(state.phase, LoginPhase::Starting);
        assert!(state.is_running());

        // Prompts before Browser phase are ignored just like signin.rs.
        assert!(!state.apply(LoginUpdate::Prompt {
            message: "Early".into(),
            placeholder: None,
        }));

        assert!(state.apply(LoginUpdate::Url {
            url: "https://auth.example/login".into(),
            launch_url: Some("http://localhost:9999/callback".into()),
            instructions: Some("Finish in browser".into()),
        }));
        assert_eq!(state.phase, LoginPhase::Browser);
        assert_eq!(state.url.as_deref(), Some("https://auth.example/login"));
        assert_eq!(
            state.copy_url.as_deref(),
            Some("http://localhost:9999/callback")
        );
        let url_seq = state.url_seq;
        assert!(url_seq.is_some());

        assert!(state.apply(LoginUpdate::Progress("Waiting...".into())));
        assert_eq!(state.url_seq, url_seq);

        assert!(state.apply(LoginUpdate::Prompt {
            message: "Paste code".into(),
            placeholder: Some("code".into()),
        }));
        assert_eq!(
            state.prompt,
            Some(LoginPrompt {
                message: "Paste code".into(),
                placeholder: Some("code".into()),
            })
        );
        assert!(state.submit_input());
        assert_eq!(state.prompt, None);

        // Unsafe URLs are stripped rather than forwarded.
        assert!(state.apply(LoginUpdate::Url {
            url: "javascript:alert(1)".into(),
            launch_url: Some("file:///etc/passwd".into()),
            instructions: None,
        }));
        assert_eq!(state.url, None);
        assert_eq!(state.copy_url, None);
        assert_eq!(state.url_seq, None);

        assert!(state.cancel());
        assert_eq!(state.phase, LoginPhase::Cancelled);
        assert!(!state.is_running());
        // Updates after terminal cancellation are ignored.
        assert!(!state.apply(LoginUpdate::Succeeded {
            account: Some("alice".into()),
        }));
        assert_eq!(state.phase, LoginPhase::Cancelled);
    }

    #[test]
    fn credentials_export_replaces_numeric_ids_with_opaque_tickets() {
        let mut next = 0u8;
        let (exported, issued) = export_credentials(
            vec![Credential {
                id: Some(42),
                label: "Personal".into(),
                detail: "OAuth".into(),
                active: true,
            }],
            || {
                next += 1;
                format!("{next:032x}")
            },
        );
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0].ticket, "00000000000000000000000000000001");
        assert_eq!(exported[0].label, "Personal");
        assert!(exported[0].active);
        assert_eq!(issued[0].1.id, Some(42));
        let json = serde_json::to_string(&exported).unwrap();
        assert!(!json.contains("42"));
    }

    #[test]
    fn validators_reject_path_traversal_and_control_characters() {
        assert!(validate_key_part("provider", "llama.cpp").is_ok());
        assert!(validate_key_part("provider", "openai-codex").is_ok());
        assert!(validate_key_part("provider", "../secret").is_err());
        assert!(validate_key_part("provider", ".hidden").is_err());
        assert!(validate_key_part("harness", "a/b").is_err());
        assert!(validate_session_id("id", &"a".repeat(32)).is_ok());
        assert!(validate_session_id("id", "bad").is_err());
        assert!(validate_login_input("code").is_ok());
        assert!(validate_login_input("   ").is_err());
        assert!(validate_login_input("a\0b").is_err());
    }
}
