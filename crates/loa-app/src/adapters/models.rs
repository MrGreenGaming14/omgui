//! The model screens' backend, composed from `loa-harness`.

use std::sync::Arc;

use loa_harness::account_support::SystemUrlOpener;
use loa_harness::omp::account::{OmpAccount, OmpLaunch, OmpService, OmpSettingsValidator};
use loa_harness::registry::HARNESSES;
use loa_models::service::{FilesSource, OMP, Parts};
use crate::runtime::harnesses::Harnesses;

/// omp started from `launch` (one RPC process, owned by omp's account), validation by omp, and the
/// accounts of the other compiled-in harnesses, each on the executable `harnesses` runs it with.
pub fn models_parts(launch: OmpLaunch, harnesses: &Harnesses) -> Parts {
    let rpc = Arc::new(OmpService::new(launch.clone()));
    let omp_account = Arc::new(OmpAccount { rpc: rpc.clone(), opener: Arc::new(SystemUrlOpener), launch: launch.clone() });
    let accounts = HARNESSES.iter().filter(|row| row.id != OMP).filter_map(|row| (row.account)(harnesses.get(row.id).and_then(|harness| harness.executable.clone()))).collect();
    Parts {
        rpc,
        omp_account,
        validator: Arc::new(OmpSettingsValidator::new(launch.executable.clone())),
        files: FilesSource::Resolve(Arc::new(launch)),
        harnesses: accounts,
    }
}
