use super::OmpProgram;
use super::rpc::{self as wire, Command, RpcClient, SpawnOptions};
use crate::account_support::process;
use crate::kit::rpc::RpcError;
use async_trait::async_trait;
use omgui_contracts_account::{CommandSpec, HarnessAccount, LoginControl, LoginKind, LoginStrategy, LoginUpdate, ModelSettings, SignInMethod, SignInState, UrlOpener};
use omgui_contracts_harness::unsupported;
use omgui_settings::models::config::OmpConfig;
use omgui_settings::models::files::{OmpFiles, OmpFilesResolver, SettingsValidator};
use omgui_settings::models::login::OmpProviderAccount;
use omgui_settings::models::rpc::{LoginProvider, LogoutAccount, ModelInfo, OmpRpc};
use omgui_settings::models::selector::{Selector, THINKING_LEVELS};
use omgui_util::LockExt;
use omgui_util::error::{Context, fail};
use omgui_util_api::error::{Errc, Error, Result};
use omgui_util::exec::NoWindow;
use omgui_util::workload::{Owner, track};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{self, UnboundedSender};

#[derive(Debug, Clone)]
pub struct OmpLaunch {
    pub executable: OmpProgram,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
}

impl Default for OmpLaunch {
    fn default() -> Self {
        Self { executable: PathBuf::from("omp").into(), cwd: None, env: Vec::new() }
    }
}

impl OmpLaunch {
    fn agent_dir(&self) -> Result<PathBuf> {
        let executable = self.executable.path();
        let mut command = std::process::Command::new(omgui_util::exec::resolve(&executable));
        command.no_window();
        command.args(["config", "path"]).envs(self.env.iter().cloned()).stdin(std::process::Stdio::null());
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        let command = track(&mut command, Owner::Job("OMP config path".into())).context("enrolling OMP config path")?;
        let out = command.output().with_context(|| format!("running {} config path", executable.display()))?;
        let dir = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !out.status.success() || dir.is_empty() {
            return fail(Errc::Io, format!("`omp config path` failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(PathBuf::from(dir))
    }

    fn files(&self) -> Result<OmpFiles> {
        Ok(OmpFiles::new(self.agent_dir()?))
    }
}

#[async_trait]
impl OmpFilesResolver for OmpLaunch {
    async fn resolve(&self) -> Result<OmpFiles> {
        let launch = self.clone();
        tokio::task::spawn_blocking(move || launch.files()).await.map_err(omgui_util::error::join_error)?
    }
}

fn rpc_error(err: RpcError) -> Error {
    match err {
        RpcError::Command { command, message, .. } => omgui_util::error::err(Errc::Rejected, format!("omp {command} failed: {message}")),
        other => omgui_util::error::err(Errc::Closed, format!("omp RPC connection failed: {other}")),
    }
}

fn login_frame(request: &wire::UiRequest) -> bool {
    matches!(request, wire::UiRequest::OpenUrl { .. } | wire::UiRequest::Notify { .. } | wire::UiRequest::Input { secret: false, .. } | wire::UiRequest::Cancel { .. })
}

struct Client {
    executable: Arc<Path>,
    rpc: RpcClient,
    login: Arc<Mutex<Option<UnboundedSender<wire::UiRequest>>>>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.rpc.kill();
    }
}

impl Client {
    async fn spawn(launch: &OmpLaunch, executable: Arc<Path>) -> Result<Self> {
        let mut options = SpawnOptions::new(executable.as_ref());
        options.args.push("--no-session".into());
        options.cwd = launch.cwd.clone();
        options.env = launch.env.clone();
        let (rpc, mut events) = RpcClient::spawn(options).await.map_err(rpc_error)?;
        let login = Arc::<Mutex<Option<UnboundedSender<wire::UiRequest>>>>::default();
        let (reader, slot) = (rpc.downgrade(), login.clone());
        tokio::spawn(async move {
            while let Some(incoming) = events.recv().await {
                let wire::Incoming::Ui(request) = incoming else { continue };
                let dialog = request.is_dialog().then(|| request.id().to_owned());
                let sender = slot.locked().clone();
                let forwarded = sender.filter(|_| login_frame(&request)).is_some_and(|sender| sender.send(request).is_ok());
                if let (false, Some(id), Some(rpc)) = (forwarded, dialog, reader.upgrade()) {
                    let _ = rpc.respond_ui(&wire::UiResponse::Cancelled { id });
                }
            }
        });
        Ok(Self { executable, rpc, login })
    }

    async fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        self.rpc.request(command).await.map_err(rpc_error)
    }

    async fn login(&self, provider_id: &str, ui: UnboundedSender<wire::UiRequest>) -> Result<String> {
        {
            let mut slot = self.login.locked();
            if slot.as_ref().is_some_and(|running| !running.is_closed()) {
                return fail(Errc::Rejected, "omp login failed: another login is already running");
            }
            *slot = Some(ui);
        }
        let result = self.request::<Json>(Command::Login { provider_id: provider_id.to_owned() }).await;
        self.login.locked().take();
        result.map(|_| provider_id.to_owned())
    }
}

pub struct OmpService {
    launch: OmpLaunch,
    client: tokio::sync::Mutex<Option<Arc<Client>>>,
}

impl OmpService {
    pub fn new(launch: OmpLaunch) -> Self {
        Self { launch, client: tokio::sync::Mutex::new(None) }
    }

