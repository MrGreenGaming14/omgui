//! The service behind the sign in, model picker, model settings and workflow screens, over omp and the other harnesses' accounts.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use loa_contracts::harness::{CommandSpec, HarnessAccount, LoginControl, LoginKind, LoginStrategy, LoginUpdate, SignInMethod, SignInState};
use loa_settings::models::config::OmpConfig;
use loa_settings::models::files::{OmpFiles, OmpFilesResolver, SettingsValidator};
use loa_settings::models::keys::{self, KeySource};
use loa_settings::models::login::{Auth, Credential, OmpProviderAccount, ProviderEntry, ProviderKey};
use loa_settings::models::models_yml::ModelsYml;
use loa_settings::models::rpc::{self, LoginProvider, OmpRpc};
use loa_settings::models::selector::{Catalog, ModelInfo, ModelRef, RoleAssignment, Selector};
use loa_settings::models::settings::{self, HarnessModel, ModelSettings, ValidationError};
use loa_settings::models::workflows::{Workflow, WorkflowFiles, WorkflowSnapshot};
use loa_util::LockExt;
use loa_util::error::{Errc, Error, Result, fail};
use tokio::sync::OnceCell;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The harness id of omp's rows on the sign in screen.
pub const OMP: &str = "omp";

/// Where omp's settings files are: a fixed directory, or the one omp reports (a success is kept, a failure asked again).
pub enum FilesSource {
    Fixed(OmpFiles),
    Resolve(Arc<dyn OmpFilesResolver>),
}

/// What a [`Backend`] is built from.
pub struct Parts {
    pub rpc: Arc<dyn OmpRpc>,
    /// omp's account; runs provider logins.
    pub omp_account: Arc<dyn OmpProviderAccount>,
    pub files: FilesSource,
    pub validator: Arc<dyn SettingsValidator>,
    /// The other harnesses' accounts.
    pub harnesses: Vec<Arc<dyn HarnessAccount>>,
}

/// What [`Backend::load_settings`] returns.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsLoad {
    pub settings: ModelSettings,
    /// Selectors of the available models, offered for chain entries and overrides.
    pub known_models: Vec<String>,
}

/// The settings the screen shows and the files they came from, so a save edits exactly that.
struct Loaded {
    config: OmpConfig,
    models: ModelsYml,
    settings: ModelSettings,
    available: Vec<rpc::ModelInfo>,
}

struct Inner {
    parts: Parts,
    resolved: OnceCell<OmpFiles>,
    /// omp's login providers from the last listing.
    login_providers: Mutex<Vec<LoginProvider>>,
    /// Controls of the running logins; replacing one closes the old login's controls.
    logins: Mutex<HashMap<ProviderKey, UnboundedSender<LoginControl>>>,
    loaded: tokio::sync::Mutex<Option<Loaded>>,
}

/// The model screens' service. Cheap to clone.
#[derive(Clone)]
pub struct Backend(Arc<Inner>);

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Backend")
    }
}

impl Backend {
    pub fn new(parts: Parts) -> Self {
        Self(Arc::new(Inner {
            parts,
            resolved: OnceCell::new(),
            login_providers: Mutex::default(),
            logins: Mutex::default(),
            loaded: tokio::sync::Mutex::new(None),
        }))
    }

    /// omp's settings files.
    pub async fn files(&self) -> Result<OmpFiles> {
        match &self.0.parts.files {
            FilesSource::Fixed(files) => Ok(files.clone()),
            FilesSource::Resolve(resolver) => self.0.resolved.get_or_try_init(|| resolver.resolve()).await.cloned(),
        }
    }

    /// omp's workflows and the snapshot guarding later edits.
    pub async fn load_workflows(&self) -> Result<(Vec<Workflow>, WorkflowSnapshot)> {
        WorkflowFiles::new(&self.files().await?).load()
    }

    /// Saves `workflow` against the files of `snapshot`.
    pub async fn save_workflow(&self, workflow: &Workflow, previous_role: Option<&str>, snapshot: &WorkflowSnapshot) -> Result<()> {
        WorkflowFiles::new(&self.files().await?).save(workflow, previous_role, snapshot, self.validator()).await
    }

