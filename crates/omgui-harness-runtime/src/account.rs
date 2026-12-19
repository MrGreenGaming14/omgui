use async_trait::async_trait;
use omgui_account_api::{CommandSpec, LoginControl, LoginKind, LoginUpdate, ModelSettings, SignInState};
use omgui_util_api::error::Result;
use std::path::PathBuf;
use tokio::sync::mpsc;

#[async_trait]
pub trait LoginStrategy: Send {
    async fn run(self: Box<Self>, ctl: mpsc::Receiver<LoginControl>, out: mpsc::Sender<LoginUpdate>);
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
