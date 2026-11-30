//! omp outside chat sessions: [`OmpService`], a dedicated `omp --mode rpc --no-session` for sign-in and model listing
//! (restarted when it exited, so no session's history is touched); OAuth logins on it; where omp keeps its files; and
//! [`OmpSettingsValidator`] for edited files.

use super::rpc::{self as wire, Command, RpcClient, SpawnOptions};
use crate::account_support::process;
use crate::kit::rpc::RpcError;
use async_trait::async_trait;
use loa_contracts::harness::{CommandSpec, HarnessAccount, LoginControl, LoginKind, LoginStrategy, LoginUpdate, ModelSettings, SignInMethod, SignInState, UrlOpener, unsupported};
use loa_settings::models::config::OmpConfig;
use loa_settings::models::files::{OmpFiles, OmpFilesResolver, SettingsValidator};
use loa_settings::models::login::OmpProviderAccount;
use loa_settings::models::rpc::{LoginProvider, LoginUiRequest, LogoutAccount, ModelInfo, OmpRpc, UiResponse};
use loa_settings::models::selector::{Selector, THINKING_LEVELS};
use loa_util::LockExt;
use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::exec::NoWindow;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{self, UnboundedSender};

/// How to start omp: the executable, its working directory and extra environment (e.g. `PI_CODING_AGENT_DIR`).
#[derive(Debug, Clone)]
pub struct OmpLaunch {
    pub executable: PathBuf,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
}

impl Default for OmpLaunch {
    fn default() -> Self {
        Self { executable: PathBuf::from("omp"), cwd: None, env: Vec::new() }
    }
}

impl OmpLaunch {
    /// omp's active agent directory (`omp config path`), honouring `PI_CODING_AGENT_DIR` and profiles like omp does.
    fn agent_dir(&self) -> Result<PathBuf> {
        let mut command = std::process::Command::new(loa_util::exec::resolve(&self.executable));
        command.no_window();
        command.args(["config", "path"]).envs(self.env.iter().cloned()).stdin(std::process::Stdio::null());
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        let out = command.output().with_context(|| format!("running {} config path", self.executable.display()))?;
        let dir = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !out.status.success() || dir.is_empty() {
            return fail(Errc::Io, format!("`omp config path` failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(PathBuf::from(dir))
    }
}

#[async_trait]
impl OmpFilesResolver for OmpLaunch {
    async fn resolve(&self) -> Result<OmpFiles> {
        let launch = self.clone();
        Ok(OmpFiles::new(tokio::task::spawn_blocking(move || launch.agent_dir()).await??))
    }
}

/// A failed command is `Errc::Rejected`, anything else a lost connection.
fn rpc_error(err: RpcError) -> Error {
    match err {
        RpcError::Command { command, message, .. } => Error::new(Errc::Rejected, format!("omp {command} failed: {message}")),
        other => Error::new(Errc::Closed, format!("omp RPC connection failed: {other}")),
    }
}

/// The login frame an omp UI request is; a secret input is never one.
fn login_frame(request: wire::UiRequest) -> Option<LoginUiRequest> {
    Some(match request {
        wire::UiRequest::OpenUrl { id, url, launch_url, instructions } => LoginUiRequest::OpenUrl { id, url, launch_url, instructions },
        wire::UiRequest::Notify { id, message, notify_type } => LoginUiRequest::Notify { id, message, notify_type },
        wire::UiRequest::Input { id, title, placeholder, timeout, secret: false } => LoginUiRequest::Input { id, title, placeholder, timeout },
        wire::UiRequest::Cancel { id, target_id } => LoginUiRequest::Cancel { id, target_id },
        _ => return None,
    })
}

/// One running omp, killed on drop; `login` holds the sender of the login receiving its UI frames.
struct Client {
    rpc: RpcClient,
    login: Arc<Mutex<Option<UnboundedSender<LoginUiRequest>>>>,
}

impl Drop for Client {
    fn drop(&mut self) {
        // Dropping the last handle only closes omp's stdin; a replaced or dropped service process ends now.
        self.rpc.kill();
    }
}

impl Client {
    async fn spawn(launch: &OmpLaunch) -> Result<Self> {
        let mut options = SpawnOptions::new(&launch.executable);
        options.args.push("--no-session".into());
        options.cwd = launch.cwd.clone();
        options.env = launch.env.clone();
        let (rpc, mut events) = RpcClient::spawn(options).await.map_err(rpc_error)?;
        let login = Arc::<Mutex<Option<UnboundedSender<LoginUiRequest>>>>::default();
        let (reader, slot) = (rpc.downgrade(), login.clone());
        tokio::spawn(async move {
            while let Some(incoming) = events.recv().await {
                let wire::Incoming::Ui(request) = incoming else { continue };
                let dialog = request.is_dialog().then(|| request.id().to_owned());
                let sender = slot.locked().clone();
                let forwarded = sender.zip(login_frame(request)).is_some_and(|(sender, frame)| sender.send(frame).is_ok());
                // A dialog nobody shows (no login running, a secret prompt) is dismissed so omp doesn't wait.
                if let (false, Some(id), Some(rpc)) = (forwarded, dialog, reader.upgrade()) {
                    let _ = rpc.respond_ui(&wire::UiResponse::Cancelled { id });
                }
            }
        });
        Ok(Self { rpc, login })
    }

    async fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        self.rpc.request(command).await.map_err(rpc_error)
    }
}

/// The [`OmpRpc`] the app holds for its lifetime: starts omp on first use and again after it exited.
pub struct OmpService {
    launch: OmpLaunch,
    client: tokio::sync::Mutex<Option<Arc<Client>>>,
}

impl OmpService {
    pub fn new(launch: OmpLaunch) -> Self {
        Self { launch, client: tokio::sync::Mutex::new(None) }
    }

    async fn client(&self) -> Result<Arc<Client>> {
        let mut slot = self.client.lock().await;
        if let Some(client) = slot.as_ref().filter(|client| !client.rpc.has_exited()) {
            return Ok(client.clone());
        }
        let client = Arc::new(Client::spawn(&self.launch).await?);
        *slot = Some(client.clone());
        Ok(client)
    }

    async fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        self.client().await?.request(command).await
    }
}

#[async_trait]
impl OmpRpc for OmpService {
    async fn get_login_providers(&self) -> Result<Vec<LoginProvider>> {
        #[derive(Deserialize)]
        struct Providers {
            providers: Vec<LoginProvider>,
        }
        Ok(self.request::<Providers>(Command::GetLoginProviders).await?.providers)
    }