    pub async fn session_model(&self) -> Result<(Option<String>, Option<String>)> {
        let state: wire::SessionState = self.request(Command::GetState).await?;
        let effort = state.configured_effort().map(str::to_owned);
        Ok((state.model.map(|model| model.selector()), effort))
    }

    async fn client(&self) -> Result<Arc<Client>> {
        let mut slot = self.client.lock().await;
        let executable = self.launch.executable.path();
        if let Some(client) = slot.as_ref().filter(|client| client.executable == executable && !client.rpc.has_exited()) {
            return Ok(client.clone());
        }
        let client = Arc::new(Client::spawn(&self.launch, executable).await?);
        *slot = Some(client.clone());
        Ok(client)
    }

    async fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T> {
        self.client().await?.request(command).await
    }
}

#[async_trait]
impl OmpRpc for OmpService {
    async fn invalidate_catalog(&self) {
        self.client.lock().await.take();
    }

    async fn get_login_providers(&self) -> Result<Vec<LoginProvider>> {
        #[derive(Deserialize)]
        struct Providers {
            providers: Vec<LoginProvider>,
        }
        Ok(self.request::<Providers>(Command::GetLoginProviders).await?.providers)
    }

    async fn get_available_models(&self) -> Result<Vec<ModelInfo>> {
        Ok(self.request::<wire::Models>(Command::GetAvailableModels).await?.models)
    }

    async fn model_efforts(&self) -> Result<std::collections::BTreeMap<String, Vec<String>>> {
        let picker = self.request::<wire::RpcModelPickerResult>(Command::GetModelPicker { query: None, limit: Some(10_000) }).await?;
        Ok(picker.rows.into_iter().map(|row| (format!("{}/{}", row.provider, row.id), row.thinking)).collect())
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

pub struct OmpAccount {
    pub rpc: Arc<OmpService>,
    pub opener: Arc<dyn UrlOpener>,
    pub launch: OmpLaunch,
}

impl OmpAccount {
    fn config(&self) -> Result<OmpConfig> {
        OmpConfig::load(&self.launch.files()?.config())
    }
}

#[async_trait]
impl HarnessAccount for OmpAccount {
    fn id(&self) -> &'static str {
        super::HARNESS
    }

    fn name(&self) -> &'static str {
        crate::registry::find(super::HARNESS).map_or(super::HARNESS, |h| h.label)
    }

