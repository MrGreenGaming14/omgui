use crate::{CommandSpec, LoginKind, ModelSettings, SignInState, rpc::LoginProvider};
use omgui_util_api::error::Result;
use std::path::PathBuf;

pub type AccountFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait LoginStrategy<Controls, Updates>: Send {
    fn run(self: Box<Self>, controls: Controls, updates: Updates) -> AccountFuture<'static, ()>;
}

pub trait HarnessAccount<Login: ?Sized>: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn sign_in_state(&self) -> AccountFuture<'_, SignInState>;
    fn login(&self, kind: LoginKind) -> Result<Box<Login>>;
    fn logout_command(&self) -> Option<CommandSpec>;
    fn efforts(&self) -> &'static [&'static str];
    fn config_path(&self) -> Option<PathBuf>;
    fn read_model(&self) -> Result<ModelSettings>;
    fn write_model(&self, m: &ModelSettings) -> Result<()>;
}

pub trait OmpProviderAccount<Login: ?Sized>: HarnessAccount<Login> {
    fn login_provider(&self, provider: LoginProvider) -> Result<Box<Login>>;
}

pub trait OmpModelConfig: Send + Sync {
    fn read(&self, path: &std::path::Path) -> Result<ModelSettings>;
    fn write(&self, path: &std::path::Path, settings: &ModelSettings) -> Result<()>;
}