    async fn login(&self, provider_id: &str, ui: UnboundedSender<LoginUiRequest>) -> Result<String> {
        let client = self.client().await?;
        {
            let mut slot = client.login.locked();
            if slot.as_ref().is_some_and(|running| !running.is_closed()) {
                return fail(Errc::Rejected, "omp login failed: another login is already running");
            }
            *slot = Some(ui);
        }
        let result = client.request::<Json>(Command::Login { provider_id: provider_id.to_owned() }).await;
        client.login.locked().take();
        result.map(|_| provider_id.to_owned())
    }

    async fn respond_ui(&self, response: UiResponse) -> Result<()> {
        let response = match response {
            UiResponse::Value { id, value } => wire::UiResponse::Value { id, value },
            UiResponse::Cancelled { id, .. } => wire::UiResponse::Cancelled { id },
        };
        self.client().await?.rpc.respond_ui(&response).map_err(rpc_error)
    }

    async fn get_available_models(&self) -> Result<Vec<ModelInfo>> {
        #[derive(Deserialize)]
        struct Models {
            models: Vec<ModelInfo>,
        }
        Ok(self.request::<Models>(Command::GetAvailableModels).await?.models)
    }

    async fn set_model(&self, provider: &str, model_id: &str) -> Result<ModelInfo> {
        self.request(Command::SetModel { provider: provider.to_owned(), model_id: model_id.to_owned() }).await
    }

    async fn get_logout_accounts(&self, provider_id: &str) -> Result<Vec<LogoutAccount>> {
        #[derive(Deserialize)]
        struct Accounts {
            accounts: Vec<LogoutAccount>,
        }
        Ok(self.request::<Accounts>(Command::GetLogoutAccounts { provider_id: provider_id.to_owned() }).await?.accounts)
    }

    async fn logout(&self, provider_id: &str, credential_id: i64) -> Result<Option<String>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Logout {
            #[serde(default)]
            remaining_source: Option<String>,
        }
        Ok(self.request::<Logout>(Command::Logout { provider_id: provider_id.to_owned(), credential_id }).await?.remaining_source)
    }
}

