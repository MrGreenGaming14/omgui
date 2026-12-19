use std::path::{Path, PathBuf};
use std::sync::Arc;

use omgui_harness_api::quota::{LiveUsageError, QuotaLimit};
use omgui_harness_omp::account::{OmpAccount, OmpLaunch, OmpService, OmpSettingsValidator};
use omgui_models::service::{FilesSource, Parts};
use omgui_models::default_model::DefaultModel;
use std::collections::BTreeMap;
use omgui_account_api::UrlOpener;
use omgui_settings_api::validation::{OmpFilesResolver, SettingsValidator};

fn launch(executable: PathBuf) -> OmpLaunch {
    OmpLaunch { executable: executable.into(), ..Default::default() }
}

pub fn files(executable: PathBuf) -> Box<dyn OmpFilesResolver> { Box::new(launch(executable)) }

pub fn validator(executable: PathBuf) -> Box<dyn SettingsValidator<serde_json::Value>> {
    Box::new(OmpSettingsValidator::new(executable.into()))
}

pub async fn quota(path: &Path) -> Result<Vec<QuotaLimit>, LiveUsageError> {
    omgui_harness_antigravity::usage::fetch_live(path).await
}

pub fn parts(executables: &BTreeMap<String, PathBuf>, opener: Arc<dyn UrlOpener>) -> Parts {
    let executable = executables.get(omgui_harness_omp::HARNESS).cloned().unwrap_or_else(|| "omp".into());
    let launch = launch(executable);
    let rpc = Arc::new(OmpService::new(launch.clone()));
    let omp_account = Arc::new(OmpAccount {
        rpc: rpc.clone(),
        opener,
        launch: launch.clone(),
        config: &DefaultModel,
    });
    let validator = Arc::new(OmpSettingsValidator::new(launch.executable.clone()));
    let harnesses: Vec<_> = crate::HARNESSES.entries
        .iter()
        .filter_map(|row| (row.account)(executables.get(row.id).cloned()))
        .collect();
    Parts {
        rpc,
        omp_account,
        files: FilesSource::Resolve(Arc::new(launch)),
        validator,
        harnesses,
    }
}

#[cfg(test)]
mod tests;
