use crate::account_support::cli::CliLogin;
use crate::account_support::configdoc::{ConfigDoc, TomlDoc, edit_file, load};
use crate::account_support::{process, validate_effort, validate_model_name};
use async_trait::async_trait;
use omgui_contracts_account::{CommandSpec, HarnessAccount, LoginKind, LoginStrategy, ModelSettings, SignInMethod, SignInState};
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Result};
use std::path::PathBuf;

const MODEL_KEY: &str = "model";
const EFFORT_KEY: &str = "model_reasoning_effort";
const EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh"];

#[derive(Clone, Debug)]
pub struct Codex {
    pub program: PathBuf,
    pub config_path: PathBuf,
}

impl Codex {
    pub fn new(program: impl Into<PathBuf>, config_path: impl Into<PathBuf>) -> Self {
        Self { program: program.into(), config_path: config_path.into() }
    }

    fn command(&self, args: &[&str]) -> CommandSpec {
        CommandSpec::new(&self.program, args.iter().copied())
    }
}

fn sign_in_state(code: Option<i32>, stdout: &str) -> SignInState {
    let lower = stdout.to_ascii_lowercase();
    let method = match () {
        _ if lower.contains("chatgpt") => SignInMethod::Subscription,
        _ if lower.contains("api key") => SignInMethod::ApiKey,
        _ => SignInMethod::Other("unknown".into()),
    };
    match code {
        Some(1) => SignInState::SignedOut,
        Some(0) => SignInState::SignedIn { method, account: None },
        _ => SignInState::Unknown { reason: "codex login status did not complete successfully".into() },
    }
}

#[async_trait]
impl HarnessAccount for Codex {
    fn id(&self) -> &'static str {
        super::HARNESS
    }

    fn name(&self) -> &'static str {
        crate::registry::find(super::HARNESS).map_or(super::HARNESS, |h| h.label)
    }

    async fn sign_in_state(&self) -> SignInState {
        match process::output(&self.command(&["login", "status"])).await {
            Ok(out) => sign_in_state(out.code, &out.stdout),
            Err(_) => SignInState::Unknown { reason: "codex login status could not run".into() },
        }
    }

    fn login(&self, kind: LoginKind) -> Result<Box<dyn LoginStrategy>> {
        let args: &[&str] = match kind {
            LoginKind::Browser => &["login"],
            LoginKind::DeviceCode => &["login", "--device-auth"],
            _ => return fail(Errc::Unsupported, "Codex supports browser and device-code login"),
        };
        Ok(Box::new(CliLogin { command: self.command(args) }))
    }

    fn logout_command(&self) -> Option<CommandSpec> {
        Some(self.command(&["logout"]))
    }

    fn efforts(&self) -> &'static [&'static str] {
        EFFORTS
    }

    fn config_path(&self) -> Option<PathBuf> {
        Some(self.config_path.clone())
    }

    fn read_model(&self) -> Result<ModelSettings> {
        let doc = TomlDoc::parse(&load(&self.config_path)?.1, &self.config_path.display().to_string())?;
        Ok(ModelSettings { model: doc.get(&[MODEL_KEY]), effort: doc.get(&[EFFORT_KEY]).filter(|e| EFFORTS.contains(&e.as_str())) })
    }

    fn write_model(&self, settings: &ModelSettings) -> Result<()> {
        validate_effort(EFFORT_KEY, settings.effort.as_deref(), EFFORTS)?;
        if let Some(model) = &settings.model {
            validate_model_name(MODEL_KEY, model)?;
        }
        let before = self.read_model()?;
        let (mut snapshot, text) = load(&self.config_path)?;
        edit_file(&mut snapshot, &text, |doc: &mut TomlDoc| {
            if before.model != settings.model {
                doc.set(&[MODEL_KEY], settings.model.as_deref())?;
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