    /// Deletes workflow `role` against the files of `snapshot`.
    pub async fn delete_workflow(&self, role: &str, snapshot: &WorkflowSnapshot) -> Result<()> {
        WorkflowFiles::new(&self.files().await?).delete(role, snapshot, self.validator()).await
    }

    fn validator(&self) -> &dyn SettingsValidator {
        self.0.parts.validator.as_ref()
    }

    fn harness(&self, id: &str) -> Result<&Arc<dyn HarnessAccount>> {
        self.0.parts.harnesses.iter().find(|h| h.id() == id).ok_or_else(|| Error::new(Errc::NotFound, format!("unknown harness {id}")))
    }

    async fn refresh_login_providers(&self) -> Result<Vec<LoginProvider>> {
        let providers = self.0.parts.rpc.get_login_providers().await?;
        *self.0.login_providers.locked() = providers.clone();
        Ok(providers)
    }

    /// Provider display names by id, listing omp's providers first if none are known.
    async fn provider_names(&self) -> HashMap<String, String> {
        if self.0.login_providers.locked().is_empty() {
            let _ = self.refresh_login_providers().await;
        }
        self.0.login_providers.locked().iter().map(|p| (p.id.clone(), p.name.clone())).collect()
    }

    /// Every sign in row: omp's login providers, providers omp reads an API key for, then one row
    /// per other harness. A part that cannot be read shows as an unavailable row with the reason.
    pub async fn providers(&self) -> Vec<ProviderEntry> {
        let mut entries = Vec::new();
        match self.refresh_login_providers().await {
            Ok(mut providers) => {
                let rank = |p: &LoginProvider| if p.authenticated { 0 } else if p.available { 1 } else { 2 };
                providers.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
                entries.extend(providers.into_iter().map(|provider| ProviderEntry {
                    key: ProviderKey::new(OMP, &provider.id),
                    name: provider.name,
                    harness_name: OMP.to_owned(),
                    auth: match (provider.authenticated, provider.available) {
                        (true, _) => Auth::Login { signed_in: true, account: None },
                        (false, true) => Auth::Login { signed_in: false, account: None },
                        (false, false) => Auth::Unavailable { reason: "omp offers no sign in for this provider now".into() },
                    },
                }));
            }
            Err(error) => entries.push(ProviderEntry {
                key: ProviderKey::new(OMP, OMP),
                name: OMP.into(),
                harness_name: OMP.to_owned(),
                auth: Auth::Unavailable { reason: error.msg },
            }),
        }
        entries.extend(self.api_key_rows().await);
        for harness in &self.0.parts.harnesses {
            let auth = match harness.sign_in_state().await {
                SignInState::SignedIn { .. } => Auth::Login { signed_in: true, account: None },
                SignInState::SignedOut => Auth::Login { signed_in: false, account: None },
                SignInState::Unknown { reason } => Auth::Unavailable { reason },
            };
            entries.push(ProviderEntry { key: ProviderKey::new(harness.id(), harness.id()), name: harness.name().into(), harness_name: harness.name().into(), auth });
        }
        entries
    }

