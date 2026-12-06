use crate::account_support::cli::CliLogin;
use crate::acp::{self, AcpMapper};
use crate::kit::{Dialect, Inbound, Probe, RpcError, StdioRpc};
use async_trait::async_trait;
use omgui_contracts::harness::{Availability, CommandSpec, HarnessAccount, LoginKind, LoginStrategy, ModelSettings, SignInMethod, SignInState, unsupported};
use omgui_util::error::{Errc, Error, Result, fail};
use omgui_util::workload::{Owner, track_tokio};
use serde_json::{Value as Json, json};
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::Arc;
use std::time::Duration;

pub const HARNESS: &str = "antigravity";
pub const EXECUTABLE: &str = "agy";
pub(crate) const AUTH_REQUIRED: &str = "-32000";

/// agy uses the ACP defaults, including no enforceable delegation access level (#216).
pub static DIALECT: Dialect<AcpMapper> = Dialect {
    harness: HARNESS,
    launch: |command, config, start| (acp::DIALECT.launch)(command.arg("acp"), config, start),
    probe: Probe::Handshake,
    ..acp::DIALECT
};

pub(crate) fn check_version(version: Option<&str>) -> Result<()> {
    let mut parts = version.unwrap_or_default().split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse::<u64>().ok());
    if let (Some(major), Some(minor), Some(patch)) = (parts.next(), parts.next(), parts.next()) && (major, minor, patch) < (1, 5, 1) {
        return fail(Errc::Unsupported, "Update agy to 1.5.1 or newer to use Antigravity");
    }
    Ok(())
}

pub(crate) fn sign_in_error() -> Error {
    Error::new(Errc::Rejected, "Sign in to Antigravity through Models → Sign in or run `agy acp --login`")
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
        let mut command = CommandSpec::new(&self.program, ["acp"]).command();
        track_tokio(&mut command, Owner::Job("Antigravity sign-in status".into())).map_err(RpcError::Io)?;
        let rpc = StdioRpc::spawn(command, DIALECT.framing, Arc::new(StatusProbe))?;
        let query = async {
            rpc.request_as(rpc.next_id().into(), "initialize", acp::initialize_params(json!({}))).await?;
            match rpc.request_as(rpc.next_id().into(), "session/list", json!({})).await {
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