/// omp's sign-in state and default model role, over the same RPC used for provider discovery.
pub struct OmpAccount {
    pub rpc: Arc<dyn OmpRpc>,
    pub opener: Arc<dyn UrlOpener>,
    pub launch: OmpLaunch,
}

impl OmpAccount {
    fn config(&self) -> Result<OmpConfig> {
        OmpConfig::load(&self.launch.agent_dir()?.join("config.yml"))
    }
}

#[async_trait]
impl HarnessAccount for OmpAccount {
    fn id(&self) -> &'static str {
        "omp"
    }

    fn name(&self) -> &'static str {
        "omp"
    }

    async fn sign_in_state(&self) -> SignInState {
        match self.rpc.get_login_providers().await {
            Ok(providers) if providers.iter().any(|provider| provider.authenticated) => SignInState::SignedIn { method: SignInMethod::OAuthToken },
            Ok(_) => SignInState::SignedOut,
            Err(error) => SignInState::Unknown { reason: error.to_string() },
        }
    }

    fn login(&self, _: LoginKind) -> Result<Box<dyn LoginStrategy>> {
        Err(unsupported("omp", "login without a provider"))
    }

    fn logout_command(&self) -> Option<CommandSpec> {
        None
    }

    fn efforts(&self) -> &'static [&'static str] {
        &THINKING_LEVELS
    }

    fn config_path(&self) -> Option<PathBuf> {
        self.launch.agent_dir().ok().map(|dir| dir.join("config.yml"))
    }

    fn read_model(&self) -> Result<ModelSettings> {
        let Some(selector) = self.config()?.model_role("default")?.and_then(|role| role.candidates.into_iter().next()) else {
            return Ok(ModelSettings::default());
        };
        let effort = selector.thinking().map(str::to_owned);
        let model = match selector {
            Selector::Model { model, .. } => model,
            Selector::Role { role, .. } => format!("@{role}"),
        };
        Ok(ModelSettings { model: Some(model), effort })
    }

    /// Sets the first candidate of the `default` role, keeping its fallbacks; no model clears the role.
    fn write_model(&self, settings: &ModelSettings) -> Result<()> {
        let mut config = self.config()?;
        if let Some(model) = &settings.model {
            let mut selector = Selector::parse(model)?;
            match &mut selector {
                Selector::Model { thinking, .. } | Selector::Role { thinking, .. } => *thinking = settings.effort.clone(),
            }
            let mut candidates = config.model_role("default")?.map(|role| role.candidates).unwrap_or_default();
            match candidates.first_mut() {
                Some(first) => *first = selector,
                None => candidates.push(selector),
            }
            config.set_model_role("default", &candidates)?;
        } else {
            config.clear_model_role("default")?;
        }
        config.save()
    }
}

impl OmpProviderAccount for OmpAccount {
    fn login_provider(&self, provider: LoginProvider) -> Result<Box<dyn LoginStrategy>> {
        Ok(Box::new(OmpOAuthLogin { rpc: self.rpc.clone(), opener: self.opener.clone(), provider }))
    }
}

/// omp's OAuth login for one provider, publishing the same updates as CLI logins.
struct OmpOAuthLogin {
    rpc: Arc<dyn OmpRpc>,
    opener: Arc<dyn UrlOpener>,
    provider: LoginProvider,
}

#[async_trait]
impl LoginStrategy for OmpOAuthLogin {
    async fn run(self: Box<Self>, mut controls: mpsc::Receiver<LoginControl>, updates: mpsc::Sender<LoginUpdate>) {
        if !self.provider.available {
            let _ = updates.send(LoginUpdate::Failed(format!("omp offers no login for {} now", self.provider.name))).await;
            return;
        }
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let mut login = std::pin::pin!(self.rpc.login(&self.provider.id, ui_tx));
        let mut pending: Option<String> = None;
        let mut controls_open = true;
        loop {
            tokio::select! {
                biased;
                Some(request) = ui_rx.recv() => {
                    if !self.handle_ui(request, &updates, &mut pending).await { return; }
                }
                control = controls.recv(), if controls_open => match control {
                    Some(LoginControl::SubmitInput(value)) => {
                        if let Some(id) = pending.take()
                            && let Err(err) = self.rpc.respond_ui(UiResponse::Value { id, value }).await
                        {
                            let _ = updates.send(LoginUpdate::Failed(err.to_string())).await;
                            return;
                        }
                    }
                    Some(LoginControl::Cancel) => {
                        if let Some(id) = pending.take() {
                            let _ = self.rpc.respond_ui(UiResponse::Cancelled { id, cancelled: true }).await;
                        }
                        let _ = updates.send(LoginUpdate::Cancelled).await;
                        return;
                    }
                    None => controls_open = false,
                },
                result = &mut login => {
                    while let Ok(request) = ui_rx.try_recv() {
                        if !self.handle_ui(request, &updates, &mut pending).await { return; }
                    }
                    let update = match result {
                        Ok(_) => LoginUpdate::Succeeded { account: None },
                        Err(err) => LoginUpdate::Failed(err.to_string()),
                    };
                    let _ = updates.send(update).await;
                    return;
                }
            }
        }
    }
}