    /// API key rows: the custom providers of `models.yml` and the built in providers whose key
    /// variable is set. Names only, never key values.
    async fn api_key_rows(&self) -> Vec<ProviderEntry> {
        const BUILTIN: [&str; 14] = [
            "anthropic", "openai", "google", "groq", "openrouter", "mistral", "xai", "deepseek", "together",
            "fireworks", "cerebras", "azure", "amazon-bedrock", "google-vertex",
        ];
        let Ok(files) = self.files().await else { return Vec::new() };
        let Ok(models) = ModelsYml::load(&files.models()) else { return Vec::new() };
        let oauth: Vec<String> = self.0.login_providers.locked().iter().map(|p| p.id.clone()).collect();
        let source = |provider: &str| keys::credential_source(&models, provider, keys::builtin_environment_names(provider), &keys::env_present);
        let custom = models.providers().into_iter().filter(|e| (e.api_key.is_some() || e.base_url.is_some()) && !oauth.contains(&e.id)).map(|e| e.id);
        let builtin = BUILTIN.into_iter().filter(|p| models.provider(p).is_none() && matches!(source(*p), KeySource::Environment(_))).map(str::to_owned);
        custom
            .chain(builtin)
            .map(|provider| {
                let source = source(provider.as_str());
                let configured_via = match &source {
                    KeySource::ConfigEnvironment(name) => Some(format!("{name} (models.yml)")),
                    KeySource::SecretCommand => Some("a secret command (models.yml)".to_owned()),
                    KeySource::ConfigEntry => Some("models.yml".to_owned()),
                    KeySource::Environment(name) => Some(name.clone()),
                    KeySource::NotConfigured => None,
                };
                let instructions = keys::key_instructions(&provider, &source, keys::builtin_environment_names(&provider));
                ProviderEntry { key: ProviderKey::new(OMP, &provider), name: provider, harness_name: "omp API keys".to_owned(), auth: Auth::ApiKey { configured_via, instructions } }
            })
            .collect()
    }

    /// Runs the login of a sign in row to its end, yielding its progress: omp's OAuth flow for
    /// omp providers, the harness's own login otherwise. Steer it with [`Backend::submit_input`]
    /// and [`Backend::cancel`].
    pub fn login(&self, key: ProviderKey) -> UnboundedReceiver<LoginUpdate> {
        let (control_tx, controls) = unbounded_channel();
        let (updates, update_rx) = unbounded_channel();
        {
            let mut logins = self.0.logins.locked();
            logins.retain(|_, control| !control.is_closed());
            logins.insert(key.clone(), control_tx);
        }
        let backend = self.clone();
        tokio::spawn(async move { backend.run_login(key, controls, updates).await });
        update_rx
    }

    fn login_strategy(&self, key: &ProviderKey) -> Result<(Box<dyn LoginStrategy>, Option<Arc<dyn HarnessAccount>>)> {
        let unsupported = |e: &dyn std::fmt::Display| Error::new(Errc::Unsupported, e.to_string());
        if key.harness == OMP {
            let known = self.0.login_providers.locked().iter().find(|p| p.id == key.provider).cloned();
            let provider = known.unwrap_or_else(|| LoginProvider { id: key.provider.clone(), name: key.provider.clone(), available: true, authenticated: false });
            return Ok((self.0.parts.omp_account.login_provider(provider).map_err(|e| unsupported(&e))?, None));
        }
        let harness = self.harness(&key.harness)?.clone();
        Ok((harness.login(LoginKind::Browser).map_err(|e| unsupported(&e))?, Some(harness)))
    }

    async fn run_login(&self, key: ProviderKey, mut controls: UnboundedReceiver<LoginControl>, updates: UnboundedSender<LoginUpdate>) {
        let (strategy, harness) = match self.login_strategy(&key) {
            Ok(found) => found,
            Err(error) => {
                let _ = updates.send(LoginUpdate::Failed(error.msg));
                return;
            }
        };
        let (control_tx, control_rx) = mpsc::channel(16);
        let (update_tx, mut update_rx) = mpsc::channel(16);
        let run = strategy.run(control_rx, update_tx);
        // The login ends when its controls close (a replacing login or a dropped backend).
        let forward_controls = async move {
            while let Some(control) = controls.recv().await {
                if control_tx.send(control).await.is_err() {
                    break;
                }
            }
        };
        let run = async { tokio::select! { _ = run => (), _ = forward_controls => () } };
        let forward_updates = async {
            while let Some(mut update) = update_rx.recv().await {
                if matches!(update, LoginUpdate::Succeeded { .. })
                    && let Some(harness) = &harness
                    && !matches!(harness.sign_in_state().await, SignInState::SignedIn { .. })
                {
                    update = LoginUpdate::Failed(format!("{} still reports no sign in", harness.name()));
                }
                let _ = updates.send(update);
            }
        };
        tokio::join!(run, forward_updates);
    }

