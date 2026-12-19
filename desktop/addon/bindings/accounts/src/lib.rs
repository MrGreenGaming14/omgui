pub mod accounts;
mod usage;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use omgui_contracts_harness::quota::{LiveUsageError, QuotaLimit};
use omgui_models::service::Parts;
use omgui_settings::app::Config;
use omgui_settings::models::{files::{OmpFilesResolver, SettingsValidator}, login::UrlOpener};

pub type ReadQuota = for<'a> fn(&'a Path) -> futures::future::BoxFuture<'a, Result<Vec<QuotaLimit>, LiveUsageError>>;

pub struct Factory {
    pub parts: fn(&Config, Arc<dyn UrlOpener>) -> Parts,
    pub files: fn(PathBuf) -> Box<dyn OmpFilesResolver>,
    pub validator: fn(PathBuf) -> Box<dyn SettingsValidator>,
    pub quota: ReadQuota,
}

static FACTORY: OnceLock<Factory> = OnceLock::new();

pub fn install(factory: Factory) {
    assert!(FACTORY.set(factory).is_ok(), "account services already installed");
}

pub fn factory() -> &'static Factory {
    // The addon constructor installs the library's static, not the unit-test binary's copy.
    #[cfg(test)]
    return FACTORY.get_or_init(|| {
        let services = omgui_app_node::account_services();
        Factory { parts: services.parts, files: services.files, validator: services.validator, quota: services.quota }
    });
    #[cfg(not(test))]
    FACTORY.get().expect("addon must install account services before use")
}