impl OmpOAuthLogin {
    /// Publishes one login frame; `false` once nobody listens.
    async fn handle_ui(&self, request: LoginUiRequest, updates: &mpsc::Sender<LoginUpdate>, pending: &mut Option<String>) -> bool {
        let update = match request {
            LoginUiRequest::OpenUrl { url, launch_url, instructions, .. } => {
                let error = self.opener.open_url(&url).err();
                if updates.send(LoginUpdate::Url { url, launch_url, instructions }).await.is_err() {
                    return false;
                }
                error.map(|message| LoginUpdate::Progress(format!("Could not open browser: {message}")))
            }
            LoginUiRequest::Notify { message, .. } => Some(LoginUpdate::Progress(message)),
            LoginUiRequest::Input { id, title, placeholder, .. } => {
                *pending = Some(id);
                Some(LoginUpdate::Prompt { message: title, placeholder })
            }
            LoginUiRequest::Cancel { target_id, .. } => {
                if pending.as_ref() == Some(&target_id) {
                    *pending = None;
                }
                None
            }
        };
        match update {
            Some(update) => updates.send(update).await.is_ok(),
            None => true,
        }
    }
}

/// Checks candidate omp files with read-only omp commands (no prompt, no model call) in a temporary agent directory.
#[derive(Clone, Debug)]
pub struct OmpSettingsValidator {
    pub program: PathBuf,
}

impl OmpSettingsValidator {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into() }
    }

    /// Runs omp with `text` as `file` of an empty agent directory; a failure is `Errc::Rejected`.
    async fn command(&self, text: &str, file: &str, args: &[&str]) -> Result<String> {
        let dir = tempfile::tempdir().context("creating a temporary omp agent directory")?;
        std::fs::write(dir.path().join(file), text).with_context(|| format!("writing a temporary {file}"))?;
        let mut spec = CommandSpec::new(&self.program, args.iter().copied());
        let agent_dir = dir.path().to_string_lossy().into_owned();
        spec.env.extend([("PI_CODING_AGENT_DIR".into(), agent_dir), ("OMP_PROFILE".into(), "default".into()), ("PI_CONFIG_FILES".into(), String::new())]);
        spec.current_dir = Some(dir.path().to_path_buf());
        let out = process::output(&spec).await?;
        if out.code != Some(0) || (file == "models.yml" && out.stderr.contains("models.yml")) {
            return fail(Errc::Rejected, format!("omp rejected {file}: {}", out.stderr.trim()));
        }
        Ok(out.stdout)
    }
}

#[async_trait]
impl SettingsValidator for OmpSettingsValidator {
    async fn check_config(&self, text: &str, expected: &[(String, Json)]) -> Result<()> {
        // Scope global returns exactly the written layer, not merged defaults.
        let stdout = self.command(text, "config.yml", &["config", "list", "--scope", "global", "--json"]).await?;
        let values: Json = serde_json::from_str(&stdout).context("omp config list --json")?;
        match expected.iter().find(|(key, value)| values[key.as_str()]["value"] != *value) {
            Some((key, _)) => fail(Errc::Rejected, format!("omp rejected config.yml: omp did not accept setting {key}")),
            None => Ok(()),
        }
    }

    async fn check_models(&self, text: &str) -> Result<()> {
        // `models ls` loads the model registry without asking a model anything.
        self.command(text, "models.yml", &["models", "ls", "--json", "--no-extensions"]).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_input_is_never_a_login_frame() {
        let input = |secret| wire::UiRequest::Input { id: "1".into(), title: "Code".into(), placeholder: None, timeout: None, secret };
        assert!(login_frame(input(true)).is_none());
        assert!(matches!(login_frame(input(false)), Some(LoginUiRequest::Input { .. })));
    }
}