    /// Answers the running login's prompt of `key`.
    pub fn submit_input(&self, key: &ProviderKey, text: String) {
        if let Some(control) = self.0.logins.locked().get(key) {
            let _ = control.send(LoginControl::SubmitInput(text));
        }
    }

    /// Stops the running login of `key`.
    pub fn cancel(&self, key: &ProviderKey) {
        if let Some(control) = self.0.logins.locked().get(key) {
            let _ = control.send(LoginControl::Cancel);
        }
    }

    /// The stored sign ins signing out of `key` can remove: omp's credentials for the provider,
    /// the active one first, or the one sign in another harness keeps.
    pub async fn credentials(&self, key: &ProviderKey) -> Result<Vec<Credential>> {
        if key.harness == OMP {
            let accounts = self.0.parts.rpc.get_logout_accounts(&key.provider).await?;
            return Ok(accounts.into_iter().map(|a| Credential { id: Some(a.credential_id), label: a.label, detail: a.detail, active: a.active }).collect());
        }
        let (harness, command) = self.logout_command(key)?;
        Ok(vec![Credential { id: None, label: harness.name().to_owned(), detail: format!("Runs `{}`", command_line(&command)), active: true }])
    }

    /// Removes sign in `credential` (a [`Credential::id`]) of `key`; returns what still signs the provider in.
    pub async fn sign_out(&self, key: &ProviderKey, credential: Option<i64>) -> Result<Option<String>> {
        match (key.harness == OMP, credential) {
            (true, Some(id)) => self.0.parts.rpc.logout(&key.provider, id).await,
            (false, None) => {
                let (harness, command) = self.logout_command(key)?;
                let process = loa_util::exec::command(&command.program, &command.args, &command.env, command.current_dir.as_deref());
                if let Err(error) = loa_util::exec::run_checked(process).await {
                    return fail(Errc::Io, format!("`{}` failed: {error}", command_line(&command)));
                }
                Ok(match harness.sign_in_state().await {
                    SignInState::SignedIn { method } => Some(method_name(method)),
                    SignInState::SignedOut | SignInState::Unknown { .. } => None,
                })
            }
            _ => fail(Errc::InvalidArgument, format!("{} has no such stored sign in", key.provider)),
        }
    }

    fn logout_command(&self, key: &ProviderKey) -> Result<(&Arc<dyn HarnessAccount>, CommandSpec)> {
        let harness = self.harness(&key.harness)?;
        match harness.logout_command() {
            Some(command) => Ok((harness, command)),
            None => fail(Errc::Unsupported, format!("{} has no sign out", harness.name())),
        }
    }

    /// The models the picker offers and the roles they serve.
    pub async fn catalog(&self) -> Result<Catalog> {
        let config = OmpConfig::load(&self.files().await?.config())?;
        let available = self.0.parts.rpc.get_available_models().await?;
        catalog(&available, &config, &self.provider_names().await)
    }

    /// Makes `role` resolve to `model` in omp's `config.yml`, keeping the role's thinking level; omp validates before the save.
    pub async fn assign_role(&self, role: String, model: ModelRef) -> Result<()> {
        let path = self.files().await?.config();
        let mut config = OmpConfig::load(&path)?;
        let thinking = config.model_role(&role)?.and_then(|r| r.candidates.first().and_then(|c| c.thinking().map(str::to_owned)));
        config.set_model_role(&role, &[Selector::Model { model: model.selector(), thinking }])?;
        config.save_validated(self.validator()).await?;
        if let Some(loaded) = self.0.loaded.lock().await.as_mut() {
            // The screen's files are now stale; a save must reload first.
            loaded.config = OmpConfig::load(&path)?;
        }
        Ok(())
    }

    /// Reads omp's settings for the settings screen; without omp running the model lists are empty.
    pub async fn load_settings(&self) -> Result<SettingsLoad> {
        let files = self.files().await?;
        let config = OmpConfig::load(&files.config())?;
        let models = ModelsYml::load(&files.models())?;
        let available = self.0.parts.rpc.get_available_models().await.unwrap_or_default();
        let mut settings = settings::settings(&config, &models, &available, &self.provider_names().await).map_err(|e| Error::new(Errc::Parse, e.to_string()))?;
        settings.harnesses = self.harness_models();
        let known_models = available.iter().map(rpc::ModelInfo::selector).collect();
        *self.0.loaded.lock().await = Some(Loaded { config, models, settings: settings.clone(), available });
        Ok(SettingsLoad { settings, known_models })
    }

