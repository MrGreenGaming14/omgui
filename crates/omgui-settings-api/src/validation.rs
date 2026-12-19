use crate::OmpFiles;
use omgui_util_api::error::Result;

pub type ValidationFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

pub trait OmpFilesResolver: Send + Sync {
    fn resolve(&self) -> ValidationFuture<'_, OmpFiles>;
}

pub trait SettingsValidator<Value>: Send + Sync {
    fn check_config<'a>(&'a self, text: &'a str, expected: &'a [(String, Value)]) -> ValidationFuture<'a, ()>;
    fn check_models<'a>(&'a self, text: &'a str) -> ValidationFuture<'a, ()>;
}
