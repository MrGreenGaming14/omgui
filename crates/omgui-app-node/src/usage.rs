use std::path::{Path, PathBuf};

use napi::{Error, Result, Status};
use napi_derive::napi;
use omgui_harness::{omp::{HARNESS, account::{OmpLaunch, OmpService}}, registry::HARNESSES};
use omgui_models::{service::subscription_accounts, usage as quota};
use omgui_settings::app::{Config, ConfigStore, ProfileStore};
use omgui_util::error::Errc;
use serde::Serialize;

use crate::runtime::{Lease, blocking};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageReport {
    generated_at: Option<i64>,
    show_summary: bool,
    providers: Vec<Provider>,
    report_error: Option<String>,
}

#[derive(Serialize)]
struct Provider {
    id: String,
    name: String,
    accounts: Vec<Account>,
    capacity: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Account {
    label: String,
    status: &'static str,
    limits: Vec<Limit>,
    saved_resets: u64,
    usable_resets: u64,
    reset_target: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Limit {
    label: String,
    window: String,
    fraction: Option<f32>,
    resets_at: Option<i64>,
    reported_at: Option<i64>,
}

fn config(data: &Path) -> Result<Config> {
    ConfigStore::in_dir(data).load().map_err(|_| Error::from_reason("Could not read the workspace configuration."))
}

fn show_summary(data: &Path, config: &Config) -> Result<bool> {
    match ProfileStore::new(data.join("profiles")).load(&config.profile) {
        Ok(profile) => Ok(profile.show_usage_summary),
        Err(error) if error.code == Errc::NotFound => Ok(true),
        Err(_) => Err(Error::from_reason("Could not read the active profile.")),
    }
}

fn program(config: &Config) -> PathBuf {
    config.harness.executables.get(HARNESS).cloned().unwrap_or_else(|| PathBuf::from(HARNESS))
}

fn export(usage: quota::Usage, show_summary: bool) -> Result<String> {
    use quota::AccountSource::*;
    let providers = usage.providers.into_iter().map(|provider| Provider {
        id: provider.id,
        name: provider.name,
        capacity: provider.capacity,
        accounts: provider.accounts.into_iter().map(|account| Account {
            label: account.label,
            status: match account.source {
                Report => "report",
                SignedIn => "signed-in",
                UnlinkedReport => "unlinked-report",
                UnlinkedSignIn => "unlinked-sign-in",
            },
            saved_resets: account.resets.0,
            usable_resets: account.resets.1,
            // This target is host-only. The renderer receives a disposable ticket.
            reset_target: account.reset_target.filter(|t| account.resets.1 > 0 && quota::ResetTarget::parse(t.as_str()).is_some())
                .map(|target| target.as_str().to_owned()),
            limits: account.limits.into_iter().map(|limit| Limit {
                label: limit.label,
                window: limit.window,
                fraction: limit.fraction,
                resets_at: limit.resets_at,
                reported_at: limit.reported_at,
            }).collect(),
        }).collect(),
    }).collect();
    serde_json::to_string(&UsageReport {
        generated_at: Some(usage.generated_at).filter(|&at| at > 0),
        show_summary,
        providers,
        report_error: usage.report_error,
    }).map_err(|_| Error::from_reason("Could not encode the usage report."))
}

#[napi]
pub(crate) async fn usage_report(data_dir: String, mode: String) -> Result<String> {
    let live = match mode.as_str() {
        "live" => true,
        "history" => false,
        _ => return Err(Error::new(Status::InvalidArg, "Invalid usage mode")),
    };
    let lease = Lease::acquire(data_dir).await?;
    let dir = lease.data_dir().to_owned();
    let (config, show_summary) = blocking(move || {
        let config = config(&dir)?;
        let show_summary = show_summary(&dir, &config)?;
        Ok((config, show_summary))
    }).await?;
    let path = program(&config);
    let read = |result: std::result::Result<quota::Usage, String>| result.unwrap_or_else(|error| quota::Usage {
        report_error: Some(error), ..quota::Usage::default()
    });
    let usage = if live {
        let rpc = OmpService::new(OmpLaunch { executable: path.clone().into(), ..OmpLaunch::default() });
        let accounts: Vec<_> = HARNESSES.iter().filter_map(|row| (row.account)(config.harness.executables.get(row.id).cloned())).collect();
        let (report, inventory) = tokio::join!(quota::fetch_live(&path), subscription_accounts(&rpc, &accounts));
        let mut usage = read(report);
        quota::merge(&mut usage, inventory);
        usage
    } else {
        read(quota::fetch_history(&path).await)
    };
    export(usage, show_summary)
}

#[napi]
pub(crate) async fn usage_redeem_reset(data_dir: String, target: String) -> Result<()> {
    let target = quota::ResetTarget::parse(&target).ok_or_else(|| Error::new(Status::InvalidArg, "Invalid usage reset target"))?;
    let lease = Lease::acquire(data_dir).await?;
    let dir = lease.data_dir().to_owned();
    let path = blocking(move || config(&dir).map(|config| program(&config))).await?;
    quota::redeem_reset(&path, &target).await.map_err(Error::from_reason)
}