    /// Writes `settings` over what [`Backend::load_settings`] returned: only changed keys are
    /// edited, omp validates both files before either is written, and the saved settings are read back.
    pub async fn save_settings(&self, settings: ModelSettings) -> Result<ModelSettings, Vec<ValidationError>> {
        let err = |location: &str, message: String| vec![ValidationError { location: location.into(), message }];
        let mut slot = self.0.loaded.lock().await;
        let Some(loaded) = slot.as_mut() else {
            return Err(err("Model settings", "the settings were not loaded".into()));
        };
        let (mut config, mut models) = (loaded.config.clone(), loaded.models.clone());
        let edited = settings::apply_settings(&mut config, &mut models, &loaded.settings, &settings)?;
        let (mut harness_edits, mut errors) = (Vec::new(), Vec::new());
        for after in &settings.harnesses {
            let (Some(before), Ok(harness)) = (loaded.settings.harnesses.iter().find(|b| b.harness == after.harness), self.harness(&after.harness)) else { continue };
            if before == after {
                continue;
            }
            match check_harness_model(harness.as_ref(), after) {
                Ok(()) => harness_edits.push((harness, before, after)),
                Err(message) => errors.push(ValidationError { location: harness.name().into(), message }),
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if edited.config {
            config.validate(self.validator()).await.map_err(|e| err("config.yml", e.to_string()))?;
        }
        if edited.models {
            models.validate(self.validator()).await.map_err(|e| err("models.yml", e.to_string()))?;
        }
        if edited.config {
            config.save().map_err(|e| err("config.yml", e.to_string()))?;
        }
        if edited.models {
            models.save().map_err(|e| err("models.yml", e.to_string()))?;
        }
        for (harness, before, after) in harness_edits {
            write_harness_model(harness.as_ref(), before, after).map_err(|message| err(harness.name(), message))?;
        }
        let names = self.provider_names().await;
        let mut saved = settings::settings(&config, &models, &loaded.available, &names).map_err(|e| err("Model settings", e.to_string()))?;
        saved.harnesses = self.harness_models();
        *loaded = Loaded { config, models, settings: saved.clone(), available: std::mem::take(&mut loaded.available) };
        Ok(saved)
    }

    /// The other harnesses' model settings; one whose config cannot be read is left out.
    fn harness_models(&self) -> Vec<HarnessModel> {
        let model = |h: &Arc<dyn HarnessAccount>| {
            let settings = h.read_model().ok()?;
            Some(HarnessModel {
                harness: h.id().to_owned(),
                name: h.name().to_owned(),
                config_path: h.config_path().map(|path| path.display().to_string()).unwrap_or_default(),
                model: settings.model.unwrap_or_default(),
                effort: settings.effort.unwrap_or_default(),
                efforts: h.efforts().iter().map(|e| (*e).to_owned()).collect(),
            })
        };
        self.0.parts.harnesses.iter().filter_map(model).collect()
    }
}

fn check_harness_model(harness: &dyn HarnessAccount, after: &HarnessModel) -> Result<(), String> {
    if after.model.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("model `{}` must have no spaces", after.model));
    }
    if !after.effort.is_empty() && !harness.efforts().contains(&after.effort.as_str()) {
        return Err(format!("effort `{}` is not one of {}", after.effort, harness.efforts().join(", ")));
    }
    Ok(())
}

/// Writes the changed fields of `after` into the harness's own config.
fn write_harness_model(harness: &dyn HarnessAccount, before: &HarnessModel, after: &HarnessModel) -> Result<(), String> {
    let mut settings = harness.read_model().map_err(|e| e.to_string())?;
    if before.model != after.model {
        settings.model = (!after.model.is_empty()).then(|| after.model.clone());
    }
    if before.effort != after.effort {
        settings.effort = (!after.effort.is_empty()).then(|| after.effort.clone());
    }
    harness.write_model(&settings).map_err(|e| e.to_string())
}

