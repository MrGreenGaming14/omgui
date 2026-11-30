//! Claude Code sign-in through `claude auth`, and model settings in its user `settings.json`.

use crate::account_support::cli::CliLogin;
use crate::account_support::configdoc::{ConfigDoc, JsonDoc, edit_file};
use crate::account_support::{process, validate_model_name};
use async_trait::async_trait;
use loa_contracts::harness::{CommandSpec, HarnessAccount, LoginKind, LoginStrategy, ModelSettings, SignInMethod, SignInState};
use loa_util::error::{Context, Errc, Error, Result, fail};
use loa_util::fs::Snapshot;
use serde_json::{Map, Value};
use std::path::PathBuf;

const MODEL_KEY: &str = "model";
const EFFORT_KEY: &str = "effortLevel";
/// Model value Claude Code treats as "no override".
const DEFAULT_MODEL: &str = "default";
/// Effort levels Claude Code accepts in `settings.json`.
const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];

/// Claude Code reached through its CLI at `program`, with its user settings at `settings_path`.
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

    /// The settings file as last seen on disk and its text; a missing file is empty.
    fn load(&self) -> Result<(Snapshot, String)> {
        let what = || self.settings_path.display().to_string();
        let snapshot = Snapshot::load(&self.settings_path).with_context(what)?;
        let text = String::from_utf8(snapshot.contents().unwrap_or_default().to_vec());
        let text = text.map_err(|e| Error::new(Errc::Parse, format!("{}: {e}", what())))?;
        Ok((snapshot, text))
    }
}

/// The model settings of a `settings.json` root; values Claude Code would ignore read as unset.
fn model_settings(root: &Map<String, Value>) -> ModelSettings {
    let text = |key| root.get(key).and_then(Value::as_str);
    ModelSettings {
        model: text(MODEL_KEY).filter(|m| *m != DEFAULT_MODEL).map(str::to_owned),
        effort: text(EFFORT_KEY).filter(|e| EFFORTS.contains(e)).map(str::to_owned),
    }
}

/// Maps `claude auth status` to a sign-in state: exit 1 is signed out, exit 0 with JSON is mapped by `authMethod`.
fn parse_auth_status(code: Option<i32>, stdout: &str) -> SignInState {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Status {
        auth_method: Option<String>,
        logged_in: Option<bool>,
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
        // Kept only when it looks like an identifier, so it is safe to show.
        Some(name) if !name.is_empty() && name.len() <= 32 && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) => {
            SignInMethod::Other(name.to_owned())
        }
        _ => SignInMethod::Other("unknown".to_owned()),
    };
    SignInState::SignedIn { method }
}

#[async_trait]
impl HarnessAccount for ClaudeCode {
    fn id(&self) -> &'static str {
        super::HARNESS
    }

    fn name(&self) -> &'static str {
        "Claude Code"
    }

    async fn sign_in_state(&self) -> SignInState {
        let spec = self.command(&["auth", "status"]);
        match process::output(&spec).await {
            Ok(out) => parse_auth_status(out.code, &out.stdout),
            Err(err) => SignInState::Unknown { reason: format!("cannot run {}: {err}", spec.program_name()) },
        }
    }

    fn login(&self, kind: LoginKind) -> Result<Box<dyn LoginStrategy>> {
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
        let (_, text) = self.load()?;
        Ok(model_settings(&JsonDoc::parse(&text, &self.settings_path.display().to_string())?.root))
    }

    /// Writes only the keys that changed; `None` (or model `default`) removes the key.
    fn write_model(&self, settings: &ModelSettings) -> Result<()> {
        if let Some(effort) = settings.effort.as_deref().filter(|e| !EFFORTS.contains(e)) {
            return fail(Errc::InvalidArgument, format!("{EFFORT_KEY}: {effort:?} is not one of {}", EFFORTS.join(", ")));
        }
        let model = settings.model.as_deref().filter(|m| *m != DEFAULT_MODEL);
        if let Some(model) = model {
            validate_model_name(MODEL_KEY, model)?;
        }
        let (mut snapshot, text) = self.load()?;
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
mod tests {
    use super::*;

    #[test]
    fn auth_status_maps_to_sign_in_state() {
        let signed_in = |method| SignInState::SignedIn { method };
        let cases = [
            (Some(0), r#"{"loggedIn": true, "authMethod": "claude.ai", "somethingNew": {"x": 1}}"#, signed_in(SignInMethod::Subscription)),
            (Some(0), r#"{"authMethod": "api_key_helper"}"#, signed_in(SignInMethod::ApiKeyHelper)),
            (Some(0), r#"{"authMethod": "future_method"}"#, signed_in(SignInMethod::Other("future_method".into()))),
            (Some(0), r#"{"loggedIn": false, "authMethod": "none"}"#, SignInState::SignedOut),
            (Some(1), "", SignInState::SignedOut),
        ];
        for (code, stdout, want) in cases {
            assert_eq!(parse_auth_status(code, stdout), want, "{stdout}");
        }
        for (code, stdout) in [(Some(0), "Logged in as someone"), (Some(2), "{}"), (None, "")] {
            assert!(matches!(parse_auth_status(code, stdout), SignInState::Unknown { .. }), "{code:?} {stdout}");
        }
    }

    #[test]
    fn model_settings_edit_only_their_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{\n  \"env\": {\n    \"A\": \"1\"\n  },\n  \"model\": \"sonnet\"\n}\n").unwrap();
        let claude = ClaudeCode::new("claude", &path);
        assert_eq!(claude.read_model().unwrap(), ModelSettings { model: Some("sonnet".into()), effort: None });
        claude.write_model(&ModelSettings { model: Some("opus".into()), effort: Some("xhigh".into()) }).unwrap();
        let written = "{\n  \"env\": {\n    \"A\": \"1\"\n  },\n  \"model\": \"opus\",\n  \"effortLevel\": \"xhigh\"\n}\n";
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
        for bad in [ModelSettings { model: Some("opus 4".into()), effort: None }, ModelSettings { model: None, effort: Some("max".into()) }] {
            assert_eq!(claude.write_model(&bad).unwrap_err().code, Errc::InvalidArgument);
        }
        claude.write_model(&ModelSettings { model: Some("default".into()), effort: None }).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\n  \"env\": {\n    \"A\": \"1\"\n  }\n}\n");
    }
}
