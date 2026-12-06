use async_trait::async_trait;
use omgui_util::error::{Errc, Result, fail};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignInState {
    SignedIn { method: SignInMethod, account: Option<String> },
    SignedOut,
    Unknown { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignInMethod {
    Subscription,
    ApiKey,
    ApiKeyHelper,
    OAuthToken,
    ThirdParty,
    Other(String),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum LoginKind {
    Browser,
    DeviceCode,
    Console,
    Sso,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub current_dir: Option<PathBuf>,
}

impl CommandSpec {
    pub fn command(&self) -> tokio::process::Command {
        omgui_util::exec::command(&self.program, &self.args, &self.env, self.current_dir.as_deref())
    }

    pub fn new(program: impl Into<PathBuf>, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self { program: program.into(), args: args.into_iter().map(Into::into).collect(), ..Self::default() }
    }

    pub fn program_name(&self) -> String { self.program.display().to_string() }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelSettings {
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginControl {
    SubmitInput(String),
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginUpdate {
    Url { url: String, launch_url: Option<String>, instructions: Option<String> },
    Progress(String),
    Prompt { message: String, placeholder: Option<String> },
    Succeeded { account: Option<String> },
    Failed(String),
    Cancelled,
}

#[async_trait]
pub trait LoginStrategy: Send {
    async fn run(self: Box<Self>, ctl: mpsc::Receiver<LoginControl>, out: mpsc::Sender<LoginUpdate>);
}

pub trait UrlOpener: Send + Sync {
    fn open_url(&self, url: &str) -> Result<()>;
    /// Opens a local file or directory with the system's default application
    /// (directories in the file manager). Defaults to Unsupported so test and
    /// other implementations implement only what they use.
    fn open_path(&self, path: &Path) -> Result<()> {
        let _ = path;
        fail(Errc::Unsupported, "this opener does not open local paths")
    }
}

#[async_trait]
pub trait HarnessAccount: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    async fn sign_in_state(&self) -> SignInState;
    fn login(&self, kind: LoginKind) -> Result<Box<dyn LoginStrategy>>;
    fn logout_command(&self) -> Option<CommandSpec>;
    fn efforts(&self) -> &'static [&'static str];
    fn config_path(&self) -> Option<PathBuf>;
    fn read_model(&self) -> Result<ModelSettings>;
    fn write_model(&self, m: &ModelSettings) -> Result<()>;
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct HarnessTraits {
    pub approval_modes: &'static [&'static str],
    pub has_roles: bool,
    pub server_url: bool,
}