/// A command as the user would type it.
fn command_line(command: &CommandSpec) -> String {
    let program = command.program.file_stem().map_or_else(|| command.program_name(), |name| name.to_string_lossy().into_owned());
    std::iter::once(program).chain(command.args.iter().cloned()).collect::<Vec<_>>().join(" ")
}

/// What a harness still signs in with, as a sign out reports it.
fn method_name(method: SignInMethod) -> String {
    match method {
        SignInMethod::Subscription => "a subscription".into(),
        SignInMethod::ApiKey => "an API key".into(),
        SignInMethod::ApiKeyHelper => "an API key helper".into(),
        SignInMethod::OAuthToken => "an OAuth token".into(),
        SignInMethod::ThirdParty => "a third-party provider".into(),
        SignInMethod::Other(method) => method,
    }
}

fn resolve_role(role: &str, roles: &HashMap<&str, &[Selector]>, available: &[rpc::ModelInfo], depth: usize) -> Option<ModelRef> {
    roles.get(role)?.iter().find_map(|candidate| match candidate {
        Selector::Model { model, .. } => available
            .iter()
            .find(|m| m.selector() == *model)
            .or_else(|| available.iter().find(|m| m.id == *model))
            .map(|m| ModelRef::new(&m.provider, &m.id)),
        Selector::Role { role, .. } if depth < 4 => resolve_role(role, roles, available, depth + 1),
        Selector::Role { .. } => None,
    })
}

fn catalog(available: &[rpc::ModelInfo], config: &OmpConfig, names: &HashMap<String, String>) -> Result<Catalog> {
    let assignments = config.model_roles()?;
    let roles: HashMap<&str, &[Selector]> = assignments.iter().map(|a| (a.role.as_str(), a.candidates.as_slice())).collect();
    let models = available
        .iter()
        .map(|m| ModelInfo { model: ModelRef::new(&m.provider, &m.id), name: m.name.clone(), provider_name: names.get(&m.provider).cloned().unwrap_or_default() })
        .collect();
    let roles = assignments.iter().filter_map(|a| Some(RoleAssignment { role: a.role.clone(), model: resolve_role(&a.role, &roles, available, 0)? })).collect();
    Ok(Catalog { models, roles })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_resolve_through_aliases_and_fallbacks_to_available_models() {
        let model = |provider: &str, id: &str| -> rpc::ModelInfo { serde_json::from_value(serde_json::json!({"id": id, "name": id, "provider": provider})).unwrap() };
        let available = [model("anthropic", "claude-x"), model("openai-codex", "gpt-y")];
        let (claude, gpt) = (ModelRef::new("anthropic", "claude-x"), ModelRef::new("openai-codex", "gpt-y"));
        let cases: [(&str, Vec<(&str, &ModelRef)>); 3] = [
            ("modelRoles:\n  smol: anthropic/claude-x:low\n  alias: '@smol'\n  missing: absent/model\n", vec![("smol", &claude), ("alias", &claude)]),
            ("modelRoles:\n  slow: absent/model,openai-codex/gpt-y\n", vec![("slow", &gpt)]),
            ("modelRoles:\n  a: '@b'\n  b: '@a'\n", vec![]),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yml");
        let names = HashMap::from([("anthropic".to_owned(), "Anthropic".to_owned())]);
        for (yaml, expected) in cases {
            std::fs::write(&path, yaml).unwrap();
            let catalog = catalog(&available, &OmpConfig::load(&path).unwrap(), &names).unwrap();
            assert_eq!([catalog.models[0].provider_name.as_str(), catalog.models[1].provider_name.as_str()], ["Anthropic", ""]);
            let roles: Vec<(&str, &ModelRef)> = catalog.roles.iter().map(|r| (r.role.as_str(), &r.model)).collect();
            assert_eq!(roles, expected, "{yaml}");
        }
    }
}
