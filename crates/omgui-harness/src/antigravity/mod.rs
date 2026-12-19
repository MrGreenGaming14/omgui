use crate::account_support::cli::CliLogin;
use crate::acp::{self, AcpMapper};
use crate::kit::{Dialect, Inbound, Probe, RpcError, Start, StdioRpc};
use async_trait::async_trait;
use omgui_contracts_base::delegation::AccessLevel;
use omgui_contracts_harness::{Availability, LaunchReviewFile, SessionConfig, unsupported};
use omgui_contracts_account::{CommandSpec, HarnessAccount, LoginKind, LoginStrategy, ModelSettings, SignInMethod, SignInState};
use omgui_util::error::fail;
use omgui_util_api::error::{Errc, Error, Result};
use omgui_util::workload::{Owner, track_tokio};
use serde_json::{Value as Json, json};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

pub(crate) mod policy;
pub use policy::append_delegated_tool_rules;
mod rate;
pub mod usage;

pub use rate::{RateGuard, default_dir};

pub const HARNESS: &str = "antigravity";
pub const EXECUTABLE: &str = "agy";
pub const APPROVAL_MODES: &[&str] = &["default", "accept-edits", "auto"];
pub(crate) const AUTH_REQUIRED: &str = "-32000";

pub static DIALECT: Dialect<AcpMapper> = Dialect {
    harness: HARNESS,
    launch,
    approval_mode: |m, ceiling| if ceiling { m.caller_mode.clone() } else { m.mode_id().map(str::to_owned) },
    probe: Probe::Handshake,
    delegation_access: &AccessLevel::ALL,
    launch_review,
    new_mapper: |root, config| Ok((acp::DIALECT.new_mapper)(root, config)?.with_antigravity(config)),
    resume_mapper: |dom, config| Ok((acp::DIALECT.resume_mapper)(dom, config)?.with_antigravity(config)),
    ..acp::DIALECT
};

const SETTINGS_FOLDER: &str = "omgui-delegated";
const SETTINGS: &str = r#"{"toolPermission":"strict"}"#;

fn launch(command: &mut Command, config: &SessionConfig, start: &Start<'_>) -> Result<()> {
    (acp::DIALECT.launch)(command, config, start)?;
    command.arg("acp").env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    if config.delegated_access.is_none() {
        return Ok(());
    }
    let Some(private) = &config.private_dir else {
        return fail(Errc::Unsupported, "target_access_unsupported: a delegated Antigravity session needs a private folder");
    };
    if config.delegated_access == Some(AccessLevel::ReadOnly) {
        check_read_only_startup(&config.cwd)?;
    } else if matches!(start, Start::Resume(_)) && !matches!(launch_review(&config.cwd), Ok(files) if files.is_empty()) {
        return fail(Errc::Unsupported, "launch_review_required: this folder has Antigravity startup files; start a new delegation to review them");
    }
    let gemini = private.join("gemini");
    omgui_util::fs::write_atomic(&gemini.join(SETTINGS_FOLDER).join("settings.json"), SETTINGS.as_bytes(), None)?;
    let tmp = private.join("tmp");
    remove_dir(&tmp)?;
    std::fs::create_dir_all(&tmp)?;
    command.arg("--gemini-dir").arg(&gemini).arg("--app-data-dir").arg(SETTINGS_FOLDER);
    command.env("TEMP", &tmp).env("TMP", &tmp).env("TMPDIR", &tmp).env_remove("GEMINI_API_KEY").env_remove("GOOGLE_API_KEY");
    Ok(())
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

const STARTUP_FILES: &[&str] = &[".agents/hooks.json", ".agents/mcp_config.json"];

pub fn launch_review(cwd: &Path) -> Result<Vec<LaunchReviewFile>> {
    crate::launch_review::review(cwd, STARTUP_FILES)
}

pub fn check_read_only_startup(cwd: &Path) -> Result<()> {
    crate::launch_review::visit(cwd, STARTUP_FILES, |_, _, _|
        fail(Errc::Unsupported, "read_only_startup_files: Antigravity runs repository hooks and MCP servers without asking"))
}

pub(crate) fn check_version(version: Option<&str>, delegated: bool) -> Result<()> {
    if !delegated {
        let mut parts = version.unwrap_or_default().split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse::<u64>().ok());
        if let (Some(major), Some(minor), Some(patch)) = (parts.next(), parts.next(), parts.next()) && (major, minor, patch) < (1, 5, 1) {
            return fail(Errc::Unsupported, "Update agy to 1.5.1 or newer to use Antigravity");
        }
        return Ok(());
    }
    let unverified = || omgui_util::error::err(Errc::Unsupported, format!("Couldn't verify the agy version; delegating tasks to Antigravity needs agy {} or newer", version_text(VERIFIED_MIN)));
    let Some(found) = version.and_then(parse_version) else { return Err(unverified()) };
    if found < VERIFIED_MIN {
        return fail(Errc::Unsupported, format!("Update agy to {} or newer to delegate tasks to Antigravity", version_text(VERIFIED_MIN)));
    }
    Ok(())
}

pub(crate) const VERIFIED_MIN: (u64, u64, u64) = (1, 5, 25);
pub(crate) const POLICY_MAX: (u64, u64, u64) = (1, 6, 0);
pub(crate) const USAGE_MAX: (u64, u64, u64) = (1, 6, 0);

fn within(version: &str, ceiling: (u64, u64, u64)) -> bool {
    parse_version(version).is_some_and(|found| (VERIFIED_MIN..ceiling).contains(&found))
}

pub(crate) fn policy_verified(version: &str) -> bool {
    within(version, POLICY_MAX)
}

pub(crate) fn usage_verified(version: &str) -> bool {
    within(version, USAGE_MAX)
}

