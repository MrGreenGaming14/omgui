//! Sign-in and model config of one harness (`loa-harness` implements them).

use async_trait::async_trait;
use loa_util::error::Result;
use std::path::PathBuf;
use tokio::sync::mpsc;

/// Whether a harness has usable credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignInState {
    /// The kind of credentials in use.
    SignedIn { method: SignInMethod },
    SignedOut,
    /// Never holds CLI output that could contain a credential.
    Unknown { reason: String },
}

/// The kind of credentials a harness is signed in with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignInMethod {
    Subscription,
    ApiKey,
    ApiKeyHelper,
    OAuthToken,
    ThirdParty,
    /// A safe harness-supplied method identifier, or `unknown`.
    Other(String),
}

/// A way to sign in.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum LoginKind {
    Browser,
    DeviceCode,
    Console,
    Sso,
}

/// A program invocation; the child inherits the app's environment plus `env`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub current_dir: Option<PathBuf>,
}

impl CommandSpec {
    /// A command with no extra environment or working directory.
    pub fn new(program: impl Into<PathBuf>, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { program: program.into(), args: args.into_iter().map(Into::into).collect(), ..Self::default() }
    }

    /// The program as text, for error messages.
    pub fn program_name(&self) -> String { self.program.display().to_string() }
}

/// The model and effort a harness is configured with outside any session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelSettings {
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// What the sign-in screen sends to a running login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginControl {
    SubmitInput(String),
    Cancel,
}

/// Progress a running login reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginUpdate {
    Url { url: String, launch_url: Option<String>, instructions: Option<String> },
    Progress(String),
    Prompt { message: String, placeholder: Option<String> },
    Succeeded { account: Option<String> },
    Failed(String),
    Cancelled,
}

/// One login flow, run to its end.
#[async_trait]
pub trait LoginStrategy: Send {
    async fn run(self: Box<Self>, ctl: mpsc::Receiver<LoginControl>, out: mpsc::Sender<LoginUpdate>);
}

/// Opens a web URL without waiting for the browser.
pub trait UrlOpener: Send + Sync {
    fn open_url(&self, url: &str) -> Result<()>;
}

/// Sign-in state and model config of one harness.
#[async_trait]
pub trait HarnessAccount: Send + Sync {
    /// Stable sign-in and settings row identifier.
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    async fn sign_in_state(&self) -> SignInState;
    fn login(&self, kind: LoginKind) -> Result<Box<dyn LoginStrategy>>;
    fn logout_command(&self) -> Option<CommandSpec>;
    fn efforts(&self) -> &'static [&'static str];
    /// Config file displayed by the settings screen, if this account has one.
    fn config_path(&self) -> Option<PathBuf>;
    fn read_model(&self) -> Result<ModelSettings>;
    fn write_model(&self, m: &ModelSettings) -> Result<()>;
}

/// Per-harness behavior the app queries instead of comparing harness ids.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct HarnessTraits {
    pub approval_modes: &'static [&'static str],
    pub has_roles: bool,
    pub server_url: bool,
}
