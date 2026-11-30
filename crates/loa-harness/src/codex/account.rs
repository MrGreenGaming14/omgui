//! Codex CLI sign-in and the model settings of its user `config.toml`.

use crate::account_support::cli::CliLogin;
use crate::account_support::configdoc::{ConfigDoc, TomlDoc, edit_file};
use crate::account_support::{process, validate_model_name};
use async_trait::async_trait;
use loa_contracts::harness::{CommandSpec, HarnessAccount, LoginKind, LoginStrategy, ModelSettings, SignInMethod, SignInState};
use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::fs::Snapshot;
use std::path::PathBuf;

const MODEL_KEY: &str = "model";
const EFFORT_KEY: &str = "model_reasoning_effort";
/// Effort levels Codex accepts in `config.toml`.
const EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh"];

/// The Codex CLI at `program`, with its user config at `config_path` (normally `~/.codex/config.toml`).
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

    /// The config as last seen on disk and its text; a missing file is empty.
    fn load(&self) -> Result<(Snapshot, String)> {
        let what = || self.config_path.display().to_string();
        let snapshot = Snapshot::load(&self.config_path).with_context(what)?;
        let text = String::from_utf8(snapshot.contents().unwrap_or_default().to_vec());
        let text = text.map_err(|e| Error::new(Errc::Parse, format!("{}: {e}", what())))?;
        Ok((snapshot, text))
    }
}

/// Maps `codex login status`: exit 1 is signed out, exit 0 names the method.
fn sign_in_state(code: Option<i32>, stdout: &str) -> SignInState {
    let lower = stdout.to_ascii_lowercase();
    let method = match () {
        _ if lower.contains("chatgpt") => SignInMethod::Subscription,
        _ if lower.contains("api key") => SignInMethod::ApiKey,
        _ => SignInMethod::Other("unknown".into()),
    };
    match code {
        Some(1) => SignInState::SignedOut,
        Some(0) => SignInState::SignedIn { method },
        _ => SignInState::Unknown { reason: "codex login status did not complete successfully".into() },
    }
}

#[async_trait]
impl HarnessAccount for Codex {
    fn id(&self) -> &'static str {
        super::HARNESS
    }

    fn name(&self) -> &'static str {
        "Codex"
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

    /// Only the model fields; a missing file has no overrides and unknown efforts read as unset.
    fn read_model(&self) -> Result<ModelSettings> {
        let doc = TomlDoc::parse(&self.load()?.1, &self.config_path.display().to_string())?;
        Ok(ModelSettings { model: doc.get(&[MODEL_KEY]), effort: doc.get(&[EFFORT_KEY]).filter(|e| EFFORTS.contains(&e.as_str())) })
    }

    /// Writes only the keys that changed, keeping comments and every other key.
    fn write_model(&self, settings: &ModelSettings) -> Result<()> {
        if let Some(effort) = settings.effort.as_deref().filter(|e| !EFFORTS.contains(e)) {
            return fail(Errc::InvalidArgument, format!("{EFFORT_KEY}: {effort:?} is not one of {}", EFFORTS.join(", ")));
        }
        if let Some(model) = &settings.model {
            validate_model_name(MODEL_KEY, model)?;
        }
        let before = self.read_model()?;
        let (mut snapshot, text) = self.load()?;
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
mod tests {
    use super::*;
    use crate::account_support::fake_program;

    #[tokio::test]
    async fn login_status_and_model_edits_use_the_codex_cli_and_config() {
        let dir = tempfile::tempdir().unwrap();
        let program = fake_program(dir.path(), "codex", "if [ \"$1 $2\" = 'login status' ]; then echo 'Logged in using ChatGPT'; exit 0; fi\nexit 64");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "# keep this\nmodel = 'old' # user's note\nmodel_reasoning_effort = 'medium'\n[projects.'/work']\ntrust_level = 'trusted'\n").unwrap();
        let codex = Codex::new(program, &path);
        assert_eq!(codex.sign_in_state().await, SignInState::SignedIn { method: SignInMethod::Subscription });
        assert_eq!(sign_in_state(Some(1), ""), SignInState::SignedOut);
        let settings = ModelSettings { model: Some("gpt-5.4".into()), effort: Some("high".into()) };
        codex.write_model(&settings).unwrap();
        assert_eq!(codex.read_model().unwrap(), settings);
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(["# keep this", "[projects.'/work']", "# user's note"].iter().all(|kept| contents.contains(kept)), "{contents}");
        assert_eq!(codex.write_model(&ModelSettings { model: None, effort: Some("max".into()) }).unwrap_err().code, Errc::InvalidArgument);
    }
}