    async fn sign_in_state(&self) -> SignInState {
        match self.rpc.get_login_providers().await {
            Ok(providers) if providers.iter().any(|provider| provider.authenticated) => SignInState::SignedIn { method: SignInMethod::OAuthToken, account: None },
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
        self.launch.files().ok().map(|files| files.config())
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

struct OmpOAuthLogin {
    rpc: Arc<OmpService>,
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
        let client = match self.rpc.client().await {
            Ok(client) => client,
            Err(error) => {
                let _ = updates.send(LoginUpdate::Failed(error.to_string())).await;
                return;
            }
        };
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
        let mut login = std::pin::pin!(client.login(&self.provider.id, ui_tx));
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
                            && let Err(err) = client.rpc.respond_ui(&wire::UiResponse::Value { id, value }).map_err(rpc_error)
                        {
                            let _ = updates.send(LoginUpdate::Failed(err.to_string())).await;
                            return;
                        }
                    }
                    Some(LoginControl::Cancel) => {
                        if let Some(id) = pending.take() {
                            let _ = client.rpc.respond_ui(&wire::UiResponse::Cancelled { id });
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
    async fn handle_ui(&self, request: wire::UiRequest, updates: &mpsc::Sender<LoginUpdate>, pending: &mut Option<String>) -> bool {
        let update = match request {
            wire::UiRequest::OpenUrl { url, launch_url, instructions, .. } => {
                let error = self.opener.open_url(&url).err();
                if updates.send(LoginUpdate::Url { url, launch_url, instructions }).await.is_err() {
                    return false;
                }
                error.map(|message| LoginUpdate::Progress(format!("Could not open browser: {message}")))
            }
            wire::UiRequest::Notify { message, .. } => Some(LoginUpdate::Progress(message)),
            wire::UiRequest::Input { id, title, placeholder, secret: false, .. } => {
                *pending = Some(id);
                Some(LoginUpdate::Prompt { message: title, placeholder })
            }
            wire::UiRequest::Cancel { target_id, .. } => {
                if pending.as_ref() == Some(&target_id) {
                    *pending = None;
                }
                None
            }
            _ => None,
        };
        match update {
            Some(update) => updates.send(update).await.is_ok(),
            None => true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct OmpSettingsValidator {
    program: OmpProgram,
}

impl OmpSettingsValidator {
    pub fn new(program: OmpProgram) -> Self {
        Self { program }
    }

    async fn command(&self, text: &str, file: &str, args: &[&str]) -> Result<String> {
        let dir = tempfile::tempdir().context("creating a temporary omp agent directory")?;
        std::fs::write(dir.path().join(file), text).with_context(|| format!("writing a temporary {file}"))?;
        let mut spec = CommandSpec::new(self.program.path().as_ref(), args.iter().copied());
        let agent_dir = dir.path().to_string_lossy().into_owned();
        spec.env.extend([("PI_CODING_AGENT_DIR".into(), agent_dir), ("OMP_PROFILE".into(), "default".into()), ("PI_CONFIG_FILES".into(), String::new())]);
        spec.current_dir = Some(dir.path().to_path_buf());
        let out = process::output(&spec).await?;
        if file == "models.yml" && (out.code != Some(0) || out.stderr.contains("models.yml")) {
            let reason = if out.stderr.contains("\"apiKey\" is required") {
                "Select None for a keyless endpoint or set the API key variable for each custom provider."
            } else {
                "Check provider IDs, base URLs, API types, authentication and model IDs."
            };
            return fail(Errc::Rejected, format!("OMP rejected models.yml. {reason}"));
        }
        if out.code != Some(0) {
            return fail(Errc::Rejected, format!("omp rejected {file}: {}", out.stderr.trim()));
        }
        Ok(out.stdout)
    }
}

#[async_trait]
impl SettingsValidator for OmpSettingsValidator {
    async fn check_config(&self, text: &str, expected: &[(String, Json)]) -> Result<()> {
        let stdout = self.command(text, "config.yml", &["config", "list", "--scope", "global", "--json"]).await?;
        let values: Json = serde_json::from_str(&stdout).context("omp config list --json")?;
        match expected.iter().find(|(key, value)| values[key.as_str()]["value"] != *value) {
            Some((key, _)) => fail(Errc::Rejected, format!("omp rejected config.yml: omp did not accept setting {key}")),
            None => Ok(()),
        }
    }

    async fn check_models(&self, text: &str) -> Result<()> {
        self.command(text, "models.yml", &["models", "ls", "--json", "--no-extensions"]).await.map(drop)
    }
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