fn version_text((major, minor, patch): (u64, u64, u64)) -> String {
    format!("{major}.{minor}.{patch}")
}

pub(crate) fn verified_range() -> String {
    format!("{} to below {}", version_text(VERIFIED_MIN), version_text(POLICY_MAX))
}

fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let text = version.trim();
    let start = text.find(|c: char| c.is_ascii_digit())?;
    if !matches!(&text[..start], "" | "v" | "agy-" | "agy_" | "agy_acp_server_") {
        return None;
    }
    let (major, rest) = number(&text[start..])?;
    let (minor, rest) = number(rest.strip_prefix('.')?)?;
    let (patch, rest) = number(rest.strip_prefix('.')?)?;
    if let Some(build) = rest.strip_prefix('+') {
        if build.split('.').any(|part| part.is_empty() || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')) {
            return None;
        }
    } else if !rest.is_empty() {
        return None;
    }
    Some((major, minor, patch))
}

fn number(text: &str) -> Option<(u64, &str)> {
    let end = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len());
    if end > 1 && text.starts_with('0') {
        return None;
    }
    Some((text[..end].parse().ok()?, &text[end..]))
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn delegation_and_automatic_approval_have_different_boundaries() {
        for (version, delegated, automatic) in [
            (None, false, false),
            (Some("1.5.24"), false, false),
            (Some("1.5.25"), true, true),
            (Some("1.5.99"), true, true),
            (Some("1.5.18446744073709551615"), true, true),
            (Some("agy_acp_server_1.5.25+build.7"), true, true),
            (Some(" v1.5.26 "), true, true),
            (Some("1.6.0"), true, false),
            (Some("1.6.0+build.7"), true, false),
            (Some("agy_acp_server_1.6.0"), true, false),
            (Some("1.6.1+build"), true, false),
            (Some("2.0.0"), true, false),
        ] {
            assert_eq!(check_version(version, true).is_ok(), delegated, "{version:?}");
            assert_eq!(version.is_some_and(policy_verified), automatic, "{version:?}");
            assert_eq!(version.is_some_and(usage_verified), automatic, "{version:?}");
        }
    }

    #[test]
    fn ambiguous_versions_cannot_arm_the_policy() {
        for version in [
            "unknown1.5.25", "1.5.025", "01.5.25", "1.05.25", "1.5.25-rc.1", "1.5.25.0",
            "1.5.25+", "1.5.25+build.", "1.5.25+a..b", "1.5.18446744073709551616",
            "1.6.0-rc.1", "1.6.0-beta.1",
        ] {
            assert!(check_version(Some(version), true).is_err(), "{version}");
            assert!(!policy_verified(version) && !usage_verified(version), "{version}");
        }
    }
}

pub(crate) fn sign_in_error() -> Error {
    omgui_util::error::err(Errc::Rejected, "Sign in to Antigravity through Models → Sign in or run `agy acp --login`")
}

#[derive(Clone, Debug)]
pub struct Antigravity {
    program: PathBuf,
}

impl Antigravity {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self { program: program.into() }
    }

    async fn probe(&self) -> crate::kit::rpc::Result<SignInState> {
        let command = crate::account_support::process::command(&CommandSpec::new(&self.program, ["acp"]));
        let command = track_tokio(command, Owner::Job("Antigravity sign-in status".into())).map_err(RpcError::Io)?;
        let rpc = StdioRpc::spawn(command, DIALECT.framing, Arc::new(StatusProbe))?;
        let query = async {
            rpc.request("initialize", acp::initialize_params(json!({}))).await?;
            match rpc.request("session/list", json!({})).await {
                Ok(_) => Ok(SignInState::SignedIn { method: SignInMethod::Other("unknown".into()), account: None }),
                Err(err) if err.code() == Some(AUTH_REQUIRED) => Ok(SignInState::SignedOut),
                Err(err) => Err(err),
            }
        };
        let state = tokio::time::timeout(Availability::PROBE_TIMEOUT, query).await;
        rpc.shutdown(Duration::ZERO).await;
        state.map_err(|_| RpcError::StartTimeout(Availability::PROBE_TIMEOUT))?
    }
}

struct StatusProbe;

#[async_trait]
impl Inbound for StatusProbe {
    async fn on_notification(&self, _: &str, _: Json) {}
    async fn on_closed(&self, _: Option<ExitStatus>, _: &str) {}
}

#[async_trait]
impl HarnessAccount for Antigravity {
    fn id(&self) -> &'static str {
        HARNESS
    }

    fn name(&self) -> &'static str {
        crate::registry::find(HARNESS).map_or(HARNESS, |h| h.label)
    }

    async fn sign_in_state(&self) -> SignInState {
        match self.probe().await {
            Ok(state) => state,
            Err(err) => SignInState::Unknown { reason: format!("cannot check Antigravity sign-in: {err}") },
        }
    }

    fn login(&self, kind: LoginKind) -> Result<Box<dyn LoginStrategy>> {
        if kind != LoginKind::Browser {
            return fail(Errc::Unsupported, "Antigravity supports browser login only");
        }
        Ok(Box::new(CliLogin { command: CommandSpec::new(&self.program, ["acp", "--login"]) }))
    }

    fn logout_command(&self) -> Option<CommandSpec> {
        None
    }

    fn efforts(&self) -> &'static [&'static str] {
        &[]
    }

    fn config_path(&self) -> Option<PathBuf> {
        None
    }

    fn read_model(&self) -> Result<ModelSettings> {
        Err(unsupported(HARNESS, "model settings"))
    }

    fn write_model(&self, _: &ModelSettings) -> Result<()> {
        Err(unsupported(HARNESS, "model settings"))
    }
}
