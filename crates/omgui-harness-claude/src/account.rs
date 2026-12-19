use omgui_backend::account_support::cli::CliLogin;
use omgui_backend::account_support::configdoc::{ConfigDoc, JsonDoc, edit_file, load};
use omgui_backend::account_support::{process, validate_effort, validate_model_name};
use omgui_account_api::{CommandSpec, LoginKind, ModelSettings, SignInMethod, SignInState};
use omgui_account_api::ports::{AccountFuture, HarnessAccount};
use omgui_harness_runtime::registry::Login;
use omgui_util_api::error::{Errc, Result, fail};
use serde_json::{Map, Value};
use std::path::PathBuf;

const MODEL_KEY: &str = "model";
const EFFORT_KEY: &str = "effortLevel";
const DEFAULT_MODEL: &str = "default";
pub(super) const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];

#[derive(Clone, Debug)]
pub struct ClaudeCode {
    pub program: PathBuf,
    pub settings_path: PathBuf,
}

impl ClaudeCode {
    pub fn new(program: impl Into<PathBuf>, settings_path: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), settings_path: settings_path.into() }
    }

    fn command(&self, args: &[&str]) -> CommandSpec {
        CommandSpec::new(&self.program, args.iter().copied())
    }
}

fn model_settings(root: &Map<String, Value>) -> ModelSettings {
    let text = |key| root.get(key).and_then(Value::as_str);
    ModelSettings {
        model: text(MODEL_KEY).filter(|m| *m != DEFAULT_MODEL).map(str::to_owned),
        effort: text(EFFORT_KEY).filter(|e| EFFORTS.contains(e)).map(str::to_owned),
    }
}

fn parse_auth_status(code: Option<i32>, stdout: &str) -> SignInState {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        auth_method: Option<String>,
        logged_in: Option<bool>,
        email: Option<String>,
    }
    let unknown = |reason: String| SignInState::Unknown { reason };
    match code {
        Some(0) => {}
        Some(1) => return SignInState::SignedOut,
        Some(other) => return unknown(format!("claude auth status exited with code {other}")),
        None => return unknown("claude auth status was ended by a signal".to_owned()),
    }
    let status: Status = match serde_json::from_str(stdout.trim()) {
        Ok(status) => status,
        Err(err) => return unknown(format!("claude auth status printed unexpected output: {err}")),
    };
    let method = match status.auth_method.as_deref() {
        _ if status.logged_in == Some(false) => return SignInState::SignedOut,
        Some("none") => return SignInState::SignedOut,
        Some("claude.ai") => SignInMethod::Subscription,
        Some("api_key") => SignInMethod::ApiKey,
        Some("api_key_helper") => SignInMethod::ApiKeyHelper,
        Some("oauth_token") => SignInMethod::OAuthToken,
        Some("third_party") => SignInMethod::ThirdParty,
        Some(name) if !name.is_empty() && name.len() <= 32 && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) => {
            SignInMethod::Other(name.to_owned())
        }
        _ => SignInMethod::Other("unknown".to_owned()),
    };
    SignInState::SignedIn { method, account: status.email.filter(|email| !email.trim().is_empty()) }
}

impl HarnessAccount<Login> for ClaudeCode {
    fn id(&self) -> &'static str {
        super::HARNESS
    }

    fn name(&self) -> &'static str {
        crate::BACKEND.label
    }

    fn sign_in_state(&self) -> AccountFuture<'_, SignInState> {
        Box::pin(async move {
            let spec = self.command(&["auth", "status"]);
            match process::output(&spec).await {
                Ok(out) => parse_auth_status(out.code, &out.stdout),
                Err(err) => SignInState::Unknown { reason: format!("cannot run {}: {err}", spec.program_name()) },
            }
        })
    }

    fn login(&self, kind: LoginKind) -> Result<Box<Login>> {
        let flag = match kind {
            LoginKind::Browser => None,
            LoginKind::Console => Some("--console"),
            LoginKind::Sso => Some("--sso"),
            LoginKind::DeviceCode => return fail(Errc::Unsupported, "Claude Code has no device code login"),
        };
        let args: Vec<&str> = ["auth", "login"].into_iter().chain(flag).collect();
        Ok(Box::new(CliLogin { command: self.command(&args) }))
    }

    fn logout_command(&self) -> Option<CommandSpec> {
        Some(self.command(&["auth", "logout"]))
    }

    fn efforts(&self) -> &'static [&'static str] {
        EFFORTS
    }

    fn config_path(&self) -> Option<PathBuf> {
        Some(self.settings_path.clone())
    }

    fn read_model(&self) -> Result<ModelSettings> {
        let (_, text) = load(&self.settings_path)?;
        Ok(model_settings(&JsonDoc::parse(&text, &self.settings_path.display().to_string())?.root))
    }

    fn write_model(&self, settings: &ModelSettings) -> Result<()> {
        validate_effort(EFFORT_KEY, settings.effort.as_deref(), EFFORTS)?;
        let model = settings.model.as_deref().filter(|m| *m != DEFAULT_MODEL);
        if let Some(model) = model {
            validate_model_name(MODEL_KEY, model)?;
        }
        let (mut snapshot, text) = load(&self.settings_path)?;
        edit_file(&mut snapshot, &text, |doc: &mut JsonDoc| {
            let before = model_settings(&doc.root);
            if before.model != settings.model {
                doc.set(&[MODEL_KEY], model)?;
            }
            if before.effort != settings.effort {
                doc.set(&[EFFORT_KEY], settings.effort.as_deref())?;
            }
            Ok(())
        })?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "account_tests.rs"]
mod tests;
